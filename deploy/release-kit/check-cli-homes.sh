#!/usr/bin/env bash
# The CLI homes are never touched by a release (contract §13). The kit, the cutover and the rollback scripts must never
# delete, recreate, re-format, move or chown the encrypted homes (its image, its mount point, its key), and never remove
# Compose volumes. This check REFUSES a run that would.
#
#   check-cli-homes.sh scan <script>...       exit 1 naming file:line when a script would (real comments are skipped: a `#` that
#                                             is unquoted and starts a word; a backslash continuation is one command)
#   check-cli-homes.sh snapshot <state-file>  record the image, mount point and key (device:inode, owner, mode); once the
#                                             image exists, first run the host's cli-homes.sh backup-check (refuses on failure)
#   check-cli-homes.sh verify <state-file>    exit 1 when any of them is gone, replaced, re-owned or re-moded since
#
# lib.sh kit_conf runs `scan` over the kit's own scripts before any kit step; cutover-run.sh runs `scan` on itself and
# `snapshot` before / `verify` after its recreate. Paths: CLI_HOMES_IMG, CLI_HOMES_MNT, CLI_HOMES_KEY (as
# deploy/cli-runner/cli-homes.sh); a missing path is recorded as missing (the profile may be off), and must stay so.
# Exit: 0 ok, 1 refused, 64 usage.
set -uo pipefail
IMG=${CLI_HOMES_IMG:-/mnt/docker/appdata/cowork/cli-homes.img}
MNT=${CLI_HOMES_MNT:-/mnt/docker/appdata/cowork/cli-homes}
KEY=${CLI_HOMES_KEY:-/mnt/docker/noevia-secrets/cli-homes.key}
# A line that names the homes, its image or its key, or the variables that hold them.
NAMES='cli-homes|CLI_HOMES|noevia-cli-homes|noevia-secrets'
# What such a line must never do to them.
VERBS='(^|[^A-Za-z0-9_.-])(rm|rmdir|unlink|mv|shred|truncate|dd|chown|chgrp|chmod|setfacl|chattr|install|mkdir|cp|rsync|tar|mkfs(\.[a-z0-9]+)?|wipefs|luksFormat|luksErase|erase|create)([^A-Za-z0-9_-]|$)|--delete|-delete|>[^&]'
# Removing Compose or Docker volumes. Matched on ONE simple command at a time (split_cmds), with its quotes taken out, so a
# `-v` of a later command (`docker rm -f X; docker run -v bind:ro`) is not read as a flag of `docker rm`. A volume flag is `-v`,
# `--volumes` or a short group holding a v (`-fv`), a word of its own.
FLAG_V='[[:space:]](-[A-Za-z]*v[A-Za-z]*|--volumes)([^A-Za-z0-9_-]|$)'
VOL_DOWN="compose.*[[:space:]]down([[:space:]].*)?$FLAG_V"
VOL_RM="docker[[:space:]]+(container[[:space:]]+)?rm([[:space:]].*)?$FLAG_V|docker[[:space:]]+volume[[:space:]]+rm"
VOL_PRUNE='docker[[:space:]]+volume[[:space:]]+prune|docker[[:space:]]+system[[:space:]]+prune'
# A line may name PJ as its project only when the file proves PJ (see pj_scan).
PJ_USE='\$\{?PJ([^A-Za-z0-9_]|$)'

# Splits a line at its real comment: sets CODE (before it) and NOTE (from the `#` on, empty when there is none). A `#` starts
# a comment only when it is unquoted, not escaped and at the start of a word, as in bash: a `#` inside quotes, in `$#` or in
# `${#x}` does not, so `rm -rf "#" <homes>` or `[ $# -gt 0 ] && rm -rf "$CLI_HOMES_MNT"` is scanned whole. An unclosed quote
# keeps the rest of the line as code (the safe side).
split_line() {
  local s=$1 n=${#1} i=0 c q= prev=' '
  CODE=$s NOTE=
  [[ $s == *'#'* ]] || return 0 # no # at all: no comment
  while [ "$i" -lt "$n" ]; do
    c=${s:i:1}
    if [ -n "$q" ]; then
      if [ "$q" = '"' ] && [ "$c" = '\' ]; then i=$((i + 1)); elif [ "$c" = "$q" ]; then q=; fi
    else
      case $c in
        '\') i=$((i + 1)) ;;
        "'" | '"') q=$c ;;
        '#') case $prev in ' ' | $'\t' | ';' | '&' | '|' | '(') CODE=${s:0:i}; NOTE=${s:i}; return 0 ;; esac ;;
      esac
    fi
    prev=$c; i=$((i + 1))
  done
}

