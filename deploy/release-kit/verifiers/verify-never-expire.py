#!/usr/bin/env python3
"""Live never-expire service token verification using synthetic QA admin account only.

Never uses an owner account and never prints token secrets.
"""
import argparse
import http.cookiejar
import json
import os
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


def csrf_from_jar(cj):
    for c in cj:
        if c.name == "__Host-noevia_csrf":
            return urllib.parse.unquote(c.value)
    for c in cj:
        if c.name == "cowork_csrf":
            return urllib.parse.unquote(c.value)
    return None


def parse_args(argv=None):
    ap = argparse.ArgumentParser(description="Verify never-expire service tokens with a synthetic QA admin account.")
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
    base = args.base_url
    env = load_env(args.accounts_env)

    bad = 0

    def check(cond, msg):
        nonlocal bad
        if not cond:
            bad += 1
        print(("PASS: " if cond else "FAIL: ") + msg)

    def req(opener, cj, method, path, body=None, headers=None):
        hdrs = {"Origin": base, "User-Agent": "Mozilla/5.0"}
        if cj is not None and method in ("POST", "PUT", "PATCH", "DELETE"):
            tok = csrf_from_jar(cj)
            if tok:
                hdrs["X-CSRF-Token"] = tok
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

    qa_user = env.get("QA_ADMIN_USER", "")
    if not qa_user.startswith("qa-"):
        print(f"FAIL: refusing non-synthetic admin account: {qa_user!r}")
        sys.exit(2)
    print(f"Using synthetic QA admin account: {qa_user}")

    cj_a = http.cookiejar.CookieJar()
    admin = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj_a))
    anon = urllib.request.build_opener()

    st, _, _ = req(admin, cj_a, "POST", "/api/auth/login/password", {
        "username": qa_user,
        "password": env["QA_ADMIN_PASSWORD"],
    })
    check(st == 200, f"QA admin sign-in -> {st}")
    if st != 200:
        sys.exit(1)

    st_f, _, txt_f = req(admin, cj_a, "GET", "/api/features")
    native_client_auth = bool(json.loads(txt_f).get("flags", {}).get("nativeClientAuth")) if st_f == 200 else False

    grant_id = None
    minted_secret = None
    label = "qa-never-expire-verify"

    try:
        # 1. Mint never-expire service token
        st, _, txt = req(admin, cj_a, "POST", "/api/admin/service-tokens", {
            "label": label,
            "scopes": ["brain_read"],
            "days": "never",
        })
        created = json.loads(txt) if st in (200, 201) else {}
        grant_id = created.get("id")
        minted_secret = created.get("token")
        has_secret = isinstance(minted_secret, str) and minted_secret.startswith("nvs_") and len(minted_secret) > 20
        check(
            st == 201 and created.get("never") is True and created.get("expiresAt") is None and bool(grant_id) and has_secret,
            f"POST /api/admin/service-tokens (days=never) -> {st}, never={created.get('never')}, "
            f"expiresAt={created.get('expiresAt')}, id_len={len(grant_id or '')}, has_nvs_secret={has_secret}",
        )

        # 2. Verify it appears in GET /api/admin/service-tokens with never:true, expiresAt:null
        st, _, txt = req(admin, cj_a, "GET", "/api/admin/service-tokens")
        listed = next((t for t in (json.loads(txt).get("tokens", []) if st == 200 else []) if t.get("id") == grant_id), None)
        check(
            st == 200 and listed is not None and listed.get("never") is True and listed.get("expiresAt") is None and "token" not in (listed or {}),
            f"GET /api/admin/service-tokens -> {st}, found={listed is not None}, never={(listed or {}).get('never')}, expiresAt={(listed or {}).get('expiresAt')}",
        )

        # 3. Verify token authenticates on its scoped route (and is refused outside scope)
        if minted_secret:
            st_scoped, _, _ = req(anon, None, "GET", "/api/brain/pages/qa-never-expire-nonexistent", headers={"Authorization": f"Bearer {minted_secret}"})
            check(st_scoped not in (401, 403), f"active never-expire token on scoped route GET /api/brain/pages/... -> {st_scoped} (authenticated, not 401/403)")
            st_unscoped, _, _ = req(anon, None, "GET", "/api/admin/users", headers={"Authorization": f"Bearer {minted_secret}"})
            check(st_unscoped == 403, f"active never-expire token outside scope GET /api/admin/users -> {st_unscoped} (want 403)")

        # 4. Verify devices list does NOT show the service token or leak the 8640000000000000 sentinel
        st, _, txt = req(admin, cj_a, "GET", "/api/auth/devices")
        no_id = bool(grant_id) and (grant_id not in txt)
        no_sentinel = "8640000000000000" not in txt
        no_label = label not in txt
        if native_client_auth:
            check(st == 200 and no_id and no_sentinel and no_label, f"GET /api/auth/devices (nativeClientAuth=True) -> {st}, excludes_grant_id={no_id}, excludes_label={no_label}, no_sentinel_leak={no_sentinel}")
            if grant_id:
                st_dev_del, _, txt_dev_del = req(admin, cj_a, "DELETE", f"/api/auth/devices/{grant_id}")
                check(st_dev_del == 400 and "/api/admin/service-tokens" in txt_dev_del, f"DELETE /api/auth/devices/<id> refused -> {st_dev_del} (want 400 pointing to /api/admin/service-tokens)")
        else:
            check(st == 404 and no_id and no_sentinel and no_label, f"GET /api/auth/devices (nativeClientAuth=False) -> {st}, excludes_grant_id={no_id}, excludes_label={no_label}, no_sentinel_leak={no_sentinel}")
            if grant_id:
                st_dev_del, _, _ = req(admin, cj_a, "DELETE", f"/api/auth/devices/{grant_id}")
                check(st_dev_del == 404, f"DELETE /api/auth/devices/<id> (nativeClientAuth=False) -> {st_dev_del} (cannot revoke via devices)")
        for p in ("/api/profile/app-passwords", "/api/profile"):
            stp, _, txtp = req(admin, cj_a, "GET", p)
            no_s = "8640000000000000" not in txtp
            check(
                stp == 200 and (grant_id not in txtp) and (label not in txtp) and no_s,
                f"GET {p} -> {stp}, excludes_grant_id={grant_id not in txtp}, no_sentinel={no_s}",
            )

        # 5. Revoke via DELETE /api/admin/service-tokens/<id>
        if grant_id:
            st_del, _, txt_del = req(admin, cj_a, "DELETE", f"/api/admin/service-tokens/{grant_id}")
            ok_del = st_del == 200 and json.loads(txt_del).get("ok") is True
            check(ok_del, f"DELETE /api/admin/service-tokens/<id> -> {st_del} ok={ok_del}")
            revoked_id = grant_id
            if ok_del:
                grant_id = None
        else:
            revoked_id = None

        # 6. Next use of the revoked token gets 401
        if minted_secret:
            st_after, _, txt_after = req(anon, None, "GET", "/api/brain/pages/qa-never-expire-nonexistent", headers={"Authorization": f"Bearer {minted_secret}"})
            check(st_after == 401 or refused_by_lock(st_after, txt_after), f"revoked never-expire token next use -> {st_after} (want 401)")

        # 7. Confirm cleaned up from list
        st_post, _, txt_post = req(admin, cj_a, "GET", "/api/admin/service-tokens")
        still_present = any(t.get("id") == revoked_id for t in (json.loads(txt_post).get("tokens", []) if st_post == 200 else []))
        check(st_post == 200 and not still_present, f"cleanup verified: GET /api/admin/service-tokens -> {st_post}, grant_absent={not still_present}")
    finally:
        if grant_id:
            req(admin, cj_a, "DELETE", f"/api/admin/service-tokens/{grant_id}")
        minted_secret = None

    if bad:
        print(f"VERIFY_NEVER_EXPIRE_FAIL bad={bad}")
        sys.exit(1)
    print("VERIFY_NEVER_EXPIRE_PASS")


if __name__ == "__main__":
    main()
