#!/usr/bin/env python3
"""Verify Wave 4 endpoints by rollout step (step1, step2, step3a, step3b, all).

Uses synthetic QA accounts only (referenced by env file path). Never reads Diary.
"""
import argparse
import http.cookiejar
import json
import os
import sys
import urllib.error
import urllib.request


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
    ap = argparse.ArgumentParser(description="Verify Wave 4 endpoints by rollout step.")
    ap.add_argument(
        "step",
        choices=["step1", "step2", "step3a", "step3b", "all"],
        help="Rollout step to verify",
    )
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


def main(argv=None):
    args = parse_args(argv)
    step = args.step
    base = args.base_url
    env = load_env(args.accounts_env)

    bad = 0

    def check(cond, msg):
        nonlocal bad
        if not cond:
            bad += 1
        print(("PASS: " if cond else "FAIL: ") + msg)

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
    st, _, txt = req(anon, "GET", "/api/ready")
    if args.expected_version:
        has_ver = args.expected_version in txt
        check(st == 200 and has_ver, f"GET /api/ready st={st} has_version={has_ver}")
    else:
        check(st == 200, f"GET /api/ready st={st}")

    # QA member (in agent_admin.allowedUsers -> tests /api/agents/*; must get 403 on admin /api/brain/harness/*)
    cj_m = http.cookiejar.CookieJar()
    member = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj_m))
    st, _, _ = req(member, "POST", "/api/auth/login/password", {
        "username": env["QA_MEMBER_USER"], "password": env["QA_MEMBER_PASSWORD"],
    })
    check(st == 200, f"QA member login st={st}")
    st, _, _ = req(member, "GET", "/api/brain/harness/now")
    check(st == 403, f"member GET /api/brain/harness/now -> {st} (want 403)")

    # QA admin (tests admin /api/brain/harness/*; not in allowedUsers -> /api/agents/memory must hide as 404)
    cj_a = http.cookiejar.CookieJar()
    admin = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj_a))
    st, _, _ = req(admin, "POST", "/api/auth/login/password", {
        "username": env["QA_ADMIN_USER"], "password": env["QA_ADMIN_PASSWORD"],
    })
    check(st == 200, f"QA admin login st={st}")
    st, _, _ = req(admin, "GET", "/api/agents/memory")
    check(st == 404, f"non-allowed admin GET /api/agents/memory -> {st} (want 404 hide)")

    # 1. Brain handover routes (QA admin)
    for p in [
        "/api/brain/harness/now",
        "/api/brain/harness/feed",
        "/api/brain/harness/mind",
        "/api/brain/harness/memories",
        "/api/brain/harness/who",
        "/api/brain/harness/tick",
    ]:
        st, _, txt = req(admin, "GET", p)
        check(st == 200, f"admin GET {p} -> {st} len={len(txt)}")

    # 2. Memory & Identity routes (QA member, in allowedUsers)
    st, _, mtxt = req(member, "GET", "/api/agents/memory")
    mjson = json.loads(mtxt) if st == 200 else {}
    no_secret = not any(tok in mtxt.lower() for tok in ("sk-", "tvly-", "ghp_", "authorization"))
    check(st == 200 and no_secret, f"member(allowed) GET /api/agents/memory -> {st} v={mjson.get('v')} no_secret={no_secret}")

    st, _, itxt = req(member, "GET", "/api/agents/identity")
    ijson = json.loads(itxt) if st == 200 else {}
    invs = set(ijson.get("lockedInvariants") or [])
    req_invs = {"diary_local_only", "no_unapproved_money_or_physical_actions", "system1_never_off", "counts_only_logs"}
    check(
        st == 200 and ijson.get("integrityAlert") is None and invs == req_invs,
        f"member(allowed) GET /api/agents/identity -> {st} integrityAlert={ijson.get('integrityAlert')!r} "
        f"lastLockedCoreSha256={ijson.get('lastLockedCoreSha256')!r} invariants_ok={invs == req_invs}",
    )

    # 3. Trait approval must reject non-interactive bearer cleanly (401/403)
    st, _, _ = req(
        anon,
        "POST",
        "/api/agents/identity/traits/nonexistent/approve",
        {},
        headers={"Authorization": "Bearer fake-service-token"},
    )
    check(st in (401, 403), f"bearer POST /api/agents/identity/traits/.../approve -> {st} (want 401/403)")

    # 4. Waiting room expectations by step (QA member, in allowedUsers)
    st, _, wtxt = req(member, "GET", "/api/agents/waiting-room")
    if step == "step1":
        check(st == 404, f"[step1] GET /api/agents/waiting-room -> {st} (want 404 before Stage 2)")
    else:
        wjson = json.loads(wtxt) if st == 200 else {}
        want_npu = step in ("step3b", "all")
        got_npu = wjson.get("npu_hook_enabled")
        check(
            st == 200 and got_npu is want_npu,
            f"[{step}] GET /api/agents/waiting-room -> {st} npu_hook_enabled={got_npu} (want {want_npu}) body={wtxt[:240]}",
        )

    # 5. Held Diary bridge must remain OFF
    st, _, ftxt = req(admin, "GET", "/api/features")
    flags = (json.loads(ftxt) if st == 200 else {}).get("flags", {})
    check(st == 200 and not flags.get("hermesDiaryBridge"), f"GET /api/features st={st} hermesDiaryBridge={flags.get('hermesDiaryBridge')!r}")

    if bad:
        print(f"WAVE4_VERIFY_{step.upper()}_FAIL bad={bad}")
        sys.exit(1)
    print(f"WAVE4_VERIFY_{step.upper()}_PASS")


if __name__ == "__main__":
    main()
