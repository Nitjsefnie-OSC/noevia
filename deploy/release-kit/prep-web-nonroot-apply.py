#!/usr/bin/env python3
"""
prep-web-nonroot-apply.py (#4317 Phase 3):
Two-phase, fd-based (O_NOFOLLOW + fstat + fchown + fchmod) apply and restore executor
for prep-web-nonroot.sh plans and restore manifests.

Security invariants:
- Component-by-component openat(..., O_NOFOLLOW) walk from `/` (zero symlink traversal)
  for all target paths, --allow-root entries, and --journal paths.
- O_NONBLOCK on leaf opens prevents hanging on swapped FIFOs.
- Refuses `/`, relative, trailing `/`, `//`, `/./`, `/../`, control chars, Diary paths,
  protected CLI-homes paths, non-regular/non-dir files, and anything outside `--allow-root`.
- Rejects setuid/setgid (`04000`/`02000`), non-dir sticky (`01000`), world-writable (`00002`),
  and non-allowlisted group-writable (`00020`) modes; enforces `new_m == old_m` on `CHOWN`
  rows and zero world bits on secret/egress `CHOWN_CHMOD` targets.
- Rejects duplicate target paths and `(uid_t)-1` / out-of-range uid/gid values.
- Reads each manifest once (single fd) and hashes those exact bytes in memory.
- Phase 1 validates every row (SHA-256, header, 1:1 restore parity, live stat + dev/ino).
- Phase 2 mutates children before parents (descending depth) for `apply`, re-stats the open
  fd (verifying dev/ino/uid/gid/mode before mutation), writes+fsyncs write-ahead `INTENT`
  before mutating and `APPLIED` after, catches ALL failures (including SystemExit /
  ApplyFail from open_nofollow_path) to trigger journaled rollback marking `ROLLED_BACK`,
  and reports `auto_rolled_back=<rolled>/<total>`.
- `restore --journal` cross-checks the full restore manifest: treats unmatched `INTENT`
  records as possibly mutated (checks both old and new), verifies `ROLLED_BACK` rows are
  at old, restores unjournaled rows found at `new` while failing loudly (never prints ok).
"""
from __future__ import annotations

import argparse
from typing import NamedTuple
import hashlib
import json
import os
import re
import stat
import sys

DIARY_RE = re.compile(r"(^|/)noevia-diary(/|$)|/state/diary(/|$)|/backup-src/diary(/|$)", re.IGNORECASE)
CLI_HOMES_RE = re.compile(r"(^|/)(cli-homes(\.img|\.key)?|noevia-cli-homes|noevia-secrets)(/|$)", re.IGNORECASE)
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
UG_RE = re.compile(r"^([0-9]+):([0-9]+)$")
MODE_RE = re.compile(r"^[0-7]{4}$")
RESTORE_HDR_RE = re.compile(
    r"^# prep-web-nonroot restore manifest plan_sha256=([0-9a-f]{64}) total_entries=([0-9]+)$"
)
JOURNAL_HDR_RE = re.compile(
    r"^# prep-web-nonroot apply journal plan_sha256=([0-9a-f]{64})$"
)
SYSTEM_ROOTS = frozenset(
    {"/", "/var", "/var/lib", "/etc", "/mnt", "/srv", "/usr", "/root", "/home", "/boot", "/proc", "/sys", "/dev"}
)
class SecretFileRule(NamedTuple):
    category: str
    readers: tuple[str, ...]
    writer: str  # "host" or "web"
    legacy_check_modes: tuple[int, ...] = ()
    min_size: int | None = None
    max_size: int | None = None


# Single source of truth for secret-file ownership and mode policy.
# Policy is derived strictly from who reads and writes each file:
#   - web-only (`readers == ("web",)`): owner-only `<want_uid>:<want_gid> 0400`
#     (check accepts `0400`/`0600`, enforcing `(mode & 0o077) == 0` required by
#     noevia-server workspace_proxy.rs and store_token.rs).
#   - host-provisioned shared with a root-UID sidecar (`readers == ("web", "<sidecar>")`,
#     `writer == "host"`): `0:<want_gid> 0440` so the sidecar (`0:<want_gid>`, no FOWNER/DAC_OVERRIDE)
#     reads as owner and web (`<want_uid>:<want_gid>`) reads via group.
#   - web-published and group-read by egress-rs (`readers == ("web", "egress-rs")`,
#     `writer == "web"`): `<want_uid>:<egress_gid> 0440` matching egress-issuer and egress-proxy.
SECRET_FILE_TABLE: tuple[SecretFileRule, ...] = (
    SecretFileRule("offsite_backup_key", readers=("web",), writer="host"),
    SecretFileRule("hermes_dashboard_token", readers=("web",), writer="host"),
    SecretFileRule("n8n_owner_login", readers=("web",), writer="host"),
    SecretFileRule("project_store_token", readers=("web",), writer="host"),
    SecretFileRule(
        "tick_executor_token",
        readers=("web", "tick-executor"),
        writer="host",
        legacy_check_modes=(0o0640,),
    ),
    SecretFileRule(
        "code_worktree_helper_token",
        readers=("web", "code-worktree-helper"),
        writer="host",
        min_size=32,
        max_size=4096,
    ),
    SecretFileRule("egress_control", readers=("web", "egress-rs"), writer="web"),
)
SECRET_FILE_BY_CAT: dict[str, SecretFileRule] = {r.category: r for r in SECRET_FILE_TABLE}


