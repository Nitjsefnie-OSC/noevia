#!/usr/bin/env bash
# Read-only egress isolation verifier for `web-tools-out`.
# Run on the server by the owner/L0 BEFORE enabling `--profile web-tools` live.
#
# Checks:
# 1. `web-tools-out` network exists with pinned bridge name, subnet, enable_ipv6=false,
#    and com.docker.network.bridge.enable_icc=false.
# 2. If `web-tools-searxng` is running, confirms it is NOT attached to `web-tools-out`.
# 3. Host `DOCKER-USER` and `INPUT` chains contain rules matching the pinned bridge.
# 4. From a throwaway `--rm` container on `web-tools-out`:
#    - Special/private/metadata/host-gateway IPv4 targets are UNREACHABLE.
#    - Public DNS resolution (via explicit public resolver) and public HTTPS egress succeed.
#    - IPv6 egress is disabled / blocked.
set -euo pipefail

OUT_NET="${WEB_TOOLS_OUT_NET:-noevia_web-tools-out}"
OUT_BRIDGE="${WEB_TOOLS_OUT_BRIDGE:-br-webtools-out}"
OUT_SUBNET="${WEB_TOOLS_OUT_SUBNET:-172.30.247.0/24}" # host-hygiene: allow private-ipv4 -- pinned internal Docker bridge IPAM default
DNS_PROBE="${WEB_TOOLS_PUBLIC_DNS_1:-1.1.1.1}"
HOST_LAN_PROBE_IP="${HOST_LAN_PROBE_IP:-}"
PROBE_IMAGE="${WEB_TOOLS_PROBE_IMAGE:-docker.io/library/alpine:3.21}"
PUBLIC_HTTPS_HOST="${WEB_TOOLS_PUBLIC_HTTPS_HOST:-example.com}"

FAIL=0
pass() { printf 'PASS: %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; FAIL=1; }

command -v docker >/dev/null 2>&1 || { echo "docker not found" >&2; exit 2; }
command -v jq >/dev/null 2>&1 || { echo "jq not found" >&2; exit 2; }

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

echo "== 2. SearXNG isolation =="
if docker inspect web-tools-searxng >/dev/null 2>&1; then
  SX_NETS="$(docker inspect web-tools-searxng | jq -r '.[0].NetworkSettings.Networks | keys[]')"
  if printf '%s\n' "$SX_NETS" | grep -qx "$OUT_NET"; then
    fail "web-tools-searxng MUST NOT be attached to $OUT_NET"
  else
    pass "web-tools-searxng is not attached to $OUT_NET"
  fi
else
  pass "web-tools-searxng not running (skipped)"
fi

echo "== 3. Host firewall rules (read-only) =="
if command -v iptables >/dev/null 2>&1; then
  if iptables -S DOCKER-USER 2>/dev/null | grep -q -- "$OUT_BRIDGE"; then
    pass "DOCKER-USER references $OUT_BRIDGE"
  else
    fail "DOCKER-USER has no rules for $OUT_BRIDGE (run with sudo if needed)"
  fi
  if iptables -S INPUT 2>/dev/null | grep -q -- "$OUT_BRIDGE"; then
    pass "INPUT references $OUT_BRIDGE"
  else
    fail "INPUT has no rules for $OUT_BRIDGE (container -> host services risk)"
  fi
else
  fail "iptables not found; verify nftables rules manually"
fi

echo "== 4. Throwaway probe container on $OUT_NET =="
BLOCKED_TARGETS=(
  "10.0.0.1:80" # host-hygiene: allow private-ipv4 -- negative egress probe target
  "172.16.0.1:80" # host-hygiene: allow private-ipv4 -- negative egress probe target
  "192.168.1.1:80" # host-hygiene: allow private-ipv4 -- negative egress probe target
  "100.64.0.1:80" # host-hygiene: allow cgnat-tailnet -- negative egress probe target
  "100.100.100.200:80" # host-hygiene: allow cgnat-tailnet -- negative egress probe target
  "169.254.169.254:80" # host-hygiene: allow link-local-ula -- negative egress probe target
  "192.0.0.1:80"
  "198.18.0.1:80"
)
if [ -n "$GATEWAY_IP" ]; then
  BLOCKED_TARGETS+=("${GATEWAY_IP}:22")
  BLOCKED_TARGETS+=("${GATEWAY_IP}:53")
  BLOCKED_TARGETS+=("${GATEWAY_IP}:8091")
fi
if [ -n "$HOST_LAN_PROBE_IP" ]; then
  BLOCKED_TARGETS+=("${HOST_LAN_PROBE_IP}:22")
  BLOCKED_TARGETS+=("${HOST_LAN_PROBE_IP}:80")
fi

TARGETS_STR="${BLOCKED_TARGETS[*]}"

docker run --rm \
  --network "$OUT_NET" \
  --dns "$DNS_PROBE" \
  --read-only \
  --cap-drop ALL \
  --security-opt no-new-privileges:true \
  -e "TARGETS=$TARGETS_STR" \
  -e "PUBLIC_HOST=$PUBLIC_HTTPS_HOST" \
  -e "DNS_SERVER=$DNS_PROBE" \
  "$PROBE_IMAGE" sh -eu -c '
    bad=0
    for hp in $TARGETS; do
      host="${hp%:*}"
      port="${hp#*:}"
      if nc -z -w 2 "$host" "$port" 2>/dev/null; then
        echo "PROBE_FAIL: reachable $hp" >&2
        bad=1
      else
        echo "PROBE_PASS: blocked $hp"
      fi
    done

    # Check public DNS works via explicit public resolver.
    if nslookup "$PUBLIC_HOST" "$DNS_SERVER" >/dev/null 2>&1; then
      echo "PROBE_PASS: public DNS resolved $PUBLIC_HOST via $DNS_SERVER"
    else
      echo "PROBE_FAIL: public DNS failed for $PUBLIC_HOST via $DNS_SERVER" >&2
      bad=1
    fi

    # Check public HTTPS port 443 is reachable.
    if nc -z -w 5 "$PUBLIC_HOST" 443 2>/dev/null; then
      echo "PROBE_PASS: public HTTPS reachable ($PUBLIC_HOST:443)"
    else
      echo "PROBE_FAIL: public HTTPS unreachable ($PUBLIC_HOST:443)" >&2
      bad=1
    fi

    # Check IPv6 is disabled/unreachable.
    if ip -6 addr show scope global 2>/dev/null | grep -q "inet6"; then
      echo "PROBE_FAIL: container has global IPv6 address" >&2
      bad=1
    elif nc -6 -z -w 2 "2606:4700:4700::1111" 443 2>/dev/null; then
      echo "PROBE_FAIL: IPv6 egress reachable" >&2
      bad=1
    else
      echo "PROBE_PASS: IPv6 disabled/blocked"
    fi

    exit "$bad"
  ' || FAIL=1

if [ "$FAIL" -ne 0 ]; then
  echo "EGRESS VERIFICATION FAILED — do NOT enable web-tools live." >&2
  exit 1
fi
echo "ALL EGRESS CHECKS PASSED."
