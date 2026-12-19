#!/usr/bin/env python3
"""Sealed Tick Executor for Wave 4 NOEVIA_RHYTHM_TICK_V1.

Runs as a dedicated sidecar or host helper holding container-execution access so the
public `web` container NEVER receives a `docker` binary or `/var/run/docker.sock`.

Security boundary:
- Listens ONLY on a configured Unix domain socket (never TCP/public interfaces).
- Requires a shared bearer token (>= 32 bytes, constant-time `hmac.compare_digest`).
- Narrow request schema (`schema_version == 1`, `op in {"run_tick", "sweep"}`, strict key
  allowlist): caller CANNOT supply container image, mounts, volumes, env vars, user,
  network mode, docker flags, instance scope, or arbitrary Python code.
- Always runs the executor's own startup-pinned `@sha256:` image and local read-only
  `rhythm_tick_step.py` with fixed hardened args (`--rm --pull=never --network none
  --read-only --cap-drop ALL --security-opt no-new-privileges --user 1000:1000
  --pids-limit 64 --memory 128m`) and ZERO container mounts.
- Single-flight lock (max 1 concurrent tick run), hard wall-clock timeout, bounded
  STDOUT (<= 32 KiB), and guaranteed `docker rm -f <name>` cleanup on every error/timeout.
"""
from __future__ import annotations

import base64
import dataclasses
import hmac
import json
import os
import re
import secrets
import signal
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any, Callable

SCHEMA_VERSION = 1
MAX_REQUEST_BYTES = 131_072
MAX_STDIN_JSON_BYTES = 65_536
MIN_TIMEOUT_SECS = 1
DEFAULT_TIMEOUT_SECS = 30
MAX_TIMEOUT_SECS = 180
MIN_STDOUT_BYTES = 1
MAX_STDOUT_BYTES = 32_768
MIN_TOKEN_BYTES = 32
MAX_TOKEN_BYTES = 256
MAX_STEP_PY_BYTES = 131_072
SOCKET_IO_TIMEOUT_SECS = 5.0

TICK_CONTAINER_LABEL = "noevia.tick=1"
TICK_INSTANCE_LABEL_KEY = "noevia.tick.instance"
FIXED_CONTAINER_USER = "1000:1000"
FIXED_PIDS_LIMIT = "64"
FIXED_MEMORY_LIMIT = "128m"

PINNED_IMAGE_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._/:@-]{0,200}@sha256:[0-9a-f]{64}$")
INSTANCE_SCOPE_RE = re.compile(r"^[A-Za-z0-9._-]{1,32}$")
CONTAINER_ID_RE = re.compile(r"^[A-Za-z0-9]{1,64}$")
DIARY_MARKER_RE = re.compile(
    r"(/var/lib/noevia-diary|noevia-diary|noevia_diary|diary-reader|diary\.db|/api/diary)",
    re.IGNORECASE,
)

ALLOWED_SWEEP_KEYS = frozenset({"schema_version", "op", "token"})
ALLOWED_RUN_TICK_KEYS = frozenset(
    {"schema_version", "op", "token", "stdin_json", "timeout_secs", "max_stdout_bytes"}
)
FORBIDDEN_DOCKER_FLAG_PREFIXES = (
    "-v",
    "--volume",
    "--mount",
    "--privileged",
    "--cap-add",
    "--pid=host",
    "--net=host",
    "--network=host",
    "--ipc=host",
    "--uts=host",
)


class ExecutorError(Exception):
    def __init__(self, code: str) -> None:
        super().__init__(code)
        self.code = code


@dataclasses.dataclass(frozen=True)
class ExecutorConfig:
    socket_path: str
    token: str
    image: str
    instance_scope: str
    step_py: str
    socket_mode: int = 0o660
    docker_bin: str = "docker"


def has_control_chars(text: str, allow_ws: bool = False) -> bool:
    for ch in text:
        code = ord(ch)
        if allow_ws and ch in ("\n", "\r", "\t"):
            continue
        if code < 0x20 or code == 0x7F:
            return True
    return False


def validate_pinned_image(image: str) -> str:
    if not isinstance(image, str) or not image or image.startswith("-"):
        raise ExecutorError("invalid_image")
    if has_control_chars(image) or DIARY_MARKER_RE.search(image):
        raise ExecutorError("invalid_image")
    if not PINNED_IMAGE_RE.match(image):
        raise ExecutorError("image_not_digest_pinned")
    return image


def validate_instance_scope(scope: str) -> str:
    if not isinstance(scope, str) or not INSTANCE_SCOPE_RE.match(scope) or scope.startswith("-"):
        raise ExecutorError("invalid_instance_scope")
    if DIARY_MARKER_RE.search(scope):
        raise ExecutorError("invalid_instance_scope")
    return scope