def derive_secret_policy(
    rule: SecretFileRule, want_uid: int, want_gid: int, egress_gid: int
) -> dict:
    if rule.readers == ("web",) and rule.writer == "host":
        policy_kind = "web_only"
        owner_uid, owner_gid = want_uid, want_gid
        plan_mode = 0o0400
        check_modes = (0o0400, 0o0600)
        apply_modes = (0o0400,)
    elif "web" in rule.readers and "egress-rs" in rule.readers and rule.writer == "web":
        policy_kind = "shared_web_egress_gid"
        owner_uid, owner_gid = want_uid, egress_gid
        plan_mode = 0o0440
        check_modes = (0o0440,)
        apply_modes = (0o0440,)
    elif "web" in rule.readers and len(rule.readers) > 1 and rule.writer == "host":
        policy_kind = "shared_root_web_gid"
        owner_uid, owner_gid = 0, want_gid
        plan_mode = 0o0440
        check_modes = tuple(sorted({0o0440, *rule.legacy_check_modes}))
        apply_modes = (0o0440,)
    else:
        raise ValueError(f"unsupported secret policy rule: {rule}")
    return {
        "category": rule.category,
        "policy_kind": policy_kind,
        "readers": list(rule.readers),
        "writer": rule.writer,
        "owner_uid": owner_uid,
        "owner_gid": owner_gid,
        "plan_mode": f"{plan_mode:04o}",
        "plan_mode_int": plan_mode,
        "check_modes": [f"{m:04o}" for m in check_modes],
        "check_modes_int": check_modes,
        "apply_modes": [f"{m:04o}" for m in apply_modes],
        "apply_modes_int": apply_modes,
        "min_size": rule.min_size,
        "max_size": rule.max_size,
    }


SECRET_EGRESS_CATS = frozenset(SECRET_FILE_BY_CAT) | {"egress_issuer"}
GROUP_WRITABLE_ALLOWLIST_CATS = frozenset({"state_web", "offsite"})
GROUP_WRITABLE_FILE_MODES = frozenset({0o0660, 0o0664})
GROUP_WRITABLE_DIR_MODES = frozenset({0o0770, 0o0775})
MAX_UG_ID = 0xFFFFFFFE  # Reject 4294967295 ((uid_t)-1 no-op) and >= 2**32 overflow.
JOURNAL_TAGS = frozenset({"INTENT", "APPLIED", "ROLLED_BACK"})


class ApplyFail(Exception):
    """Typed failure exception so Phase-2 rollback blocks catch it cleanly."""


def fail(msg: str, code: int = 1) -> None:
    sys.stderr.write(f"web_nonroot_prep_fail={msg}\n")
    sys.exit(code)


def _abort(msg: str, raise_err: bool) -> None:
    if raise_err:
        raise ApplyFail(msg)
    fail(msg)


def usage_err(msg: str) -> None:
    sys.stderr.write(f"web_nonroot_prep_error={msg}\n")
    sys.exit(64)


def read_regular_file_and_sha256(path: str, label: str, *, full_walk: bool = False) -> tuple[bytes, str, tuple[int, int]]:
    """Open a regular non-symlink file once, read its bytes, and hash those exact bytes."""
    if not path:
        usage_err(f"{label}_required_and_regular")
    fd = None
    try:
        if full_walk:
            fd, st = open_nofollow_path(path, label)
        else:
            flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK
            try:
                fd = os.open(path, flags)
            except OSError:
                usage_err(f"{label}_required_and_regular")
            st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode):
            usage_err(f"{label}_required_and_regular")
        with os.fdopen(fd, "rb") as f:
            fd = None
            data = f.read()
        digest = hashlib.sha256(data).hexdigest()
        return data, digest, (st.st_dev, st.st_ino)
    except OSError:
        usage_err(f"{label}_required_and_regular")
    finally:
        if fd is not None:
            os.close(fd)


def parse_non_comment_bytes(raw_bytes: bytes, label: str) -> tuple[str, list[str]]:
    try:
        raw = raw_bytes.decode("utf-8")
    except UnicodeDecodeError:
        fail(f"{label}_invalid_utf8")
    if "\r" in raw:
        fail(f"{label}_cr_forbidden")
    lines = raw.split("\n")
    first_line = lines[0] if lines else ""
    rows = [ln for ln in lines if ln != "" and not ln.startswith("#")]
    return first_line, rows


def validate_path_syntax(p: str, ctx: str, *, raise_err: bool = False) -> None:
    if not p or not p.startswith("/") or p == "/" or p.endswith("/"):
        _abort(f"unsafe_plan_path:{ctx}:{p}", raise_err)
    if "//" in p or "/./" in p or "/../" in p or p.endswith("/.") or p.endswith("/.."):
        _abort(f"unnormalized_plan_path:{ctx}:{p}", raise_err)
    if "\n" in p or "\r" in p or "\t" in p or "\x00" in p:
        _abort(f"control_char_in_path:{ctx}", raise_err)
    if p in SYSTEM_ROOTS:
        _abort(f"system_root_forbidden:{ctx}:{p}", raise_err)
    if DIARY_RE.search(p):
        _abort(f"diary_path_forbidden:{ctx}:{p}", raise_err)
    if CLI_HOMES_RE.search(p):
        _abort(f"protected_homes_path_forbidden:{ctx}:{p}", raise_err)


