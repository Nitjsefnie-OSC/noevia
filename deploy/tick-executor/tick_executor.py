#!/usr/bin/env python3
"""Sealed Tick Executor for Wave 4 NOEVIA_RHYTHM_TICK_V1.

Runs as a dedicated sidecar or host helper holding container-execution access so the
public `web` container NEVER receives a `docker` binary or `/var/run/docker.sock`.

Security boundary:
- Listens ONLY on a configured Unix domain socket (never TCP/public interfaces),
  created under a restrictive umask and optionally enforcing Linux SO_PEERCRED UID.
- Requires a shared printable-ASCII bearer token (>= 32 bytes, constant-time UTF-8
  bytes `hmac.compare_digest`).
- Narrow request schema (`schema_version == 1`, `op in {"run_tick", "sweep"}`, strict key
  allowlist): caller CANNOT supply container image, mounts, volumes, env vars, user,
  network mode, docker flags, instance scope, or arbitrary Python code.
- Always runs the executor's own startup-pinned `@sha256:` image and local read-only
  `rhythm_tick_step.py` with fixed hardened args (`--rm --pull=never --network none
  --read-only --cap-drop ALL --security-opt no-new-privileges --user 1000:1000
  --pids-limit 64 --memory 128m`) and ZERO container mounts.
- Bounded concurrent connections (4), serialized JSON parsing, 576 KiB request cap,
  total socket read deadline, single-flight lock shared between `run_tick` and `sweep`,
  hard wall-clock timeout, bounded STDOUT (<= 32 KiB), and bounded SIGTERM drain with
  guaranteed `docker rm -f <name>` cleanup on every error/timeout/SIGTERM.
"""
from __future__ import annotations

import base64
import dataclasses
import hmac
import inspect
import json
import os
import re
import secrets
import signal
import socket
import stat
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any, Callable

SCHEMA_VERSION = 1
MAX_REQUEST_BYTES = 589_824  # 576 KiB: accommodates 256 KiB stdin_json with worst-case 2x JSON escaping
MAX_STDIN_JSON_BYTES = 262_144
MIN_TIMEOUT_SECS = 1
DEFAULT_TIMEOUT_SECS = 30
MAX_TIMEOUT_SECS = 180
MIN_STDOUT_BYTES = 1
MAX_STDOUT_BYTES = 32_768
MIN_TOKEN_BYTES = 32
MAX_TOKEN_BYTES = 256
MAX_TOKEN_FILE_BYTES = 4_096
MAX_STEP_PY_BYTES = 131_072
SOCKET_IO_TIMEOUT_SECS = 5.0
MAX_CONCURRENT_CONNS = 4
SHUTDOWN_DRAIN_SECS = 8.0
MAX_VALID_PEER_UID = 0xFFFFFFFE

TICK_CONTAINER_LABEL = "noevia.tick=1"
TICK_INSTANCE_LABEL_KEY = "noevia.tick.instance"
FIXED_CONTAINER_USER = "1000:1000"
FIXED_PIDS_LIMIT = "64"
FIXED_MEMORY_LIMIT = "128m"

