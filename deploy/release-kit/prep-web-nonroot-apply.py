#!/usr/bin/env python3
"""
prep-web-nonroot-apply.py (#4317 Phase 3):
Two-phase, fd-based (O_NOFOLLOW + fstat + fchown + fchmod) apply and restore executor
for prep-web-nonroot.sh plans and restore manifests.

Security invariants (M1 + M2):
- Component-by-component openat(..., O_NOFOLLOW) walk from `/` (zero symlink traversal).
- Refuses `/`, relative, trailing `/`, `//`, `/./`, `/../`, control chars, Diary paths,
  protected CLI-homes paths, non-regular/non-dir files, and anything outside `--allow-root`.
- Rejects setuid/setgid modes (`04000` / `02000` bits) on both old and new modes.
- Rejects duplicate target paths.
- Phase 1 validates every row (SHA-256, header, 1:1 restore parity, live stat + dev/ino).
- Phase 2 mutates children before parents (deepest path first) for `apply`, re-stats the open
  fd (verifying dev/ino/uid/gid/mode before mutation), and writes a synced journal so any
  mid-Phase-2 failure automatically rolls back already-applied rows and `restore --journal`
  / `restore --allow-partial` can recover cleanly.
"""
import argparse
import hashlib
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


def fail(msg: str, code: int = 1) -> None:
    sys.stderr.write(f"web_nonroot_prep_fail={msg}\n")
    sys.exit(code)


def usage_err(msg: str) -> None:
    sys.stderr.write(f"web_nonroot_prep_error={msg}\n")
    sys.exit(64)


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def check_regular_non_symlink(path: str, label: str) -> None:
    if not path:
        usage_err(f"{label}_required_and_regular")
    try:
        st = os.lstat(path)
    except OSError:
        usage_err(f"{label}_required_and_regular")
    if stat.S_ISLNK(st.st_mode) or not stat.S_ISREG(st.st_mode):
        usage_err(f"{label}_required_and_regular")


def validate_path_syntax(p: str, ctx: str) -> None:
    if not p or not p.startswith("/") or p == "/" or p.endswith("/"):
        fail(f"unsafe_plan_path:{ctx}:{p}")
    if "//" in p or "/./" in p or "/../" in p or p.endswith("/.") or p.endswith("/.."):
        fail(f"unnormalized_plan_path:{ctx}:{p}")
    if "\n" in p or "\r" in p or "\t" in p or "\x00" in p:
        fail(f"control_char_in_path:{ctx}")
    if p in SYSTEM_ROOTS:
        fail(f"system_root_forbidden:{ctx}:{p}")
    if DIARY_RE.search(p):
        fail(f"diary_path_forbidden:{ctx}:{p}")
    if CLI_HOMES_RE.search(p):
        fail(f"protected_homes_path_forbidden:{ctx}:{p}")


def open_nofollow_path(p: str, ctx: str) -> tuple[int, os.stat_result]:
    """Open canonical absolute path component-by-component with O_NOFOLLOW at every step."""
    validate_path_syntax(p, ctx)
    parts = [c for c in p.split("/") if c]
    if not parts:
        fail(f"unsafe_plan_path:{ctx}:{p}")

    dir_flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
    leaf_flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK
    cur_fd = os.open("/", dir_flags)
    try:
        for comp in parts[:-1]:
            try:
                nxt_fd = os.open(comp, dir_flags, dir_fd=cur_fd)
            except OSError:
                fail(f"symlink_or_missing_component:{ctx}:{p}")
            os.close(cur_fd)
            cur_fd = nxt_fd
        try:
            leaf_fd = os.open(parts[-1], leaf_flags, dir_fd=cur_fd)
        except OSError:
            fail(f"missing_or_symlink:{ctx}:{p}")
    finally:
        os.close(cur_fd)

    try:
        st = os.fstat(leaf_fd)
        if not (stat.S_ISREG(st.st_mode) or stat.S_ISDIR(st.st_mode)):
            os.close(leaf_fd)
            fail(f"unsupported_file_type:{ctx}:{p}")
        return leaf_fd, st
    except Exception:
        os.close(leaf_fd)
        raise


def validate_mode_no_suid_sgid(mode_str: str, is_dir: bool, target_path: str) -> int:
    if not MODE_RE.match(mode_str):
        fail(f"malformed_mode:{mode_str}:{target_path}")
    mode_int = int(mode_str, 8)
    # Reject setuid (04000) and setgid (02000) unconditionally (M2)
    if mode_int & (stat.S_ISUID | stat.S_ISGID):
        fail(f"suid_sgid_mode_forbidden:{mode_str}:{target_path}")
    # Reject sticky bit (01000) on non-directories
    if (mode_int & stat.S_ISVTX) and not is_dir:
        fail(f"sticky_bit_non_dir_forbidden:{mode_str}:{target_path}")
    return mode_int


def parse_ug(ug_str: str, target_path: str) -> tuple[int, int]:
    m = UG_RE.match(ug_str)
    if not m:
        fail(f"malformed_uid_gid:{ug_str}:{target_path}")
    return int(m.group(1)), int(m.group(2))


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