def validate_socket_path(path: str) -> str:
    if not isinstance(path, str) or not path.startswith("/") or len(path) > 256:
        raise ExecutorError("invalid_socket_path")
    if has_control_chars(path) or ".." in Path(path).parts or DIARY_MARKER_RE.search(path):
        raise ExecutorError("invalid_socket_path")
    return path


def load_token_file(path: str) -> str:
    if not path or not path.startswith("/") or ".." in Path(path).parts:
        raise ExecutorError("invalid_token_file")
    if os.path.islink(path):
        raise ExecutorError("token_file_symlink")
    raw = Path(path).read_text(encoding="utf-8").strip()
    if not (MIN_TOKEN_BYTES <= len(raw) <= MAX_TOKEN_BYTES):
        raise ExecutorError("weak_token")
    if has_control_chars(raw) or any(ch.isspace() for ch in raw):
        raise ExecutorError("invalid_token")
    return raw


def load_step_py(path: str) -> str:
    if not path or not path.startswith("/") or os.path.islink(path):
        raise ExecutorError("invalid_step_py")
    data = Path(path).read_bytes()
    if not data or len(data) > MAX_STEP_PY_BYTES:
        raise ExecutorError("invalid_step_py_size")
    return data.decode("utf-8")


def random_container_name() -> str:
    return f"noevia-tick-{secrets.token_hex(16)}"


def build_docker_run_args(cfg: ExecutorConfig, container_name: str) -> list[str]:
    validate_pinned_image(cfg.image)
    validate_instance_scope(cfg.instance_scope)
    if not re.match(r"^noevia-tick-[0-9a-f]{32}$", container_name):
        raise ExecutorError("invalid_container_name")
    args = [
        cfg.docker_bin,
        "run",
        "--rm",
        "--pull=never",
        "--name",
        container_name,
        "--label",
        TICK_CONTAINER_LABEL,
        "--label",
        f"{TICK_INSTANCE_LABEL_KEY}={cfg.instance_scope}",
        "-i",
        "--network",
        "none",
        "--read-only",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--user",
        FIXED_CONTAINER_USER,
        "--pids-limit",
        FIXED_PIDS_LIMIT,
        "--memory",
        FIXED_MEMORY_LIMIT,
        cfg.image,
        "python3",
        "-I",
        "-c",
        cfg.step_py,
        "--stdin-json",
    ]
    # Defense-in-depth invariant: refuse if any mount/privilege flag ever enters argv.
    for arg in args[:-3]:
        for bad in FORBIDDEN_DOCKER_FLAG_PREFIXES:
            if arg == bad or arg.startswith(bad + "="):
                raise ExecutorError("forbidden_docker_flag")
    return args


def build_sweep_ps_args(cfg: ExecutorConfig) -> list[str]:
    validate_instance_scope(cfg.instance_scope)
    return [
        cfg.docker_bin,
        "ps",
        "-aq",
        "--filter",
        f"label={TICK_CONTAINER_LABEL}",
        "--filter",
        f"label={TICK_INSTANCE_LABEL_KEY}={cfg.instance_scope}",
        "--filter",
        "name=^noevia-tick-",
    ]


def validate_request(raw_bytes: bytes, expected_token: str) -> dict[str, Any]:
    if not raw_bytes or len(raw_bytes) > MAX_REQUEST_BYTES:
        raise ExecutorError("request_too_large")
    try:
        text = raw_bytes.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise ExecutorError("invalid_utf8") from exc
    if "\n" in text.rstrip("\r\n"):
        raise ExecutorError("multiline_request")
    try:
        obj = json.loads(text)
    except json.JSONDecodeError as exc:
        raise ExecutorError("invalid_json") from exc
    if not isinstance(obj, dict):
        raise ExecutorError("request_not_object")

    token = obj.get("token")
    if not isinstance(token, str) or not hmac.compare_digest(token, expected_token):
        raise ExecutorError("unauthorized")

    ver = obj.get("schema_version")
    if type(ver) is not int or ver != SCHEMA_VERSION:
        raise ExecutorError("invalid_schema_version")

    op = obj.get("op")
    if op == "sweep":
        if set(obj.keys()) != ALLOWED_SWEEP_KEYS:
            raise ExecutorError("unexpected_fields")
        return {"op": "sweep"}

    if op == "run_tick":
        keys = set(obj.keys())
        if not keys.issubset(ALLOWED_RUN_TICK_KEYS):
            raise ExecutorError("unexpected_fields")
        stdin_json = obj.get("stdin_json")
        if not isinstance(stdin_json, str):
            raise ExecutorError("invalid_stdin_json")
        stdin_bytes = stdin_json.encode("utf-8")
        if not (1 <= len(stdin_bytes) <= MAX_STDIN_JSON_BYTES):
            raise ExecutorError("stdin_size_out_of_range")
        if has_control_chars(stdin_json, allow_ws=True) or DIARY_MARKER_RE.search(stdin_json):
            raise ExecutorError("stdin_policy_rejected")
        try:
            parsed_stdin = json.loads(stdin_json)
        except json.JSONDecodeError as exc:
            raise ExecutorError("stdin_not_json") from exc
        if not isinstance(parsed_stdin, dict):
            raise ExecutorError("stdin_not_object")

        timeout_secs = obj.get("timeout_secs", DEFAULT_TIMEOUT_SECS)
        if type(timeout_secs) is not int or not (MIN_TIMEOUT_SECS <= timeout_secs <= MAX_TIMEOUT_SECS):
            raise ExecutorError("invalid_timeout_secs")

        max_stdout = obj.get("max_stdout_bytes", MAX_STDOUT_BYTES)
        if type(max_stdout) is not int or not (MIN_STDOUT_BYTES <= max_stdout <= MAX_STDOUT_BYTES):
            raise ExecutorError("invalid_max_stdout_bytes")

        return {
            "op": "run_tick",
            "stdin_bytes": stdin_bytes,
            "timeout_secs": timeout_secs,
            "max_stdout_bytes": max_stdout,
        }

    raise ExecutorError("unsupported_op")