def _walk_parent_dir_fd(parts: list[str], ctx: str, p: str, *, raise_err: bool = False) -> int:
    dir_flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
    try:
        cur_fd = os.open("/", dir_flags)
    except OSError:
        _abort(f"symlink_or_missing_component:{ctx}:{p}", raise_err)
    for comp in parts[:-1]:
        try:
            nxt_fd = os.open(comp, dir_flags, dir_fd=cur_fd)
        except OSError:
            os.close(cur_fd)
            _abort(f"symlink_or_missing_component:{ctx}:{p}", raise_err)
        os.close(cur_fd)
        cur_fd = nxt_fd
    return cur_fd


def open_nofollow_path(p: str, ctx: str, *, raise_err: bool = False) -> tuple[int, os.stat_result]:
    """Open canonical absolute path component-by-component with O_NOFOLLOW at every step."""
    validate_path_syntax(p, ctx, raise_err=raise_err)
    parts = [c for c in p.split("/") if c]
    if not parts:
        _abort(f"unsafe_plan_path:{ctx}:{p}", raise_err)

    cur_fd = _walk_parent_dir_fd(parts, ctx, p, raise_err=raise_err)
    leaf_flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK
    try:
        try:
            leaf_fd = os.open(parts[-1], leaf_flags, dir_fd=cur_fd)
        except OSError:
            _abort(f"missing_or_symlink:{ctx}:{p}", raise_err)
    finally:
        os.close(cur_fd)

    try:
        st = os.fstat(leaf_fd)
        if not (stat.S_ISREG(st.st_mode) or stat.S_ISDIR(st.st_mode)):
            os.close(leaf_fd)
            _abort(f"unsupported_file_type:{ctx}:{p}", raise_err)
        return leaf_fd, st
    except ApplyFail:
        raise
    except SystemExit:
        raise
    except Exception:
        os.close(leaf_fd)
        raise


def open_journal_write(
    journal_path: str,
    forbidden_paths: set[str],
    forbidden_ids: set[tuple[int, int]],
) -> int:
    """Safely open/create journal via full O_NOFOLLOW parent walk + O_NONBLOCK + S_ISREG check."""
    validate_path_syntax(journal_path, "journal")
    if journal_path in forbidden_paths:
        fail(f"journal_collides_with_input:{journal_path}")
    parts = [c for c in journal_path.split("/") if c]
    if not parts:
        fail(f"unsafe_plan_path:journal:{journal_path}")

    cur_fd = _walk_parent_dir_fd(parts, "journal", journal_path)
    leaf_flags = os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK
    jfd = None
    try:
        try:
            jfd = os.open(parts[-1], leaf_flags, 0o600, dir_fd=cur_fd)
        except OSError as exc:
            fail(f"journal_open_failed:{journal_path}:{exc.errno}")
    finally:
        os.close(cur_fd)

    try:
        st = os.fstat(jfd)
        if not stat.S_ISREG(st.st_mode):
            fail(f"journal_not_regular:{journal_path}")
        if (st.st_dev, st.st_ino) in forbidden_ids:
            fail(f"journal_collides_with_input:{journal_path}")
        os.fchmod(jfd, 0o600)
        os.ftruncate(jfd, 0)
        return jfd
    except SystemExit:
        os.close(jfd)
        raise
    except OSError as exc:
        os.close(jfd)
        fail(f"journal_prepare_failed:{journal_path}:{exc.errno}")


def validate_mode_safe(mode_str: str, is_dir: bool, target_path: str) -> int:
    if not MODE_RE.match(mode_str):
        fail(f"malformed_mode:{mode_str}:{target_path}")
    mode_int = int(mode_str, 8)
    if mode_int & (stat.S_ISUID | stat.S_ISGID):
        fail(f"suid_sgid_mode_forbidden:{mode_str}:{target_path}")
    if (mode_int & stat.S_ISVTX) and not is_dir:
        fail(f"sticky_bit_non_dir_forbidden:{mode_str}:{target_path}")
    if mode_int & 0o0002:
        fail(f"world_writable_mode_forbidden:{mode_str}:{target_path}")
    return mode_int


def _is_allowlisted_group_writable(mode_int: int, is_dir: bool) -> bool:
    allow = GROUP_WRITABLE_DIR_MODES if is_dir else GROUP_WRITABLE_FILE_MODES
    return mode_int in allow


