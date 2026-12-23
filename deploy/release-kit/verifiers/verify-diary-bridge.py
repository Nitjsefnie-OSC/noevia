#!/usr/bin/env python3
"""Verify NOEVIA_HERMES_DIARY_BRIDGE=1 (mode=on) or =0 (mode=off).

Synthetic QA accounts + status/counts ONLY; ZERO Diary content read.
"""
import argparse
import http.cookiejar
import json
import os
import sys
import urllib.error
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
    ap = argparse.ArgumentParser(description="Verify NOEVIA_HERMES_DIARY_BRIDGE on/off behavior.")
    ap.add_argument("mode", choices=["on", "off"], help="Expected bridge state: on or off")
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
    mode = args.mode
    base = args.base_url
    env = load_env(args.accounts_env)

    bad = 0

    def check(cond, msg):
        nonlocal bad
        if not cond:
            bad += 1
        print(("PASS: " if cond else "FAIL: ") + msg)

    def req(opener, method, path, body=None):
        hdrs = {"Origin": base, "User-Agent": "Mozilla/5.0"}
        data = None
        if body is not None:
            data = json.dumps(body).encode("utf-8")
            hdrs["Content-Type"] = "application/json"
        r = urllib.request.Request(base + path, data=data, headers=hdrs, method=method)
        try:
            with opener.open(r, timeout=25) as resp:
                return resp.status, dict(resp.headers), resp.read().decode("utf-8", "replace")
        except urllib.error.HTTPError as e:
            return e.code, dict(e.headers), e.read().decode("utf-8", "replace")

    anon = urllib.request.build_opener()
    cj_m = http.cookiejar.CookieJar()
    member = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj_m))
    st, _, _ = req(member, "POST", "/api/auth/login/password", {"username": env["QA_MEMBER_USER"], "password": env["QA_MEMBER_PASSWORD"]})
    check(st == 200, f"QA member login st={st}")

    cj_a = http.cookiejar.CookieJar()
    admin = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj_a))
    st, _, _ = req(admin, "POST", "/api/auth/login/password", {"username": env["QA_ADMIN_USER"], "password": env["QA_ADMIN_PASSWORD"]})
    check(st == 200, f"QA admin login st={st}")

    if mode == "on":
        # 1. Surface A: anon -> 401 (proves bridge is ON & auth-gated, NOT 404 bridge_disabled)
        st, hdrs, txt = req(anon, "GET", "/api/diary/hermes-bridge/status")
        cc = {k.lower(): v for k, v in hdrs.items()}.get("cache-control", "")
        check((st == 401 and "bridge_disabled" not in txt) or refused_by_lock(st, txt), f"[on] anon GET /api/diary/hermes-bridge/status -> {st} cc={cc!r} body={txt[:120]}")
        # 2. Surface A: QA member (non-admin, non-owner) -> 403 owner_session_required
        st, _, txt = req(member, "GET", "/api/diary/hermes-bridge/status")
        check(st == 403 and "owner_session_required" in txt, f"[on] QA member GET /api/diary/hermes-bridge/status -> {st} body={txt[:120]}")
        # 3. Surface A: QA admin (non-diary admin account) -> 403 owner_session_required (owner account ONLY!)
        st, _, txt = req(admin, "GET", "/api/diary/hermes-bridge/status")
        check(st == 403 and "owner_session_required" in txt, f"[on] QA admin (no diary) GET /api/diary/hermes-bridge/status -> {st} body={txt[:120]}")
        # 4. Surface B on public listener MUST be refused unconditionally
        st, _, txt = req(anon, "GET", "/api/internal/hermes-diary/v1/months")
        check(
            (st in (403, 404) and ("surface_b_disabled" in txt or "internal_listener_required" in txt)) or refused_by_lock(st, txt),
            f"[on] public GET /api/internal/hermes-diary/v1/months -> {st} body={txt[:120]}",
        )
        # 5. Wave 4 endpoints still 200
        for p in ["/api/agents/memory", "/api/agents/identity", "/api/agents/waiting-room"]:
            st, _, _ = req(member, "GET", p)
            check(st == 200, f"[on] Wave 4 {p} -> {st}")
        st, _, _ = req(admin, "GET", "/api/brain/harness/now")
        check(st == 200, f"[on] Wave 4 /api/brain/harness/now -> {st}")
    else:
        # Off-switch verification: bridge returns 404 bridge_disabled, while Wave 4 stays 200!
        st, _, txt = req(admin, "GET", "/api/diary/hermes-bridge/status")
        check(st == 404 and "bridge_disabled" in txt, f"[off] GET /api/diary/hermes-bridge/status -> {st} body={txt[:120]}")
        st, _, txt = req(anon, "GET", "/api/internal/hermes-diary/v1/months")
        check(st == 404 and "bridge_disabled" in txt, f"[off] GET /api/internal/hermes-diary/v1/months -> {st} body={txt[:120]}")
        for p in ["/api/agents/memory", "/api/agents/identity", "/api/agents/waiting-room"]:
            st, _, _ = req(member, "GET", p)
            check(st == 200, f"[off] Wave 4 {p} remains {st} (want 200)")
        st, _, _ = req(admin, "GET", "/api/brain/harness/now")
        check(st == 200, f"[off] Wave 4 /api/brain/harness/now remains {st} (want 200)")

    if bad:
        print(f"DIARY_BRIDGE_VERIFY_{mode.upper()}_FAIL bad={bad}")
        sys.exit(1)
    print(f"DIARY_BRIDGE_VERIFY_{mode.upper()}_PASS")


if __name__ == "__main__":
    main()
