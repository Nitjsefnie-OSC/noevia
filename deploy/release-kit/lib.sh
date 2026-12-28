# shellcheck shell=bash
# deploy/release-kit/lib.sh: helpers shared by the release kit scripts (sourced, never run). See README.md.
# Every time a kit script prints or records is taken from the clock here (`date -u`), never written by hand (#2632).

kit_now() { date -u +%Y-%m-%dT%H:%M:%SZ; }
kit_stamp() { date -u +%Y%m%dT%H%M%SZ; }
kit_epoch() { date -u +%s; }
log() { echo "[$(date -u +%H:%M:%SZ)] $*"; }
# kit_bound <seconds> <command...> (noevia#3085, #3094): an external command (never a shell function) in its own session
# and process group. At the deadline that group and every process below it (recorded then) get TERM, 5 s later KILL; the
# status is then 124 and a bound_timeout line goes to stderr. Otherwise the command's own status. No wait is without a
# deadline: after the KILL the call has 10 s to end; whatever outlives it is reported (bound_survivors=), recorded for
# kit_bound_stop, never waited for. The command never inherits fd 5 (the cutover's own output) or fds 7/8 (the release
# locks), so nothing that outlives KILL can hold a lock (patch15: no exception, the cutover's rollback included).
# The watcher (patch15, noevia#3094) is a plain `bash -c` child, no setsid: its pid is fixed from the fork on, so KILL by
# pid reaches it at every stage of its start. It waits for the deadline with `read -t` on a FIFO whose only writer is this
# call, which closes it the moment the command ends: a watcher that has not started yet reads end-of-file and exits
# without signalling anything; it is KILLed and reaped by pid besides. (A deadline reached in the same instant as the
# command's own end is the one case left; then it signals the just-ended pid at its deadline, as any timeout would.)
KIT_BOUND_WATCH='read -r -t "$1" _; [ $? -gt 128 ] || exit 0; echo t > "$3"; d(){ local c; for c in $(pgrep -P "$1"); do d "$c"; echo "$c"; done; }; t=$(d "$2"); kill -TERM -- -"$2" "$2" $t; read -r -t 5 _; kill -KILL -- -"$2" "$2" $t; exit 0'
KIT_BOUND_LEFT=$(mktemp -u /tmp/kit-bound-left.XXXXXXXX); KIT_BOUND_W=; KIT_BOUND_F=  # name only: created by >> if a survivor is ever recorded (noevia PB25 kit: no temp file per source)
# _kit_real_sleep <seconds>: wall-clock sleep for process reaping/stopping (never hijacked by a fake clock sleep on PATH).
_kit_real_sleep() { if [ -x /bin/sleep ]; then /bin/sleep "$1"; elif [ -x /usr/bin/sleep ]; then /usr/bin/sleep "$1"; else sleep "$1"; fi; }
# kit_bound_reap <pid> <seconds>: reaps the child once it has ended; 1 (and no wait) if it still runs at the deadline.
kit_bound_reap() { local i; for i in $(seq 1 $(($2 * 10))); do [ "$(kit_bound_alive "$1")" = 0 ] && { wait "$1" 2>/dev/null || true; return 0; }; _kit_real_sleep 0.1; done; return 1; }
# kit_bound_disarm <watcher>: KILL by pid, reaped within 10 s (else reported), dropped from KIT_BOUND_W.
kit_bound_disarm() { { kill -KILL "$1"; kit_bound_reap "$1" 10; } 2>/dev/null || echo "bound_watch_unreaped pid=$1" >&2; KIT_BOUND_W=${KIT_BOUND_W// $1/}; }
kit_bound() {
  local s p w f z q r d= rc=0 n; s=$1; shift; f=$(mktemp); z=$(mktemp -u /tmp/kit-bound-fence.XXXXXXXX)
  mkfifo -m 600 "$z" && exec {q}<>"$z" {r}<"$z" && rm -f "$z" || { rm -f "$z" "$f"; echo "bound_error=fence call=$1" >&2; return 125; }
  KIT_BOUND_F="$KIT_BOUND_F $f"
  # In a subshell (command substitution) nothing else would stop the command on a TERM/INT to the group (noevia#3094).
  [ "$BASHPID" = "$$" ] || { trap 'set +e; kit_bound_stop; exit 143' TERM; trap 'set +e; kit_bound_stop; exit 130' INT; }
  setsid -w "$@" 5>&- 7>&- 8>&- {q}>&- {r}<&- & p=$!
  bash -c "$KIT_BOUND_WATCH" kit_bound_watch "$s" "$p" "$f" <&$r >/dev/null 2>&1 5>&- 7>&- 8>&- {q}>&- {r}<&- & w=$!
  KIT_BOUND_W="$KIT_BOUND_W $w"; exec {r}<&-
  wait -n -p d "$p" "$w" || rc=$?
  if [ "$d" = "$p" ] && [ ! -s "$f" ]; then exec {q}>&-; q=; kit_bound_disarm "$w"; [ -s "$f" ] || { rm -f "$f"; KIT_BOUND_F=${KIT_BOUND_F// $f/}; return "$rc"; }; fi
  # The deadline passed: the watcher finishes its KILL (it ends 5 s after its TERM), then the call has 10 s to end.
  [ "$d" = "$w" ] || kit_bound_reap "$w" 10 || true
  [ -z "$q" ] || exec {q}>&-; KIT_BOUND_W=${KIT_BOUND_W// $w/}
  kill -KILL -- -"$p" 2>/dev/null || true
  [ "$d" = "$p" ] || kit_bound_reap "$p" 10 || echo "bound_unreaped pid=$p state=$(awk '{sub(/^.*\) /,""); print $1}' /proc/$p/stat 2>/dev/null)" >&2
  rm -f "$f"; KIT_BOUND_F=${KIT_BOUND_F// $f/}; echo "bound_timeout=${s}s call=$1 ${2:-}" >&2
  n=$(kit_bound_alive $(pgrep -g "$p" 2>/dev/null || true)); [ "$n" = 0 ] || { echo "$p" >> "$KIT_BOUND_LEFT"; echo "bound_survivors=$n pgid=$p (outlived KILL; reported, never waited for)" >&2; }
  return 124
}
# kit_bound_stop (noevia#3094): a signal handler's first step, before anything that changes state. Every live background
# child of this shell (only kit_bound starts those: the bounded command and its watcher) and every group a timed-out call
# left alive: a child not yet leading its own group is still starting (forked, setsid not done) and gets KILL at once, so
# its command never starts; every group gets TERM with every process below it, KILL 5 s later. Only what has ended is
# reaped (noevia#3085: nothing is waited for without a deadline; at most about 11 s). Watchers (patch15) are KILLed by pid
# first and not counted as jobs. Prints interrupt_cleanup jobs=<n> below=<b> left=<m> starting=<s> watchers=<w> and returns
# 1 if any outlived KILL. Nothing to stop: silent, 0.
kit_bound_uniq() { printf '%s\n' "$@" | sort -un | tr '\n' ' '; }
kit_bound_desc() { local c; for c in $(pgrep -P "$1" 2>/dev/null || true); do kit_bound_desc "$c"; echo "$c"; done; }
kit_bound_alive() { local p n=0 st; for p in "$@"; do st=$(awk '{sub(/^.*\) /,""); print $1}' /proc/$p/stat 2>/dev/null) || continue; [ -n "$st" ] && [ "$st" != Z ] && n=$((n+1)); done; echo $n; }
kit_bound_stop() {
  local j g= s= t= a p i n wn=0 kw=
  j=$(jobs -p 2>/dev/null) || j=
  for p in $j; do [ "$(kit_bound_alive "$p")" = 0 ] && continue
    case " $KIT_BOUND_W " in *" $p "*) kill -KILL "$p" 2>/dev/null; wn=$((wn+1)); kw="$kw $p"; continue;; esac
    if [ "$(awk '{sub(/^.*\) /,""); print $3}' /proc/$p/stat 2>/dev/null)" = "$p" ]; then g="$g $p"; else s="$s $p"; fi; done
  if [ -s "$KIT_BOUND_LEFT" ]; then for p in $(sort -u "$KIT_BOUND_LEFT"); do [ -z "$(pgrep -g "$p" 2>/dev/null || true)" ] || g="$g $p"; done; fi
  for p in $kw; do kit_bound_reap "$p" 2 2>/dev/null || true; done; KIT_BOUND_W=
  if [ -n "${KIT_BOUND_F:-}" ]; then rm -f $KIT_BOUND_F 2>/dev/null || true; KIT_BOUND_F=; fi
  [ -n "$g$s" ] || return 0
  g=$(kit_bound_uniq $g); s=$(kit_bound_uniq $s)
  for p in $s; do t="$t $(kit_bound_desc "$p" | tr '\n' ' ')"; kill -KILL "$p" 2>/dev/null; kill -KILL -- -"$p" 2>/dev/null; done
  for p in $g; do t="$t $(kit_bound_desc "$p" | tr '\n' ' ') $(pgrep -g "$p" 2>/dev/null | tr '\n' ' ')"; done
  t=$(kit_bound_uniq $t); a=$(kit_bound_uniq $g $s $t)
  for p in $g; do kill -TERM -- -"$p" 2>/dev/null; done; kill -TERM $g $t 2>/dev/null
  for i in $(seq 1 50); do [ "$(kit_bound_alive $a)" = 0 ] && break; _kit_real_sleep 0.1; done
  for p in $g $s; do kill -KILL -- -"$p" 2>/dev/null; done; kill -KILL $g $s $t 2>/dev/null
  for i in $(seq 1 50); do [ "$(kit_bound_alive $a)" = 0 ] && break; _kit_real_sleep 0.1; done
  for p in $g $s; do [ "$(kit_bound_alive "$p")" = 0 ] && { wait "$p" 2>/dev/null || true; }; done
  n=$(kit_bound_alive $a)
  echo "interrupt_cleanup jobs=$(wc -w <<<"$g $s") below=$(( $(wc -w <<<"$a") - $(wc -w <<<"$g $s") )) left=$n starting=$(wc -w <<<"$s") watchers=$wn $(date -u +%TZ)"; [ "$n" = 0 ]
}

# Every key a kit.conf may hold (one kit.conf serves every script of a release kit; README.md describes each).
KIT_CONF_KEYS="APPDATA FW_HOOK FW_LIST_FILE COMPOSE_DIR PROJECT FLIPS_DIR GATE MIN_AVAILABLE_MEM_KIB WEB EGRESS WEB_URL WEB_ANCHOR_KEY WEB_VERSION WEB_IMAGE RELEASE_ID RELEASE_VERSION ROLLBACK_VERSION ROLLBACK_IMAGE RELEASE_KEYS PREFLIGHT_FILES TARGET_TREE DIARY DIARY_VERSION DIARY_IMAGE DIARY_OLD_TAG DIARY_OLD_IMAGE DIARY_STATE DIARY_FLIPS_DIR BACKUP_ROOT DIARY_BACKUP_PREFIX DIARY_HEALTH_URL WEB_STATE NOEVIA_WEB_UID WEB_HARDENING_MODE"
# kit_conf <file>: reads KEY=VALUE lines of a kit.conf (never sourced: no shell runs from it) into
# CONF_<KEY> variables. Blank lines and # comments are skipped; an unknown key, a repeated key or a value with a
# character outside [A-Za-z0-9_./:@+,-] is refused, so a path or id can never carry a command.
kit_conf() {
  local file=$1 line k v allowed=" $KIT_CONF_KEYS " seen=" "
  for k in $KIT_CONF_KEYS; do unset "CONF_$k"; done   # nothing from the caller's environment counts as configuration
  [ -f "$file" ] || { echo "kit_error=conf_missing:$file"; return 1; }
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in '' | '#'*) continue ;; esac
    [[ "$line" =~ ^([A-Z][A-Z0-9_]*)=([A-Za-z0-9_./:@+,-]*)$ ]] || { echo "kit_error=conf_line_unreadable"; return 1; }
    k=${BASH_REMATCH[1]}; v=${BASH_REMATCH[2]}
    [[ "$allowed" == *" $k "* ]] || { echo "kit_error=conf_key_unknown:$k"; return 1; }
    [[ "$seen" != *" $k "* ]] || { echo "kit_error=conf_key_repeated:$k"; return 1; }
    seen="$seen$k "
    printf -v "CONF_$k" '%s' "$v"
  done <"$file"
  kit_homes_guard || return 1
  return 0
}

# kit_homes_guard (contract §13 of the CLI runner): before any kit step, the kit's own scripts are scanned; a script
# that would delete, recreate, re-format or chown the encrypted CLI homes (image, mount point, key), or remove Compose
# volumes, refuses the run (kit_error=cli_homes_unsafe, naming file:line). The scanner ships beside lib.sh; a kit
# without it refuses too.
kit_homes_guard() {
  local d out f files=()
  d=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd) || { echo "kit_error=cli_homes_guard_dir"; return 1; }
  [ -f "$d/check-cli-homes.sh" ] || { echo "kit_error=cli_homes_check_missing"; return 1; }
  for f in "$d"/*.sh; do [ "${f##*/}" = check-cli-homes.sh ] || files+=("$f"); done
  out=$(bash "$d/check-cli-homes.sh" scan "${files[@]}") || { echo "kit_error=cli_homes_unsafe"; grep '^cli_homes_unsafe=' <<<"$out"; return 1; }
  return 0
}

# kit_window_override: true only when KIT_WINDOW_INBOX (the agents inbox; default ~/noevia-work/agents/inbox.md) holds a line that
# starts with a timestamp and then exactly "Overseer: QUIET WINDOW LIFTED <today UTC date>" (today only; any other author
# prefix or date does not count). Logs "window override: inbox line <n>" and returns 0; otherwise returns 1.
kit_window_override() {
  local f=${KIT_WINDOW_INBOX:-$HOME/noevia-work/agents/inbox.md} d n
  [ -r "$f" ] || return 1
  d=$(date -u +%Y-%m-%d)
  n=$(grep -nE "^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:]+Z Overseer: QUIET WINDOW LIFTED $d\$" "$f" | tail -1 | cut -d: -f1)
  [ -n "$n" ] || return 1
  echo "window override: inbox line $n"
  return 0
}

# kit_clock <forward|rollback>: no kit step inside the nightly backup window (04:00-04:30 America/New_York); forward
# steps also never 08:00-09:30Z (the host's maintenance window). Prints <prefix>_error=... and returns 1 inside one.
kit_clock() {
  local hm u
  hm=$(TZ=America/New_York date +%H%M)
  if ((10#$hm >= 400 && 10#$hm < 430)); then echo "${KIT_PREFIX:-kit}_error=window_new_york_$hm"; return 1; fi
  [ "$1" = rollback ] && return 0
  u=$(date -u +%H%M)
  if ((10#$u >= 800 && 10#$u < 930)); then
    kit_window_override && return 0
    echo "${KIT_PREFIX:-kit}_error=window_utc_$u"; return 1
  fi
  return 0
}

# kit_running <name...>: how many shell processes run one of these kit scripts: the shell's script argument (its first
# argument that is not an option; never a `-c` command string) has one of these base names. An editor, a pager or a
# process whose command line merely mentions a name is not counted.
kit_running() {
  ps -eo args | awk -v names=" $* " '$1 ~ /(^|\/)(ba|da)?sh$/ {
    for (i = 2; i <= NF; i++) { if ($i == "-c") next; if ($i == "-o" || $i == "+o" || $i == "-O" || $i == "+O" || $i == "--rcfile" || $i == "--init-file") { i++; continue } if ($i !~ /^[-+]/) break }
    if (i > NF) next; b = $i; sub(/^.*\//, "", b); if (index(names, " " b " ")) n++
  } END { print n + 0 }'
}
# kit_proc_script <pid> (#3081): basename of the shell script <pid> is running, matching kit_running's option rules
# (argv[0] must be a shell, -c is refused, shell option arguments are skipped). Returns 1 with no output otherwise.
kit_proc_script() {
  local pid=${1:-}
  [[ "$pid" =~ ^[1-9][0-9]*$ ]] && [ -r "/proc/$pid/cmdline" ] || return 1
  tr '\0' '\n' <"/proc/$pid/cmdline" | awk '
    NR == 1 { if ($0 !~ /(^|\/)(ba|da)?sh$/) exit 1; next }
    skip { skip = 0; next }
    $0 == "-c" { exit 1 }
    $0 == "-o" || $0 == "+o" || $0 == "-O" || $0 == "+O" || $0 == "--rcfile" || $0 == "--init-file" { skip = 1; next }
    $0 == "--" { endopts = 1; next }
    !endopts && $0 ~ /^[-+]/ { next }
    { sub(/^.*\//, ""); print; found = 1; exit 0 }
    END { if (!found) exit 1 }
  '
}

# .env helpers. env_get <file> <key>: the value of the first KEY= line, or '-' when there is none.
env_get() { awk -v k="$2" 'index($0, k "=") == 1 { print substr($0, length(k) + 2); f = 1; exit } END { if (!f) print "-" }' "$1"; }
# env_get_norm <file> <key> (#3559): value of the last KEY=... assignment (`export ` prefix allowed), normalised like
# Docker Compose + standalone.rs: strip trailing CR, trim outer whitespace, strip one matched pair of outer single or
# double quotes, then trim inner whitespace/CR. Prints "-" when absent.
env_get_norm() {
  awk -v k="$2" "$KIT_AWK_KV"'{
    if (!kv($0) || SEP != "=" || K != k) next
    v = V
    sub(/\r$/, "", v)
    sub(/^[ \t\r]+/, "", v); sub(/[ \t\r]+$/, "", v)
    n = length(v); q = substr(v, 1, 1)
    if (n >= 2 && (q == "\"" || q == "\x27") && substr(v, n, 1) == q) {
      v = substr(v, 2, n - 2)
      sub(/^[ \t\r]+/, "", v); sub(/[ \t\r]+$/, "", v)
    }
    last = v; f = 1
  } END { print f ? last : "-" }' "$1"
}
# env_put <file> <key> <value|-> : the file with KEY's line replaced (or appended, or removed for '-'), on stdout.
env_put() {
  if [ "$3" = - ]; then awk -v k="$2" 'index($0, k "=") != 1' "$1"
  elif [ "$(env_get "$1" "$2")" = - ]; then cat "$1"; printf '%s=%s\n' "$2" "$3"
  else awk -v k="$2" -v v="$3" 'index($0, k "=") == 1 { print k "=" v; next } { print }' "$1"; fi
}
# Rollback readers (#3213): a rollback must be able to remove a KEY line in ANY form the loader reads, never only a clean
# `KEY=value` at column 0. A KEY line is: optional indent, optional `export` and blanks, KEY, optional blanks, `=` (the same
# reading as kit_env_held). A comment (`# KEY=1`) is never one. env_get/env_put stay the strict forward-flip readers.
# #3214: Compose's .env parser (compose-go dotenv, checked on v2.40.3 and v5.6.1) also reads the YAML-style `KEY: value`, so a
# KEY line separates at the FIRST `=` or `:` (KIT_AWK_KV, shared by every reader below and by the guards).
KIT_AWK_KV='function kv(line,   l, i, j, s) { l = line; sub(/^[ \t]+/, "", l); sub(/^export[ \t]+/, "", l)
  i = index(l, "="); j = index(l, ":"); s = (i > 0 && (j == 0 || i < j)) ? i : j; if (s < 2) return 0
  K = substr(l, 1, s - 1); sub(/[ \t]+$/, "", K); V = substr(l, s + 1); SEP = substr(l, s, 1); return 1 }'
# env_key_count <file|-> <key>: how many KEY lines the file has, in any form.
env_key_count() { awk -v k="$2" "$KIT_AWK_KV"'{ if (kv($0) && K == k) n++ } END { print n + 0 }' "$1"; }
# env_drop <file> <key>: the file without any KEY line, on stdout (every other line byte for byte).
env_drop() { awk -v k="$2" "$KIT_AWK_KV"'{ if (kv($0) && K == k) next; print }' "$1"; }
# env_roll_old <file> <key>: the value of the first KEY line, read as a rollback label: blanks, a CR and one pair of quotes taken
# off, an empty value as <empty>, a value of "-" as <dash>, anything outside printable ASCII as ?. Returns 1 (prints nothing)
# when the file has no KEY line.
env_roll_old() { awk -v k="$2" "$KIT_AWK_KV"'{ if (!kv($0) || K != k) next
  v = V; sub(/\r$/, "", v); sub(/^[ \t]+/, "", v); sub(/[ \t]+$/, "", v); n = length(v); q = substr(v, 1, 1)
  if (n >= 2 && (q == "\"" || q == "\x27") && substr(v, n, 1) == q) v = substr(v, 2, n - 2)
  if (v == "") v = "<empty>"; else if (v == "-") v = "<dash>"
  gsub(/[^ -~]/, "?", v); print v; f = 1; exit } END { exit !f }' "$1"; }
# env_keys_differing <a> <b>: key names whose lines differ between two .env files (sorted, one per line; a line that is
# not KEY=... is reported as (non-key-line)). Never prints a value.
env_keys_differing() {
  diff <(LC_ALL=C sort "$1") <(LC_ALL=C sort "$2") | grep -E '^[<>]' \
    | sed -E 's/^[<>] ([A-Za-z_][A-Za-z0-9_]*)=.*/\1/; t; s/^[<>] .*/(non-key-line)/' | LC_ALL=C sort -u || true
}

# Held switches (#3200): keys that must not be set in the live .env until their flip is approved (held-switches.txt).
# kit_held_keys [file]: the key names of the table, one per line (default: held-switches.txt beside this file, or
# KIT_HELD_SWITCHES). Fails (returns 1) when the table is missing, empty, unreadable or lacks its final newline: a guard
# without its table must refuse, never pass.
kit_held_keys() {
  local f=${1:-${KIT_HELD_SWITCHES:-$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/held-switches.txt}} k n=0
  [ -f "$f" ] && [ -r "$f" ] && [ -z "$(tail -c1 "$f")" ] || return 1
  while read -r k _ || [ -n "$k" ]; do
    case "$k" in '' | '#'*) continue ;; esac
    [[ "$k" =~ ^[A-Z][A-Z0-9_]*$ ]] || return 1
    echo "$k"; n=$((n + 1))
  done <"$f"
  [ "$n" -gt 0 ]
}
# #3214: the value a switch reaches the container with comes from three places, and the guards read all three:
#   the .env (KEY=value, and the `KEY: value` form Compose's dotenv parser also reads),
#   the operator's shell (Compose's ${KEY:-} interpolation prefers an exported KEY over the .env; this process's environment
#   is the one the kit's own `up` runs in, so a guard sees what that recreate would see; `printenv`, exported variables only),
#   the Compose files (docker-compose.yml and docker-compose.override.yml: `KEY: value` / `- KEY=value` in any service).
# kit_kv_sources <env-file> <keys> [compose-file...]: one "<source>\t<key>\t<value>" line per assignment of one of the keys
# (space separated); source is env (`=` form), env: (`:` form), shell or compose:<file name>. A Compose line that only passes
# the key through (`KEY: ${KEY:-}`, `${KEY}`, `$KEY`, `${KEY:?...}`, `- KEY`, `KEY:` with no value) adds nothing: its value is
# the .env's or the shell's, read above; `${KEY:-default}` adds the default; any other `$` reference, or a key name on a line
# that is neither form (a flow mapping, a block scalar), adds the line as it is: never a value a row allows, so it is refused.
# Values never leave the lib: callers print key names only. Returns 1 when the .env or a Compose file cannot be read.
kit_kv_sources() {
  local env=$1 keys=$2 k v f; shift 2
  kit_env_readable "$env" || return 1
  for f in "$@"; do [ -f "$f" ] && [ -r "$f" ] || return 1; done
  awk -v keys="$keys" "$KIT_AWK_KV"'BEGIN { n = split(keys, a, " "); for (i = 1; i <= n; i++) want[a[i]] = 1 }
    { if (kv($0) && (K in want)) printf "%s\t%s\t%s\n", (SEP == ":" ? "env:" : "env"), K, V }' "$env" || return 1
  for k in $keys; do v=$(printenv "$k") && printf 'shell\t%s\t%s\n' "$k" "$v"; done
  for f in "$@"; do
    awk -v keys="$keys" -v src="compose:${f##*/}" '
      BEGIN { n = split(keys, a, " "); for (i = 1; i <= n; i++) want[a[i]] = 1 }
      function trim(x) { sub(/^[ \t]+/, "", x); sub(/[ \t\r]+$/, "", x); return x }
      function unq(x,   q, m) { m = length(x); q = substr(x, 1, 1)
        if (m >= 2 && (q == "\"" || q == "\x27") && substr(x, m, 1) == q) return substr(x, 2, m - 2)
        sub(/[ \t]+#.*$/, "", x); return x }
      function emit(k, v,   r, d) { v = trim(v)
        if (v == "" || v == "~" || v == "null") return
        if (v == "$" k || v == "${" k "}") return
        r = "^\\$\\{" k "(:?[-?])"
        if (match(v, r) && substr(v, length(v)) == "}") {
          d = substr(v, RLENGTH + 1, length(v) - RLENGTH - 1); if (substr(v, RLENGTH, 1) == "?" || d == "") return
          if (index(d, "}") == 0) { printf "%s\t%s\t%s\n", src, k, d; return } }
        printf "%s\t%s\t%s\n", src, k, v }
      function word(line, k,   p, c, b, e) { while ((p = index(line, k)) > 0) {
          b = substr(line, p - 1, 1); e = substr(line, p + length(k), 1)
          if ((p == 1 || b !~ /[A-Za-z0-9_]/) && e !~ /[A-Za-z0-9_]/) return 1
          line = substr(line, p + length(k)) } return 0 }
      { l = $0; t = trim(l); if (t == "" || substr(t, 1, 1) == "#") next
        if (match(t, /^-[ \t]+/)) { it = unq(trim(substr(t, RLENGTH + 1))); i = index(it, "=")
          k = (i > 0) ? substr(it, 1, i - 1) : it; k = trim(k)
          if (k in want) { if (i > 0) emit(k, unq(trim(substr(it, i + 1)))); next } }
        else if (match(t, /^["\x27]?[A-Za-z_][A-Za-z0-9_]*["\x27]?[ \t]*:([ \t]|$)/)) { h = substr(t, 1, RLENGTH); k = h
          sub(/[ \t]*:([ \t]|$)$/, "", k); gsub(/["\x27]/, "", k)
          if (k in want) { emit(k, unq(trim(substr(t, RLENGTH + 1)))); next } }
        s = t; gsub(/\$\{[^}]*\}/, "", s); gsub(/\$[A-Za-z_][A-Za-z0-9_]*/, "", s)
        for (k in want) if (word(s, k)) printf "%s\t%s\t%s\n", src, k, "$unparsed:" t }' "$f" || return 1
  done
  return 0
}
# kit_compose_files <dir-of-the-script> [compose-file...]: the Compose files a guard reads, one per line. Given files are read as
# they are (each must exist). Otherwise the Compose project of KIT_COMPOSE_DIR, or of kit.conf's COMPOSE_DIR beside the script, or the
# live default (/boot/config/plugins/compose.manager/projects/Cowork): its docker-compose.yml (required) and, when present, its
# docker-compose.override.yml. Prints compose_unknown or compose_unreadable and returns 1 when it cannot name them.
kit_compose_files() {
  local here=$1 d f; shift
  if [ $# -gt 0 ]; then for f in "$@"; do [ -f "$f" ] && [ -r "$f" ] || { echo compose_unreadable; return 1; }; echo "$f"; done; return 0; fi
  if [ -n "${KIT_COMPOSE_DIR:-}" ]; then d=$KIT_COMPOSE_DIR
  elif [ -f "$here/kit.conf" ]; then kit_conf "$here/kit.conf" >/dev/null || { echo compose_unknown; return 1; }
    d=${CONF_COMPOSE_DIR:-/boot/config/plugins/compose.manager/projects/Cowork}
  elif [ -f /boot/config/plugins/compose.manager/projects/Cowork/docker-compose.yml ]; then d=/boot/config/plugins/compose.manager/projects/Cowork
  else echo compose_unknown; return 1; fi
  [ -f "$d/docker-compose.yml" ] && [ -r "$d/docker-compose.yml" ] || { echo compose_unreadable; return 1; }
  [ ! -e "$d/docker-compose.override.yml" ] || { [ -f "$d/docker-compose.override.yml" ] && [ -r "$d/docker-compose.override.yml" ]; } || { echo compose_unreadable; return 1; }
  echo "$d/docker-compose.yml"
  [ ! -e "$d/docker-compose.override.yml" ] || echo "$d/docker-compose.override.yml"
}
# kit_env_held <env-file> [table] [compose-file...]: the held keys the .env, the shell or the Compose files carry, space separated,
# key names only (never a value). Carried = an assignment (kit_kv_sources) whose value is not empty after the quotes and spaces are
# taken off. Prints nothing when clean. Returns 1 when the table, the .env or a Compose file cannot be read.
kit_env_held() {
  local env=$1 tbl=${2:-} keys; shift; [ $# -gt 0 ] && shift
  keys=$(kit_held_keys "$tbl" | tr '\n' ' ') && [ -n "$keys" ] || return 1
  _kit_held_rows "$env" "$keys" "$@" | awk -F '\t' '!($2 in s) { s[$2] = 1; printf "%s ", $2 }'
  return "${PIPESTATUS[0]}"
}
# kit_env_held_where: as kit_env_held, but "<key>@<source>" for every source that carries it (names only).
kit_env_held_where() {
  local env=$1 tbl=${2:-} keys; shift; [ $# -gt 0 ] && shift
  keys=$(kit_held_keys "$tbl" | tr '\n' ' ') && [ -n "$keys" ] || return 1
  _kit_held_rows "$env" "$keys" "$@" | awk -F '\t' '!(($2 "@" $1) in s) { s[$2 "@" $1] = 1; o = o $2 "@" $1 " " } END { sub(/ $/, "", o); print o }'
  return "${PIPESTATUS[0]}"
}
_kit_held_rows() { local rows; rows=$(kit_kv_sources "$@") || return 1
  [ -z "$rows" ] || awk -F '\t' '{ v = $3; for (i = 4; i <= NF; i++) v = v "\t" $i; gsub(/["\x27 \t\r]/, "", v); if (v != "") print }' <<<"$rows"; }
# kit_is_held <key> [table]: 0 when the key is in the table (a table that cannot be read counts as held).
kit_is_held() { local keys; keys=$(kit_held_keys "${2:-}") || return 0; [[ $'\n'"$keys"$'\n' == *$'\n'"$1"$'\n'* ]]; }

# The dry-run gate (#2632): a DRY run records a digest of exactly what the real run would write; the real run needs that
# digest's first 12 characters in CONFIRM_DRY, from a DRY at least 60 and at most 3600 seconds old, over byte-identical
# inputs; a confirmation works once. So a dry run and the real run can never be chained in one command line: somebody
# has to read the dry run and come back. Only removals (rollbacks to absent) do without it. The ages are fixed (no
# environment override).
KIT_DRY_MIN_AGE=60; KIT_DRY_MAX_AGE=3600
kit_digest() { cat "$@" | sha256sum | cut -c1-64; }
kit_dry_record() {  # kit_dry_record <state dir> <scope> <digest>
  install -d -m 0700 "$1/dry"; printf '%s %s\n' "$(kit_epoch)" "$3" >"$1/dry/$2"
  echo "DRY recorded at $(kit_now): to run it for real, read the diff above, wait at least $KIT_DRY_MIN_AGE s, then run the same command again with CONFIRM_DRY=${3:0:12} in front (valid for $KIT_DRY_MAX_AGE s while nothing changes)"
}
kit_dry_check() {  # kit_dry_check <state dir> <scope> <digest>: returns 0 when a matching, aged DRY exists
  local f="$1/dry/$2" at dg age
  [ -n "${CONFIRM_DRY:-}" ] || { echo "${KIT_PREFIX:-kit}_error=dry_run_first (run with DRY=1, read it, then CONFIRM_DRY=<digest>)"; return 1; }
  [ -f "$f" ] || { echo "${KIT_PREFIX:-kit}_error=no_dry_run_recorded"; return 1; }
  read -r at dg <"$f" || true
  # #2903: the record's time is a number of seconds, or the record is refused (no arithmetic on what a hand edit left).
  [[ "$at" =~ ^[0-9]{1,12}$ ]] || { echo "${KIT_PREFIX:-kit}_error=dry_record_unreadable (run DRY=1 again)"; return 1; }
  at=$((10#$at))
  [ "$dg" = "$3" ] && [ "${CONFIRM_DRY}" = "${3:0:12}" ] || { echo "${KIT_PREFIX:-kit}_error=dry_run_digest_differs (the files changed since the DRY, or another command): run DRY=1 again"; return 1; }
  age=$(($(kit_epoch) - at))
  [ "$age" -ge "$KIT_DRY_MIN_AGE" ] || { echo "${KIT_PREFIX:-kit}_error=dry_run_too_recent_${age}s (read it first; at least $KIT_DRY_MIN_AGE s)"; return 1; }
  [ "$age" -le "$KIT_DRY_MAX_AGE" ] || { echo "${KIT_PREFIX:-kit}_error=dry_run_too_old_${age}s"; return 1; }
  rm -f "$f"; return 0
}

# Strict switch values (#3208): a web switch is 1 (or the value its row allows) or EMPTY/absent. Any other reading (0, true,
# on, " 1", "1" in quotes) is refused, never read as off: an operator who wrote it believes the switch is on.
# kit_env_bad_values <env-file> [web-switches.txt]: the web-switches.txt keys the .env gives a non-empty value that does not
# match the key's row pattern (a `0`, explicit off, is also accepted on a ^1$ row unless the key is held: held keys refuse any
# value; every line of the key counts, not only the first; `export ` prefix allowed), space separated,
# key names only, never a value. Returns 1 when the .env or the table cannot be read (callers refuse).
kit_env_bad_values() { _kit_bad_values keys "$@"; }
# kit_env_bad_values_where: as kit_env_bad_values, but "<key>@<source>" (#3214: env, env:, shell, compose:<file>), names only.
kit_env_bad_values_where() { _kit_bad_values where "$@"; }
_kit_bad_values() {
  local mode=$1 env=$2 tbl=${3:-${KIT_WEB_SWITCHES:-$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/web-switches.txt}} k re side _x v pat src rows out=" "
  shift 2; [ $# -gt 0 ] && shift
  local -A pats=()
  [ -r "$env" ] && [ -f "$tbl" ] && [ -r "$tbl" ] && [ -z "$(tail -c1 "$tbl")" ] || return 1
  while read -r k re side _x; do
    case "$k" in '' | '#'*) continue ;; esac
    [[ "$k" =~ ^[A-Z][A-Z0-9_]*$ && "$re" == ^*$ ]] || return 1
    pats[$k]=$re
  done <"$tbl"
  [ "${#pats[@]}" -gt 0 ] || return 1
  rows=$(kit_kv_sources "$env" "${!pats[*]}" "$@") || return 1
  while IFS=$'\t' read -r src k v; do
    [ -n "$k" ] || continue
    pat=${pats[$k]-}; [ -n "$pat" ] || continue
    v=${v%$'\r'}
    # #3214: the `KEY: value` form is read by Compose but by none of the kit's forward readers: any value in it is refused.
    if [ "$src" = env: ]; then [[ "$v" =~ ^[[:blank:]]*$ ]] && continue
    else [ -z "$v" ] || [[ "$v" =~ $pat ]] || { [ "$pat" = '^1$' ] && [ "$v" = 0 ] && ! kit_is_held "$k"; } && continue; fi
    [ "$mode" = where ] && k="$k@$src"
    [[ "$out" == *" $k "* ]] || out="$out$k "
  done <<<"$rows"
  out=${out# }; echo "${out% }"
}

# Switch dependencies (PB23): a dependent switch that is ON needs its required switch exactly at the required value (1 unless the row names
# another; both are read by Compose, the last assignment of a key wins). One row per pair: "<dependent> <required> [<value>]"; add rows here,
# with a test in tests/test-web-kit.sh.
#   NOEVIA_RUST_CHAT_BRIDGES implies CHAT_SAVES, and its usage half (tool-used, usage) needs core's NOEVIA_RUST_USAGE_WRITES=1 beside it so
#   usage.json keeps one writer pairing (rs#723, chat_saves.rs): a front with BRIDGES=1 and USAGE_WRITES unset would split the usage records.
#   CODE_ENGINE_RELAY_PORT starts Core's Node relay listener whenever NOEVIA_RUST_CODE_RELAY is not 1 (core code-machine.cjs:203
#   startEngineRelayFromEnv); a port-only state lands on "Node relay ON" instead of today's "no relay". Both keys must flip and roll back
#   together in one recreate via switch.sh --pair / rollback-switch.sh <K1> <K2> (PB24).
#   NOEVIA_RUST_CODE_RELAY_LOCAL (noevia#2122) sends Code on this machine through that relay: without it the front refuses those tasks.
#   NOEVIA_RUST_ADMISSION_AUTHORITY (rs#732, #3295) decides admission on the Rust latch: it is only proven with NOEVIA_RUST_ADMISSION_LATCH=rust
#   already on (flip the latch first; roll the authority back first).
#   NOEVIA_RUST_CHAT_FENCE (rs#727 + core#430) moves fence ownership: only with NOEVIA_RUST_TURN_FENCE=1 (web-switches.txt PB23 note).
#   NOEVIA_GATEWAY=1 (config.rs, gateway.rs): the front refuses to start without the inference gate (MODEL_MANAGER_KIND=llamacpp) and the agent
#   lane secret INFERENCE_GATE_AGENT_TOKEN (the 2026-12-11 canary died in 1 s on web_up_failed). A required value of `*` means any non-blank
#   value: the row proves the key is SET, never reads or prints it (names only).
kit_switch_requires() {
  printf '%s\n' \
    "NOEVIA_RUST_CHAT_BRIDGES NOEVIA_RUST_USAGE_WRITES" \
    "CODE_ENGINE_RELAY_PORT NOEVIA_RUST_CODE_RELAY" \
    "NOEVIA_RUST_CODE_RELAY_LOCAL NOEVIA_RUST_CODE_RELAY" \
    "NOEVIA_RUST_ADMISSION_AUTHORITY NOEVIA_RUST_ADMISSION_LATCH rust" \
    "NOEVIA_RUST_CHAT_FENCE NOEVIA_RUST_TURN_FENCE" \
    "NOEVIA_RUST_BUDGET_AUTO NOEVIA_RUST_INFERENCE_BUDGET" \
    "NOEVIA_GATEWAY MODEL_MANAGER_KIND llamacpp" \
    "NOEVIA_GATEWAY INFERENCE_GATE_AGENT_TOKEN *" \
    "NOEVIA_RUST_STORAGE_TOOLS NOEVIA_RUST_MCP_CALLS" \
    "NOEVIA_FEATURE_AI_SLOTS NOEVIA_FEATURE_AI_PROVIDERS" \
    "NOEVIA_FEATURE_CLI_TURNS NOEVIA_FEATURE_CLI_SIGN_IN" \
    "NOEVIA_FEATURE_SIGN_IN_HISTORY NOEVIA_FEATURE_CLI_TURNS" \
    "NOEVIA_DIARY_TAINT_SCOPE NOEVIA_HERMES_DIARY_BRIDGE" \
    "NOEVIA_DIARY_PERSISTENT_GRANT NOEVIA_DIARY_TAINT_SCOPE token" \
    "NOEVIA_RUST_FILES_CONTEXT NOEVIA_RUST_RETRIEVAL *" \
    "NOEVIA_NOVIE_DOOR NOEVIA_NOVIE_DOOR_ACCOUNT *" \
    "NOEVIA_NOVIE_DOOR NOEVIA_NOVIE_DOOR_BIND *" \
    "NOEVIA_NOVIE_DOOR NOEVIA_NOVIE_DOOR_CLIENT *" \
    "NOEVIA_NOVIE_DOOR NOEVIA_NOVIE_DOOR_CERT_FILE *" \
    "NOEVIA_NOVIE_DOOR NOEVIA_NOVIE_DOOR_KEY_FILE *" \
    "NOEVIA_NOVIE_DOOR NOEVIA_NOVIE_DOOR_HER_KEY_FILE *"
}
# Coupled rollback pairs (sbstndalton/noevia#3333): rolling back either key via rollback-switch.sh
# automatically adds the partner when present in .env or web override so a coupled port-only state
# (CODE_ENGINE_RELAY_PORT set without NOEVIA_RUST_CODE_RELAY=1 -> Node relay ON) is never left behind.
kit_rollback_pairs() {
  printf '%s\n' \
    "NOEVIA_RUST_CODE_RELAY CODE_ENGINE_RELAY_PORT"
}
# kit_env_last <env-file> <key>: the value of the key's last assignment (`export ` prefix, spaces and quotes allowed), empty when absent.
kit_env_last() {
  awk -v k="$2" "$KIT_AWK_KV"'{ if (!kv($0) || K != k) next
    v = V; gsub(/["\x27 \t\r]/, "", v); last = v } END { print last }' "$1"
}
# kit_env_dep_gaps <env-file> [KEY NEW ...]: the dependencies the .env breaks, "<dependent>><required>" space separated, key names only, never a value.
# With KEY NEW pairs the .env is read as if every KEY were set to its NEW ('-' = absent): the state a single or paired flip would leave. A dependent
# counts as ON for any value but empty and 0 (fail closed: the strict-value check refuses the typos); the required key must be exactly its row's value
# (1 by default). Returns 1 when
# the .env cannot be read or virtual arguments are malformed.
kit_env_dep_gaps() {
  local env=$1 d r want dv rv out="" i
  shift
  [ -r "$env" ] && [ $(( $# % 2 )) = 0 ] || return 1
  local -a vks=("$@")
  while read -r d r want; do
    [ -n "$d" ] || continue
    dv=$(kit_env_last "$env" "$d")
    rv=$(kit_env_last "$env" "$r")
    i=0
    while [ $((i + 1)) -lt "${#vks[@]}" ]; do
      if [ "${vks[$i]}" = "$d" ]; then dv=${vks[$((i + 1))]}; [ "$dv" != - ] || dv=; fi
      if [ "${vks[$i]}" = "$r" ]; then rv=${vks[$((i + 1))]}; [ "$rv" != - ] || rv=; fi
      i=$((i + 2))
    done
    case "$dv" in '' | 0) continue ;; esac
    if [ "${want:-1}" = "*" ]; then [ -n "$rv" ] || out="$out$d>$r "; else [ "$rv" = "${want:-1}" ] || out="$out$d>$r "; fi
  done < <(kit_switch_requires)
  echo "${out% }"
}

# Compose override lines of one service's environment list (`      KEY: ${KEY:-}`).
ovr_line() { printf '      %s: ${%s:-}' "$1" "$1"; }
# ovr_block <file> <service>: the lines of that service's block (top-level service keys are indented two spaces).
ovr_block() { awk -v s="$2:" '/^  [A-Za-z0-9_-]+:/ { cur = $1 } cur == s' "$1"; }
# ovr_drop <file> <service> <key>: the file without KEY's switch line in that service's block, on stdout.
ovr_drop() { awk -v s="$2:" -v l="$(ovr_line "$3")" '/^  [A-Za-z0-9_-]+:/ { cur = $1 } !(cur == s && $0 == l)' "$1"; }

# The Diary switches: the four DIARY_RUST_* keys and the native leaf selectors (*_IMPL). diary-switch.sh accepts only
# these; rollback-diary.sh removes all of them when the image goes back (#2636).
diary_leaves() { echo DIARY_CORPUS_WRITE_IMPL DIARY_CORPUS_PARSE_IMPL DIARY_CORPUS_BACKEND_IMPL DIARY_SCORE_GAP_IMPL DIARY_TEMPORAL_FOCUS_IMPL DIARY_ENTITY_FOCUS_IMPL DIARY_INDEX_TRANSFORM_IMPL DIARY_STORAGE_BACKOFF_IMPL DIARY_BACKUP_IMPL DIARY_BACKUP_FORMAT_IMPL WORKSPACE_EXPORT_IMPL WORKSPACE_IMPORT_APPLY_IMPL WORKSPACE_RULES_IMPL WORKSPACE_RESTORE_VERIFY_IMPL; }
# Diary S3-S6 (noevia-diary index_support / workspace_ops / legacy_storage / standalone): strict ^1$, read by the Rust process (S6: by entrypoint.sh).
diary_native_keys() { echo DIARY_RUST_INDEX_SUPPORT DIARY_RUST_WORKSPACE_OPS DIARY_RUST_LEGACY_STORAGE DIARY_RUST_STANDALONE; }
diary_switch_keys() { echo DIARY_MAIN DIARY_RUST_CONFIG DIARY_RUST_EMBEDDING DIARY_RUST_RECOVERY DIARY_RUST_EXCHANGE DIARY_RUST_ANSWER DIARY_RUST_INDEX DIARY_RUST_ROUTES DIARY_RUST_WRITES "$(diary_native_keys)" "$(diary_leaves)"; }
# diary_legacy_owners <web users dir> <Diary users dir> <DIARY_LEGACY_USER_ID value or ->: how many legacy Diary owners there are
# (#3483, #3559): accounts whose web workspace has migration.json (the front then sends X-Cowork-Legacy-Owner) or the
# DIARY_LEGACY_USER_ID account, whose Diary tenant directory has no managed-diary.active marker. Note (#3559 N3): this kit
# checks only managed-diary.active, whereas noevia-diary (legacy_storage::is_managed_tenant_root) treats a tenant as managed
# when either managed-diary.active exists or managed-diary.db has meta.active='1'. That difference fails in the safe
# direction: the kit may over-refuse a tenant the Diary already treats as managed, and never under-refuses a legacy owner.
# Normalises the DIARY_LEGACY_USER_ID argument (strips CR, outer whitespace, one matched outer quote pair, inner whitespace,
# and lowercases) to match Docker Compose + standalone.rs::legacy_owner_startup_refusal. Prints the count, never an id;
# returns 1 (and prints nothing) when the web users directory cannot be listed, so a wrong path is never read as "none".
diary_legacy_owners() {
  local web=$1 diary=$2 legacy=${3:-} d u n=0 seen=" "
  [ -d "$web" ] && [ -r "$web" ] && [ -x "$web" ] || return 1
  legacy=$(LEGACY_RAW="$legacy" awk 'BEGIN {
    v = ENVIRON["LEGACY_RAW"]
    sub(/\r$/, "", v)
    sub(/^[ \t\r]+/, "", v); sub(/[ \t\r]+$/, "", v)
    n = length(v); q = substr(v, 1, 1)
    if (n >= 2 && (q == "\"" || q == "\x27") && substr(v, n, 1) == q) {
      v = substr(v, 2, n - 2)
      sub(/^[ \t\r]+/, "", v); sub(/[ \t\r]+$/, "", v)
    }
    printf "%s", tolower(v)
  }')
  for d in "$web"/*/; do
    [ -d "$d" ] || continue
    u=$(basename -- "$d"); u=$(printf '%s' "$u" | tr 'A-F' 'a-f')
    [[ "$u" =~ ^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$ ]] || continue
    [ -e "$d/migration.json" ] || continue
    [ -e "$diary/$u/managed-diary.active" ] && continue
    [[ "$seen" == *" $u "* ]] || { seen="$seen$u "; n=$((n + 1)); }
  done
  if [[ "$legacy" =~ ^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$ ]] && [ ! -e "$diary/$legacy/managed-diary.active" ] \
    && [[ "$seen" != *" $legacy "* ]]; then n=$((n + 1)); fi
  echo "$n"
}
# kit_env_readable <env-file>: 0 when the file exists and can be read (#3255: an unreadable .env is never read as "not set").
kit_env_readable() { [ -f "$1" ] && [ -r "$1" ]; }
# Diary switch dependencies (#3252, #3254): the forward checks of diary-switch.sh as a table. One row per pair:
# "<dependent>[=<value>] <required> <value|*>": the dependent (any value but empty and 0, or exactly <value>) needs the required key at
# exactly <value> (* = any value but empty and 0). Add rows here, with a forward check in diary-switch.sh and a test in tests/test-diary-kit.sh.
diary_switch_requires() {
  printf '%s\n' \
    "DIARY_RUST_CONFIG DIARY_MAIN rust" \
    "DIARY_RUST_EMBEDDING DIARY_MAIN rust" \
    "DIARY_RUST_RECOVERY DIARY_MAIN rust" \
    "DIARY_RUST_RECOVERY DIARY_RUST_EMBEDDING on" \
    "DIARY_RUST_RECOVERY DIARY_RUST_WRITES *" \
    "DIARY_RUST_EXCHANGE DIARY_MAIN rust" \
    "DIARY_RUST_EXCHANGE DIARY_RUST_RECOVERY on" \
    "DIARY_RUST_STANDALONE DIARY_MAIN rust" \
    "DIARY_RUST_INDEX=on DIARY_RUST_WRITES *"
}
# diary_env_dep_gaps <env-file>: the Diary dependencies the .env breaks, "<dependent>><required>" space separated, key names only, never a
# value (values read as Compose does: the last assignment, quotes and blanks off). The S3-S5 native keys also need a Rust Diary process
# (DIARY_MAIN=rust, DIARY_RUST_STANDALONE=1, or ANSWER/INDEX/ROUTES/WRITES set): "<key>>rust_process". Returns 1 when the .env cannot be read.
diary_env_dep_gaps() {
  local env=$1 d dw r want dv rv out="" k rp=0
  kit_env_readable "$env" || return 1
  while read -r d r want; do
    [ -n "$d" ] || continue
    dw=; case "$d" in *=*) dw=${d#*=}; d=${d%%=*} ;; esac
    dv=$(kit_env_last "$env" "$d"); rv=$(kit_env_last "$env" "$r")
    case "$dv" in '' | 0) continue ;; esac
    [ -z "$dw" ] || [ "$dv" = "$dw" ] || continue
    if [ "$want" = '*' ]; then case "$rv" in '' | 0) out="$out$d>$r " ;; esac
    elif [ "$rv" != "$want" ]; then out="$out$d>$r "; fi
  done < <(diary_switch_requires)
  [ "$(kit_env_last "$env" DIARY_MAIN)" = rust ] && rp=1; [ "$(kit_env_last "$env" DIARY_RUST_STANDALONE)" = 1 ] && rp=1
  for k in DIARY_RUST_ANSWER DIARY_RUST_INDEX DIARY_RUST_ROUTES DIARY_RUST_WRITES; do case "$(kit_env_last "$env" "$k")" in '' | 0) ;; *) rp=1 ;; esac; done
  if [ $rp = 0 ]; then for k in DIARY_RUST_INDEX_SUPPORT DIARY_RUST_WORKSPACE_OPS DIARY_RUST_LEGACY_STORAGE; do
    case "$(kit_env_last "$env" "$k")" in '' | 0) ;; *) out="$out$k>rust_process " ;; esac; done; fi
  echo "${out% }"
}

# diary_idle <container>: no write or exchange in the last 3 minutes besides the web's storage-backup posts, and between
# two of those posts (the web posts about every 2 minutes: the last one 10-80 s ago, or none in 150 s).
# Fails closed: a log that cannot be read is never idle.
diary_idle() { local w last age l3 l150
  l3=$(docker logs --since 3m "$1" 2>&1) && l150=$(docker logs --timestamps --since 150s "$1" 2>&1) || { echo "idle check: the Diary log could not be read"; return 1; }
  w=$(grep -E '"(POST|PUT|DELETE|PATCH) /' <<<"$l3" | grep -vc 'POST /api/storage-backup' || true)
  last=$(grep 'POST /api/storage-backup' <<<"$l150" | tail -1 | cut -d' ' -f1)
  age=999; [ -z "$last" ] || age=$(( $(kit_epoch) - $(date -u -d "$last" +%s) ))
  echo "idle check: diary_writes3m=$w last_backup_post_age=${age}s"; [ "$w" = 0 ] && [ "$age" -ge 10 ] && { [ "$age" -le 80 ] || [ "$age" = 999 ]; }; }
# kit_diary_copy <backup dir> <diary flips dir>: the directory that holds a Diary stop-backup's plain copy
# (state-diary/) and its manifests. Before noevia#3586 that is the backup directory itself; since #3586 the backup on
# the backup disk holds only the encrypted archive and B/ssd-copy.path, which names <diary flips dir>/copies/<same name>
# on the SSD (the same disk as the live data). Prints the directory, or returns 1 (no copy that rollback can use).
kit_diary_copy() {
  local b=$1 df=$2 p
  if [ -f "$b/manifest-stop.sha" ]; then echo "$b"; return 0; fi
  [ -f "$b/ssd-copy.path" ] || return 1
  p=$(head -n 1 "$b/ssd-copy.path")
  [[ "$p" == "$df/copies/"* && "$p" != *..* && "$p" != *[[:space:]]* ]] && [ -d "$p" ] && [ ! -L "$p" ] || return 1
  [ "$(basename -- "$p")" = "$(basename -- "$b")" ] && [ -f "$p/manifest-stop.sha" ] || return 1
  echo "$p"
}
# diary_manifest <dir> <out-prefix>: names, types, modes, sizes and sha256 of a Diary data tree (never contents).
diary_manifest() {
  (cd "$1" && find . -printf '%y %m %s %P\n' | LC_ALL=C sort -k4 >"$2.ls" && find . -type f -print0 | LC_ALL=C sort -z | xargs -0r sha256sum >"$2.sha")
}

# Which side of a release reads a web switch (#2808, #2686): web-switches.txt's third column, front | core | both. It is
# checked against CODE lines only (kit_code_lines: no comment line or block, no trailing // comment, nothing from a Rust
# file's first top-level #[cfg(test)] mod on, as the assembler's code_body reads) and never a test file:
#   front  rs/bins/noevia-server/src and rs/crates/*/src, *.rs, without tests.rs files and tests/ directories, the key
#          as a string literal ("KEY"); other binaries (bins/web-supervisor, bins/noevia-diary, ...) do not count.
#   core   core/server, *.cjs *.js *.mjs, without *.test.* / *.spec.* files and test(s)/ directories, the key as a
#          string literal ('KEY', "KEY", `KEY`) or a property (env.KEY, process.env.KEY).
#   supervisor  noevia/build/web-supervisor.sh of the tree (#3201): the web container's own start script, which reads
#          NOEVIA_RUST_SUPERVISOR and NOEVIA_RUST_SUPERVISOR_ACK before the front or Core exist. The key must stand as a
#          whole word on a code line (kit_sh_code_lines: no comment line, no trailing # comment); NOEVIA_X_NODE or
#          NOEVIA_X_ACK never counts as NOEVIA_X. A tree without that file reads nothing.
# kit_code_lines <file> [js]: the code lines of a file (js: ' and ` quote strings too, for the trailing-comment cut).
# Callers read its whole output (grep >/dev/null, never grep -q): an early exit would fail the pipe under pipefail.
kit_code_lines() {
  [ -f "$1" ] || return 0
  awk -v js="${2:-0}" '
    function cut(l,   i, c, q, o) { q = ""; o = ""
      for (i = 1; i <= length(l); i++) { c = substr(l, i, 1)
        if (q != "") { o = o c; if (c == "\\") { i++; o = o substr(l, i, 1) } else if (c == q) q = ""; continue }
        if (c == "\"" || (js && (c == "\x27" || c == "`"))) { q = c; o = o c; continue }
        if (c == "/" && substr(l, i + 1, 1) == "/") break
        o = o c }
      return o }
    # a top-level test module ends the file; a declared one (`mod x;`, its own file) is only skipped (kit_rs_test_file)
    function testmod(l) { if (cut(l) ~ /;[ \t]*$/) return 1; exit }
    block { if (index($0, "*/")) block = 0; next }
    /^#\[cfg\(test\)\]/ { r = $0; sub(/^#\[cfg\(test\)\][ \t]*/, "", r)
      if (r ~ /^(pub(\([a-z]+\))? )?mod[ \t]/) { testmod(r); next } if (r == "") { pend = 1; next } }
    pend && /^[ \t]*#\[/ { next }
    pend { pend = 0; if ($0 ~ /^(pub(\([a-z]+\))? )?mod[ \t]/) { testmod($0); next } }
    { line = $0; sub(/^[ \t]+/, "", line) }
    line ~ /^\/\// { next }
    line ~ /^\/\*/ { if (!index(line, "*/")) block = 1; next }
    { print cut($0) }
  ' "$1"
}
# kit_sh_code_lines <file>: the code lines of a shell script: no comment line and no trailing ` #` comment outside quotes.
kit_sh_code_lines() {
  [ -f "$1" ] || return 0
  awk '
    function cut(l,   i, c, q, o) { q = ""; o = ""
      for (i = 1; i <= length(l); i++) { c = substr(l, i, 1)
        if (q != "") { o = o c; if (c == "\\" && q == "\"") { i++; o = o substr(l, i, 1) } else if (c == q) q = ""; continue }
        if (c == "\"" || c == "\x27") { q = c; o = o c; continue }
        if (c == "#" && (i == 1 || substr(l, i - 1, 1) ~ /[ \t;|&(]/)) break
        o = o c }
      return o }
    { line = $0; sub(/^[ \t]+/, "", line) }
    line ~ /^#/ { next }
    { print cut($0) }
  ' "$1"
}
# kit_rs_test_file <file>: 0 when the Rust file is a module its parent declares under #[cfg(test)] (`mod x;` in
# lib.rs/main.rs/mod.rs beside it, or in the <dir>.rs whose module directory holds it; attributes may come between).
kit_rs_test_file() { local f=$1 d n p
  case "$f" in */mod.rs) d=${f%/mod.rs}; n=${d##*/}; d=${d%/*} ;; *) d=${f%/*}; n=${f##*/}; n=${n%.rs} ;; esac
  [[ "$n" =~ ^[A-Za-z0-9_]+$ ]] || return 1
  for p in "$d/lib.rs" "$d/main.rs" "$d/mod.rs" "$d.rs"; do
    [ -f "$p" ] && [ "$p" != "$f" ] || continue
    awk -v n="$n" 'BEGIN { m = "^[ \t]*(pub(\\([a-z]+\\))? )?mod[ \t]+" n "[ \t]*;([ \t]*//.*)?$" }
      /^[ \t]*#\[cfg\(test\)\]/ { r = $0; sub(/^[ \t]*#\[cfg\(test\)\][ \t]*/, "", r); if (r ~ m) { f = 1; exit } if (r == "") pend = 1; next }
      pend && /^[ \t]*#\[/ { next }
      pend { pend = 0; if ($0 ~ m) { f = 1; exit } }
      END { exit !f }' "$p" && return 0
  done; return 1; }
# kit_side_reads <tree> <key> <front|core>: 0 when a code line of that side of the tree reads KEY (see above).
kit_side_reads() {
  local t=$1 k=$2 f
  [[ "$k" =~ ^[A-Z][A-Z0-9_]*$ ]] || return 1
  case "$3" in
    front) while IFS= read -r -d '' f; do ! kit_rs_test_file "$t/$f" || continue; kit_code_lines "$t/$f" 0 | grep -F -- "\"$k\"" >/dev/null && return 0
           done < <(cd "$t" 2>/dev/null && find rs/bins/noevia-server/src rs/crates/*/src -type f -name '*.rs' ! -name tests.rs ! -path '*/tests/*' -print0 2>/dev/null | xargs -0r grep -lZF -- "$k" 2>/dev/null) ;;
    supervisor) [[ "$k" =~ ^[A-Z][A-Z0-9_]*$ ]] && kit_sh_code_lines "$t/noevia/build/web-supervisor.sh" | grep -E -- "(^|[^A-Za-z0-9_])$k([^A-Za-z0-9_]|\$)" >/dev/null && return 0 ;;
    core)  while IFS= read -r -d '' f; do kit_code_lines "$t/$f" 1 | grep -E -- "[\"'\`]$k[\"'\`]|(^|[^A-Za-z0-9_\$])env\\??\\.$k([^A-Za-z0-9_\$]|\$)" >/dev/null && return 0
           done < <(cd "$t" 2>/dev/null && find core/server -type f \( -name '*.cjs' -o -name '*.js' -o -name '*.mjs' \) ! -name '*.test.*' ! -name '*.spec.*' ! -path '*/test/*' ! -path '*/tests/*' ! -path '*/__tests__/*' ! -path '*/node_modules/*' -print0 2>/dev/null | xargs -0r grep -lZF -- "$k" 2>/dev/null) ;;
  esac
  return 1
}
# kit_reads_sides <tree> <key>: which sides read KEY: front, core, both, supervisor or none; a supervisor key that the
# front or Core also read is named with both (supervisor+front, supervisor+core, supervisor+both), which no row declares.
kit_reads_sides() { local fr=0 co=0 su=0 r; kit_side_reads "$1" "$2" front && fr=1; kit_side_reads "$1" "$2" core && co=1; kit_side_reads "$1" "$2" supervisor && su=1
  case "$fr$co" in 11) r=both ;; 10) r=front ;; 01) r=core ;; *) r= ;; esac
  case "$su:$r" in 0:) echo none ;; 0:*) echo "$r" ;; 1:) echo supervisor ;; *) echo "supervisor+$r" ;; esac; }
# kit_reads <tree> <key> <front|core|both|supervisor>: 0 when every side named reads KEY (an unknown side never does).
kit_reads() { case "$3" in front | core | supervisor) kit_side_reads "$1" "$2" "$3" ;; both) kit_side_reads "$1" "$2" front && kit_side_reads "$1" "$2" core ;; *) return 1 ;; esac; }
# kit_row_holds <tree> <switch-code.txt> <key>: every switch-code.txt row of KEY holds in the tree: the file is there and,
# when the row names a string, one of its code lines carries it.
kit_row_holds() { local k p s js
  while read -r k p s || [ -n "$k" ]; do
    case "$k" in '' | '#'*) continue ;; esac; [ "$k" = "$3" ] || continue
    [ -f "$1/$p" ] || return 1; [ -n "$s" ] || continue
    js=0; case "$p" in *.cjs | *.js | *.mjs) js=1 ;; esac
    kit_code_lines "$1/$p" "$js" | grep -F -- "$s" >/dev/null || return 1
  done <"$2"; return 0; }

# kit_fwr <hook> <web> <list command...> (patch15/16, noevia#3116): up.sh's MODELHOST hook empties the web allow-list before every
# web recreate and refills it from the running web after (allow-web); an up that fails or is interrupted in between leaves it
# empty. kit_fwv: the list (<list command>) holds exactly the running web's addresses (none = web not running = not
# verified). kit_fwr: else the hook's allow-web (bounded), checked again; one line allow_list=verified|reconciled|NOT_RECONCILED.
# patch19 (noevia#3116): the list is checked with or without the hook; a missing hook cannot reconcile, so a list that does
# not hold the running web is NOT_RECONCILED (rc 1); a list that does is verified, reported with hook=MISSING:<path>.
# patch20 (noevia#3116): kit_fwv compares complete managed rules, not source addresses: every rule line of the list (all but
# the chain's own -N line) is exactly one "-A NOEVIA_MS02_WEB -s <address>/32 -j ACCEPT" per running web address (the hook's
# allow-web form); a wrong action, another match, an extra or a duplicate rule is not verified.
kit_fwips() { kit_bound 15 docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$1" | tr ' ' '\n' | grep . | LC_ALL=C sort; }
kit_fwrules() { awk 'NF{print "-A NOEVIA_MS02_WEB -s "$1"/32 -j ACCEPT"}' | LC_ALL=C sort; }
kit_fwv() { local w=$1 l a; shift; l=$(kit_bound 15 "$@") || return 1; a=$(kit_fwips "$w") || return 1; [ -n "$a" ] && [ "$(grep -vx -e '-N NOEVIA_MS02_WEB' <<<"$l" | grep . | LC_ALL=C sort)" = "$(kit_fwrules <<<"$a")" ]; }
kit_fwr() { local fw=$1 w=$2 a=verified rc=0 h=; shift 2; [ -f "$fw" ] || h=" hook=MISSING:$fw"
  if ! kit_fwv "$w" "$@"; then
    if [ -n "$h" ]; then a="NOT_RECONCILED hook_missing=1 manual_recovery_required=1 (restore $fw; once web runs: bash $fw allow-web)"
    else a=reconciled; kit_bound 60 bash "$fw" allow-web || rc=$?; kit_fwv "$w" "$@" || a="NOT_RECONCILED rc=$rc manual_recovery_required=1 (once web runs: bash $fw allow-web)"; fi; fi
  echo "allow_list=$a rules=$(kit_bound 15 "$@" 2>/dev/null | grep -c '^-A ' || true)$h $(date -u +%TZ)"; [ "${a%% *}" != NOT_RECONCILED ]; }

# kit_quiet <project> <service> <since-epoch> <deadline-s> (patch16, noevia#3094): KILL ends a client, not a request it already
# sent; the daemon finishes that one (a stop runs out its grace period, then KILL; create, start, rename, remove complete).
# Before a rollback writes, the service's containers must be quiescent: none restarting or being removed; the longest stop
# timeout of them (unset = 10 s) + 20 s passed since <since> (when the interrupted call was stopped: no request can be sent
# after it); no lifecycle event (create start kill die stop destroy rename restart pause unpause oom update; exec and health
# events do not count) for 20 s, after a kill event for the stop timeout + 10 s; the same state snapshot (id, status, start,
# finish) for 20 s. Every docker call bounded; a failed read is not quiet. Prints forward_quiescent=yes|NO; 1 at the deadline
# (at least the stop timeout + 60 s). The event log is best effort (the daemon keeps only recent events); the wait from
# <since> does not depend on it. StopTimeout through index/with: docker inspect gives Config as a map without the key when
# it is unset (a plain {{.Config.StopTimeout}} then fails; found by r10 sa-rb attempt 1).
kit_quiet() {
  local P=$1 S=$2 s0=$3 dl=$4 t0 now l x= ev tl la st need ps= pt why= n=0
  t0=$(kit_epoch); pt=$t0
  while :; do now=$(kit_epoch); n=$((n+1)); x=; why=
    if l=$(kit_bound 15 docker ps -aq --no-trunc --filter "label=com.docker.compose.project=$P" --filter "label=com.docker.compose.service=$S"); then
      x=; [ -z "$l" ] || x=$(kit_bound 15 docker inspect --format '{{.Id}} {{.State.Status}} {{.State.StartedAt}} {{.State.FinishedAt}} {{with index .Config "StopTimeout"}}{{.}}{{else}}-{{end}}' $l) || why=inspect_failed
    else why=ps_failed; fi
    st=$(awk '{v=$5; if (v !~ /^[0-9]+$/) v=10; if (v>m) m=v} END{print (m>0?m:10)}' <<<"$x")
    [ $dl -ge $((st + 60)) ] || dl=$((st + 60))
    [ "$x" = "$ps" ] || { ps=$x; pt=$now; }
    if [ -z "$why" ]; then ev=$(kit_bound 15 docker events --since $((s0 - 900)) --until "$now" --filter type=container --filter "label=com.docker.compose.project=$P" --filter "label=com.docker.compose.service=$S" --format '{{.Time}} {{.Action}}') || why=events_failed; fi
    if [ -z "$why" ]; then
      read -r tl la < <(awk '{a=$2; sub(/:.*/,"",a)} a ~ /^(create|start|kill|die|stop|destroy|rename|restart|pause|unpause|oom|update)$/ {t=$1; b=a} END{print (t==""?0:t)" "(b==""?"none":b)}' <<<"$ev")
      need=20; [ "$la" != kill ] || need=$((st + 10))
      if awk '$2=="restarting"||$2=="removing"{f=1} END{exit !f}' <<<"$x"; then why=transitional
      elif [ $((now - s0)) -lt $((st + 20)) ]; then why=stop_timeout_window
      elif [ $((now - tl)) -lt $need ]; then why=recent_event_$la
      elif [ $((now - pt)) -lt 20 ]; then why=state_changed
      else echo "forward_quiescent=yes service=$S containers=$(grep -c . <<<"$x") stop_timeout=${st}s since_stop=$((now - s0))s last_event=$la@$((now - tl))s_ago checks=$n at=$now $(date -u +%TZ)"; return 0; fi
    fi
    [ $((now - t0)) -lt $dl ] || { echo "forward_quiescent=NO reason=$why service=$S waited=$((now - t0))s checks=$n at=$now $(date -u +%TZ) (nothing written)"; return 1; }
    sleep 2
  done
}

# kit_fw_exit <rc> (patch17 fw_exit, noevia#3312/#3317): the EXIT-trap allow-list reconcile of rendered rollback-web.sh,
# moved here so the kit tests run the real code, not a copy. Uses the caller's FWX (1 = this run recreated web, reconcile
# once), PROJ, WEB, FWH, FWL (list command array) and QS (when the interrupted call was stopped). On a failing exit it first
# waits (kit_quiet, 180 s) until the web service is quiescent, then reconciles anyway; a failed reconcile turns rc 0 into 1.
# Rendered kits keep their inline fw_exit byte-identical until a render replaces it with: fw_exit() { kit_fw_exit "$@"; }
kit_fw_exit() { local rc=$1; [ "$FWX" = 1 ] || return $rc; FWX=0; trap '' TERM INT; set +e
  if [ "$rc" != 0 ]; then echo "allow_list_check rc=$rc: first until the web service is quiescent (a request this run's stopped recreate already sent may still run in the daemon) $(kit_now)"
    kit_quiet "$PROJ" web "${QS:-$(kit_epoch)}" 180 || echo "allow_list_trust=NO reason=forward_not_quiescent manual_recovery_required=1 (reconciled anyway: check again once the web service has settled)"; fi
  kit_fwr "$FWH" "$WEB" "${FWL[@]}" || { [ "$rc" != 0 ] || rc=1; }; return $rc; }

# Legacy retired port-switch keys that older qual/diag-full renders still strip under SW=unset.
_kit_legacy_port_switches() {
  printf '%s\n' AUTOTUNE_RUNNER_IMPL NOEVIA_RUST_KIWIX_TOOLS NOEVIA_RUST_EMBEDDING_ADMIN NOEVIA_RUST_BROWSER NOEVIA_RUST_CURRENT_TIME NOEVIA_RUST_INAPP_WRITES NOEVIA_RUST_COWORK
}

# _kit_web_switch_keys <web-switches.txt>: the valid switch keys of the table; fails closed (1, no output) if the
# table is not a readable regular file or yields no key (a regex built from legacy keys alone is never a pass).
_kit_web_switch_keys() {
  local ws=${1:-} k
  [ -f "$ws" ] && [ -r "$ws" ] || return 1
  k=$(awk '!/^[[:space:]]*(#|$)/ {print $1}' "$ws" | grep -E '^[A-Z0-9_]+$') || true
  [ -n "$k" ] || return 1
  printf '%s\n' "$k"
}

# kit_switch_swk_port <web-switches.txt>:
# Derive the port-switch regex (web-switches.txt keys plus legacy retired port keys) used by qual.sh and
# diag-full.sh under SW=unset. Fails closed if web-switches.txt is unreadable or has no keys.
kit_switch_swk_port() {
  local ws=${1:?web-switches.txt} swk wk
  wk=$(_kit_web_switch_keys "$ws") || return 1
  swk=$(
    {
      printf '%s\n' "$wk"
      _kit_legacy_port_switches
    } | grep -E '^[A-Z0-9_]+$' | LC_ALL=C sort -u | paste -sd'|' -
  )
  [ -n "$swk" ] || return 1
  printf '%s\n' "$swk"
}

# kit_switch_swk [--with-legacy] <web-switches.txt> [env-file] [extra-switches-file] (noevia#3313, PB25):
# Derive the extended-regex SWK allow-list dynamically from web-switches.txt plus any live switch keys in
# <env-file> / <extra-switches-file> (e.g. prop/switches.txt), so NOEVIA_RUST_NODE_PRESENCE_EAGER,
# NOEVIA_RUST_ADMISSION_LATCH, NOEVIA_RUST_LOAD_REFUSAL, and future live switches are never silently missed
# by switchset.sh, qual.sh, diag-full.sh, or port4.sh. Fails closed if web-switches.txt is unreadable or has no keys and
# filters both env-file and extra-switches-file to known switch key prefixes (never values or secrets).
kit_switch_swk() {
  local with_legacy=0
  if [ "${1:-}" = --with-legacy ]; then with_legacy=1; shift; fi
  local ws=${1:?web-switches.txt} envf=${2:-} extra=${3:-} swk wk
  wk=$(_kit_web_switch_keys "$ws") || return 1
  swk=$(
    {
      printf '%s\n' "$wk"
      if [ "$with_legacy" = 1 ]; then _kit_legacy_port_switches; fi
      if [ -n "$envf" ] && [ -r "$envf" ]; then
        grep -E '^(export[[:space:]]+)?(NOEVIA_(RUST|CHAT|CODE)_[A-Z0-9_]+|AUTOTUNE_RUNNER_IMPL|CODE_ENGINE_RELAY_PORT)=' "$envf" \
          | sed -E 's/^export[[:space:]]+//' | cut -d= -f1 || true
      fi
      if [ -n "$extra" ] && [ -r "$extra" ]; then
        grep -E '^(NOEVIA_(RUST|CHAT|CODE)_[A-Z0-9_]+|AUTOTUNE_RUNNER_IMPL|CODE_ENGINE_RELAY_PORT)=' "$extra" | cut -d= -f1 || true
      fi
    } | grep -E '^[A-Z0-9_]+$' | LC_ALL=C sort -u | paste -sd'|' -
  )
  [ -n "$swk" ] || return 1
  printf '%s\n' "$swk"
}

# Single source of truth for the release readiness and cutover available-memory floor (#3078).
# 10 GiB = 10485760 KiB; override per release only via MIN_AVAILABLE_MEM_KIB in kit.conf.
KIT_MIN_MEM_AVAILABLE_KIB=10485760

# kit_mem_floor_kib [kit.conf]: prints the approved available-memory floor in KiB; fails closed on invalid config.
kit_mem_floor_kib() {
  local conf=${1:-} v
  if [ -n "$conf" ]; then
    v=$(kit_conf "$conf" >/dev/null && printf '%s' "${CONF_MIN_AVAILABLE_MEM_KIB:-$KIT_MIN_MEM_AVAILABLE_KIB}") || return 1
  else
    v=${CONF_MIN_AVAILABLE_MEM_KIB:-$KIT_MIN_MEM_AVAILABLE_KIB}
  fi
  [[ "$v" =~ ^[1-9][0-9]*$ ]] || { echo "mem_floor_error=invalid_floor" >&2; return 1; }
  printf '%s\n' "$v"
}

# kit_mem_available_kib [meminfo-path]: prints MemAvailable in KiB from /proc/meminfo (or path); fails closed if unreadable.
kit_mem_available_kib() {
  local mi=${1:-/proc/meminfo} v
  [ -f "$mi" ] && [ -r "$mi" ] || return 1
  v=$(awk '$1 == "MemAvailable:" && $2 ~ /^[0-9]+$/ && (NF == 2 || $3 == "kB") { print $2; found = 1; exit } END { if (!found) exit 1 }' "$mi" 2>/dev/null) || return 1
  [[ "$v" =~ ^[0-9]+$ ]] || return 1
  printf '%s\n' "$v"
}

# kit_check_mem_floor [stage] [kit.conf] [meminfo-path]: checks MemAvailable >= approved floor (#3078).
# Exit 0 at/above floor, 2 below floor, 3 unreadable meminfo or invalid floor. Never prints secrets.
kit_check_mem_floor() {
  local stage=${1:-readiness} conf=${2:-} mi=${3:-/proc/meminfo} floor avail
  floor=$(kit_mem_floor_kib "$conf" 2>/dev/null) || { echo "mem_floor=REFUSED stage=$stage reason=floor_unreadable"; return 3; }
  avail=$(kit_mem_available_kib "$mi" 2>/dev/null) || { echo "mem_floor=REFUSED stage=$stage reason=meminfo_unreadable floor_kib=$floor"; return 3; }
  if [ "$avail" -ge "$floor" ]; then
    echo "mem_floor=ok stage=$stage avail_kib=$avail floor_kib=$floor"
    return 0
  fi
  echo "mem_floor=FAIL stage=$stage avail_kib=$avail floor_kib=$floor"
  return 2
}

# kit_cutover_diagnostics <backup-dir> <web-container> <project> <key-dir> [timeout-s] (#3085):
# Bounded, best-effort post-commit diagnostics for a cutover's rollback() handler. Every runtime call runs under kit_bound
# so a stalled container runtime cannot hang recovery before rollback-web.sh starts. Repeats any bound_timeout /
# bound_survivors / bound_unreaped lines from up-web.out and models-check.out as call_report lines. Never prints key contents.
kit_cutover_diagnostics() {
  local bdir=$1 web=$2 proj=$3 kd=$4 t=${5:-30} c=${KIT_ROLLBACK_BOUND_CAP:-} l out_insp rc
  [[ "$t" =~ ^[1-9][0-9]*$ ]] || t=30
  [[ "$c" =~ ^[1-9][0-9]*$ ]] && [ "$c" -lt "$t" ] && t=$c
  rc=0
  if l=$(kit_bound "$t" docker ps -aq); then
    if [ -z "$l" ]; then : >"$bdir/identity-failed.txt"
    else
      if out_insp=$(kit_bound "$t" docker inspect --format '{{.Name}} {{.Id}} {{.Image}} {{.State.StartedAt}} {{.State.Status}} {{.RestartCount}} {{index .Config.Labels "com.docker.compose.project"}}' $l 2>&1); then
        awk -v p="$proj" '$7 == p || index($1, "/" p "-") == 1' <<<"$out_insp" | cut -d' ' -f1-6 | sort >"$bdir/identity-failed.txt"
      else
        rc=$?; printf '%s\n' "$out_insp" >"$bdir/identity-failed.txt"
      fi
    fi
  else rc=$?; fi
  [ "$rc" = 0 ] || echo "diag_identity_failed rc=$rc"
  rc=0; kit_bound "$t" docker logs --tail 400 "$web" >"$bdir/web-failed.log" 2>&1 || rc=$?
  [ "$rc" = 0 ] || echo "diag_web_logs_failed rc=$rc"
  rc=0; kit_bound "$t" bash -c 'cd "$1" && find . -printf "%P\t%y\t%U:%G\t%m\t%n\t%s\n" | LC_ALL=C sort' kdstat "$kd" >"$bdir/keydir-failed.stat" 2>&1 || rc=$?
  [ "$rc" = 0 ] || echo "diag_keydir_failed rc=$rc"
  grep -hE '^bound_(timeout|survivors|unreaped)' "$bdir/up-web.out" "$bdir/models-check.out" 2>/dev/null | sed 's/^/call_report /' | cut -c1-200 || true
  return 0
}
