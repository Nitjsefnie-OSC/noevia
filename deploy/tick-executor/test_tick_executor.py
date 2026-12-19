#!/usr/bin/env python3
"""Unit & integration tests for the Sealed Tick Executor boundary."""
from __future__ import annotations

import base64
import dataclasses
import json
import os
import socket
import stat
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parent.parent
sys.path.insert(0, str(HERE))

import tick_executor as te  # noqa: E402

VALID_IMAGE = "python@sha256:f45f653bdb4fe612ace86462b88f185fbcd54d2a000bff80be87fc09e1605732"
VALID_TOKEN = "a" * 48
STEP_PY = (REPO_ROOT / "rs/contracts/wave4/rhythm_tick_step.py").read_text(encoding="utf-8")


def make_cfg(sock_path: str, docker_bin: str = "docker") -> te.ExecutorConfig:
    return te.ExecutorConfig(
        socket_path=sock_path,
        token=VALID_TOKEN,
        image=VALID_IMAGE,
        instance_scope="prod-a",
        step_py=STEP_PY,
        socket_mode=0o600,
        docker_bin=docker_bin,
    )


class TestSealedTickExecutor(unittest.TestCase):
    def test_startup_validation_refuses_unpinned_image_and_bad_config(self) -> None:
        for bad_img in [
            "",
            "python:3-alpine",
            "python@sha256:deadbeef",
            "-python@sha256:" + "a" * 64,
            "python@sha256:" + "A" * 64,
            "noevia-diary@sha256:" + "a" * 64,
        ]:
            with self.assertRaises(te.ExecutorError):
                te.validate_pinned_image(bad_img)

        for bad_sock in [
            "",
            "relative/tick.sock",
            "/tmp/../etc/tick.sock",
            "/var/lib/noevia-diary/tick.sock",
            "/tmp/bad\x00.sock",
        ]:
            with self.assertRaises(te.ExecutorError):
                te.validate_socket_path(bad_sock)

        with tempfile.TemporaryDirectory() as td:
            short_tok = Path(td) / "short.tok"
            short_tok.write_text("too-short", encoding="utf-8")
            os.chmod(short_tok, 0o600)
            with self.assertRaises(te.ExecutorError):
                te.load_token_file(str(short_tok))

            real_tok = Path(td) / "real.tok"
            real_tok.write_text(VALID_TOKEN + "\n", encoding="utf-8")
            # World-readable (0644) token file must be rejected (M1)
            os.chmod(real_tok, 0o644)
            with self.assertRaises(te.ExecutorError) as ctx:
                te.load_token_file(str(real_tok))
            self.assertEqual(ctx.exception.code, "insecure_token_file_mode")
            # Group-readable (0640) is accepted
            os.chmod(real_tok, 0o640)
            sym_tok = Path(td) / "sym.tok"
            sym_tok.symlink_to(real_tok)
            with self.assertRaises(te.ExecutorError):
                te.load_token_file(str(sym_tok))
            self.assertEqual(te.load_token_file(str(real_tok)), VALID_TOKEN)

            # Forbidden system root rejected (M1)
            with self.assertRaises(te.ExecutorError):
                te.load_token_file("/etc/passwd")

            # Non-ASCII token rejected (M3)
            non_ascii_tok = Path(td) / "nonascii.tok"
            non_ascii_tok.write_text("a" * 40 + "é\n", encoding="utf-8")
            os.chmod(non_ascii_tok, 0o600)
            with self.assertRaises(te.ExecutorError) as ctx:
                te.load_token_file(str(non_ascii_tok))
            self.assertEqual(ctx.exception.code, "invalid_token")

        # L1: ExecutorConfig repr must not leak token
        self.assertNotIn(VALID_TOKEN, repr(make_cfg("/tmp/noevia-repr-test.sock")))

        # L3: instance_scope matches Rust ^[a-z0-9._-]{1,64}$
        self.assertEqual(te.validate_instance_scope("a" * 64), "a" * 64)
        with self.assertRaises(te.ExecutorError):
            te.validate_instance_scope("UPPERCASE")

    def test_schema_rejects_anything_outside_fixed_run(self) -> None:
        base = {
            "schema_version": 1,
            "op": "run_tick",
            "token": VALID_TOKEN,
            "stdin_json": '{"ok":true}',
            "timeout_secs": 10,
            "max_stdout_bytes": 4096,
        }
        # Valid request passes
        parsed = te.validate_request(json.dumps(base).encode(), VALID_TOKEN)
        self.assertEqual(parsed["op"], "run_tick")

        # Auth failures
        for bad_tok in [None, "", "wrong" * 10, VALID_TOKEN[:-1] + "b", VALID_TOKEN[:-1] + "é"]:
            req = dict(base, token=bad_tok)
            with self.assertRaises(te.ExecutorError) as ctx:
                te.validate_request(json.dumps(req).encode(), VALID_TOKEN)
            self.assertEqual(ctx.exception.code, "unauthorized")

        # Schema version failures (including bool True == 1 in Python!)
        for bad_ver in [0, 2, "1", True, None]:
            req = dict(base, schema_version=bad_ver)
            with self.assertRaises(te.ExecutorError) as ctx:
                te.validate_request(json.dumps(req).encode(), VALID_TOKEN)
            self.assertEqual(ctx.exception.code, "invalid_schema_version")

        # Unsupported ops
        for bad_op in ["exec", "shell", "docker_run", "", None]:
            req = dict(base, op=bad_op)
            with self.assertRaises(te.ExecutorError) as ctx:
                te.validate_request(json.dumps(req).encode(), VALID_TOKEN)
            self.assertEqual(ctx.exception.code, "unsupported_op")

        # Forbidden / extra fields (executor refuses other images, mounts, args, code, env, user)
        for extra_key, extra_val in [
            ("image", "alpine@sha256:" + "b" * 64),
            ("mounts", ["/etc:/etc:ro"]),
            ("mount", "/var/lib/noevia-diary:/pwn"),
            ("volumes", ["/:/host"]),
            ("volume", "/tmp:/tmp"),
            ("bind", "/:/host"),
            ("args", ["--privileged"]),
            ("cmd", ["sh", "-c", "id"]),
            ("script", "print(1)"),
            ("code", "import os"),
            ("env", {"FOO": "BAR"}),
            ("user", "0:0"),
            ("network", "host"),
            ("privileged", True),
            ("instance_scope", "other"),
            ("container_name", "custom"),
        ]:
            req = dict(base)
            req[extra_key] = extra_val
            with self.assertRaises(te.ExecutorError) as ctx:
                te.validate_request(json.dumps(req).encode(), VALID_TOKEN)
            self.assertEqual(ctx.exception.code, "unexpected_fields", f"key={extra_key}")

        # Sweep rejects any extra key
        sweep_extra = {"schema_version": 1, "op": "sweep", "token": VALID_TOKEN, "instance_scope": "x"}
        with self.assertRaises(te.ExecutorError) as ctx:
            te.validate_request(json.dumps(sweep_extra).encode(), VALID_TOKEN)
        self.assertEqual(ctx.exception.code, "unexpected_fields")

        # Bounds & Diary guard on stdin_json
        for bad_timeout in [0, -1, 181, True, "10"]:
            with self.assertRaises(te.ExecutorError):
                te.validate_request(json.dumps(dict(base, timeout_secs=bad_timeout)).encode(), VALID_TOKEN)
        for bad_cap in [0, -1, te.MAX_STDOUT_BYTES + 1, True]:
            with self.assertRaises(te.ExecutorError):
                te.validate_request(json.dumps(dict(base, max_stdout_bytes=bad_cap)).encode(), VALID_TOKEN)
        for bad_stdin in ["", "[]", "not-json", '{"p":"/var/lib/noevia-diary/x"}', '{"a":"x\x00y"}']:
            with self.assertRaises(te.ExecutorError):
                te.validate_request(json.dumps(dict(base, stdin_json=bad_stdin)).encode(), VALID_TOKEN)

    def test_fixed_docker_argv_hardening_and_zero_mounts(self) -> None:
        cfg = make_cfg("/tmp/noevia-tick-test.sock")
        name = te.random_container_name()
        args = te.build_docker_run_args(cfg, name)
        self.assertEqual(args[0:4], ["docker", "run", "--rm", "--pull=never"])
        self.assertIn("--read-only", args)
        self.assertIn("--network", args)
        self.assertEqual(args[args.index("--network") + 1], "none")
        self.assertIn("--cap-drop", args)
        self.assertEqual(args[args.index("--cap-drop") + 1], "ALL")
        self.assertIn("--security-opt", args)
        self.assertEqual(args[args.index("--security-opt") + 1], "no-new-privileges")
        self.assertIn("--user", args)
        self.assertEqual(args[args.index("--user") + 1], "1000:1000")
        self.assertIn("--pids-limit", args)
        self.assertEqual(args[args.index("--pids-limit") + 1], "64")
        self.assertIn("--memory", args)
        self.assertEqual(args[args.index("--memory") + 1], "128m")
        self.assertIn(VALID_IMAGE, args)
        # Zero container mounts or privilege escalations
        for a in args[:-3]:
            for bad in te.FORBIDDEN_DOCKER_FLAG_PREFIXES:
                self.assertFalse(a == bad or a.startswith(bad + "="), f"forbidden arg: {a}")

    def test_timeout_kills_process_and_calls_cleanup(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            fake_docker = Path(td) / "fake-docker"
            fake_docker.write_text("#!/bin/sh\nsleep 15\n", encoding="utf-8")
            fake_docker.chmod(0o755)
            cleaned: list[str] = []
            cfg = make_cfg(str(Path(td) / "t.sock"), docker_bin=str(fake_docker))
            t0 = time.monotonic()
            with self.assertRaises(te.ExecutorError) as ctx:
                te.execute_docker_run(
                    cfg, b'{"x":1}', timeout_secs=1, max_stdout_bytes=1024,
                    cleanup_fn=lambda _bin, cname: cleaned.append(cname),
                )
            elapsed = time.monotonic() - t0
            self.assertEqual(ctx.exception.code, "runner_timeout")
            self.assertLess(elapsed, 4.0)
            self.assertEqual(len(cleaned), 1)
            self.assertTrue(cleaned[0].startswith("noevia-tick-"))

    def test_stdout_overflow_kills_process_and_calls_cleanup(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            fake_docker = Path(td) / "fake-docker"
            fake_docker.write_text("#!/bin/sh\nhead -c 65536 /dev/zero | tr '\\0' 'A'\n", encoding="utf-8")
            fake_docker.chmod(0o755)
            cleaned: list[str] = []
            cfg = make_cfg(str(Path(td) / "t.sock"), docker_bin=str(fake_docker))
            with self.assertRaises(te.ExecutorError) as ctx:
                te.execute_docker_run(
                    cfg, b'{"x":1}', timeout_secs=5, max_stdout_bytes=256,
                    cleanup_fn=lambda _bin, cname: cleaned.append(cname),
                )
            self.assertEqual(ctx.exception.code, "stdout_overflow")
            self.assertEqual(len(cleaned), 1)

    def test_unix_socket_end_to_end_and_single_flight_busy(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            sock_path = str(Path(td) / "tick.sock")
            started = threading.Event()
            release = threading.Event()

            def stub_run(_cfg: te.ExecutorConfig, stdin_bytes: bytes, _t: int, _cap: int) -> bytes:
                if b"slow" in stdin_bytes:
                    started.set()
                    release.wait(timeout=5)
                return b'{"status":"ok"}'

            executor = te.SealedTickExecutor(
                make_cfg(sock_path),
                run_fn=stub_run,
                sweep_fn=lambda _cfg: 3,
            )
            stop = threading.Event()
            srv_thread = threading.Thread(target=executor.serve_forever, args=(stop,), daemon=True)
            srv_thread.start()
            try:
                deadline = time.monotonic() + 3.0
                while not os.path.exists(sock_path) and time.monotonic() < deadline:
                    time.sleep(0.02)
                self.assertTrue(os.path.exists(sock_path))

                def send(obj: dict) -> dict:
                    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as c:
                        c.settimeout(5.0)
                        c.connect(sock_path)
                        c.sendall((json.dumps(obj) + "\n").encode())
                        c.shutdown(socket.SHUT_WR)
                        data = c.recv(65536)
                    return json.loads(data.decode())

                # Sweep works
                r_sweep = send({"schema_version": 1, "op": "sweep", "token": VALID_TOKEN})
                self.assertEqual(r_sweep, {"ok": True, "removed": 3})

                # Run tick works
                r_ok = send({"schema_version": 1, "op": "run_tick", "token": VALID_TOKEN, "stdin_json": '{"a":1}'})
                self.assertTrue(r_ok["ok"])
                self.assertEqual(base64.b64decode(r_ok["stdout_b64"]), b'{"status":"ok"}')

                # Image override rejected over socket
                r_bad = send({
                    "schema_version": 1, "op": "run_tick", "token": VALID_TOKEN,
                    "stdin_json": '{"a":1}', "image": "alpine@sha256:" + "b" * 64,
                })
                self.assertEqual(r_bad, {"ok": False, "error": "unexpected_fields"})

                # Single-flight busy check
                slow_out: list[dict] = []
                t_slow = threading.Thread(
                    target=lambda: slow_out.append(send({
                        "schema_version": 1, "op": "run_tick", "token": VALID_TOKEN,
                        "stdin_json": '{"slow":true}',
                    }))
                )
                t_slow.start()
                self.assertTrue(started.wait(timeout=3.0))
                r_busy = send({"schema_version": 1, "op": "run_tick", "token": VALID_TOKEN, "stdin_json": '{"a":1}'})
                self.assertEqual(r_busy, {"ok": False, "error": "busy"})
                # H2: sweep MUST also return busy while a tick is in flight
                r_sweep_busy = send({"schema_version": 1, "op": "sweep", "token": VALID_TOKEN})
                self.assertEqual(r_sweep_busy, {"ok": False, "error": "busy"})
                release.set()
                t_slow.join(timeout=3.0)
                self.assertTrue(slow_out and slow_out[0]["ok"])
            finally:
                stop.set()
                srv_thread.join(timeout=3.0)

    def test_compose_overlay_is_inert_and_web_never_gets_docker_sock(self) -> None:
        compose_text = (REPO_ROOT / "compose.tick-executor.yaml").read_text(encoding="utf-8")
        dockerfile_text = (REPO_ROOT / "docker/Dockerfile.tick-executor").read_text(encoding="utf-8")
        # Dockerfile uses pinned @sha256 digest
        self.assertIn("@sha256:", dockerfile_text)
        # Split services sections
        self.assertIn("tick-executor:", compose_text)
        self.assertIn("profiles:", compose_text)
        self.assertIn("network_mode: none", compose_text)
        self.assertIn('NOEVIA_RHYTHM_TICK_V1: "${NOEVIA_RHYTHM_TICK_V1:-}"', compose_text)
        web_section = compose_text.split("\n  web:\n", 1)[1]
        self.assertNotIn("docker.sock", web_section, "web MUST NEVER receive docker.sock")
        self.assertNotIn("noevia-diary", compose_text)
        # H1 / M2 / L3 hardening assertions
        self.assertIn("docker-cli=29.10.2-r0", dockerfile_text)
        self.assertIn('user: "0:${NOEVIA_WEB_GID:-10001}"', compose_text)
        self.assertIn("TICK_EXECUTOR_PEER_UID:", compose_text)
        self.assertIn("tick-executor-socket:/run/tick-executor:ro", web_section)
        self.assertGreaterEqual(compose_text.count("create_host_path: false"), 3)


    def test_sweep_ps_args_and_id_sanitization(self) -> None:
        # Kills M1_sweep_drop_filters: verifies all 3 docker ps filters and strict ID sanitization.
        cfg = make_cfg("/tmp/unused-sweep.sock")
        ps_args = te.build_sweep_ps_args(cfg)
        self.assertEqual(ps_args[:3], ["docker", "ps", "-aq"])
        self.assertIn("label=noevia.tick=1", ps_args)
        self.assertIn("label=noevia.tick.instance=prod-a", ps_args)
        self.assertIn("name=^noevia-tick-", ps_args)

        with tempfile.TemporaryDirectory() as td:
            log_file = Path(td) / "rm.log"
            fake_docker = Path(td) / "fake-docker"
            fake_docker.write_text(
                f'''#!/bin/sh
if [ "$1" = "ps" ]; then
    printf "deadbeef1234\n--all\n-f\nbad id\nabcd5678\n"
    exit 0
fi
if [ "$1" = "rm" ]; then
    printf "%s\n" "$@" > "{log_file}"
    exit 0
fi
exit 1
''',
                encoding="utf-8",
            )
            fake_docker.chmod(0o755)
            removed = te.execute_docker_sweep(make_cfg("/tmp/unused-sweep.sock", docker_bin=str(fake_docker)))
            self.assertEqual(removed, 2)
            rm_args = log_file.read_text(encoding="utf-8").splitlines()
            self.assertEqual(rm_args, ["rm", "-f", "deadbeef1234", "abcd5678"])

    def test_oversize_request_rejected_in_validator_and_socket(self) -> None:
        # Kills M2_oversize_request_uncapped: both validate_request and live socket enforce MAX_REQUEST_BYTES.
        oversized = b"x" * (te.MAX_REQUEST_BYTES + 10)
        with self.assertRaises(te.ExecutorError) as ctx:
            te.validate_request(oversized, VALID_TOKEN)
        self.assertEqual(ctx.exception.code, "request_too_large")

        with tempfile.TemporaryDirectory() as td:
            sock_path = str(Path(td) / "tick.sock")
            executor = te.SealedTickExecutor(make_cfg(sock_path), run_fn=lambda *_: b"{}", sweep_fn=lambda *_: 0)
            stop = threading.Event()
            srv_thread = threading.Thread(target=executor.serve_forever, args=(stop,), daemon=True)
            srv_thread.start()
            try:
                deadline = time.monotonic() + 3.0
                while not os.path.exists(sock_path) and time.monotonic() < deadline:
                    time.sleep(0.02)
                # Kills M2b_socket_oversize_uncapped: send oversized payload WITHOUT trailing
                # newline and WITHOUT closing write-half; _handle_conn must short-circuit immediately.
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as c:
                    c.settimeout(2.5)
                    for _ in range(20):
                        try:
                            c.connect(sock_path)
                            break
                        except ConnectionRefusedError:
                            time.sleep(0.02)
                    try:
                        c.sendall(oversized)
                    except OSError:
                        pass
                    resp = json.loads(c.recv(4096).decode())
                self.assertEqual(resp, {"ok": False, "error": "request_too_large"})
            finally:
                stop.set()
                srv_thread.join(timeout=3.0)

    def test_socket_mode_enforced_under_permissive_umask(self) -> None:
        # Kills M3_socket_chmod_and_umask_dropped AND M9_drop_umask_keep_chmod:
        # verify the socket already has mode 0600 right after bind(), BEFORE os.chmod runs.
        with tempfile.TemporaryDirectory() as td:
            sock_path = str(Path(td) / "tick.sock")
            executor = te.SealedTickExecutor(make_cfg(sock_path), run_fn=lambda *_: b"{}", sweep_fn=lambda *_: 0)
            stop = threading.Event()
            pre_chmod_modes: list[int] = []
            orig_chmod = os.chmod

            def spy_chmod(path: object, mode: int, *args: object, **kwargs: object) -> None:
                if str(path) == sock_path:
                    pre_chmod_modes.append(stat.S_IMODE(os.stat(sock_path).st_mode))
                orig_chmod(path, mode, *args, **kwargs)  # type: ignore[arg-type]

            old_umask = os.umask(0o000)
            os.chmod = spy_chmod  # type: ignore[assignment]
            srv_thread = threading.Thread(target=executor.serve_forever, args=(stop,), daemon=True)
            srv_thread.start()
            try:
                deadline = time.monotonic() + 3.0
                while not os.path.exists(sock_path) and time.monotonic() < deadline:
                    time.sleep(0.02)
                time.sleep(0.05)
                self.assertEqual(pre_chmod_modes, [0o600])
                self.assertEqual(stat.S_IMODE(os.stat(sock_path).st_mode), 0o600)
            finally:
                stop.set()
                srv_thread.join(timeout=3.0)
                os.chmod = orig_chmod  # type: ignore[assignment]
                os.umask(old_umask)

    def test_peer_uid_enforcement_and_json_hardening(self) -> None:
        # L3: NaN/Infinity rejected, JSON-escaped Diary rejected, 70 KiB stdin accepted (M4).
        nan_outer = ('{"schema_version":1,"op":"sweep","token":"' + VALID_TOKEN + '","x":NaN}').encode()
        with self.assertRaises(te.ExecutorError) as ctx:
            te.validate_request(nan_outer, VALID_TOKEN)
        self.assertEqual(ctx.exception.code, "invalid_json")

        nan_inner = json.dumps({
            "schema_version": 1, "op": "run_tick", "token": VALID_TOKEN,
            "stdin_json": '{"v":NaN}',
        }).encode()
        with self.assertRaises(te.ExecutorError) as ctx:
            te.validate_request(nan_inner, VALID_TOKEN)
        self.assertEqual(ctx.exception.code, "stdin_not_json")

        escaped_diary = json.dumps({
            "schema_version": 1, "op": "run_tick", "token": VALID_TOKEN,
            "stdin_json": '{"k":"noevia\\u002ddiary"}',
        }).encode()
        with self.assertRaises(te.ExecutorError) as ctx:
            te.validate_request(escaped_diary, VALID_TOKEN)
        self.assertEqual(ctx.exception.code, "stdin_policy_rejected")

        # M4: 70 KiB stdin_json is now accepted (256 KiB cap), > 256 KiB rejected
        big_ok = json.dumps({
            "schema_version": 1, "op": "run_tick", "token": VALID_TOKEN,
            "stdin_json": json.dumps({"pad": "x" * 70_000}),
        }).encode()
        parsed_big = te.validate_request(big_ok, VALID_TOKEN)
        self.assertEqual(parsed_big["op"], "run_tick")

        too_big_stdin = json.dumps({
            "schema_version": 1, "op": "run_tick", "token": VALID_TOKEN,
            "stdin_json": json.dumps({"pad": "x" * 270_000}),
        }).encode()
        with self.assertRaises(te.ExecutorError) as ctx:
            te.validate_request(too_big_stdin, VALID_TOKEN)
        self.assertEqual(ctx.exception.code, "stdin_size_out_of_range")

        # H1: SO_PEERCRED UID mismatch rejected over socket
        with tempfile.TemporaryDirectory() as td:
            sock_path = str(Path(td) / "tick.sock")
            cfg = dataclasses.replace(make_cfg(sock_path), peer_uid=10001)
            executor = te.SealedTickExecutor(
                cfg,
                run_fn=lambda *_: b"{}",
                sweep_fn=lambda *_: 0,
                peer_uid_fn=lambda _c: 10002,
            )
            stop = threading.Event()
            srv_thread = threading.Thread(target=executor.serve_forever, args=(stop,), daemon=True)
            srv_thread.start()
            try:
                deadline = time.monotonic() + 3.0
                while not os.path.exists(sock_path) and time.monotonic() < deadline:
                    time.sleep(0.02)
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as c:
                    c.settimeout(5.0)
                    c.connect(sock_path)
                    c.sendall((json.dumps({"schema_version": 1, "op": "sweep", "token": VALID_TOKEN}) + "\n").encode())
                    c.shutdown(socket.SHUT_WR)
                    resp = json.loads(c.recv(4096).decode())
                self.assertEqual(resp, {"ok": False, "error": "unauthorized"})
            finally:
                stop.set()
                srv_thread.join(timeout=3.0)

    def test_small_stdout_overflow_kills_immediately(self) -> None:
        # L2: os.read() detects small overflow (< 4096 bytes) immediately without blocking on child sleep.
        with tempfile.TemporaryDirectory() as td:
            fake_docker = Path(td) / "fake-docker"
            fake_docker.write_text(
                "#!/bin/sh\npython3 -c 'import sys, time; sys.stdout.write(chr(120)*300); sys.stdout.flush(); time.sleep(15)'\n",
                encoding="utf-8",
            )
            fake_docker.chmod(0o755)
            cleaned: list[str] = []
            t0 = time.monotonic()
            with self.assertRaises(te.ExecutorError) as ctx:
                te.execute_docker_run(
                    make_cfg("/tmp/unused.sock", docker_bin=str(fake_docker)),
                    b"{}",
                    timeout_secs=10,
                    max_stdout_bytes=64,
                    cleanup_fn=lambda _b, name: cleaned.append(name),
                )
            elapsed = time.monotonic() - t0
            self.assertEqual(ctx.exception.code, "stdout_overflow")
            self.assertLess(elapsed, 2.5, f"small overflow took too long: {elapsed:.2f}s")
            self.assertEqual(len(cleaned), 1)

    def test_peer_uid_fail_closed_on_error_and_struct_edge_cases(self) -> None:
        # Kills M6_peer_uid_fail_open + verifies R2-L1 (struct "iII", struct.error, 0xFFFFFFFF).
        class FakeTruncatedSock:
            def getsockopt(self, _lvl: int, _opt: int, _len: int) -> bytes:
                return b"1234"

        class FakeInvalidUidSock:
            def getsockopt(self, _lvl: int, _opt: int, _len: int) -> bytes:
                import struct
                return struct.pack("iII", 123, 0xFFFFFFFF, 10001)

        if hasattr(socket, "SO_PEERCRED"):
            with self.assertRaises(te.ExecutorError) as ctx:
                te.get_peer_uid(FakeTruncatedSock())  # type: ignore[arg-type]
            self.assertEqual(ctx.exception.code, "peer_cred_unavailable")
            with self.assertRaises(te.ExecutorError) as ctx:
                te.get_peer_uid(FakeInvalidUidSock())  # type: ignore[arg-type]
            self.assertEqual(ctx.exception.code, "peer_cred_unavailable")

        with self.assertRaises(te.ExecutorError) as ctx:
            te.SealedTickExecutor(dataclasses.replace(make_cfg("/tmp/u.sock"), peer_uid=0xFFFFFFFF))
        self.assertEqual(ctx.exception.code, "invalid_peer_uid")

        with tempfile.TemporaryDirectory() as td:
            sock_path = str(Path(td) / "tick.sock")
            cfg = dataclasses.replace(make_cfg(sock_path), peer_uid=10001)

            def fail_peer(_c: socket.socket) -> int:
                raise te.ExecutorError("peer_cred_unavailable")

            executor = te.SealedTickExecutor(
                cfg,
                run_fn=lambda *_: b"{}",
                sweep_fn=lambda *_: 0,
                peer_uid_fn=fail_peer,
            )
            stop = threading.Event()
            srv_thread = threading.Thread(target=executor.serve_forever, args=(stop,), daemon=True)
            srv_thread.start()
            try:
                deadline = time.monotonic() + 3.0
                while not os.path.exists(sock_path) and time.monotonic() < deadline:
                    time.sleep(0.02)
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as c:
                    c.settimeout(3.0)
                    c.connect(sock_path)
                    c.sendall((json.dumps({"schema_version": 1, "op": "sweep", "token": VALID_TOKEN}) + "\n").encode())
                    c.shutdown(socket.SHUT_WR)
                    resp = json.loads(c.recv(4096).decode())
                self.assertEqual(resp, {"ok": False, "error": "unauthorized"})
            finally:
                stop.set()
                srv_thread.join(timeout=3.0)

    def test_connection_semaphore_and_read_timeout(self) -> None:
        # Kills M8_drop_conn_semaphore: saturate MAX_CONCURRENT_CONNS idle connections; next gets busy.
        with tempfile.TemporaryDirectory() as td:
            sock_path = str(Path(td) / "tick.sock")
            executor = te.SealedTickExecutor(make_cfg(sock_path), run_fn=lambda *_: b"{}", sweep_fn=lambda *_: 0)
            stop = threading.Event()
            srv_thread = threading.Thread(target=executor.serve_forever, args=(stop,), daemon=True)
            srv_thread.start()
            idle_conns: list[socket.socket] = []
            try:
                deadline = time.monotonic() + 3.0
                while not os.path.exists(sock_path) and time.monotonic() < deadline:
                    time.sleep(0.02)
                for _ in range(te.MAX_CONCURRENT_CONNS):
                    c = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                    c.settimeout(3.0)
                    c.connect(sock_path)
                    idle_conns.append(c)
                time.sleep(0.1)
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as extra:
                    extra.settimeout(2.0)
                    extra.connect(sock_path)
                    resp = json.loads(extra.recv(4096).decode())
                self.assertEqual(resp, {"ok": False, "error": "busy"})
            finally:
                stop.set()
                for c in idle_conns:
                    try:
                        c.close()
                    except OSError:
                        pass
                srv_thread.join(timeout=3.0)

    def test_shutdown_rejects_post_sigterm_work_and_cancels_sweep(self) -> None:
        # Verifies R2-M1: stop_event rejects new requests with executor_shutting_down and cancels sweep.
        stop = threading.Event()
        stop.set()
        sweep_called: list[bool] = []
        executor = te.SealedTickExecutor(
            make_cfg("/tmp/unused-stop.sock"),
            run_fn=lambda *_: b"{}",
            sweep_fn=lambda _cfg: (sweep_called.append(True) or 1),
        )
        raw = json.dumps({"schema_version": 1, "op": "sweep", "token": VALID_TOKEN}).encode()
        resp = json.loads(executor.handle_raw_request(raw, stop_event=stop).decode())
        self.assertEqual(resp, {"ok": False, "error": "executor_shutting_down"})
        self.assertEqual(sweep_called, [])

        # Cancellable execute_docker_sweep exits promptly when stop_event is set mid-ps
        with tempfile.TemporaryDirectory() as td:
            fake_docker = Path(td) / "slow-docker"
            fake_docker.write_text("#!/bin/sh\nsleep 15\n", encoding="utf-8")
            fake_docker.chmod(0o755)
            cancel_ev = threading.Event()
            threading.Timer(0.2, cancel_ev.set).start()
            t0 = time.monotonic()
            with self.assertRaises(te.ExecutorError) as ctx:
                te.execute_docker_sweep(
                    make_cfg("/tmp/unused-sweep2.sock", docker_bin=str(fake_docker)),
                    stop_event=cancel_ev,
                )
            elapsed = time.monotonic() - t0
            self.assertEqual(ctx.exception.code, "executor_shutting_down")
            self.assertLess(elapsed, 2.5)

    def test_recursion_error_and_invalid_socket_mode_rejected(self) -> None:
        # Verifies R2-L2: deeply nested JSON -> invalid_json, invalid socket_mode rejected in __init__.
        from unittest import mock

        with mock.patch.object(te.json, "loads", side_effect=RecursionError("max depth")):
            with self.assertRaises(te.ExecutorError) as ctx:
                te.validate_request(b"{}", VALID_TOKEN)
            self.assertEqual(ctx.exception.code, "invalid_json")

        with self.assertRaises(te.ExecutorError) as ctx:
            te.SealedTickExecutor(dataclasses.replace(make_cfg("/tmp/m.sock"), socket_mode=0o777))
        self.assertEqual(ctx.exception.code, "invalid_socket_mode")

if __name__ == "__main__":
    unittest.main()