def validate_apply_modes(
    action: str,
    cat_name: str,
    old_m: str,
    new_m: str,
    is_dir: bool,
    target_path: str,
    new_uid: int,
    new_gid: int,
) -> tuple[int, int]:
    old_int = validate_mode_safe(old_m, is_dir, target_path)
    new_int = validate_mode_safe(new_m, is_dir, target_path)

    if action == "CHOWN":
        if new_int != old_int:
            fail(f"chown_mode_change_forbidden:{old_m}:{new_m}:{target_path}")
        if (old_int & 0o0020) and (
            cat_name not in GROUP_WRITABLE_ALLOWLIST_CATS or not _is_allowlisted_group_writable(old_int, is_dir)
        ):
            fail(f"group_writable_mode_forbidden:{old_m}:{target_path}")
    else:  # CHOWN_CHMOD
        if new_int & 0o0020:
            fail(f"group_writable_mode_forbidden:{new_m}:{target_path}")
        if (old_int & 0o0020) and not _is_allowlisted_group_writable(old_int, is_dir):
            fail(f"group_writable_mode_forbidden:{old_m}:{target_path}")
        if cat_name in SECRET_EGRESS_CATS and (new_int & 0o0007):
            fail(f"world_access_secret_mode_forbidden:{new_m}:{target_path}")

    rule = SECRET_FILE_BY_CAT.get(cat_name)
    if rule is not None:
        if cat_name == "egress_control" and is_dir:
            if new_uid == 0 or new_gid == 0:
                fail(f"egress_control_dir_owner_must_be_nonroot:{new_uid}:{new_gid}:{target_path}")
            if new_int != 0o0750:
                fail(f"egress_control_dir_mode_must_be_0750:{new_m}:{target_path}")
        else:
            if is_dir:
                fail(f"{cat_name}_must_be_file:{target_path}")
            derived = derive_secret_policy(rule, 10001, 10001, 1006)
            if derived["policy_kind"] == "web_only":
                if new_uid == 0 or new_gid == 0:
                    fail(f"{cat_name}_owner_must_be_nonroot:{new_uid}:{new_gid}:{target_path}")
                if (new_int & 0o0077) != 0 or new_int not in derived["apply_modes_int"]:
                    fail(f"{cat_name}_mode_must_be_owner_only_0400:{new_m}:{target_path}")
            elif derived["policy_kind"] == "shared_root_web_gid":
                if new_uid != 0 or new_gid == 0:
                    fail(f"{cat_name}_owner_must_be_root_and_nonroot_gid:{new_uid}:{new_gid}:{target_path}")
                if new_int not in derived["apply_modes_int"]:
                    fail(f"{cat_name}_mode_must_be_0440:{new_m}:{target_path}")
            elif derived["policy_kind"] == "shared_web_egress_gid":
                if new_uid == 0 or new_gid == 0:
                    fail(f"{cat_name}_owner_must_be_nonroot:{new_uid}:{new_gid}:{target_path}")
                if new_int not in derived["apply_modes_int"]:
                    fail(f"{cat_name}_mode_must_be_0440:{new_m}:{target_path}")
            elif new_int not in derived["apply_modes_int"]:
                fail(f"{cat_name}_mode_policy_violation:{new_m}:{target_path}")

    return old_int, new_int


def validate_restore_modes(
    old_m: str,
    new_m: str,
    is_dir: bool,
    target_path: str,
    *,
    plan_verified: bool,
) -> tuple[int, int]:
    old_int = validate_mode_safe(old_m, is_dir, target_path)
    new_int = validate_mode_safe(new_m, is_dir, target_path)
    if old_int & 0o0020:
        if not _is_allowlisted_group_writable(old_int, is_dir):
            fail(f"group_writable_mode_forbidden:{old_m}:{target_path}")
        if not plan_verified and old_int != new_int:
            fail(f"group_writable_mode_forbidden:{old_m}:{target_path}")
    if (new_int & 0o0020) and not _is_allowlisted_group_writable(new_int, is_dir):
        fail(f"group_writable_mode_forbidden:{new_m}:{target_path}")
    return old_int, new_int


def parse_ug(ug_str: str, target_path: str) -> tuple[int, int]:
    m = UG_RE.match(ug_str)
    if not m:
        fail(f"malformed_uid_gid:{ug_str}:{target_path}")
    uid, gid = int(m.group(1)), int(m.group(2))
    if not (0 <= uid <= MAX_UG_ID and 0 <= gid <= MAX_UG_ID):
        fail(f"uid_gid_out_of_range:{ug_str}:{target_path}")
    return uid, gid


def validate_allow_roots(roots: list[str], ctx: str) -> list[str]:
    if not roots:
        usage_err("allow_root_required")
    out = []
    for r in roots:
        fd, st = open_nofollow_path(r, f"{ctx}_allow_root")
        os.close(fd)
        if not stat.S_ISDIR(st.st_mode):
            fail(f"allow_root_not_directory:{r}")
        out.append(r)
    return out


def in_allow_roots(p: str, roots: list[str]) -> bool:
    return any(p == r or p.startswith(r + "/") for r in roots)


def mutate_fd(
    fd: int,
    uid: int,
    gid: int,
    mode: int,
    target_path: str,
    rollback_to: tuple[int, int, int] | None = None,
) -> bool:
    """Apply fchown+fchmod on an open fd."""
    skip_chown = os.geteuid() != 0 and os.environ.get("PREP_WEB_NONROOT_TEST_SKIP_CHOWN") == "1"
    chowned = False
    if not skip_chown:
        os.fchown(fd, uid, gid)
        chowned = True
    try:
        os.fchmod(fd, mode)
        return False
    except OSError:
        if rollback_to is not None:
            rb_uid, rb_gid, rb_mode = rollback_to
            try:
                if chowned:
                    os.fchown(fd, rb_uid, rb_gid)
                os.fchmod(fd, rb_mode)
            except OSError:
                pass
        raise


def _write_journal_line(jf, tag: str, row: dict) -> None:
    jf.write(f"{tag}\t{row['old_ug']}\t{row['old_m']}\t{row['new_ug']}\t{row['new_m']}\t{row['path']}\n")
    jf.flush()
    os.fsync(jf.fileno())


