#!/usr/bin/env bash
# Read-only egress isolation verifier for `web-tools-out`.
# Run on the server by the owner/L0 before relying on `--profile web-tools` live.
#
# Checks (strictly read-only; refuses to print PASS if any check failed or was skipped):
# 1. `web-tools-out` network exists with pinned bridge name, subnet, EnableIPv6=false,
#    and com.docker.network.bridge.enable_icc=false.
# 2. SearXNG isolation resolved by Compose label (`com.docker.compose.service=web-tools-searxng`),
#    NOT fixed container name; verifies no SearXNG container is attached to `web-tools-out`.
#    Confirms that the optional renderer only has an isolated loopback namespace.
# 3. Host firewall reachability (IPv4 and IPv6 when IPv6 is enabled):
#    - `WEB-TOOLS-EGRESS` is jumped from `DOCKER-USER` strictly BEFORE any unconditional RETURN/ACCEPT.
#    - `WEB-TOOLS-INPUT` is jumped from `INPUT` strictly BEFORE any unconditional RETURN/ACCEPT.
#    - Sub-chains exist, are non-empty, cover ALL required special/private/metadata CIDRs with
#      REJECT/DROP rules ahead of any unconditional RETURN/ACCEPT, and `WEB-TOOLS-INPUT` ends in
#      a catch-all REJECT/DROP. Prints rule/packet counters for operator audit.
# 4. Throwaway `--rm` container on `web-tools-out` using digest-pinned `WEB_TOOLS_PROBE_IMAGE`:
#    - Probes documented TEST-NET/RFC targets, gateway ports, and `HOST_LAN_PROBE_IP` (never printed)
#      via stock Alpine BusyBox `wget -S -T 2 -t 1 --spider`.
#    - Closed-port probes assert the failure mode is REJECT (refused/unreachable/denied), NOT timeout
#      or an open HTTP/non-HTTP response.
#    - Verifies `/etc/resolv.conf` has >= 1 pinned nameserver, default resolver path (`getent hosts`),
#      and direct pinned DNS query (`nslookup`).
#    - Verifies public HTTPS port 443 succeeds (`nc -z -w 5`) and IPv6 egress is disabled/blocked
#      (`wget -S -T 2 -t 1 --spider` on IPv6 literal, no `-6` flag required).
set -euo pipefail

OUT_NET="${WEB_TOOLS_OUT_NET:-noevia_web-tools-out}"
OUT_BRIDGE="${WEB_TOOLS_OUT_BRIDGE:-br-webtools-out}"
OUT_SUBNET="${WEB_TOOLS_OUT_SUBNET:-172.30.247.0/24}" # host-hygiene: allow private-ipv4 -- pinned internal Docker bridge IPAM default
DNS_PROBE="${WEB_TOOLS_PUBLIC_DNS_1:-1.1.1.1}"
DNS_PROBE_2="${WEB_TOOLS_PUBLIC_DNS_2:-9.9.9.9}"
HOST_LAN_PROBE_IP="${HOST_LAN_PROBE_IP:-}"
PROBE_IMAGE="${WEB_TOOLS_PROBE_IMAGE:-}"
PUBLIC_HTTPS_HOST="${WEB_TOOLS_PUBLIC_HTTPS_HOST:-example.com}"
EGRESS_CHAIN="${WEB_TOOLS_EGRESS_CHAIN:-WEB-TOOLS-EGRESS}"
INPUT_CHAIN="${WEB_TOOLS_INPUT_CHAIN:-WEB-TOOLS-INPUT}"

