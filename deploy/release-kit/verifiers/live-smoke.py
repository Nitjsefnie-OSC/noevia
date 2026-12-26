#!/usr/bin/env python3
"""Post-cutover live smoke check (synthetic QA accounts only; never touches Diary)."""
import argparse
import base64
import http.cookiejar
import json
import os
import socket
import ssl
import sys
import urllib.error
import urllib.parse
import urllib.request

from diary_lock import refused_by_lock


def load_env(path):
    env = {}
    with open(path, "r", encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if "=" in line and not line.startswith("#"):
                k, v = line.split("=", 1)
                env[k] = v
    return env


def parse_args(argv=None):
    ap = argparse.ArgumentParser(description="Post-cutover live smoke check using synthetic QA accounts.")
    ap.add_argument(
        "--base-url",
        default=os.environ.get("NOEVIA_BASE_URL"),
        help="Public app base URL (or NOEVIA_BASE_URL)",
    )
    ap.add_argument(
        "--accounts-env",
        default=os.environ.get("NOEVIA_QA_ACCOUNTS_ENV"),
        help="Path to synthetic QA accounts env file (or NOEVIA_QA_ACCOUNTS_ENV)",
    )
    ap.add_argument(
        "--expected-version",
        default=os.environ.get("NOEVIA_EXPECTED_VERSION"),
        help="Optional expected version substring in /api/ready",
    )
    ap.add_argument(
        "--expect-handover",
        choices=["0", "1"],
        default=os.environ.get("NOEVIA_EXPECT_HANDOVER", "1"),
        help="Whether NOEVIA_BRAIN_HANDOVER_V1 is expected ON (1) or OFF (0) (default: 1)",
    )
    args = ap.parse_args(argv)
    missing = [
        name
        for name, val in [
            ("--base-url / NOEVIA_BASE_URL", args.base_url),
            ("--accounts-env / NOEVIA_QA_ACCOUNTS_ENV", args.accounts_env),
        ]
        if not val
    ]
    if missing:
        ap.error("missing required argument(s): " + ", ".join(missing))
    args.base_url = args.base_url.rstrip("/")
    return args


def open_socket(base, path, headers):
    """The status line's number of a WebSocket handshake; the socket is closed at once."""
    url = urllib.parse.urlsplit(base)
    secure = url.scheme == "https"
    port = url.port or (443 if secure else 80)
    raw = socket.create_connection((url.hostname, port), timeout=30)
    try:
        if secure:
            raw = ssl.create_default_context().wrap_socket(raw, server_hostname=url.hostname)
        lines = [f"GET {path} HTTP/1.1", f"Host: {url.netloc}", "Connection: Upgrade", "Upgrade: websocket",
                 "Sec-WebSocket-Version: 13", "Sec-WebSocket-Key: " + base64.b64encode(os.urandom(16)).decode(),
                 *(f"{k}: {v}" for k, v in headers.items())]
        raw.sendall(("\r\n".join(lines) + "\r\n\r\n").encode())
        return int(raw.recv(64).split(b" ")[1])
    finally:
        raw.close()


def phone_app(check, req, anon, admin, jar, base):
    """The Hermes phone app's way in (docs/hermes-phone-app.md), with a key of its own that is revoked afterwards. A Diary
    lock on another key must not stop it (Dec 24, 2026: it did). Hermes itself being down (502) is not this check's business."""
    status_path = "/app/hermes/api/status"
    csrf_tok = next((urllib.parse.unquote(c.value) for c in jar if c.name == "__Host-noevia_csrf"), "")
    if not csrf_tok:
        csrf_tok = next((urllib.parse.unquote(c.value) for c in jar if c.name == "cowork_csrf"), "")
    csrf = {"X-CSRF-Token": csrf_tok}
    st, _, txt = req(admin, "POST", "/api/admin/service-tokens",
                     {"label": "qa-release-check", "scopes": ["workspace:hermes"]}, headers=csrf)
    if not check(st == 201, f"phone app: QA admin makes an app key -> {st}"):
        return
    made = json.loads(txt)
    try:
        st, _, txt = req(anon, "GET", status_path)
        if st == 404:
            print("NOTE: no Hermes workspace on this server, the phone app is not checked")
            return
        plain = st == 200 and json.loads(txt) == {"auth_required": False, "auth_providers": [], "auth_flows": []}
        check(plain, f"phone app: the first question without a key -> {st} (want 200 and nothing about Hermes)")
        key = {"X-Noevia-Proxy-Token": made["token"]}
        st, _, _ = req(anon, "GET", status_path, headers=key)
        check(st in (200, 502), f"phone app: status with its key in a header of its own -> {st} (want 200)")
        st = open_socket(base, "/app/hermes/api/ws", key)
        check(st in (101, 502), f"phone app: chat connection with its key -> {st} (want 101)")
        st, _, txt = req(anon, "GET", "/app/hermes/api/sessions")
        check(st == 401 and "code" not in json.loads(txt or "{}"), f"phone app: anything else without a key -> {st} (want 401)")
    finally:
        st, _, _ = req(admin, "DELETE", f"/api/admin/service-tokens/{made['id']}", headers=csrf)
        check(st == 200, f"phone app: the key is revoked -> {st}")


def main(argv=None):
    args = parse_args(argv)
    base = args.base_url
    env = load_env(args.accounts_env)
    extra_leaks = [
        s.strip().lower()
        for s in os.environ.get("NOEVIA_SECRET_LEAK_SUBSTRINGS", "").split(",")
        if s.strip()
    ]
    leak_tokens = ("sk-", "tvly-", "authorization", *extra_leaks)

    bad = 0

    def check(cond, msg):
        nonlocal bad
        if not cond:
            bad += 1
        print(("PASS: " if cond else "FAIL: ") + msg)
        return bool(cond)

    def req(opener, method, path, body=None, headers=None):
        hdrs = {"Origin": base, "User-Agent": "Mozilla/5.0"}
        if headers:
            hdrs.update(headers)
        data = None
        if body is not None:
            data = json.dumps(body).encode("utf-8")
            hdrs["Content-Type"] = "application/json"
        r = urllib.request.Request(base + path, data=data, headers=hdrs, method=method)
        try:
            with opener.open(r, timeout=30) as resp:
                return resp.status, dict(resp.headers), resp.read().decode("utf-8", "replace")
        except urllib.error.HTTPError as e:
            return e.code, dict(e.headers), e.read().decode("utf-8", "replace")

    anon = urllib.request.build_opener()

    # 1. /api/ready (optionally checks version stamp)
    st, _, txt = req(anon, "GET", "/api/ready")
    if args.expected_version:
        has_ver = args.expected_version in txt
        check(st == 200 and has_ver, f"GET /api/ready status={st} has_version={has_ver}")
    else:
        check(st == 200, f"GET /api/ready status={st}")

    # 2. #4273 /api/code/egress signed-out -> 401
    st, _, txt = req(anon, "GET", "/api/code/egress")
    check(st == 401 or refused_by_lock(st, txt), f"#4273 signed-out GET /api/code/egress -> {st} (want 401)")

    # 3. #4308 /api/brain/harness/tick anonymous -> 401/404
    st, _, txt = req(anon, "GET", "/api/brain/harness/tick")
    check(st in (401, 404) or refused_by_lock(st, txt), f"#4308 anon GET /api/brain/harness/tick -> {st} (want 401/404)")

    # 4. #4277 /api/web/search and /api/web/fetch inert without minted web_search token
    for p, payload in [
        ("/api/web/search", {"query": "noevia synthetic probe"}),
        ("/api/web/fetch", {"urls": ["https://example.com"]}),
    ]:
        st, _, _ = req(anon, "POST", p, payload)
        check(st in (401, 403), f"#4277 anon POST {p} -> {st} (want 401/403)")
        st2, _, _ = req(anon, "POST", p, payload, headers={"Authorization": "Bearer not-a-valid-token"})
        check(st2 in (401, 403), f"#4277 bad-bearer POST {p} -> {st2} (want 401/403)")

    # 5. Sign in as QA member
    cj_m = http.cookiejar.CookieJar()
    member = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj_m))
    st, _, _ = req(member, "POST", "/api/auth/login/password", {
        "username": env["QA_MEMBER_USER"],
        "password": env["QA_MEMBER_PASSWORD"],
    })
    check(st == 200, f"QA member sign-in -> {st}")

    st, _, _ = req(member, "GET", "/api/code/egress")
    check(st == 403, f"#4273 member GET /api/code/egress -> {st} (want 403)")

    st, _, _ = req(member, "GET", "/api/brain/harness/tick")
    check(st in (403, 404), f"#4308 member GET /api/brain/harness/tick -> {st} (want 403/404)")

    st, _, _ = req(member, "POST", "/api/web/search", {"query": "noevia synthetic probe"})
    check(st in (401, 403), f"#4277 member-cookie POST /api/web/search -> {st} (want 401/403)")

    # 6. Sign in as QA admin
    cj_a = http.cookiejar.CookieJar()
    admin = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj_a))
    st, _, _ = req(admin, "POST", "/api/auth/login/password", {
        "username": env["QA_ADMIN_USER"],
        "password": env["QA_ADMIN_PASSWORD"],
    })
    check(st == 200, f"QA admin sign-in -> {st}")

    st, hdrs, txt = req(admin, "GET", "/api/code/egress")
    cc = {k.lower(): v for k, v in hdrs.items()}.get("cache-control", "")
    has_cc = ("private" in cc.lower()) and ("no-store" in cc.lower())
    no_secret_leak = not any(tok in txt.lower() for tok in leak_tokens)
    check(
        st == 200 and has_cc and no_secret_leak,
        f"#4273 admin GET /api/code/egress -> {st} cache-control={cc!r} no_leak={no_secret_leak} len={len(txt)}",
    )

    # #4308: admin GET /api/brain/harness/tick depends on NOEVIA_BRAIN_HANDOVER_V1
    st, _, _ = req(admin, "GET", "/api/brain/harness/tick")
    if args.expect_handover == "1":
        check(st == 200, f"#4308 admin GET /api/brain/harness/tick -> {st} (want 200 with handover ON)")
    else:
        check(st in (401, 404), f"#4308 admin GET /api/brain/harness/tick -> {st} (want 401/404 with handover OFF)")

    # #4277 admin cookie still must not bypass bearer scope
    st, _, _ = req(admin, "POST", "/api/web/search", {"query": "noevia synthetic probe"})
    check(st in (401, 403), f"#4277 admin-cookie POST /api/web/search -> {st} (want 401/403)")

    # Workspace sanity as QA admin
    st, _, _ = req(admin, "GET", "/api/workspace")
    check(st == 200, f"QA admin GET /api/workspace -> {st}")

    # Features sanity
    st, _, txt = req(admin, "GET", "/api/features")
    flags = (json.loads(txt) if st == 200 else {}).get("flags", {})
    check(
        st == 200,
        f"GET /api/features status={st} hermesDiaryBridge={flags.get('hermesDiaryBridge')} "
        f"brainHandover={flags.get('brainHandover')} memoryIdentity={flags.get('memoryIdentity')}",
    )

    phone_app(check, req, anon, admin, cj_a, base)

    if bad:
        print(f"LIVE_SMOKE_FAIL bad={bad}")
        sys.exit(1)
    print("LIVE_SMOKE_PASS")


if __name__ == "__main__":
    main()