def rollback_journaled(applied_rows: list[dict], jf) -> tuple[int, list[str]]:
    rolled = 0
    failed_paths: list[str] = []
    for row in reversed(applied_rows):
        fd = None
        try:
            fd, st = open_nofollow_path(row["path"], "auto_rollback", raise_err=True)
            if st.st_dev != row["dev"] or st.st_ino != row["ino"]:
                failed_paths.append(row["path"])
                continue
            mutate_fd(fd, row["old_uid"], row["old_gid"], row["old_mode"], row["path"])
            if jf is not None:
                try:
                    _write_journal_line(jf, "ROLLED_BACK", row)
                except OSError:
                    pass
            rolled += 1
        except BaseException:
            failed_paths.append(row["path"])
        finally:
            if fd is not None:
                os.close(fd)
    return rolled, failed_paths


def cmd_apply(args: argparse.Namespace) -> None:
    if not SHA256_RE.match(args.plan_sha256 or ""):
        usage_err("plan_sha256_required_64hex")
    plan_bytes, actual_plan_sha, plan_id = read_regular_file_and_sha256(args.plan, "plan_file")
    restore_bytes, _, restore_id = read_regular_file_and_sha256(args.restore, "restore_file")
    allow_roots = validate_allow_roots(args.allow_root or [], "apply")

    if actual_plan_sha != args.plan_sha256:
        fail(f"plan_sha256_mismatch:expected_{args.plan_sha256}_got_{actual_plan_sha}")

    r_first, r_rows = parse_non_comment_bytes(restore_bytes, "restore_manifest")
    hm = RESTORE_HDR_RE.match(r_first)
    if not hm:
        fail("restore_manifest_bad_header")
    r_plan_sha, r_total = hm.group(1), int(hm.group(2))
    if r_plan_sha != args.plan_sha256:
        fail("restore_manifest_plan_sha_mismatch")
    if len(r_rows) != r_total:
        fail(f"restore_manifest_count_mismatch:header_{r_total}_actual_{len(r_rows)}")

    _, p_rows = parse_non_comment_bytes(plan_bytes, "plan")
    if len(p_rows) != len(r_rows):
        fail(f"restore_manifest_row_count_mismatch:plan_{len(p_rows)}_restore_{len(r_rows)}")

    # Phase 1: validate EVERY row, duplicate detection, O_NOFOLLOW open + fstat snapshot
    validated: list[dict] = []
    seen_paths: set[str] = set()
    for idx, (pline, rline) in enumerate(zip(p_rows, r_rows)):
        pfields = pline.split("\t")
        if len(pfields) != 7:
            fail(f"malformed_plan_columns:got_{len(pfields)}")
        action, cat_name, old_ug, old_m, new_ug, new_m, target_path = pfields
        if action not in ("CHOWN", "CHOWN_CHMOD"):
            fail(f"invalid_plan_action:{action}")
        if not cat_name:
            fail(f"malformed_plan_row:{target_path}")

        rfields = rline.split("\t")
        if len(rfields) != 6 or rfields != ["RESTORE", old_ug, old_m, new_ug, new_m, target_path]:
            fail(f"restore_manifest_row_mismatch:{idx}:{target_path}")

        old_uid, old_gid = parse_ug(old_ug, target_path)
        new_uid, new_gid = parse_ug(new_ug, target_path)

        if target_path in seen_paths:
            fail(f"duplicate_plan_path:{target_path}")
        seen_paths.add(target_path)

        if not in_allow_roots(target_path, allow_roots):
            fail(f"path_outside_allow_roots:{target_path}")

        fd, st = open_nofollow_path(target_path, "apply")
        os.close(fd)
        is_dir = stat.S_ISDIR(st.st_mode)
        old_mode_int, new_mode_int = validate_apply_modes(action, cat_name, old_m, new_m, is_dir, target_path, new_uid, new_gid)

        live_mode = st.st_mode & 0o7777
        if st.st_uid != old_uid or st.st_gid != old_gid or live_mode != old_mode_int:
            fail(
                f"plan_drift:{target_path}:expected_{old_uid}:{old_gid}_{old_mode_int:04o}"
                f"_got_{st.st_uid}:{st.st_gid}_{live_mode:04o}"
            )

        validated.append(
            {
                "path": target_path,
                "depth": target_path.count("/"),
                "old_uid": old_uid,
                "old_gid": old_gid,
                "old_mode": old_mode_int,
                "old_ug": old_ug,
                "old_m": old_m,
                "new_uid": new_uid,
                "new_gid": new_gid,
                "new_mode": new_mode_int,
                "new_ug": new_ug,
                "new_m": new_m,
                "dev": st.st_dev,
                "ino": st.st_ino,
            }
        )

    # Order Phase 2: children before parents (descending depth)
    validated.sort(key=lambda r: (-r["depth"], r["path"]))

    journal_path = args.journal or f"{os.path.abspath(args.restore)}.journal"
    forbidden_paths = {args.plan, args.restore, os.path.abspath(args.plan), os.path.abspath(args.restore)}
    forbidden_paths.update(r["path"] for r in validated)
    forbidden_ids = {plan_id, restore_id}
    forbidden_ids.update((r["dev"], r["ino"]) for r in validated)
    jfd = open_journal_write(journal_path, forbidden_paths, forbidden_ids)

    applied_rows: list[dict] = []
    fail_at = int(os.environ.get("PREP_WEB_NONROOT_TEST_FAIL_AT", "-1")) if os.geteuid() != 0 else -1

    with os.fdopen(jfd, "w", encoding="utf-8") as jf:
        jf.write(f"# prep-web-nonroot apply journal plan_sha256={args.plan_sha256}\n")
        jf.flush()
        os.fsync(jf.fileno())

        for step_i, row in enumerate(validated):
            fd = None
            intent_written = False
            try:
                if fail_at >= 0 and step_i == fail_at:
                    raise OSError("injected_phase2_failure")
                fd, st = open_nofollow_path(row["path"], "apply_exec", raise_err=True)
                live_mode = st.st_mode & 0o7777
                if (
                    st.st_dev != row["dev"]
                    or st.st_ino != row["ino"]
                    or st.st_uid != row["old_uid"]
                    or st.st_gid != row["old_gid"]
                    or live_mode != row["old_mode"]
                ):
                    raise ApplyFail(f"phase2_drift:{row['path']}")

                # Write-ahead INTENT record synced BEFORE mutating inode (H2)
                _write_journal_line(jf, "INTENT", row)
                intent_written = True

                mutate_fd(
                    fd,
                    row["new_uid"],
                    row["new_gid"],
                    row["new_mode"],
                    row["path"],
                    rollback_to=(row["old_uid"], row["old_gid"], row["old_mode"]),
                )
                applied_rows.append(row)
                _write_journal_line(jf, "APPLIED", row)
            except BaseException as exc:
                # If mutate_fd failed after INTENT, mark ROLLED_BACK only if fd still matches old state
                if intent_written and fd is not None and row not in applied_rows:
                    try:
                        rb_st = os.fstat(fd)
                        rb_mode = rb_st.st_mode & 0o7777
                        if rb_st.st_uid == row["old_uid"] and rb_st.st_gid == row["old_gid"] and rb_mode == row["old_mode"]:
                            _write_journal_line(jf, "ROLLED_BACK", row)
                    except OSError:
                        pass
                total_applied = len(applied_rows)
                rolled, failed_paths = rollback_journaled(applied_rows, jf)
                suffix = f":rollback_failed={','.join(failed_paths[:5])}" if failed_paths else ""
                fail(
                    f"phase2_apply_failed:{row['path']}:{exc}:auto_rolled_back={rolled}/{total_applied}{suffix}"
                )
            finally:
                if fd is not None:
                    os.close(fd)

    print(
        f"web_nonroot_prep=ok mode=apply applied={len(applied_rows)} "
        f"plan={args.plan} plan_sha256={args.plan_sha256} journal={journal_path}"
    )