def read_non_comment_lines(path: str, label: str) -> tuple[str, list[str]]:
    with open(path, "r", encoding="utf-8", newline="") as f:
        raw = f.read()
    if "\r" in raw:
        fail(f"{label}_cr_forbidden")
    lines = raw.split("\n")
    first_line = lines[0] if lines else ""
    rows = [ln for ln in lines if ln != "" and not ln.startswith("#")]
    return first_line, rows


def mutate_fd(
    fd: int,
    uid: int,
    gid: int,
    mode: int,
    target_path: str,
    rollback_to: tuple[int, int, int] | None = None,
) -> None:
    skip_chown = os.geteuid() != 0 and os.environ.get("PREP_WEB_NONROOT_TEST_SKIP_CHOWN") == "1"
    chowned = False
    if not skip_chown:
        os.fchown(fd, uid, gid)
        chowned = True
    try:
        os.fchmod(fd, mode)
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


def rollback_journaled(applied_rows: list[dict]) -> int:
    rolled = 0
    for row in reversed(applied_rows):
        fd = None
        try:
            fd, st = open_nofollow_path(row["path"], "auto_rollback")
            if st.st_dev != row["dev"] or st.st_ino != row["ino"]:
                continue
            mutate_fd(fd, row["old_uid"], row["old_gid"], row["old_mode"], row["path"])
            rolled += 1
        except SystemExit:
            pass
        except OSError:
            pass
        finally:
            if fd is not None:
                os.close(fd)
    return rolled