def force_remove_container(docker_bin: str, container_name: str) -> None:
    try:
        subprocess.run(
            [docker_bin, "rm", "-f", container_name],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=5,
            check=False,
        )
    except Exception:
        pass


def execute_docker_run(
    cfg: ExecutorConfig,
    stdin_bytes: bytes,
    timeout_secs: int,
    max_stdout_bytes: int,
    cleanup_fn: Callable[[str, str], None] = force_remove_container,
) -> bytes:
    container_name = random_container_name()
    args = build_docker_run_args(cfg, container_name)
    proc = subprocess.Popen(
        args,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )

    def kill_group() -> None:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except OSError:
            pass
        try:
            proc.kill()
        except OSError:
            pass
    assert proc.stdin is not None and proc.stdout is not None
    need_cleanup = True
    out = bytearray()
    overflow = False
    timed_out = False

    def feed_stdin() -> None:
        try:
            proc.stdin.write(stdin_bytes)
            proc.stdin.flush()
        except OSError:
            pass
        finally:
            try:
                proc.stdin.close()
            except OSError:
                pass

    def kill_on_timeout() -> None:
        nonlocal timed_out
        timed_out = True
        kill_group()

    writer = threading.Thread(target=feed_stdin, daemon=True)
    timer = threading.Timer(float(timeout_secs), kill_on_timeout)
    writer.start()
    timer.start()
    try:
        while True:
            chunk = proc.stdout.read(4096)
            if not chunk:
                break
            if len(out) + len(chunk) > max_stdout_bytes:
                overflow = True
                kill_group()
                break
            out.extend(chunk)
        rc = proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        timed_out = True
        kill_group()
        try:
            proc.wait(timeout=2)
        except subprocess.TimeoutExpired:
            pass
        raise ExecutorError("runner_timeout") from None
    finally:
        timer.cancel()
        writer.join(timeout=2.0)
        try:
            proc.stdout.close()
        except OSError:
            pass
        if need_cleanup and (timed_out or overflow or proc.returncode != 0):
            cleanup_fn(cfg.docker_bin, container_name)

    if overflow:
        raise ExecutorError("stdout_overflow")
    if timed_out:
        raise ExecutorError("runner_timeout")
    if rc != 0:
        raise ExecutorError("runner_nonzero_exit")
    need_cleanup = False
    return bytes(out)


def execute_docker_sweep(cfg: ExecutorConfig) -> int:
    ps_args = build_sweep_ps_args(cfg)
    try:
        res = subprocess.run(
            ps_args,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            timeout=10,
            check=False,
        )
    except Exception:
        return 0
    if res.returncode != 0:
        return 0
    ids = [
        ln.strip()
        for ln in res.stdout.decode("utf-8", errors="replace").splitlines()
        if CONTAINER_ID_RE.match(ln.strip())
    ]
    if not ids:
        return 0
    try:
        subprocess.run(
            [cfg.docker_bin, "rm", "-f", *ids],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=15,
            check=False,
        )
    except Exception:
        pass
    return len(ids)


