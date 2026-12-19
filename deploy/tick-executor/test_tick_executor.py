#!/usr/bin/env python3
"""Unit & integration tests for the Sealed Tick Executor boundary."""
from __future__ import annotations

import base64
import json
import os
import socket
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
            with self.assertRaises(te.ExecutorError):
                te.load_token_file(str(short_tok))

            real_tok = Path(td) / "real.tok"
            real_tok.write_text(VALID_TOKEN + "\n", encoding="utf-8")
            sym_tok = Path(td) / "sym.tok"
            sym_tok.symlink_to(real_tok)
            with self.assertRaises(te.ExecutorError):
                te.load_token_file(str(sym_tok))
            self.assertEqual(te.load_token_file(str(real_tok)), VALID_TOKEN)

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
        for bad_tok in [None, "", "wrong" * 10, VALID_TOKEN[:-1] + "b"]:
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


if __name__ == "__main__":
    unittest.main()
