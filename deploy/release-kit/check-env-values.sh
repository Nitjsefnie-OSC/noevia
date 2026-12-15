#!/bin/bash
# check-env-values.sh <env-file> [compose-file ...] : the strict switch reading of the release kit (#3208). Every web-switches.txt key the .env
# sets must hold a value its row allows (1, or the row's own shadow/on/native...), or be empty/absent; 0 (explicit off) is also accepted on a ^1$ row, except for a held key
# (held-switches.txt), which refuses any value. true, on, " 1" and
# a quoted "1" are refused: they are not "off", they are a typo the front would refuse to start on (noevia-rs#717).
# #3251: the Diary rows (diary-switches.txt, or KIT_DIARY_SWITCHES) are read the same way: a Diary switch value its row does not
# allow is refused (`keys=[...]` names web and Diary keys alike), and so is a Diary switch that is on without the one it needs
# (lib.sh diary_switch_requires: `dependencies=[...]`).
# Read only; prints key names, never a value. Exit 0 clean (`env_values=ok`), 1 refused (`env_values=REFUSED keys=[...]`),
# 64 unusable input (no or unreadable .env, or a missing or malformed web-switches.txt or diary-switches.txt: a check without its table refuses).
# #3214: the values are read from every place Compose takes them from: the .env (`KEY=value`; a value in the `KEY: value` form, which
# Compose also reads, is refused), the shell this runs in (an exported KEY wins over the .env in ${KEY:-}), and docker-compose.yml /
# docker-compose.override.yml (named after the .env, or found as check-env-held.sh does: lib.sh kit_compose_files; a check that cannot
# name or read them refuses, exit 64). `where=[KEY@source ...]` names the source (env, env:, shell, compose:<file>), never a value.
set -euo pipefail
HERE=$(cd -- "$(dirname -- "$0")" && pwd); . "$HERE/lib.sh"
E=${1:?env file}; shift
kit_env_readable "$E" || { echo "env_values_error=env_unreadable"; exit 64; }
cf=$(kit_compose_files "$HERE" "$@") || { echo "env_values_error=$cf"; exit 64; }
mapfile -t CF <<<"$cf"
WT=${KIT_WEB_SWITCHES:-$HERE/web-switches.txt}; DT=${KIT_DIARY_SWITCHES:-$HERE/diary-switches.txt}
bad=$(kit_env_bad_values "$E" "$WT" "${CF[@]}") || { echo "env_values_error=table_or_env_unreadable"; exit 64; }
dbad=$(kit_env_bad_values "$E" "$DT" "${CF[@]}") || { echo "env_values_error=diary_table_or_env_unreadable"; exit 64; }
bad="$bad${bad:+${dbad:+ }}$dbad"
if [ -n "$bad" ]; then
  where=$(kit_env_bad_values_where "$E" "$WT" "${CF[@]}" || true); dwhere=$(kit_env_bad_values_where "$E" "$DT" "${CF[@]}" || true)
  where="$where${where:+${dwhere:+ }}$dwhere"
  echo "env_values=REFUSED keys=[$bad] where=[$where] (a switch value other than the one its row allows or empty; remove the line with rollback-switch.sh or diary-rollback-switch.sh, unset the shell export, or fix it by hand with the owner)"; exit 1
fi
# PB23: a switch that is ON needs the switch it depends on (lib.sh kit_switch_requires): names only.
dep=$(kit_env_dep_gaps "$E") || { echo "env_values_error=env_unreadable"; exit 64; }
ddep=$(diary_env_dep_gaps "$E") || { echo "env_values_error=env_unreadable"; exit 64; }
dep="$dep${dep:+${ddep:+ }}$ddep"
if [ -n "$dep" ]; then echo "env_values=REFUSED dependencies=[$dep] (the first key is on without the second one set to its required value; set the required switch first, or remove the dependent line with rollback-switch.sh or diary-rollback-switch.sh)"; exit 1; fi
# #3958: the inference gate's lane secrets, wherever Compose would take them from: 16 to 256 printable characters, or the
# gate refuses to start (rs/bins/noevia-inference-gate/src/env.rs). Names only, never a value.
toks=$(kit_kv_sources "$E" "INFERENCE_GATE_USER_TOKEN INFERENCE_GATE_AGENT_TOKEN INFERENCE_GATE_HERMES_AGENT_TOKEN" "${CF[@]}") \
  || { echo "env_values_error=env_unreadable"; exit 64; }
short=" "; LC_ALL=C
while IFS=$'\t' read -r src k v; do
  [ -n "$k" ] || continue
  v=${v%$'\r'}
  # as Compose reads it: one pair of matching quotes off, then surrounding blanks; a blank value is unset, like the gate
  [[ "$v" =~ ^\"(.*)\"$ || "$v" =~ ^\'(.*)\'$ ]] && v=${BASH_REMATCH[1]}
  [[ "$v" =~ ^[[:blank:]]*(.*[^[:blank:]])[[:blank:]]*$ ]] && v=${BASH_REMATCH[1]} || continue
  [[ "$v" =~ ^[[:graph:]]{16,256}$ ]] || [[ "$short" == *" $k "* ]] || short="$short$k "
done <<<"$toks"
short=${short# }; short=${short% }
if [ -n "$short" ]; then echo "env_values=REFUSED tokens=[$short] (a gate lane token must be 16 to 256 printable characters)"; exit 1; fi
echo "env_values=ok"