# Splits code into its simple commands: sets CMDS, cut at every `;`, `&` and `|` (so `&&`, `||`, `|&`) that is unquoted and
# not part of a redirection (`2>&1`, `>&2`, `&>file`).
split_cmds() {
  local s=$1 n=${#1} i=0 c nx q= prev=' ' cur=
  CMDS=()
  while [ "$i" -lt "$n" ]; do
    c=${s:i:1} nx=${s:i+1:1}
    if [ -n "$q" ]; then
      cur+=$c
      if [ "$q" = '"' ] && [ "$c" = '\' ]; then i=$((i + 1)); cur+=${s:i:1}; elif [ "$c" = "$q" ]; then q=; fi
    else
      case $c in
        '\') cur+=$c$nx; i=$((i + 1)) ;;
        "'" | '"') q=$c; cur+=$c ;;
        ';' | '|') CMDS+=("$cur"); cur= ;;
        '&') if [ "$prev" = '>' ] || [ "$prev" = '<' ] || [ "$nx" = '>' ]; then cur+=$c; else CMDS+=("$cur"); cur=; fi ;;
        *) cur+=$c ;;
      esac
    fi
    prev=$c; i=$((i + 1))
  done
  CMDS+=("$cur")
}

# PJ_LINE: the line of the file's one assignment to PJ when it is `readonly PJ=qa-<name>` (a literal qa- prefix; the rest may
# hold variables), else 0. Read only when the file carries an allow marker. Any second assignment (`PJ=`, `PJ+=`, in a
# prefix, a `local`, an `export`) leaves it unproven; `readonly` makes a later one a run-time error as well.
pj_scan() {
  local f=$1 n=0 count=0 found=0 line rest m
  local asg='(^|[^A-Za-z0-9_])PJ\+?=' ro='(^|[^A-Za-z0-9_])readonly[[:space:]]+PJ=qa-[A-Za-z0-9_${}-]+([^A-Za-z0-9_${}-]|$)'
  PJ_LINE=0
  grep -q 'cli-homes:[[:space:]]*allow' "$f" 2>/dev/null || return 0
  while IFS= read -r line || [ -n "$line" ]; do
    n=$((n + 1)); split_line "$line"; rest=$CODE
    while [[ $rest =~ $asg ]]; do
      m=${BASH_REMATCH[0]}; count=$((count + 1)); [[ $CODE =~ $ro ]] && found=$n
      rest=${rest#*"$m"}
    done
  done <"$f"
  [ "$count" -eq 1 ] && PJ_LINE=$found
  return 0
}
pj_proven() { [ "${PJ_LINE:-0}" -gt 0 ] && [ "${code_n:-0}" -gt "$PJ_LINE" ]; }

# `compose ... down -v` of a QA sandbox: every -p/--project-name in the command is a literal `qa-<name>` or, when the file
# proves it, $PJ (at least one, and at least as many as `down`s), so a command that also names another project, the default
# project or an unnamed one is refused.
qa_only() {
  local rest=$1 ps=0 qa=0 downs=0 v m
  local pre='(^|[[:space:]])(-p|--project-name)([[:space:]]+|=)["'"'"']?([^[:space:]"'"'"';|&)]*)' dn='(^|[[:space:]])down([[:space:]]|$)'
  while [[ $rest =~ $pre ]]; do
    ps=$((ps + 1)); m=${BASH_REMATCH[0]}; v=${BASH_REMATCH[4]}
    if [[ $v =~ ^qa-[A-Za-z0-9$] ]]; then qa=$((qa + 1))
    elif [[ $v =~ ^\$\{?PJ\}?$ ]] && pj_proven; then qa=$((qa + 1)); fi
    rest=${rest#*"$m"}
  done
  rest=$1
  while [[ $rest =~ $dn ]]; do downs=$((downs + 1)); m=${BASH_REMATCH[0]}; rest=${rest#*"$m"}; done
  [ "$qa" -ge 1 ] && [ "$ps" -eq "$qa" ] && [ "$downs" -le "$qa" ]
}

# Whether the line (CODE, NOTE) removes volumes in a way that is not allowed. Each simple command is looked at alone.
# `# cli-homes: allow -- <reason>` (the reason is required, in the real comment) excuses, on a line that names no homes:
#  - `compose ... down -v` of a provably qa project (qa_only);
#  - `docker volume rm` / `docker rm -v` when the file proves PJ above it (readonly PJ=qa-...), the line uses $PJ and does
#    not name `cowork`;
# and never `docker volume prune` or `docker system prune`.
vol_bad() {
  local cmd marker=0
  [[ $CODE =~ (down|volume|prune|rm) ]] || return 1
  [[ $NOTE =~ ^\#[[:space:]]*cli-homes:[[:space:]]*allow[[:space:]]+--[[:space:]]+[^[:space:]] ]] && ! [[ $CODE =~ $NAMES ]] && marker=1
  split_cmds "$CODE"
  for cmd in "${CMDS[@]}"; do
    cmd=${cmd//\"/}; cmd=${cmd//\'/}
    if [[ $cmd =~ $VOL_PRUNE ]]; then return 0
    elif [[ $cmd =~ $VOL_DOWN ]]; then
      { [ $marker = 1 ] && qa_only "$cmd"; } || return 0
    elif [[ $cmd =~ $VOL_RM ]]; then
      { [ $marker = 1 ] && pj_proven && [[ $CODE =~ $PJ_USE ]] && [[ $CODE != *cowork* ]]; } || return 0
    fi
  done
  return 1
}

scan() {
  local f n start code_n line acc bad=0
  for f in "$@"; do
    [ -f "$f" ] || { echo "check-cli-homes: no script $f" >&2; return 64; }
    n=0 start= acc=; pj_scan "$f"
    while IFS= read -r line || [ -n "$line" ]; do
      n=$((n + 1))
      [ -n "$start" ] || start=$n
      # a line ending in a backslash goes on in the next one: `rm -rf \` + `<homes>` is one command
      if [[ "$line" == *'\' ]]; then acc+="${line%\\} "; continue; fi
      line=$acc$line; acc=; code_n=$start; start=
      split_line "$line"
      [[ "$CODE" =~ ^[[:space:]]*$ ]] && continue
      if [[ "$CODE" =~ $NAMES ]] && [[ "$CODE" =~ $VERBS ]]; then
        echo "cli_homes_unsafe=$f:$code_n (touches the CLI homes, image or key)"; bad=1
      elif vol_bad; then
        echo "cli_homes_unsafe=$f:$code_n (removes volumes)"; bad=1
      fi
    done <"$f"
    # a script that ends on a backslash: the pending part is scanned too
    if [ -n "$acc" ]; then
      split_line "$acc"
      if [[ "$CODE" =~ $NAMES ]] && [[ "$CODE" =~ $VERBS ]]; then echo "cli_homes_unsafe=$f:$start (touches the CLI homes, image or key)"; bad=1; fi
    fi
  done
  return $bad
}

ident() { # one line per path: <name> <dev:ino> <uid:gid> <mode> or <name> missing
  local name path
  for name in image mount key; do
    case $name in image) path=$IMG ;; mount) path=$MNT ;; key) path=$KEY ;; esac
    if [ -e "$path" ] || [ -L "$path" ]; then
      echo "$name $(stat -c '%d:%i %u:%g %a %F' "$path" 2>/dev/null || echo unreadable)"
    else
      echo "$name missing"
    fi
  done
}

case "${1:-}" in
  scan) shift; [ $# -gt 0 ] || { echo "usage: check-cli-homes.sh scan <script>..." >&2; exit 64; }
    scan "$@"; rc=$?; [ $rc -eq 0 ] && echo "cli_homes_scan=ok files=$#"; exit $rc ;;
  snapshot) [ -n "${2:-}" ] || { echo "usage: check-cli-homes.sh snapshot <state-file>" >&2; exit 64; }
    # T2 F7: once the homes exist, every cutover also proves that no backup can copy them (the host's copy of
    # deploy/cli-runner/cli-homes.sh, CLI_HOMES_TOOL). No homes yet: nothing to check.
    if [ -e "$IMG" ]; then
      TOOL=${CLI_HOMES_TOOL:-/mnt/docker/appdata/cowork/tools/cli-runner/cli-homes.sh}
      [ -f "$TOOL" ] || { echo "cli_homes_backup=REFUSED (no $TOOL to check the backup settings)"; exit 1; }
      bash "$TOOL" backup-check || { echo "cli_homes_backup=REFUSED"; exit 1; }
    fi
    if ident > "$2"; then echo "cli_homes_snapshot=$2"; exit 0; fi
    echo "check-cli-homes: cannot write $2" >&2; exit 1 ;;
  verify) [ -f "${2:-}" ] || { echo "usage: check-cli-homes.sh verify <state-file>" >&2; exit 64; }
    now=$(ident)
    if [ "$now" = "$(cat "$2")" ]; then echo "cli_homes_verify=ok"; exit 0; fi
    echo "cli_homes_changed=REFUSED"; diff <(cat "$2") <(echo "$now") | sed -n 's/^[<>] /  /p'; exit 1 ;;
  *) echo "usage: check-cli-homes.sh scan <script>... | snapshot <file> | verify <file>" >&2; exit 64 ;;
esac
