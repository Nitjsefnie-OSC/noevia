#!/usr/bin/env python3
"""Verify tick-executor sidecar boundary and NOEVIA_RHYTHM_TICK_V1 runtime.

Counts-only, synthetic QA accounts only, zero Diary reads. Never prints secrets
or token contents.
"""
import argparse
import http.cookiejar
import json
import os
import shlex
import subprocess
import sys
import urllib.error
import urllib.request


def sh(cmd):
    p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    return p.returncode, p.stdout.strip()


def load_env(path):
    env = {}
    with open(path, "r", encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if "=" in line and not line.startswith("#"):
                k, v = line.split("=", 1)
                env[k] = v
    return env


def http_req(opener, base, method, path, body=None):
    hdrs = {"Origin": base, "User-Agent": "Mozilla/5.0"}
    data = None
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        hdrs["Content-Type"] = "application/json"
    r = urllib.request.Request(base + path, data=data, headers=hdrs, method=method)
    try:
        with opener.open(r, timeout=25) as resp:
            return resp.status, resp.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", "replace")


def check(cond, msg):
    print(("PASS: " if cond else "FAIL: ") + msg, flush=True)
    if not cond:
        sys.exit(1)


def parse_args(argv=None):
    ap = argparse.ArgumentParser(
        description="Verify tick-executor sidecar boundary and NOEVIA_RHYTHM_TICK_V1 runtime."
    )
    ap.add_argument("--since", required=True, help="ISO-8601 UTC start timestamp for log checks")
    ap.add_argument("--expect-v1", choices=["0", "1"], required=True, help="Expected NOEVIA_RHYTHM_TICK_V1 state")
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
        "--ssh-target",
        default=os.environ.get("NOEVIA_SSH_TARGET"),
        help="SSH target for the app host (or NOEVIA_SSH_TARGET)",
    )
    ap.add_argument(
        "--app-data-dir",
        default=os.environ.get("NOEVIA_APP_DATA_DIR"),
        help="Remote app data directory containing current/, release-prep/, secrets/ (or NOEVIA_APP_DATA_DIR)",
    )
    ap.add_argument(
        "--kit-conf",
        default=os.environ.get("NOEVIA_KIT_CONF"),
        help="Optional remote path to kit.conf on the app host",
    )
    ap.add_argument(
        "--expected-version",
        default=os.environ.get("NOEVIA_EXPECTED_VERSION"),
        help="Optional expected version substring in /api/ready",
    )
    ap.add_argument(
        "--tick-image",
        default=os.environ.get("NOEVIA_TICK_EXECUTOR_IMAGE"),
        help="Optional expected tick-executor image tag",
    )
    ap.add_argument(
        "--web-container",
        default=os.environ.get("NOEVIA_WEB_CONTAINER", "cowork-web-1"),
        help="Web container name (default: cowork-web-1)",
    )
    ap.add_argument(
        "--tick-container",
        default=os.environ.get("NOEVIA_TICK_CONTAINER", "cowork-tick-executor-1"),
        help="Tick-executor container name (default: cowork-tick-executor-1)",
    )
    ap.add_argument(
        "--inference-container",
        default=os.environ.get("NOEVIA_INFERENCE_CONTAINER"),
        help="Optional local inference-gate container name to check for background GPU loads",
    )
    args = ap.parse_args(argv)
    missing = [
        name
        for name, val in [
            ("--base-url / NOEVIA_BASE_URL", args.base_url),
            ("--accounts-env / NOEVIA_QA_ACCOUNTS_ENV", args.accounts_env),
            ("--ssh-target / NOEVIA_SSH_TARGET", args.ssh_target),
            ("--app-data-dir / NOEVIA_APP_DATA_DIR", args.app_data_dir),
        ]
        if not val
    ]
    if missing:
        ap.error("missing required argument(s): " + ", ".join(missing))
    args.base_url = args.base_url.rstrip("/")
    args.app_data_dir = args.app_data_dir.rstrip("/")
    return args


def build_kit_conf_cmd(kit_conf):
    return f"awk -F= {shlex.quote('$1=="WEB_HARDENING_MODE"{print $2}')} {shlex.quote(kit_conf)}"


def remote(ssh_target, *cmd):
    return sh(["ssh", "-n", ssh_target, *cmd])