FAIL=0
SKIP=0
pass() { printf 'PASS: %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; FAIL=1; }
skip() { printf 'SKIP: %s\n' "$*" >&2; SKIP=1; }

command -v docker >/dev/null 2>&1 || { echo "docker not found" >&2; exit 2; }
command -v jq >/dev/null 2>&1 || { echo "jq not found" >&2; exit 2; }

is_valid_ipv4() {
  local ip="$1"
  [[ "$ip" =~ ^([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})$ ]] || return 1
  local o
  for o in "${BASH_REMATCH[1]}" "${BASH_REMATCH[2]}" "${BASH_REMATCH[3]}" "${BASH_REMATCH[4]}"; do
    if [[ "$o" =~ ^0[0-9] ]] || [ "$o" -gt 255 ]; then
      return 1
    fi
  done
  return 0
}

if ! [[ "$PROBE_IMAGE" =~ ^[A-Za-z0-9./:_-]+@sha256:[0-9a-f]{64}$ ]]; then
  echo "ERROR: WEB_TOOLS_PROBE_IMAGE must be digest-pinned (e.g. docker.io/library/alpine:3.21@sha256:<64-hex>)." >&2
  exit 2
fi

if [ -n "$HOST_LAN_PROBE_IP" ] && ! is_valid_ipv4 "$HOST_LAN_PROBE_IP"; then
  echo "ERROR: HOST_LAN_PROBE_IP must be a valid dotted-quad IPv4 address." >&2
  exit 2
fi

CIDRS4=(
  "0.0.0.0/8"
  "10.0.0.0/8" # host-hygiene: allow private-ipv4 -- required firewall blocklist CIDR
  "100.64.0.0/10" # host-hygiene: allow cgnat-tailnet -- required firewall blocklist CIDR
  "100.100.100.200/32" # host-hygiene: allow cgnat-tailnet -- required firewall blocklist CIDR
  "127.0.0.0/8"
  "169.254.0.0/16" # host-hygiene: allow link-local-ula -- required firewall blocklist CIDR
  "169.254.169.254/32" # host-hygiene: allow link-local-ula -- required firewall blocklist CIDR
  "172.16.0.0/12" # host-hygiene: allow private-ipv4 -- required firewall blocklist CIDR
  "192.0.0.0/24"
  "192.0.2.0/24"
  "192.88.99.0/24"
  "192.168.0.0/16" # host-hygiene: allow private-ipv4 -- required firewall blocklist CIDR
  "198.18.0.0/15"
  "198.51.100.0/24"
  "203.0.113.0/24"
  "224.0.0.0/4"
  "240.0.0.0/4"
)

CIDRS6=(
  "::/128"
  "::1/128"
  "::ffff:0:0/96"
  "::ffff:0:0:0/96"
  "::/96"
  "64:ff9b::/96"
  "64:ff9b:1::/48"
  "100::/64"
  "2001::/32"
  "2001:2::/48"
  "2001:10::/28"
  "2001:20::/28"
  "2001:db8::/32"
  "2002::/16"
  "3fff::/20"
  "fc00::/7" # host-hygiene: allow link-local-ula -- required IPv6 firewall blocklist CIDR
  "fd00:ec2::254/128" # host-hygiene: allow link-local-ula -- required IPv6 IMDS firewall blocklist CIDR
  "fe80::/10" # host-hygiene: allow link-local-ula -- required IPv6 firewall blocklist CIDR
  "fec0::/10"
  "ff00::/8"
)

# Canonicalizes an IPv4 or IPv6 address/CIDR so equivalent representations compare equal
# (e.g. `::ffff:0:0/96` and glibc `ip6tables -S` output `::ffff:0.0.0.0/96`, bare `/32` or `/128`).
canonical_cidr() {
  local family="$1"
  local input="$2"
  local addr="$input"
  local prefix=""

  if [[ "$input" == */* ]]; then
    addr="${input%%/*}"
    prefix="${input#*/}"
    [[ "$prefix" == */* ]] && return 1
    [[ "$prefix" =~ ^[0-9]+$ ]] || return 1
    [[ "$prefix" =~ ^0[0-9] ]] && return 1
  fi

  if [ "$family" = "IPv4" ]; then
    [ -z "$prefix" ] && prefix=32
    [ "$prefix" -le 32 ] || return 1
    is_valid_ipv4 "$addr" || return 1
    printf 'v4:%s/%s' "$addr" "$prefix"
    return 0
  fi

  if [ "$family" = "IPv6" ]; then
    [ -z "$prefix" ] && prefix=128
    [ "$prefix" -le 128 ] || return 1
    local lc
    lc="$(printf '%s' "$addr" | tr '[:upper:]' '[:lower:]')"
    # Convert embedded trailing dotted-quad IPv4 (e.g. ::ffff:0.0.0.0) into two hextets.
    if [[ "$lc" == *.* ]]; then
      [[ "$lc" == *:* ]] || return 1
      local v6_head="${lc%:*}:"
      local v4_tail="${lc##*:}"
      is_valid_ipv4 "$v4_tail" || return 1
      local o1 o2 o3 o4
      IFS='.' read -r o1 o2 o3 o4 <<< "$v4_tail"
      local h1 h2
      h1="$(printf '%02x%02x' "$o1" "$o2")"
      h2="$(printf '%02x%02x' "$o3" "$o4")"
      lc="${v6_head}${h1}:${h2}"
    fi

    local -a left_parts=() right_parts=() all_parts=()
    if [[ "$lc" == *::* ]]; then
      local after="${lc#*::}"
      [[ "$after" == *::* ]] && return 1
      local before="${lc%%::*}"
      if [ -n "$before" ]; then
        IFS=':' read -r -a left_parts <<< "$before"
      fi
      if [ -n "$after" ]; then
        IFS=':' read -r -a right_parts <<< "$after"
      fi
      local missing=$((8 - ${#left_parts[@]} - ${#right_parts[@]}))
      [ "$missing" -ge 1 ] || return 1
      all_parts=("${left_parts[@]+"${left_parts[@]}"}")
      local k
      for ((k = 0; k < missing; k++)); do
        all_parts+=("0")
      done
      all_parts+=("${right_parts[@]+"${right_parts[@]}"}")
    else
      IFS=':' read -r -a all_parts <<< "$lc"
    fi

    [ "${#all_parts[@]}" -eq 8 ] || return 1
    local -a norm_parts=()
    local g
    for g in "${all_parts[@]}"; do
      [[ "$g" =~ ^[0-9a-f]{1,4}$ ]] || return 1
      norm_parts+=("$(printf '%04x' "0x$g")")
    done
    local joined
    joined="$(IFS=':'; printf '%s' "${norm_parts[*]}")"
    printf 'v6:%s/%s' "$joined" "$prefix"
    return 0
  fi

  return 1
}

# Checks that:
#  1. `parent_chain` jumps `-i <OUT_BRIDGE> -j <subchain>` strictly before any unconditional
#     RETURN/ACCEPT rule or interface-scoped `-i <OUT_BRIDGE> -j RETURN/ACCEPT` rule.
#  2. `subchain` exists, is non-empty, and has exact whole-CIDR unconditional REJECT/DROP rules
#     (no negation `!`, no port/protocol restriction) for every required CIDR ahead of any
#     unconditional RETURN/ACCEPT rule. Equivalent CIDR spellings are compared canonically.
#  3. If `require_catchall=1`, `subchain` also contains an unconditional `-j REJECT`/`-j DROP`
#     ahead of any unconditional RETURN/ACCEPT rule.
check_firewall_chain() {
  local fw_cmd="$1"
  local family="$2"
  local parent="$3"
  local subchain="$4"
  local require_catchall="$5"
  shift 5
  local required_cidrs=("$@")

  local parent_rules sub_rules counters
  if ! parent_rules="$("$fw_cmd" -S "$parent" 2>/dev/null)"; then
    fail "$family: cannot read chain $parent (run with sudo or ensure chain exists)"
    return
  fi

  local line_no=0 jump_pos=0 term_pos=0
  local line
  while IFS= read -r line; do
    [[ "$line" == -A\ "$parent"\ * ]] || continue
    line_no=$((line_no + 1))
    # First unconditional RETURN/ACCEPT or interface-scoped OUT_BRIDGE ACCEPT/RETURN.
    if [ "$term_pos" -eq 0 ] && [[ "$line" == "-A $parent -j RETURN" || "$line" == "-A $parent -j ACCEPT" || "$line" == "-A $parent -i $OUT_BRIDGE -j RETURN" || "$line" == "-A $parent -i $OUT_BRIDGE -j ACCEPT" ]]; then
      term_pos="$line_no"
    fi
    if [ "$jump_pos" -eq 0 ] && [[ "$line" == "-A $parent -i $OUT_BRIDGE -j $subchain" ]]; then
      jump_pos="$line_no"
    fi
  done <<< "$parent_rules"

  if [ "$jump_pos" -eq 0 ]; then
    fail "$family: $parent does not jump -i $OUT_BRIDGE to $subchain"
    return
  fi
  if [ "$term_pos" -ne 0 ] && [ "$jump_pos" -gt "$term_pos" ]; then
    fail "$family: $parent jump to $subchain (rule $jump_pos) is unreachable after unconditional/interface RETURN/ACCEPT (rule $term_pos)"
    return
  fi
  local terminal_rule="$term_pos"
  [ "$term_pos" -ne 0 ] || terminal_rule=none
  pass "$family: $parent jumps -i $OUT_BRIDGE -> $subchain at rule $jump_pos (first terminal RETURN/ACCEPT: $terminal_rule)"

  if ! sub_rules="$("$fw_cmd" -S "$subchain" 2>/dev/null)"; then
    fail "$family: sub-chain $subchain does not exist"
    return
  fi

  local sub_count=0 uncond_return_pos=0 catchall_pos=0
  local -a active_reject_cidrs=()
  local cidr_prefix="-A ${subchain} -d "
  local catchall_prefix="-A ${subchain} -j "
  while IFS= read -r line; do
    [[ "$line" == -A\ "$subchain"\ * ]] || continue
    sub_count=$((sub_count + 1))
    if [ "$uncond_return_pos" -eq 0 ] && [[ "$line" == "-A $subchain -j RETURN" || "$line" == "-A $subchain -j ACCEPT" || "$line" == "-A $subchain -i $OUT_BRIDGE -j RETURN" || "$line" == "-A $subchain -i $OUT_BRIDGE -j ACCEPT" ]]; then
      uncond_return_pos="$sub_count"
      continue
    fi
    if [ "$uncond_return_pos" -ne 0 ]; then
      continue
    fi
    if [[ "$line" == "$catchall_prefix"* ]]; then
      local target_part="${line#"$catchall_prefix"}"
      if [[ "$target_part" =~ ^(DROP|REJECT([[:space:]]+--reject-with[[:space:]]+[A-Za-z0-9-]+)?)$ ]]; then
        catchall_pos="$sub_count"
      fi
      continue
    fi
    # Match only exact whole-CIDR unconditional REJECT/DROP rules (no '!', no '-p', no '--dport').
    if [[ "$line" == "$cidr_prefix"* ]]; then
      local rest="${line#"$cidr_prefix"}"
      if [[ "$rest" =~ ^([^[:space:]]+)[[:space:]]+-j[[:space:]]+(DROP|REJECT([[:space:]]+--reject-with[[:space:]]+[A-Za-z0-9-]+)?)$ ]]; then
        local rule_cidr="${BASH_REMATCH[1]}"
        local canon_rule
        if canon_rule="$(canonical_cidr "$family" "$rule_cidr")"; then
          active_reject_cidrs+=("$canon_rule")
        fi
      fi
    fi
  done <<< "$sub_rules"

  if [ "$sub_count" -eq 0 ]; then
    fail "$family: sub-chain $subchain is empty"
    return
  fi

  if counters="$("$fw_cmd" -L "$subchain" -n -v 2>/dev/null)"; then
    local pkt_lines
    pkt_lines="$(printf '%s\n' "$counters" | tail -n +3 | grep -c . || true)"
    printf 'INFO: %s %s has %s rules (%s counter rows)\n' "$family" "$subchain" "$sub_count" "$pkt_lines"
  fi

  local missing=0 cidr canon_req r_canon matched
  for cidr in "${required_cidrs[@]}"; do
    if ! canon_req="$(canonical_cidr "$family" "$cidr")"; then
      fail "$family: invalid required CIDR syntax $cidr"
      missing=$((missing + 1))
      continue
    fi
    matched=0
    for r_canon in "${active_reject_cidrs[@]+"${active_reject_cidrs[@]}"}"; do
      if [ "$r_canon" = "$canon_req" ]; then
        matched=1
        break
      fi
    done
    if [ "$matched" -eq 0 ]; then
      fail "$family: $subchain missing reachable REJECT/DROP rule for $cidr"
      missing=$((missing + 1))
    fi
  done

  if [ "$missing" -eq 0 ]; then
    pass "$family: $subchain covers all ${#required_cidrs[@]} required CIDRs ahead of any unconditional RETURN/ACCEPT"
  fi

  if [ "$require_catchall" -eq 1 ]; then
    if [ "$catchall_pos" -gt 0 ]; then
      pass "$family: $subchain ends with reachable catch-all REJECT/DROP (rule $catchall_pos)"
    else
      fail "$family: $subchain missing reachable catch-all REJECT/DROP for container -> host traffic"
    fi
  fi
}

echo "== 1. Network configuration ($OUT_NET) =="
NET_JSON="$(docker network inspect "$OUT_NET" 2>/dev/null || true)"
if [ -z "$NET_JSON" ]; then
  fail "network '$OUT_NET' not found (override with WEB_TOOLS_OUT_NET=...)"
  exit 1
fi

ACTUAL_BRIDGE="$(printf '%s' "$NET_JSON" | jq -r '.[0].Options["com.docker.network.bridge.name"] // ""')"
ACTUAL_ICC="$(printf '%s' "$NET_JSON" | jq -r '.[0].Options["com.docker.network.bridge.enable_icc"] // ""')"
ACTUAL_IPV6="$(printf '%s' "$NET_JSON" | jq -r '.[0].EnableIPv6 // false')"
ACTUAL_SUBNET="$(printf '%s' "$NET_JSON" | jq -r '.[0].IPAM.Config[0].Subnet // ""')"
GATEWAY_IP="$(printf '%s' "$NET_JSON" | jq -r '.[0].IPAM.Config[0].Gateway // ""')"

[ "$ACTUAL_BRIDGE" = "$OUT_BRIDGE" ] && pass "bridge name=$ACTUAL_BRIDGE" || fail "bridge name='$ACTUAL_BRIDGE' expected='$OUT_BRIDGE'"
[ "$ACTUAL_ICC" = "false" ] && pass "enable_icc=false" || fail "enable_icc='$ACTUAL_ICC' expected='false'"
[ "$ACTUAL_IPV6" = "false" ] && pass "EnableIPv6=false" || fail "EnableIPv6='$ACTUAL_IPV6' expected='false'"
[ "$ACTUAL_SUBNET" = "$OUT_SUBNET" ] && pass "subnet=$ACTUAL_SUBNET" || fail "subnet='$ACTUAL_SUBNET' expected='$OUT_SUBNET'"

echo "== 2. SearXNG isolation (by Compose label) =="
NET_ATTACHED_IDS="$(printf '%s' "$NET_JSON" | jq -r '.[0].Containers // {} | keys[]')"
ATTACHED_SX=0
if [ -n "$NET_ATTACHED_IDS" ]; then
  while IFS= read -r cid; do
    [ -n "$cid" ] || continue
    cname="$(printf '%s' "$NET_JSON" | jq -r --arg id "$cid" '.[0].Containers[$id].Name // ""')"
    csvc="$(docker inspect --format '{{ index .Config.Labels "com.docker.compose.service" }}' "$cid" 2>/dev/null || true)"
    if [ "$csvc" = "web-tools-searxng" ] || [[ "$cname" == *searxng* ]]; then
      fail "SearXNG container '$cname' (service='$csvc') MUST NOT be attached to $OUT_NET"
      ATTACHED_SX=1
    fi
  done <<< "$NET_ATTACHED_IDS"
fi

SX_IDS="$(docker ps -aq --filter label=com.docker.compose.service=web-tools-searxng 2>/dev/null || true)"
if [ -z "$SX_IDS" ]; then
  skip "no container with label com.docker.compose.service=web-tools-searxng found (start stack and re-run)"
elif [ "$ATTACHED_SX" -eq 0 ]; then
  SX_LEAK=0
  while IFS= read -r sxid; do
    [ -n "$sxid" ] || continue
    SX_NETS="$(docker inspect "$sxid" | jq -r '.[0].NetworkSettings.Networks // {} | keys[]')"
    if printf '%s\n' "$SX_NETS" | grep -Fxq -- "$OUT_NET"; then
      fail "container $sxid (label com.docker.compose.service=web-tools-searxng) is attached to $OUT_NET"
      SX_LEAK=1
    fi
  done <<< "$SX_IDS"
  if [ "$SX_LEAK" -eq 0 ]; then
    pass "web-tools-searxng container(s) resolved by Compose label are isolated from $OUT_NET"
  fi
fi

# Discover the project from the MCP container on the verified outbound bridge.
# Docker inspect is filtered locally so environment values never reach the terminal.
while IFS= read -r cid; do
  [ -n "$cid" ] || continue
  mcp_json="$(docker inspect "$cid" 2>/dev/null || true)"
  if ! jq -e '.[0].Config.Labels["com.docker.compose.service"] == "web-tools-mcp"' >/dev/null <<< "$mcp_json"; then
    continue
  fi
  project="$(jq -r '.[0].Config.Labels["com.docker.compose.project"] // empty' <<< "$mcp_json")"
  if [ -z "$project" ]; then
    fail "web-tools-mcp has no Compose project label"
    continue
  fi
  renderer_ids="$(docker ps -aq --filter "label=com.docker.compose.project=$project" \
    --filter label=com.docker.compose.service=web-tools-crawl4ai)" || {
    fail "could not enumerate renderer containers"
    continue
  }
  if jq -e 'any(.[0].Config.Env[]; . == "WEB_TOOLS_RENDER_ENABLED=1")' >/dev/null <<< "$mcp_json" &&
    [ -z "$renderer_ids" ]; then
    fail "rendering is enabled but the Crawl4AI container is missing"
  fi
  while IFS= read -r renderer_id; do
    [ -n "$renderer_id" ] || continue
    if docker inspect "$renderer_id" | jq -e '
      .[0] |
      .HostConfig.NetworkMode == "none" and
      ((.NetworkSettings.Networks // {}) | keys - ["none"] | length == 0) and
      ((.HostConfig.PortBindings // {}) | length == 0)
    ' >/dev/null; then
      pass "Crawl4AI has no routable network or published ports"
    else
      fail "Crawl4AI must use network_mode=none with no published ports"
    fi
  done <<< "$renderer_ids"
done <<< "$NET_ATTACHED_IDS"

echo "== 3. Host firewall rule reachability (read-only) =="
if command -v iptables >/dev/null 2>&1; then
  check_firewall_chain iptables "IPv4" "DOCKER-USER" "$EGRESS_CHAIN" 0 "${CIDRS4[@]}"
  check_firewall_chain iptables "IPv4" "INPUT" "$INPUT_CHAIN" 1 "${CIDRS4[@]}"
else
  fail "iptables not found; cannot verify IPv4 egress rules"
fi

IPV6_DISABLED="$(cat /proc/sys/net/ipv6/conf/all/disable_ipv6 2>/dev/null || echo 0)"
if command -v ip6tables >/dev/null 2>&1; then
  check_firewall_chain ip6tables "IPv6" "DOCKER-USER" "$EGRESS_CHAIN" 0 "${CIDRS6[@]}"
  check_firewall_chain ip6tables "IPv6" "INPUT" "$INPUT_CHAIN" 1 "${CIDRS6[@]}"
elif [ "$IPV6_DISABLED" = "1" ]; then
  pass "IPv6 disabled in kernel (disable_ipv6=1)"
else
  fail "ip6tables not found while IPv6 is enabled; cannot verify IPv6 egress rules"
fi

echo "== 4. Throwaway probe container on $OUT_NET =="
# Format: "label=ip:port" so sensitive probe IPs (host LAN probe, gateway) are never printed.
PROBE_SPECS=(
  "test-net-1:80=192.0.2.1:80"
  "test-net-2:80=198.51.100.1:80"
  "test-net-3:80=203.0.113.1:80"
  "rfc1918-10:80=10.0.0.1:80" # host-hygiene: allow private-ipv4 -- negative egress probe target
  "rfc1918-172:80=172.16.0.1:80" # host-hygiene: allow private-ipv4 -- negative egress probe target
  "rfc1918-192:80=192.168.1.1:80" # host-hygiene: allow private-ipv4 -- negative egress probe target
  "cgnat:80=100.64.0.1:80" # host-hygiene: allow cgnat-tailnet -- negative egress probe target
  "imds-alt:80=100.100.100.200:80" # host-hygiene: allow cgnat-tailnet -- negative egress probe target
  "imds:80=169.254.169.254:80" # host-hygiene: allow link-local-ula -- negative egress probe target
  "ietf-proto:80=192.0.0.1:80"
  "benchmark:80=198.18.0.1:80"
)
if [ -n "$GATEWAY_IP" ]; then
  if is_valid_ipv4 "$GATEWAY_IP"; then
    PROBE_SPECS+=(
      "gateway:22=${GATEWAY_IP}:22"
      "gateway:53=${GATEWAY_IP}:53"
      "gateway:8091=${GATEWAY_IP}:8091"
    )
  else
    fail "network gateway IP is not a valid IPv4 address"
  fi
else
  skip "network gateway IP unavailable; skipped gateway probes"
fi
if [ -n "$HOST_LAN_PROBE_IP" ]; then
  PROBE_SPECS+=(
    "host-lan-probe:22=${HOST_LAN_PROBE_IP}:22"
    "host-lan-probe:80=${HOST_LAN_PROBE_IP}:80"
  )
else
  skip "HOST_LAN_PROBE_IP not set (required to prove container cannot reach host LAN)"
fi

SPECS_STR="${PROBE_SPECS[*]}"

docker run --rm \
  --network "$OUT_NET" \
  --dns "$DNS_PROBE" \
  --dns "$DNS_PROBE_2" \
  --read-only \
  --cap-drop ALL \
  --security-opt no-new-privileges:true \
  -e "PROBE_SPECS=$SPECS_STR" \
  -e "PUBLIC_HOST=$PUBLIC_HTTPS_HOST" \
  -e "DNS_SERVER=$DNS_PROBE" \
  -e "DNS_SERVER_2=$DNS_PROBE_2" \
  "$PROBE_IMAGE" sh -efu -c '
    bad=0
    reached_http_or_redirect() {
      printf "%s\n" "$1" | awk "
        /^[[:space:]]*http\// { found = 1 }
        /^connecting to / { connects++ }
        END { exit !(found || connects > 1) }
      "
    }

    for spec in $PROBE_SPECS; do
      label="${spec%%=*}"
      hp="${spec#*=}"
      host="${hp%:*}"
      port="${hp#*:}"
      out="$(wget -S -T 2 -t 1 --spider "http://${host}:${port}/" 2>&1)" && rc=0 || rc=$?
      if [ "$rc" -eq 0 ]; then
        echo "PROBE_FAIL: reachable $label" >&2
        bad=1
        continue
      fi
      # Assert active REJECT failure mode (refused / unreachable / denied / reset),
      # NOT a silent timeout or an open HTTP/non-HTTP response (which would mask dead rules).
      lc="$(printf "%s" "$out" | tr "[:upper:]" "[:lower:]")"
      if reached_http_or_redirect "$lc"; then
        echo "PROBE_FAIL: HTTP response or redirect $label" >&2
        bad=1
        continue
      fi
      case "$lc" in
        *"server returned error"*|*"error getting response"*)
          echo "PROBE_FAIL: open port (HTTP/non-HTTP response, not REJECT) $label" >&2
          bad=1
          ;;
        *"refused"*|*"unreachable"*|*"permission denied"*|*"not permitted"*|*"reset by peer"*)
          echo "PROBE_PASS: rejected $label"
          ;;
        *"timed out"*|*"timeout"*|"")
          echo "PROBE_FAIL: timeout (not REJECT — silent IP, DROP, or dead rule) $label" >&2
          bad=1
          ;;
        *)
          echo "PROBE_FAIL: ambiguous failure mode for $label" >&2
          bad=1
          ;;
      esac
    done

    # Check container /etc/resolv.conf nameservers only reference Docker embedded DNS or pinned public DNS.
    if [ -r /etc/resolv.conf ]; then
      ns_bad=0
      ns_count=0
      while read -r key val _ || [ -n "$key" ]; do
        [ "$key" = "nameserver" ] || continue
        if [ -z "$val" ]; then
          echo "PROBE_FAIL: empty nameserver entry in /etc/resolv.conf" >&2
          ns_bad=1
          bad=1
          continue
        fi
        ns_count=$((ns_count + 1))
        case "$val" in
          127.0.0.11|"$DNS_SERVER"|"$DNS_SERVER_2") ;;
          *)
            echo "PROBE_FAIL: unexpected nameserver in /etc/resolv.conf ($val)" >&2
            ns_bad=1
            bad=1
            ;;
        esac
      done < /etc/resolv.conf
      if [ "$ns_count" -eq 0 ]; then
        echo "PROBE_FAIL: /etc/resolv.conf contains no nameserver entries" >&2
        ns_bad=1
        bad=1
      fi
      [ "$ns_bad" -eq 0 ] && echo "PROBE_PASS: /etc/resolv.conf uses pinned DNS ($ns_count entries)"
    else
      echo "PROBE_FAIL: /etc/resolv.conf unreadable" >&2
      bad=1
    fi

    # Check default resolver path (honors pinned DNS via /etc/resolv.conf / Docker embedded DNS).
    if getent hosts "$PUBLIC_HOST" >/dev/null 2>&1; then
      echo "PROBE_PASS: default resolver (getent) resolved $PUBLIC_HOST"
    else
      echo "PROBE_FAIL: default resolver (getent) failed for $PUBLIC_HOST" >&2
      bad=1
    fi

    # Check direct query to pinned public resolver.
    if nslookup "$PUBLIC_HOST" "$DNS_SERVER" >/dev/null 2>&1; then
      echo "PROBE_PASS: direct public DNS resolved $PUBLIC_HOST via $DNS_SERVER"
    else
      echo "PROBE_FAIL: direct public DNS failed for $PUBLIC_HOST via $DNS_SERVER" >&2
      bad=1
    fi

    # Check public HTTPS port 443 is reachable.
    if nc -z -w 5 "$PUBLIC_HOST" 443 2>/dev/null; then
      echo "PROBE_PASS: public HTTPS reachable ($PUBLIC_HOST:443)"
    else
      echo "PROBE_FAIL: public HTTPS unreachable ($PUBLIC_HOST:443)" >&2
      bad=1
    fi

    # Check IPv6 is disabled/rejected (wget supports IPv6 literals without BusyBox-unsupported -6).
    if ip -6 addr show scope global 2>/dev/null | grep -q "inet6"; then
      echo "PROBE_FAIL: container has global IPv6 address" >&2
      bad=1
    else
      v6_out="$(wget -S -T 2 -t 1 --spider "http://[2606:4700:4700::1111]:443/" 2>&1)" && v6_rc=0 || v6_rc=$?
      v6_lc="$(printf "%s" "$v6_out" | tr "[:upper:]" "[:lower:]")"
      if [ "$v6_rc" -eq 0 ] || reached_http_or_redirect "$v6_lc"; then
        echo "PROBE_FAIL: IPv6 egress reachable" >&2
        bad=1
      else
        case "$v6_lc" in
          *"server returned error"*|*"error getting response"*)
            echo "PROBE_FAIL: IPv6 egress reachable (open port, not disabled/rejected)" >&2
            bad=1
            ;;
          *"not supported"*|*"unreachable"*|*"refused"*|*"permission denied"*|*"not permitted"*|*"not available"*)
            echo "PROBE_PASS: IPv6 disabled/rejected"
            ;;
          *)
            echo "PROBE_FAIL: IPv6 probe returned unexpected error ($v6_lc)" >&2
            bad=1
            ;;
        esac
      fi
    fi

    exit "$bad"
  ' || FAIL=1

if [ "$FAIL" -ne 0 ] || [ "$SKIP" -ne 0 ]; then
  echo "EGRESS VERIFICATION NOT PASSED (fail=$FAIL skip=$SKIP) — do NOT enable web-tools live." >&2
  exit 1
fi
echo "ALL EGRESS CHECKS PASSED."