PINNED_IMAGE_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._/:@-]{0,200}@sha256:[0-9a-f]{64}$")
INSTANCE_SCOPE_RE = re.compile(r"^[a-z0-9._-]{1,64}$")
CONTAINER_ID_RE = re.compile(r"^[A-Za-z0-9]{1,64}$")
DIARY_MARKER_RE = re.compile(
    r"(/var/lib/noevia-diary|noevia-diary|noevia_diary|diary-reader|diary\.db|/api/diary)",
    re.IGNORECASE,
)
FORBIDDEN_SYSTEM_ROOTS = (
    "/etc",
    "/proc",
    "/sys",
    "/dev",
    "/boot",
    "/root",
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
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
    token: str = dataclasses.field(repr=False)
    image: str = ""
    instance_scope: str = "default"
    step_py: str = ""
    socket_mode: int = 0o660
    docker_bin: str = "docker"
    peer_uid: int | None = None


def has_control_chars(text: str, allow_ws: bool = False) -> bool:
    for ch in text:
        code = ord(ch)
        if allow_ws and ch in ("\n", "\r", "\t"):
            continue
        if code < 0x20 or code == 0x7F:
            return True
    return False


def is_printable_ascii_token(token: str) -> bool:
    return bool(token) and all(0x21 <= ord(ch) <= 0x7E for ch in token)


def is_forbidden_system_or_diary_root(path: str) -> bool:
    if DIARY_MARKER_RE.search(path):
        return True
    norm = os.path.normpath(path)
    if norm == "/" or DIARY_MARKER_RE.search(norm):
        return True
    for root in FORBIDDEN_SYSTEM_ROOTS:
        if norm == root or norm.startswith(root + "/"):
            return True
    return False


def _reject_json_constant(val: str) -> Any:
    raise ValueError(f"invalid_json_constant:{val}")


def contains_diary_in_parsed(value: Any) -> bool:
    stack: list[Any] = [value]
    while stack:
        cur = stack.pop()
        if isinstance(cur, str):
            if DIARY_MARKER_RE.search(cur):
                return True
        elif isinstance(cur, dict):
            for k, v in cur.items():
                if isinstance(k, str) and DIARY_MARKER_RE.search(k):
                    return True
                stack.append(v)
        elif isinstance(cur, list):
            stack.extend(cur)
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
    if has_control_chars(path) or ".." in Path(path).parts or is_forbidden_system_or_diary_root(path):
        raise ExecutorError("invalid_socket_path")
    return path


def _read_regular_file_bounded(
    path: str,
    *,
    max_bytes: int,
    reject_world_accessible: bool,
    err_prefix: str,
) -> bytes:
    if not isinstance(path, str) or not path or not path.startswith("/") or len(path) > 256:
        raise ExecutorError(f"invalid_{err_prefix}")
    if has_control_chars(path) or ".." in Path(path).parts or is_forbidden_system_or_diary_root(path):
        raise ExecutorError(f"invalid_{err_prefix}")
    flags = (
        os.O_RDONLY
        | getattr(os, "O_NOFOLLOW", 0)
        | getattr(os, "O_CLOEXEC", 0)
        | getattr(os, "O_NONBLOCK", 0)
    )
    try:
        fd = os.open(path, flags)
    except OSError as exc:
        raise ExecutorError(f"invalid_{err_prefix}") from exc
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode):
            raise ExecutorError(f"invalid_{err_prefix}_type")
        if reject_world_accessible and (st.st_mode & 0o007) != 0:
            raise ExecutorError(f"insecure_{err_prefix}_mode")
        if st.st_size > max_bytes:
            raise ExecutorError(f"invalid_{err_prefix}_size")
        buf = bytearray()
        while True:
            chunk = os.read(fd, 4096)
            if not chunk:
                break
            if len(buf) + len(chunk) > max_bytes:
                raise ExecutorError(f"invalid_{err_prefix}_size")
            buf.extend(chunk)
        return bytes(buf)
    except OSError as exc:
        raise ExecutorError(f"invalid_{err_prefix}") from exc
    finally:
        try:
            os.close(fd)
        except OSError:
            pass


def load_token_file(path: str) -> str:
    data = _read_regular_file_bounded(
        path,
        max_bytes=MAX_TOKEN_FILE_BYTES,
        reject_world_accessible=True,
        err_prefix="token_file",
    )
    try:
        raw = data.decode("utf-8").strip()
    except UnicodeDecodeError as exc:
        raise ExecutorError("invalid_token") from exc
    if not (MIN_TOKEN_BYTES <= len(raw) <= MAX_TOKEN_BYTES):
        raise ExecutorError("weak_token")
    if not is_printable_ascii_token(raw):
        raise ExecutorError("invalid_token")
    return raw


def load_step_py(path: str) -> str:
    data = _read_regular_file_bounded(
        path,
        max_bytes=MAX_STEP_PY_BYTES,
        reject_world_accessible=False,
        err_prefix="step_py",
    )
    if not data:
        raise ExecutorError("invalid_step_py_size")
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise ExecutorError("invalid_step_py") from exc