def main(argv=None):
    args = parse_args(argv)
    env = load_env(args.accounts_env)
    base = args.base_url
    web = args.web_container
    tick = args.tick_container

    # 1. Verify web container has NO docker.sock mount and NO docker binary
    rc, web_ins_raw = remote(args.ssh_target, f"docker inspect {web}")
    check(rc == 0, f"docker inspect {web}")
    web_ins = json.loads(web_ins_raw)[0]
    web_mounts = web_ins.get("Mounts", [])
    check(
        not any("docker.sock" in (m.get("Source", "") + m.get("Destination", "")) for m in web_mounts),
        f"{web} has NO docker.sock mount",
    )
    sock_m = [m for m in web_mounts if m.get("Destination") == "/run/tick-executor"]
    ws_m = [m for m in web_mounts if m.get("Destination") == "/opt/tick-workspace"]
    tok_m = [m for m in web_mounts if m.get("Destination") == "/run/tick-executor-secrets/token"]
    check(len(sock_m) == 1 and sock_m[0].get("RW") is False, "web mounts /run/tick-executor :ro")
    check(len(ws_m) == 1 and ws_m[0].get("RW") is False, "web mounts /opt/tick-workspace :ro")
    check(len(tok_m) == 1 and tok_m[0].get("RW") is False, "web mounts /run/tick-executor-secrets/token :ro")

    rc, dock_bin = remote(args.ssh_target, f"docker exec {web} sh -c 'command -v docker || echo NO_DOCKER_BIN'")
    check(rc == 0 and dock_bin == "NO_DOCKER_BIN", f"{web} has NO docker binary ({dock_bin})")

    # 2. Verify tick-executor sidecar hardening
    rc, te_ins_raw = remote(args.ssh_target, f"docker inspect {tick}")
    check(rc == 0, f"docker inspect {tick}")
    te_ins = json.loads(te_ins_raw)[0]
    check(te_ins["State"]["Running"] is True, "tick-executor is running")
    if args.tick_image:
        check(te_ins["Config"]["Image"] == args.tick_image, f"tick-executor image={te_ins['Config']['Image']}")
    hc = te_ins["HostConfig"]
    check(hc["NetworkMode"] == "none", f"tick-executor NetworkMode={hc['NetworkMode']}")
    check(hc["ReadonlyRootfs"] is True, f"tick-executor ReadonlyRootfs={hc['ReadonlyRootfs']}")
    check(hc["CapDrop"] == ["ALL"], f"tick-executor CapDrop={hc['CapDrop']}")
    check("no-new-privileges:true" in (hc.get("SecurityOpt") or []), f"tick-executor SecurityOpt={hc.get('SecurityOpt')}")
    check(hc["PidsLimit"] == 64, f"tick-executor PidsLimit={hc['PidsLimit']}")
    check(hc["Memory"] == 134217728, f"tick-executor Memory={hc['Memory']}")
    check(te_ins["Config"]["User"] == "0:10001", f"tick-executor User={te_ins['Config']['User']}")

    # Verify socket mode & owner
    rc, sock_stat = remote(args.ssh_target, f"docker exec {web} stat -c '%a %u:%g %F' /run/tick-executor/tick.sock")
    check(rc == 0 and sock_stat == "660 0:10001 socket", f"tick.sock stat={sock_stat}")

    # Determine expected token mode from kit.conf WEB_HARDENING_MODE (unprivileged=440, reduced-root=640)
    if args.kit_conf:
        rc_k, kit_mode = remote(args.ssh_target, build_kit_conf_cmd(args.kit_conf))
    else:
        remote_script = (
            f"cur=$(basename \"$(readlink -f {args.app_data_dir}/current)\"); "
            "short=${cur:0:8}; "
            f"awk -F= '$1==\"WEB_HARDENING_MODE\"{{print $2}}' \"{args.app_data_dir}/release-prep/$short/kit.conf\""
        )
        rc_k, kit_mode = remote(args.ssh_target, remote_script)
    expected_tok_stat = {"unprivileged": "440 0:10001", "reduced-root": "640 0:10001"}.get(kit_mode)
    check(
        rc_k == 0 and expected_tok_stat is not None,
        f"kit.conf WEB_HARDENING_MODE={kit_mode!r} (expected 'unprivileged' or 'reduced-root')",
    )

    # Verify token file mode & owner on host (never print contents!)
    token_path = f"{args.app_data_dir}/secrets/tick-executor.token"
    rc, tok_stat = remote(args.ssh_target, f"stat -c '%a %u:%g' {token_path}")
    check(
        rc == 0 and tok_stat == expected_tok_stat,
        f"host token stat={tok_stat} (expected {expected_tok_stat} for WEB_HARDENING_MODE={kit_mode})",
    )

    # 3. Verify zero orphan tick containers
    rc, orphans = remote(args.ssh_target, "docker ps -a --filter label=noevia.tick=1 --format '{{.ID}} {{.Status}}'")
    check(rc == 0 and orphans == "", f"zero orphan tick containers (got={orphans!r})")

    # 4. Verify web env NOEVIA_RHYTHM_TICK_V1 matches expected
    web_env = dict(e.split("=", 1) for e in web_ins["Config"]["Env"] if "=" in e)
    got_v1 = web_env.get("NOEVIA_RHYTHM_TICK_V1", "")
    if args.expect_v1 == "1":
        check(got_v1 == "1", f"NOEVIA_RHYTHM_TICK_V1={got_v1!r} (expected '1')")
    else:
        check(got_v1 in ("", "0"), f"NOEVIA_RHYTHM_TICK_V1={got_v1!r} (expected off)")

    # 5. HTTP checks (ready, harness/tick, waiting-room caps)
    anon = urllib.request.build_opener()
    st, txt = http_req(anon, base, "GET", "/api/ready")
    if args.expected_version:
        has_ver = args.expected_version in txt
        check(st == 200 and has_ver, f"GET /api/ready st={st} has_version={has_ver}")
    else:
        check(st == 200, f"GET /api/ready st={st}")

    cj_a = http.cookiejar.CookieJar()
    adm = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj_a))
    st, _ = http_req(adm, base, "POST", "/api/auth/login/password", {"username": env["QA_ADMIN_USER"], "password": env["QA_ADMIN_PASSWORD"]})
    check(st == 200, f"QA admin login st={st}")
    st, ttxt = http_req(adm, base, "GET", "/api/brain/harness/tick")
    check(st == 200, f"GET /api/brain/harness/tick st={st}")
    tj = json.loads(ttxt)
    print(
        f"TICK_TELEMETRY: last_reason={tj.get('last_reason_code')} "
        f"proposals_emitted={tj.get('proposals_emitted_total')} "
        f"wake_skipped={tj.get('wake_skipped_total')} "
        f"pending_after={tj.get('pending_after_count')}",
        flush=True,
    )

    cj_m = http.cookiejar.CookieJar()
    mem = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj_m))
    st, _ = http_req(mem, base, "POST", "/api/auth/login/password", {"username": env["QA_MEMBER_USER"], "password": env["QA_MEMBER_PASSWORD"]})
    check(st == 200, f"QA member login st={st}")
    st, wtxt = http_req(mem, base, "GET", "/api/agents/waiting-room")
    check(st == 200, f"GET /api/agents/waiting-room st={st}")
    wj = json.loads(wtxt)
    ib = wj.get("interruption_budget", {})
    att = wj.get("attention", {})
    check(
        wj.get("npu_hook_enabled") is True and ib.get("daily_cap") == 3 and ib.get("min_gap_secs") == 7200 and att.get("max_promises") == 4,
        f"waiting-room caps intact: daily_cap={ib.get('daily_cap')} min_gap={ib.get('min_gap_secs')} "
        f"max_promises={att.get('max_promises')} promises_open={att.get('promises_open')} npu_hook={wj.get('npu_hook_enabled')}",
    )

    # 6. Zero panics, zero 5xx, zero GPU background loads/evictions
    rc, panics = remote(args.ssh_target, f"docker logs --since {args.since} {web} 2>&1 | grep -iE 'panicked at|fatal runtime error' | wc -l")
    check(int(panics or "0") == 0, f"{web} panics since {args.since} = {panics}")
    rc, e5xx = remote(args.ssh_target, f"docker logs --since {args.since} {web} 2>&1 | grep -E ' (500|502|503|504) ' | wc -l")
    check(int(e5xx or "0") == 0, f"{web} 5xx since {args.since} = {e5xx}")
    if args.inference_container:
        rc, gpu_bg = sh(
            ["sh", "-c", f"docker logs --since {args.since} {args.inference_container} 2>&1 | grep -iE 'automated_load|evict.*background|background.*load' | wc -l"]
        )
        check(int(gpu_bg or "0") == 0, f"inference-gate bg GPU loads/evictions = {gpu_bg}")

    print("VERIFY_RHYTHM_TICK_PASS", flush=True)


if __name__ == "__main__":
    main()