def _parse_journal(
    journal_path: str,
    r_plan_sha: str,
) -> tuple[dict[str, tuple[str, str, str, str]], dict[str, str]]:
    j_bytes, _, _ = read_regular_file_and_sha256(journal_path, "journal_file", full_walk=True)
    if j_bytes and not j_bytes.endswith(b"\n"):
        fail("journal_truncated_no_newline")
    j_first, j_rows = parse_non_comment_bytes(j_bytes, "journal")
    jhm = JOURNAL_HDR_RE.match(j_first)
    if not jhm:
        fail("journal_bad_header")
    if jhm.group(1) != r_plan_sha:
        fail("journal_plan_sha_mismatch")

    j_tuples: dict[str, tuple[str, str, str, str]] = {}
    j_state: dict[str, str] = {}
    allowed_next = {
        "INTENT": frozenset({"APPLIED", "ROLLED_BACK"}),
        "APPLIED": frozenset({"ROLLED_BACK"}),
        "ROLLED_BACK": frozenset(),
    }
    for jline in j_rows:
        jfields = jline.split("\t")
        if len(jfields) != 6 or jfields[0] not in JOURNAL_TAGS:
            fail("malformed_journal_row")
        tag, j_old_ug, j_old_m, j_new_ug, j_new_m, j_path = jfields
        tup = (j_old_ug, j_old_m, j_new_ug, j_new_m)
        if j_path not in j_state:
            j_tuples[j_path] = tup
            j_state[j_path] = tag
        else:
            if j_tuples[j_path] != tup:
                fail(f"journal_row_mismatch:{j_path}")
            prev = j_state[j_path]
            if tag not in allowed_next[prev]:
                fail(f"duplicate_journal_path:{j_path}")
            j_state[j_path] = tag
    return j_tuples, j_state