def get_peer_uid(conn: socket.socket) -> int:
    so_peercred = getattr(socket, "SO_PEERCRED", None)
    if so_peercred is None:
        raise ExecutorError("peer_cred_unavailable")
    try:
        raw = conn.getsockopt(socket.SOL_SOCKET, so_peercred, 12)
        _pid, uid, _gid = struct.unpack("iII", raw)
    except (OSError, struct.error) as exc:
        raise ExecutorError("peer_cred_unavailable") from exc
    if uid > MAX_VALID_PEER_UID:
        raise ExecutorError("peer_cred_unavailable")
    return int(uid)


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
        obj = json.loads(text, parse_constant=_reject_json_constant)
    except (json.JSONDecodeError, ValueError, RecursionError) as exc:
        raise ExecutorError("invalid_json") from exc
    if not isinstance(obj, dict):
        raise ExecutorError("request_not_object")

    token = obj.get("token")
    if not isinstance(token, str) or not hmac.compare_digest(
        token.encode("utf-8"), expected_token.encode("utf-8")
    ):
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
            parsed_stdin = json.loads(stdin_json, parse_constant=_reject_json_constant)
        except (json.JSONDecodeError, ValueError, RecursionError) as exc:
            raise ExecutorError("stdin_not_json") from exc
        if not isinstance(parsed_stdin, dict):
            raise ExecutorError("stdin_not_object")
        if contains_diary_in_parsed(parsed_stdin):
            raise ExecutorError("stdin_policy_rejected")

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
    stop_event: threading.Event | None = None,
) -> bytes:
    if stop_event is not None and stop_event.is_set():
        raise ExecutorError("executor_shutting_down")
    container_name = random_container_name()
    args = build_docker_run_args(cfg, container_name)
    proc = subprocess.Popen(
        args,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )

    kill_lock = threading.Lock()
    proc_reaped = False

    def kill_group() -> None:
        with kill_lock:
            if proc_reaped:
                return
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except OSError:
                pass
            try:
                proc.kill()
            except OSError:
                pass

    def reap_proc(wait_timeout: float) -> int:
        nonlocal proc_reaped
        rc_val = proc.wait(timeout=wait_timeout)
        with kill_lock:
            proc_reaped = True
        return rc_val

    assert proc.stdin is not None and proc.stdout is not None
    out = bytearray()
    overflow = False
    timed_out = False
    cancelled = False
    done_event = threading.Event()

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

    def watch_stop() -> None:
        nonlocal cancelled
        assert stop_event is not None
        while not done_event.is_set():
            if stop_event.wait(timeout=0.05):
                if not done_event.is_set():
                    cancelled = True
                    kill_group()
                return

    writer = threading.Thread(target=feed_stdin, daemon=True)
    timer = threading.Timer(float(timeout_secs), kill_on_timeout)
    watcher: threading.Thread | None = None
    if stop_event is not None:
        watcher = threading.Thread(target=watch_stop, daemon=True)
        watcher.start()
    writer.start()
    timer.start()
    stdout_fd = proc.stdout.fileno()
    try:
        while True:
            chunk = os.read(stdout_fd, 4096)
            if not chunk:
                break
            if len(out) + len(chunk) > max_stdout_bytes:
                overflow = True
                kill_group()
                break
            out.extend(chunk)
        rc = reap_proc(5.0)
    except subprocess.TimeoutExpired:
        timed_out = True
        kill_group()
        try:
            reap_proc(2.0)
        except subprocess.TimeoutExpired:
            pass
        raise ExecutorError("runner_timeout") from None
    finally:
        done_event.set()
        timer.cancel()
        if watcher is not None:
            watcher.join(timeout=1.0)
        writer.join(timeout=2.0)
        if proc.poll() is None:
            kill_group()
            try:
                reap_proc(2.0)
            except subprocess.TimeoutExpired:
                pass
        try:
            proc.stdout.close()
        except OSError:
            pass
        if timed_out or overflow or cancelled or proc.returncode != 0:
            cleanup_fn(cfg.docker_bin, container_name)

    if cancelled:
        raise ExecutorError("executor_shutting_down")
    if overflow:
        raise ExecutorError("stdout_overflow")
    if timed_out:
        raise ExecutorError("runner_timeout")
    if rc != 0:
        raise ExecutorError("runner_nonzero_exit")
    return bytes(out)