def cmd_apply(args: argparse.Namespace) -> None:
    check_regular_non_symlink(args.plan, "plan_file")
    if not SHA256_RE.match(args.plan_sha256 or ""):
        usage_err("plan_sha256_required_64hex")
    check_regular_non_symlink(args.restore, "restore_file")
    allow_roots = validate_allow_roots(args.allow_root or [], "apply")

    actual_plan_sha = sha256_file(args.plan)
    if actual_plan_sha != args.plan_sha256:
        fail(f"plan_sha256_mismatch:expected_{args.plan_sha256}_got_{actual_plan_sha}")

    r_first, r_rows = read_non_comment_lines(args.restore, "restore_manifest")
    hm = RESTORE_HDR_RE.match(r_first)
    if not hm:
        fail("restore_manifest_bad_header")
    r_plan_sha, r_total = hm.group(1), int(hm.group(2))
    if r_plan_sha != args.plan_sha256:
        fail("restore_manifest_plan_sha_mismatch")
    if len(r_rows) != r_total:
        fail(f"restore_manifest_count_mismatch:header_{r_total}_actual_{len(r_rows)}")

    _, p_rows = read_non_comment_lines(args.plan, "plan")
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
        old_mode_int = validate_mode_no_suid_sgid(old_m, is_dir, target_path)
        new_mode_int = validate_mode_no_suid_sgid(new_m, is_dir, target_path)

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

    # Order Phase 2: children before parents (descending path depth) to avoid handing parent to lower UID first
    validated.sort(key=lambda r: (-r["depth"], r["path"]))

    journal_path = args.journal or f"{args.restore}.journal"
    if os.path.lexists(journal_path) and os.path.islink(journal_path):
        fail(f"journal_symlink_forbidden:{journal_path}")

    jfd = os.open(journal_path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    applied_rows: list[dict] = []
    fail_at = int(os.environ.get("PREP_WEB_NONROOT_TEST_FAIL_AT", "-1")) if os.geteuid() != 0 else -1

    try:
        with os.fdopen(jfd, "w", encoding="utf-8") as jf:
            jf.write(f"# prep-web-nonroot apply journal plan_sha256={args.plan_sha256}\n")
            jf.flush()
            os.fsync(jf.fileno())

            for step_i, row in enumerate(validated):
                fd = None
                try:
                    if fail_at >= 0 and step_i == fail_at:
                        raise OSError("injected_phase2_failure")
                    fd, st = open_nofollow_path(row["path"], "apply_exec")
                    live_mode = st.st_mode & 0o7777
                    if (
                        st.st_dev != row["dev"]
                        or st.st_ino != row["ino"]
                        or st.st_uid != row["old_uid"]
                        or st.st_gid != row["old_gid"]
                        or live_mode != row["old_mode"]
                    ):
                        raise RuntimeError(f"phase2_drift:{row['path']}")
                    mutate_fd(
                        fd,
                        row["new_uid"],
                        row["new_gid"],
                        row["new_mode"],
                        row["path"],
                        rollback_to=(row["old_uid"], row["old_gid"], row["old_mode"]),
                    )
                    applied_rows.append(row)
                    jf.write(
                        f"APPLIED\t{row['old_ug']}\t{row['old_m']}\t{row['new_ug']}\t{row['new_m']}\t{row['path']}\n"
                    )
                    jf.flush()
                    os.fsync(jf.fileno())
                except Exception as exc:
                    rolled = rollback_journaled(applied_rows)
                    fail(f"phase2_apply_failed:{row['path']}:{exc}:auto_rolled_back={rolled}")
                finally:
                    if fd is not None:
                        os.close(fd)
    except SystemExit:
        raise

    print(
        f"web_nonroot_prep=ok mode=apply applied={len(applied_rows)} "
        f"plan={args.plan} plan_sha256={args.plan_sha256} journal={journal_path}"
    )


def cmd_restore(args: argparse.Namespace) -> None:
    check_regular_non_symlink(args.restore, "restore_file")
    if not SHA256_RE.match(args.restore_sha256 or ""):
        usage_err("restore_sha256_required_64hex")
    allow_roots = validate_allow_roots(args.allow_root or [], "restore")

    actual_sha = sha256_file(args.restore)
    if actual_sha != args.restore_sha256:
        fail(f"restore_sha256_mismatch:expected_{args.restore_sha256}_got_{actual_sha}")

    r_first, r_rows = read_non_comment_lines(args.restore, "restore_manifest")
    hm = RESTORE_HDR_RE.match(r_first)
    if not hm:
        fail("restore_manifest_bad_header")
    r_plan_sha, r_total = hm.group(1), int(hm.group(2))
    if len(r_rows) != r_total:
        fail(f"restore_manifest_count_mismatch:header_{r_total}_actual_{len(r_rows)}")

    journal_rows: dict[str, tuple[str, str, str, str]] | None = None
    if args.journal:
        check_regular_non_symlink(args.journal, "journal_file")
        j_first, j_rows = read_non_comment_lines(args.journal, "journal")
        jhm = JOURNAL_HDR_RE.match(j_first)
        if not jhm:
            fail("journal_bad_header")
        if jhm.group(1) != r_plan_sha:
            fail("journal_plan_sha_mismatch")
        journal_rows = {}
        for jline in j_rows:
            jfields = jline.split("\t")
            if len(jfields) != 6 or jfields[0] != "APPLIED":
                fail("malformed_journal_row")
            _, j_old_ug, j_old_m, j_new_ug, j_new_m, j_path = jfields
            if j_path in journal_rows:
                fail(f"duplicate_journal_path:{j_path}")
            journal_rows[j_path] = (j_old_ug, j_old_m, j_new_ug, j_new_m)

    validated: list[dict] = []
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

        if not in_allow_roots(target_path, allow_roots):
            fail(f"path_outside_allow_roots:{target_path}")

        fd, st = open_nofollow_path(target_path, "restore")
        os.close(fd)
        is_dir = stat.S_ISDIR(st.st_mode)
        old_mode_int = validate_mode_no_suid_sgid(old_m, is_dir, target_path)
        new_mode_int = validate_mode_no_suid_sgid(new_m, is_dir, target_path)

        if journal_rows is not None:
            if target_path not in journal_rows:
                continue
            if journal_rows[target_path] != (old_ug, old_m, new_ug, new_m):
                fail(f"journal_row_mismatch:{target_path}")

        live_mode = st.st_mode & 0o7777
        at_new = st.st_uid == new_uid and st.st_gid == new_gid and live_mode == new_mode_int
        at_old = st.st_uid == old_uid and st.st_gid == old_gid and live_mode == old_mode_int

        if at_new:
            validated.append(
                {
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
            )
        elif args.allow_partial and at_old:
            continue
        else:
            fail(
                f"restore_drift:{target_path}:expected_{new_uid}:{new_gid}_{new_mode_int:04o}"
                f"_got_{st.st_uid}:{st.st_gid}_{live_mode:04o}"
            )

    if journal_rows is not None:
        unknown_j = set(journal_rows) - seen_paths
        if unknown_j:
            fail(f"journal_path_not_in_restore:{sorted(unknown_j)[0]}")

    # Restore parents before children (ascending depth) to reclaim parent dirs first
    validated.sort(key=lambda r: (r["depth"], r["path"]))

    restored = 0
    for row in validated:
        fd = None
        try:
            fd, st = open_nofollow_path(row["path"], "restore_exec")
            live_mode = st.st_mode & 0o7777
            if (
                st.st_dev != row["dev"]
                or st.st_ino != row["ino"]
                or st.st_uid != row["new_uid"]
                or st.st_gid != row["new_gid"]
                or live_mode != row["new_mode"]
            ):
                fail(f"phase2_restore_drift:{row['path']}")
            mutate_fd(fd, row["old_uid"], row["old_gid"], row["old_mode"], row["path"])
            restored += 1
        finally:
            if fd is not None:
                os.close(fd)

    print(
        f"web_nonroot_prep=ok mode=restore restored={restored} "
        f"restore={args.restore} restore_sha256={args.restore_sha256}"
    )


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
    p_res.add_argument("--allow-root", action="append", default=[])
    p_res.add_argument("--journal", default="")
    p_res.add_argument("--allow-partial", action="store_true", default=False)

    try:
        args, unknown = parser.parse_known_args()
    except SystemExit:
        usage_err("usage")
    if unknown or args.cmd not in ("apply", "restore"):
        usage_err("usage")

    if args.cmd == "apply":
        cmd_apply(args)
    else:
        cmd_restore(args)


if __name__ == "__main__":
    main()