def cmd_restore(args: argparse.Namespace) -> None:
    if not SHA256_RE.match(args.restore_sha256 or ""):
        usage_err("restore_sha256_required_64hex")
    restore_bytes, actual_sha, _ = read_regular_file_and_sha256(args.restore, "restore_file")
    allow_roots = validate_allow_roots(args.allow_root or [], "restore")

    if actual_sha != args.restore_sha256:
        fail(f"restore_sha256_mismatch:expected_{args.restore_sha256}_got_{actual_sha}")

    r_first, r_rows = parse_non_comment_bytes(restore_bytes, "restore_manifest")
    hm = RESTORE_HDR_RE.match(r_first)
    if not hm:
        fail("restore_manifest_bad_header")
    r_plan_sha, r_total = hm.group(1), int(hm.group(2))
    if len(r_rows) != r_total:
        fail(f"restore_manifest_count_mismatch:header_{r_total}_actual_{len(r_rows)}")

    plan_rows_by_path: dict[str, tuple[str, str, str, str, str, str]] | None = None
    if args.plan:
        plan_bytes, actual_plan_sha, _ = read_regular_file_and_sha256(args.plan, "plan_file")
        if actual_plan_sha != r_plan_sha:
            fail("restore_plan_sha_mismatch")
        _, p_rows = parse_non_comment_bytes(plan_bytes, "plan")
        if len(p_rows) != len(r_rows):
            fail(f"restore_manifest_row_count_mismatch:plan_{len(p_rows)}_restore_{len(r_rows)}")
        plan_rows_by_path = {}
        for pline in p_rows:
            pfields = pline.split("\t")
            if len(pfields) != 7 or pfields[0] not in ("CHOWN", "CHOWN_CHMOD") or not pfields[1]:
                fail("malformed_plan_row")
            p_action, p_cat, p_old_ug, p_old_m, p_new_ug, p_new_m, p_path = pfields
            if p_path in plan_rows_by_path:
                fail(f"duplicate_plan_path:{p_path}")
            plan_rows_by_path[p_path] = (p_action, p_cat, p_old_ug, p_old_m, p_new_ug, p_new_m)

    j_tuples: dict[str, tuple[str, str, str, str]] | None = None
    j_state: dict[str, str] | None = None
    if args.journal:
        j_tuples, j_state = _parse_journal(args.journal, r_plan_sha)

    validated: list[dict] = []
    unjournaled_mutated: list[str] = []
    seen_paths: set[str] = set()
    for rline in r_rows:
        rfields = rline.split("\t")
        if len(rfields) != 6 or rfields[0] != "RESTORE":
            fail("malformed_restore_row")
        _, old_ug, old_m, new_ug, new_m, target_path = rfields
        old_uid, old_gid = parse_ug(old_ug, target_path)
        new_uid, new_gid = parse_ug(new_ug, target_path)

        if target_path in seen_paths:
            fail(f"duplicate_restore_path:{target_path}")
        seen_paths.add(target_path)

        plan_row = None
        if plan_rows_by_path is not None:
            plan_row = plan_rows_by_path.get(target_path)
            if plan_row is None or plan_row[2:] != (old_ug, old_m, new_ug, new_m):
                fail(f"restore_plan_row_mismatch:{target_path}")

        if not in_allow_roots(target_path, allow_roots):
            fail(f"path_outside_allow_roots:{target_path}")

        fd, st = open_nofollow_path(target_path, "restore")
        os.close(fd)
        is_dir = stat.S_ISDIR(st.st_mode)
        if plan_row is not None:
            validate_apply_modes(plan_row[0], plan_row[1], old_m, new_m, is_dir, target_path, new_uid, new_gid)
        old_mode_int, new_mode_int = validate_restore_modes(
            old_m,
            new_m,
            is_dir,
            target_path,
            plan_verified=(plan_row is not None),
        )

        skip_chown = os.geteuid() != 0 and os.environ.get("PREP_WEB_NONROOT_TEST_SKIP_CHOWN") == "1"
        exp_new_uid = old_uid if skip_chown else new_uid
        exp_new_gid = old_gid if skip_chown else new_gid
        live_mode = st.st_mode & 0o7777
        at_new = st.st_uid == exp_new_uid and st.st_gid == exp_new_gid and live_mode == new_mode_int
        at_old = st.st_uid == old_uid and st.st_gid == old_gid and live_mode == old_mode_int

        row_obj = {
            "path": target_path,
            "depth": target_path.count("/"),
            "old_uid": old_uid,
            "old_gid": old_gid,
            "old_mode": old_mode_int,
            "new_uid": new_uid,
            "new_gid": new_gid,
            "new_mode": new_mode_int,
            "dev": st.st_dev,
            "ino": st.st_ino,
        }

        if j_state is not None and j_tuples is not None:
            if target_path in j_state:
                if j_tuples[target_path] != (old_ug, old_m, new_ug, new_m):
                    fail(f"journal_row_mismatch:{target_path}")
                st_tag = j_state[target_path]
                if st_tag == "APPLIED":
                    if at_new:
                        validated.append(row_obj)
                    elif args.allow_partial and at_old:
                        continue
                    else:
                        fail(
                            f"restore_drift:{target_path}:expected_{new_uid}:{new_gid}_{new_mode_int:04o}"
                            f"_got_{st.st_uid}:{st.st_gid}_{live_mode:04o}"
                        )
                elif st_tag == "INTENT":
                    if at_new:
                        validated.append(row_obj)
                    elif at_old:
                        continue
                    else:
                        fail(
                            f"restore_drift:{target_path}:intent_unexpected_"
                            f"{st.st_uid}:{st.st_gid}_{live_mode:04o}"
                        )
                else:  # ROLLED_BACK
                    if at_old:
                        continue
                    fail(
                        f"restore_drift:{target_path}:rolled_back_not_at_old_"
                        f"{st.st_uid}:{st.st_gid}_{live_mode:04o}"
                    )
            else:
                # Cross-check unjournaled manifest row against live state (H2)
                if at_old:
                    continue
                elif at_new:
                    validated.append(row_obj)
                    unjournaled_mutated.append(target_path)
                else:
                    fail(
                        f"restore_drift:{target_path}:unjournaled_unexpected_"
                        f"{st.st_uid}:{st.st_gid}_{live_mode:04o}"
                    )
        else:
            if at_new:
                validated.append(row_obj)
            elif args.allow_partial and at_old:
                continue
            else:
                fail(
                    f"restore_drift:{target_path}:expected_{new_uid}:{new_gid}_{new_mode_int:04o}"
                    f"_got_{st.st_uid}:{st.st_gid}_{live_mode:04o}"
                )

    if j_state is not None:
        unknown_j = set(j_state) - seen_paths
        if unknown_j:
            fail(f"journal_path_not_in_restore:{sorted(unknown_j)[0]}")

    # Restore parents before children (ascending depth) to reclaim parent dirs first
    validated.sort(key=lambda r: (r["depth"], r["path"]))

    restored = 0
    total_to_restore = len(validated)
    for row in validated:
        fd = None
        try:
            fd, st = open_nofollow_path(row["path"], "restore_exec", raise_err=True)
            skip_chown = os.geteuid() != 0 and os.environ.get("PREP_WEB_NONROOT_TEST_SKIP_CHOWN") == "1"
            exp_new_uid = row["old_uid"] if skip_chown else row["new_uid"]
            exp_new_gid = row["old_gid"] if skip_chown else row["new_gid"]
            live_mode = st.st_mode & 0o7777
            if (
                st.st_dev != row["dev"]
                or st.st_ino != row["ino"]
                or st.st_uid != exp_new_uid
                or st.st_gid != exp_new_gid
                or live_mode != row["new_mode"]
            ):
                raise ApplyFail(f"phase2_restore_drift:{row['path']}")
            mutate_fd(
                fd,
                row["old_uid"],
                row["old_gid"],
                row["old_mode"],
                row["path"],
                rollback_to=(row["new_uid"], row["new_gid"], row["new_mode"]),
            )
            restored += 1
        except BaseException as exc:
            fail(f"phase2_restore_failed:{row['path']}:{exc}:restored={restored}/{total_to_restore}")
        finally:
            if fd is not None:
                os.close(fd)

    if unjournaled_mutated:
        fail(
            f"journal_incomplete:restored={restored}/{total_to_restore}:"
            f"unjournaled_mutated={len(unjournaled_mutated)}:{','.join(unjournaled_mutated[:5])}"
        )

    print(
        f"web_nonroot_prep=ok mode=restore restored={restored} "
        f"restore={args.restore} restore_sha256={args.restore_sha256}"
    )