def _run_cancellable_cmd(
    args: list[str],
    timeout_secs: float,
    stop_event: threading.Event | None,
    *,
    capture_stdout: bool = False,
    max_stdout_bytes: int = 65_536,
) -> tuple[int, bytes, bool]:
    """Run a short docker helper command with process-group kill on timeout or stop_event."""
    if stop_event is not None and stop_event.is_set():
        return (-1, b"", True)
    try:
        proc = subprocess.Popen(
            args,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE if capture_stdout else subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
    except Exception:
        return (-1, b"", False)

    kill_lock = threading.Lock()
    reaped = False

    def kill_pg() -> None:
        with kill_lock:
            if reaped:
                return
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except OSError:
                pass
            try:
                proc.kill()
            except OSError:
                pass

    out = bytearray()
    reader: threading.Thread | None = None
    if capture_stdout and proc.stdout is not None:
        stdout_fd = proc.stdout.fileno()

        def read_out() -> None:
            try:
                while True:
                    chunk = os.read(stdout_fd, 4096)
                    if not chunk:
                        break
                    if len(out) < max_stdout_bytes:
                        out.extend(chunk[: max_stdout_bytes - len(out)])
            except OSError:
                pass

        reader = threading.Thread(target=read_out, daemon=True)
        reader.start()

    deadline = time.monotonic() + timeout_secs
    cancelled = False
    try:
        while True:
            rc = proc.poll()
            if rc is not None:
                with kill_lock:
                    reaped = True
                break
            if stop_event is not None and stop_event.is_set():
                cancelled = True
                kill_pg()
                try:
                    proc.wait(timeout=1.0)
                except subprocess.TimeoutExpired:
                    pass
                with kill_lock:
                    reaped = True
                rc = -1
                break
            if time.monotonic() >= deadline:
                kill_pg()
                try:
                    proc.wait(timeout=1.0)
                except subprocess.TimeoutExpired:
                    pass
                with kill_lock:
                    reaped = True
                rc = -1
                break
            time.sleep(0.05)
    finally:
        if proc.poll() is None:
            kill_pg()
            try:
                proc.wait(timeout=1.0)
            except subprocess.TimeoutExpired:
                pass
        if reader is not None:
            reader.join(timeout=1.0)
        if proc.stdout is not None:
            try:
                proc.stdout.close()
            except OSError:
                pass
    return (rc, bytes(out), cancelled)


def execute_docker_sweep(
    cfg: ExecutorConfig,
    stop_event: threading.Event | None = None,
) -> int:
    if stop_event is not None and stop_event.is_set():
        raise ExecutorError("executor_shutting_down")
    ps_args = build_sweep_ps_args(cfg)
    rc, stdout_bytes, cancelled = _run_cancellable_cmd(
        ps_args, timeout_secs=10.0, stop_event=stop_event, capture_stdout=True
    )
    if cancelled:
        raise ExecutorError("executor_shutting_down")
    if rc != 0:
        return 0
    ids = [
        ln.strip()
        for ln in stdout_bytes.decode("utf-8", errors="replace").splitlines()
        if CONTAINER_ID_RE.match(ln.strip())
    ]
    if not ids:
        return 0
    _rm_rc, _rm_out, rm_cancelled = _run_cancellable_cmd(
        [cfg.docker_bin, "rm", "-f", *ids],
        timeout_secs=15.0,
        stop_event=stop_event,
        capture_stdout=False,
    )
    if rm_cancelled:
        raise ExecutorError("executor_shutting_down")
    return len(ids)


class SealedTickExecutor:
    def __init__(
        self,
        cfg: ExecutorConfig,
        run_fn: Callable[..., bytes] = execute_docker_run,
        sweep_fn: Callable[..., int] = execute_docker_sweep,
        peer_uid_fn: Callable[[socket.socket], int] = get_peer_uid,
    ) -> None:
        validate_socket_path(cfg.socket_path)
        validate_pinned_image(cfg.image)
        validate_instance_scope(cfg.instance_scope)
        if cfg.socket_mode not in (0o600, 0o660):
            raise ExecutorError("invalid_socket_mode")
        if not (MIN_TOKEN_BYTES <= len(cfg.token) <= MAX_TOKEN_BYTES):
            raise ExecutorError("weak_token")
        if not is_printable_ascii_token(cfg.token):
            raise ExecutorError("invalid_token")
        if cfg.peer_uid is not None and (
            type(cfg.peer_uid) is not int or not (0 <= cfg.peer_uid <= MAX_VALID_PEER_UID)
        ):
            raise ExecutorError("invalid_peer_uid")
        self.cfg = cfg
        self._run_fn = run_fn
        self._run_fn_accepts_stop = (
            "stop_event" in inspect.signature(run_fn).parameters
        )
        self._sweep_fn = sweep_fn
        self._sweep_fn_accepts_stop = (
            "stop_event" in inspect.signature(sweep_fn).parameters
        )
        self._peer_uid_fn = peer_uid_fn
        self._parse_lock = threading.Lock()
        self._flight_lock = threading.Lock()
        self._conn_sem = threading.BoundedSemaphore(MAX_CONCURRENT_CONNS)
        self._threads_lock = threading.Lock()
        self._active_threads: set[threading.Thread] = set()

    def handle_raw_request(
        self,
        raw_bytes: bytes,
        stop_event: threading.Event | None = None,
    ) -> bytes:
        try:
            if stop_event is not None and stop_event.is_set():
                raise ExecutorError("executor_shutting_down")
            with self._parse_lock:
                req = validate_request(raw_bytes, self.cfg.token)
            if stop_event is not None and stop_event.is_set():
                raise ExecutorError("executor_shutting_down")
            if not self._flight_lock.acquire(blocking=False):
                raise ExecutorError("busy")
            try:
                if stop_event is not None and stop_event.is_set():
                    raise ExecutorError("executor_shutting_down")
                if req["op"] == "sweep":
                    if self._sweep_fn_accepts_stop:
                        removed = self._sweep_fn(self.cfg, stop_event=stop_event)
                    else:
                        removed = self._sweep_fn(self.cfg)
                    resp: dict[str, Any] = {"ok": True, "removed": int(removed)}
                else:
                    if self._run_fn_accepts_stop:
                        out = self._run_fn(
                            self.cfg,
                            req["stdin_bytes"],
                            req["timeout_secs"],
                            req["max_stdout_bytes"],
                            stop_event=stop_event,
                        )
                    else:
                        out = self._run_fn(
                            self.cfg,
                            req["stdin_bytes"],
                            req["timeout_secs"],
                            req["max_stdout_bytes"],
                        )
                    if len(out) > req["max_stdout_bytes"]:
                        raise ExecutorError("stdout_overflow")
                    resp = {
                        "ok": True,
                        "stdout_b64": base64.b64encode(out).decode("ascii"),
                    }
            finally:
                self._flight_lock.release()
        except ExecutorError as err:
            resp = {"ok": False, "error": err.code}
        except Exception:
            resp = {"ok": False, "error": "internal_error"}
        return (json.dumps(resp, separators=(",", ":")) + "\n").encode("utf-8")

    def _handle_conn(
        self,
        conn: socket.socket,
        stop_event: threading.Event | None = None,
    ) -> None:
        with conn:
            if stop_event is not None and stop_event.is_set():
                try:
                    conn.settimeout(0.5)
                    conn.sendall(b'{"ok":false,"error":"executor_shutting_down"}\n')
                except OSError:
                    pass
                return

            if self.cfg.peer_uid is not None:
                try:
                    peer_uid = self._peer_uid_fn(conn)
                except ExecutorError:
                    peer_uid = -1
                if peer_uid != self.cfg.peer_uid:
                    try:
                        conn.settimeout(SOCKET_IO_TIMEOUT_SECS)
                        conn.sendall(b'{"ok":false,"error":"unauthorized"}\n')
                    except OSError:
                        pass
                    return

            deadline = time.monotonic() + SOCKET_IO_TIMEOUT_SECS
            buf = bytearray()
            too_large = False
            timed_out = False
            shutting_down = False
            try:
                while True:
                    if stop_event is not None and stop_event.is_set():
                        shutting_down = True
                        break
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        timed_out = True
                        break
                    conn.settimeout(min(remaining, 0.25))
                    try:
                        chunk = conn.recv(4096)
                    except socket.timeout:
                        if stop_event is not None and stop_event.is_set():
                            shutting_down = True
                            break
                        if time.monotonic() >= deadline:
                            timed_out = True
                            break
                        continue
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
            if shutting_down:
                reply = b'{"ok":false,"error":"executor_shutting_down"}\n'
            elif timed_out:
                reply = b'{"ok":false,"error":"read_timeout"}\n'
            elif too_large:
                reply = b'{"ok":false,"error":"request_too_large"}\n'
            else:
                raw_payload = bytes(buf)
                buf.clear()
                reply = self.handle_raw_request(raw_payload, stop_event=stop_event)
            try:
                conn.settimeout(SOCKET_IO_TIMEOUT_SECS)
                conn.sendall(reply)
            except OSError:
                pass

    def _conn_worker(
        self,
        conn: socket.socket,
        stop_event: threading.Event | None,
    ) -> None:
        try:
            self._handle_conn(conn, stop_event=stop_event)
        finally:
            self._conn_sem.release()
            cur = threading.current_thread()
            with self._threads_lock:
                self._active_threads.discard(cur)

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
            old_umask = os.umask((~self.cfg.socket_mode) & 0o777)
            try:
                srv.bind(sock_path)
            finally:
                os.umask(old_umask)
            os.chmod(sock_path, self.cfg.socket_mode)
            srv.listen(16)
            srv.settimeout(0.5)
            while not (stop_event and stop_event.is_set()):
                try:
                    conn, _ = srv.accept()
                except socket.timeout:
                    continue
                except OSError:
                    break
                if not self._conn_sem.acquire(blocking=False):
                    try:
                        conn.settimeout(0.5)
                        conn.sendall(b'{"ok":false,"error":"busy"}\n')
                    except OSError:
                        pass
                    finally:
                        try:
                            conn.close()
                        except OSError:
                            pass
                    continue
                t = threading.Thread(
                    target=self._conn_worker,
                    args=(conn, stop_event),
                    daemon=True,
                )
                with self._threads_lock:
                    self._active_threads.add(t)
                try:
                    t.start()
                except RuntimeError:
                    with self._threads_lock:
                        self._active_threads.discard(t)
                    self._conn_sem.release()
                    try:
                        conn.close()
                    except OSError:
                        pass
        finally:
            srv.close()
            try:
                if os.path.exists(sock_path) and not os.path.islink(sock_path):
                    os.unlink(sock_path)
            except OSError:
                pass
            drain_deadline = time.monotonic() + SHUTDOWN_DRAIN_SECS
            with self._threads_lock:
                workers = list(self._active_threads)
            for w in workers:
                remaining = drain_deadline - time.monotonic()
                if remaining <= 0:
                    break
                w.join(timeout=remaining)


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
    peer_uid_raw = os.environ.get("TICK_EXECUTOR_PEER_UID", "").strip()
    peer_uid: int | None = None
    if peer_uid_raw:
        try:
            peer_uid = int(peer_uid_raw, 10)
        except ValueError as exc:
            raise ExecutorError("invalid_peer_uid") from exc
        if not (0 <= peer_uid <= MAX_VALID_PEER_UID):
            raise ExecutorError("invalid_peer_uid")
    return ExecutorConfig(
        socket_path=sock,
        token=token,
        image=image,
        instance_scope=scope,
        step_py=step_py,
        socket_mode=mode,
        peer_uid=peer_uid,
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
