"""Single-route Crawl4AI SDK adapter. Runs with a Unix socket and no IP network."""
import asyncio
import contextlib
import hmac
import logging
import os
from pathlib import Path
import pwd
import stat
import sys

SOCKET = Path("/run/web-tools-render/render.sock")
MAX_INPUT = 1024 * 1024
MAX_OUTPUT = 64 * 1024
MAX_IN_FLIGHT = 2
# Set before any page HTML is parsed. Inline JavaScript can modify the DOM.
CSP = (
    '<!doctype html><meta http-equiv="Content-Security-Policy" content="'
    "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; "
    "base-uri 'none'; form-action 'none'; frame-src 'none'; object-src 'none'"
    '">'
)


def read_token():
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
    try:
        with os.fdopen(os.open("/run/secrets/crawl4ai_api_token", flags), "rb") as file:
            mode = os.fstat(file.fileno()).st_mode
            if not stat.S_ISREG(mode) or mode & 0o022:
                raise ValueError
            raw = file.read(515)
        if raw.endswith(b"\r\n"):
            raw = raw[:-2]
        elif raw.endswith(b"\n"):
            raw = raw[:-1]
        if 32 <= len(raw) <= 512 and all(33 <= byte <= 126 for byte in raw):
            return raw
    except (OSError, ValueError):
        pass
    raise SystemExit("renderer token file invalid")


async def render(html):
    from crawl4ai import AsyncWebCrawler, BrowserConfig, CacheMode, CrawlerRunConfig
    from crawl4ai.async_logger import AsyncLogger

    browser = BrowserConfig(
        browser_type="chromium",
        headless=True,
        verbose=False,
        enable_stealth=False,
        accept_downloads=False,
        ignore_https_errors=False,
        use_persistent_context=False,
    )
    run = CrawlerRunConfig(
        cache_mode=CacheMode.BYPASS,
        process_in_browser=True,
        verbose=False,
        magic=False,
        simulate_user=False,
        page_timeout=3500,
        wait_until="domcontentloaded",
        delay_before_return_html=0.25,
    )
    logger = AsyncLogger(log_file=os.devnull, verbose=False)
    async with AsyncWebCrawler(config=browser, logger=logger) as crawler:
        result = await crawler.arun("raw:" + CSP + html, config=run)
        if not result.success or not result.markdown:
            return b""
        return result.markdown.raw_markdown.encode()[:MAX_OUTPUT].decode(
            "utf-8", errors="ignore"
        ).encode()


class RenderApp:
    def __init__(self, token):
        self.auth = b"Bearer " + token
        self.in_flight = 0

    async def __call__(self, scope, receive, send):
        status, output = await self.handle(scope, receive)
        await send({
            "type": "http.response.start",
            "status": status,
            "headers": [(b"content-type", b"text/plain; charset=utf-8")],
        })
        await send({"type": "http.response.body", "body": output})

    async def handle(self, scope, receive):
        hosts = [value for name, value in scope["headers"] if name == b"host"]
        if hosts != [b"crawl4ai"]:
            return 400, b""
        auth = [value for name, value in scope["headers"] if name == b"authorization"]
        if len(auth) != 1 or not hmac.compare_digest(auth[0], self.auth):
            return 401, b""
        if scope["method"] != "POST" or scope["path"] != "/render":
            return 404, b""
        if self.in_flight >= MAX_IN_FLIGHT:
            return 429, b""

        self.in_flight += 1
        try:
            body = bytearray()
            async with asyncio.timeout(1):
                while True:
                    message = await receive()
                    if message["type"] != "http.request":
                        return 400, b""
                    chunk = message.get("body", b"")
                    if len(body) + len(chunk) > MAX_INPUT:
                        return 413, b""
                    body.extend(chunk)
                    if not message.get("more_body"):
                        break
            async with asyncio.timeout(7):
                output = await render(body.decode("utf-8"))
            return (200, output) if output else (422, b"")
        except UnicodeError:
            return 400, b""
        except TimeoutError:
            return 504, b""
        except Exception:
            # Browser/SDK errors can include untrusted input. Keep responses and logs empty.
            return 502, b""
        finally:
            self.in_flight -= 1


if __name__ == "__main__":
    import uvicorn

    CRAWL4AI_API_TOKEN = read_token()
    appuser_home = Path(pwd.getpwnam("appuser").pw_dir)
    os.environ["PLAYWRIGHT_BROWSERS_PATH"] = str(appuser_home / ".cache/ms-playwright")
    with contextlib.suppress(FileNotFoundError):
        SOCKET.unlink()
    # Uvicorn chmods its UDS to 0666. The authenticated MCP mount is read-only
    # and the socket volume is attached only to MCP and this container.
    sys.stdout = sys.stderr = open(os.devnull, "w")
    logging.disable(logging.CRITICAL)
    uvicorn.run(
        RenderApp(CRAWL4AI_API_TOKEN),
        uds=str(SOCKET),
        lifespan="off",
        ws="none",
        http="h11",
        h11_max_incomplete_event_size=8192,
        limit_concurrency=8,
        backlog=8,
        timeout_keep_alive=1,
        access_log=False,
    )