def _parse_nonzero_id(raw: str, label: str) -> int:
    if not re.match(r"^[1-9][0-9]{0,9}$", raw or ""):
        usage_err(f"invalid_{label}:{raw}")
    val = int(raw)
    if val > MAX_UG_ID:
        usage_err(f"invalid_{label}:{raw}")
    return val


def cmd_policy(args: argparse.Namespace) -> None:
    want_uid = _parse_nonzero_id(args.uid, "uid")
    want_gid = _parse_nonzero_id(args.gid, "gid")
    egress_gid = _parse_nonzero_id(args.egress_gid, "egress_gid")
    rows = [derive_secret_policy(r, want_uid, want_gid, egress_gid) for r in SECRET_FILE_TABLE]
    if args.format == "json":
        out = [
            {
                "category": r["category"],
                "policy_kind": r["policy_kind"],
                "readers": r["readers"],
                "writer": r["writer"],
                "owner_uid": r["owner_uid"],
                "owner_gid": r["owner_gid"],
                "plan_mode": r["plan_mode"],
                "check_modes": r["check_modes"],
                "apply_modes": r["apply_modes"],
                "min_size": r["min_size"],
                "max_size": r["max_size"],
            }
            for r in rows
        ]
        sys.stdout.write(json.dumps(out, indent=2) + "\n")
    elif args.format == "tsv":
        for r in rows:
            min_s = "-" if r["min_size"] is None else str(r["min_size"])
            max_s = "-" if r["max_size"] is None else str(r["max_size"])
            sys.stdout.write(
                "\t".join(
                    [
                        r["category"],
                        r["policy_kind"],
                        ",".join(r["readers"]),
                        r["writer"],
                        str(r["owner_uid"]),
                        str(r["owner_gid"]),
                        r["plan_mode"],
                        ",".join(r["check_modes"]),
                        min_s,
                        max_s,
                    ]
                )
                + "\n"
            )
    else:
        usage_err(f"invalid_policy_format:{args.format}")


def main() -> None:
    parser = argparse.ArgumentParser(add_help=False)
    sub = parser.add_subparsers(dest="cmd")

    p_app = sub.add_parser("apply", add_help=False)
    p_app.add_argument("--plan", default="")
    p_app.add_argument("--plan-sha256", default="")
    p_app.add_argument("--restore", default="")
    p_app.add_argument("--allow-root", action="append", default=[])
    p_app.add_argument("--journal", default="")

    p_res = sub.add_parser("restore", add_help=False)
    p_res.add_argument("--restore", default="")
    p_res.add_argument("--restore-sha256", default="")
    p_res.add_argument("--plan", default="")
    p_res.add_argument("--allow-root", action="append", default=[])
    p_res.add_argument("--journal", default="")
    p_res.add_argument("--allow-partial", action="store_true", default=False)

    p_pol = sub.add_parser("policy", add_help=False)
    p_pol.add_argument("--uid", default="10001")
    p_pol.add_argument("--gid", default="10001")
    p_pol.add_argument("--egress-gid", default="1006")
    p_pol.add_argument("--format", default="tsv")

    try:
        args, unknown = parser.parse_known_args()
    except SystemExit:
        usage_err("usage")
    if unknown or args.cmd not in ("apply", "restore", "policy"):
        usage_err("usage")

    if args.cmd == "apply":
        cmd_apply(args)
    elif args.cmd == "restore":
        cmd_restore(args)
    else:
        cmd_policy(args)


if __name__ == "__main__":
    main()