class SealedTickExecutor:
    def __init__(
        self,
        cfg: ExecutorConfig,
        run_fn: Callable[[ExecutorConfig, bytes, int, int], bytes] = execute_docker_run,
        sweep_fn: Callable[[ExecutorConfig], int] = execute_docker_sweep,
    ) -> None:
        validate_socket_path(cfg.socket_path)
        validate_pinned_image(cfg.image)
        validate_instance_scope(cfg.instance_scope)
        if not (MIN_TOKEN_BYTES <= len(cfg.token) <= MAX_TOKEN_BYTES):
            raise ExecutorError("weak_token")
        self.cfg = cfg
        self._run_fn = run_fn
        self._sweep_fn = sweep_fn
        self._flight_lock = threading.Lock()

    def handle_raw_request(self, raw_bytes: bytes) -> bytes:
        try:
            req = validate_request(raw_bytes, self.cfg.token)
            if req["op"] == "sweep":
                removed = self._sweep_fn(self.cfg)
                resp: dict[str, Any] = {"ok": True, "removed": int(removed)}
            else:
                if not self._flight_lock.acquire(blocking=False):
                    raise ExecutorError("busy")
                try:
                    out = self._run_fn(
                        self.cfg,
                        req["stdin_bytes"],
                        req["timeout_secs"],
                        req["max_stdout_bytes"],
                    )
                finally:
                    self._flight_lock.release()
                if len(out) > req["max_stdout_bytes"]:
                    raise ExecutorError("stdout_overflow")
                resp = {
                    "ok": True,
                    "stdout_b64": base64.b64encode(out).decode("ascii"),
                }
        except ExecutorError as err:
            resp = {"ok": False, "error": err.code}
        except Exception:
            resp = {"ok": False, "error": "internal_error"}
        return (json.dumps(resp, separators=(",", ":")) + "\n").encode("utf-8")

    def _handle_conn(self, conn: socket.socket) -> None:
        with conn:
            conn.settimeout(SOCKET_IO_TIMEOUT_SECS)
            buf = bytearray()
            too_large = False
            try:
                while True:
                    chunk = conn.recv(4096)
                    if not chunk:
                        break
                    if len(buf) + len(chunk) > MAX_REQUEST_BYTES + 1:
                        too_large = True
                        break
                    buf.extend(chunk)
                    if b"\n" in chunk:
                        break
            except OSError:
                return
            if too_large:
                reply = b'{"ok":false,"error":"request_too_large"}\n'
            else:
                reply = self.handle_raw_request(bytes(buf))
            try:
                conn.settimeout(SOCKET_IO_TIMEOUT_SECS)
                conn.sendall(reply)
            except OSError:
                pass

    def serve_forever(self, stop_event: threading.Event | None = None) -> None:
        sock_path = self.cfg.socket_path
        parent = Path(sock_path).parent
        parent.mkdir(parents=True, exist_ok=True)
        if os.path.lexists(sock_path):
            if os.path.islink(sock_path):
                raise ExecutorError("socket_path_symlink")
            os.unlink(sock_path)
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            srv.bind(sock_path)
            os.chmod(sock_path, self.cfg.socket_mode)
            srv.listen(8)
            srv.settimeout(0.5)
            while not (stop_event and stop_event.is_set()):
                try:
                    conn, _ = srv.accept()
                except socket.timeout:
                    continue
                except OSError:
                    break
                t = threading.Thread(target=self._handle_conn, args=(conn,), daemon=True)
                t.start()
        finally:
            srv.close()
            try:
                if os.path.exists(sock_path) and not os.path.islink(sock_path):
                    os.unlink(sock_path)
            except OSError:
                pass


def config_from_env() -> ExecutorConfig:
    sock = validate_socket_path(os.environ.get("TICK_EXECUTOR_SOCKET", ""))
    token = load_token_file(os.environ.get("TICK_EXECUTOR_TOKEN_FILE", ""))
    image = validate_pinned_image(os.environ.get("TICK_EXECUTOR_IMAGE", ""))
    scope = validate_instance_scope(os.environ.get("TICK_EXECUTOR_INSTANCE", "default"))
    step_py = load_step_py(
        os.environ.get("TICK_EXECUTOR_STEP_PY", "/opt/tick-executor/rhythm_tick_step.py")
    )
    mode_raw = os.environ.get("TICK_EXECUTOR_SOCKET_MODE", "0660").strip()
    try:
        mode = int(mode_raw, 8)
    except ValueError as exc:
        raise ExecutorError("invalid_socket_mode") from exc
    if mode not in (0o600, 0o660):
        raise ExecutorError("invalid_socket_mode")
    return ExecutorConfig(
        socket_path=sock,
        token=token,
        image=image,
        instance_scope=scope,
        step_py=step_py,
        socket_mode=mode,
    )


def main() -> int:
    try:
        cfg = config_from_env()
        executor = SealedTickExecutor(cfg)
    except ExecutorError as err:
        sys.stderr.write(f"[tick-executor] startup refused: {err.code}\n")
        return 2
    stop = threading.Event()

    def _on_signal(_signum: int, _frame: Any) -> None:
        stop.set()

    signal.signal(signal.SIGTERM, _on_signal)
    signal.signal(signal.SIGINT, _on_signal)
    executor.serve_forever(stop_event=stop)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
