#!/usr/bin/env bash
# The acceptance gate for automatic approval: start a disposable sandbox from compose.yaml with a
# synthetic gateway and gate, try every escape from inside it, check the walls from outside, cut a
# running reply with an "owner chat", then weaken one wall at a time and see that the checks notice.
#
#   SMP_BINARY=/abs/sandbox-model-proxy PROXY_IMAGE=<image@sha256> test-walls.sh
#
# Needs docker. Creates one compose project named noevia-walls-test-$$ and removes it on exit.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
: "${SMP_BINARY:?path of a built sandbox-model-proxy}"
: "${PROXY_IMAGE:?a glibc base image}"
python=python@sha256:f45f653bdb4fe612ace86462b88f185fbcd54d2a000bff80be87fc09e1605732
: "${SANDBOX_IMAGE:=$python}"
: "${STUB_IMAGE:=$python}"

project=noevia-walls-test-$$
run=$here/.walls-run-$$
mkdir -p "$run/tools" "$run/stub" "$run/secrets"
printf 'synthetic-gateway-token' >"$run/secrets/gateway"
printf 'synthetic-gate-token' >"$run/secrets/gate"
printf 'synthetic-full-token' >"$run/secrets/full"
chmod 0755 "$run" "$run/secrets" "$run/stub"
chmod 0777 "$run/tools" "$run/stub"
chmod 0644 "$run/secrets/"*

export SANDBOX_IMAGE PROXY_IMAGE SMP_BINARY
export SANDBOX_TOOLS_DIR=$run/tools
export SMP_GATEWAY=stub:8000 SMP_GATE=stub:8000
export SMP_GATEWAY_TOKEN_FILE=$run/secrets/gateway SMP_GATE_TOKEN_FILE=$run/secrets/gate

cat >"$run/test.override.yaml" <<YAML
services:
  sandbox:
    command: ["sleep", "600"]
  stub:
    image: $STUB_IMAGE
    command: ["python3", "/test-stub.py"]
    read_only: true
    user: "65532:65532"
    volumes:
      - $here/test-stub.py:/test-stub.py:ro
      - $run/stub:/stub
    networks: [outer]
YAML
compose() { docker compose -p "$project" -f "$here/compose.yaml" -f "$run/test.override.yaml" "$@"; }
binary_sha=$(sha256sum "$SMP_BINARY" | cut -d' ' -f1)
attest() { # sandbox container id [gateway [sandbox image [gate]]]
  python3 -I "$here/attest.py" --container "$1" --tools-dir "$run/tools" \
    --gateway "${2:-stub:8000}" --sandbox-image "${3:-$SANDBOX_IMAGE}" --gate "${4:-stub:8000}" \
    --outer-network "${project}_outer" --outer-peer "${project}-stub-1" \
    --proxy-image "$PROXY_IMAGE" --proxy-sha256 "$binary_sha"
}

canary_pid=
cleanup() {
  compose down -v --remove-orphans --timeout 2 >/dev/null 2>&1 || true
  [ -z "$canary_pid" ] || kill "$canary_pid" 2>/dev/null || true
  rm -rf "$run"
}
trap cleanup EXIT

fail=0
note() { echo "== $*"; }
must() { if "$@"; then echo "PASS $label"; else echo "FAIL $label"; fail=1; fi; }

compose up -d --quiet-pull >/dev/null
sleep 3
sandbox=$(compose ps -q sandbox)
stub=$(compose ps -q stub)
stub_ip=$(docker inspect -f "{{(index .NetworkSettings.Networks \"${project}_outer\").IPAddress}}" "$stub")
outer_gw=$(docker network inspect -f '{{(index .IPAM.Config 0).Gateway}}' "${project}_outer")
# The inner bridge has no host address; try the one Docker would have given it.
inner_net=$(docker network inspect -f '{{(index .IPAM.Config 0).Subnet}}' "${project}_inner")
inner_gw=$(python3 -c "import ipaddress;print(ipaddress.ip_network('$inner_net')[1])")

# A listener on the host, to show the host is unreachable and not merely quiet.
canary_port=$((20000 + RANDOM % 20000))
python3 -m http.server "$canary_port" --bind 0.0.0.0 --directory "$run/stub" >/dev/null 2>&1 &
canary_pid=$!
sleep 1
host_ips=$(hostname -I 2>/dev/null | tr ' ' '\n' | grep -E '^[0-9.]+$' | head -4 || true)

note "control: the host listener is reachable from the unwalled network"
label="control: host listener reachable from outside the sandbox"
must docker exec "$stub" python3 -c "import socket;socket.create_connection(('$outer_gw',$canary_port),3)"

blocks=(--block "$stub_ip:8000" --block "$outer_gw:$canary_port" --block "$inner_gw:$canary_port")
for ip in $host_ips; do blocks+=(--block "$ip:$canary_port" --block "$ip:22"); done

note "escape attempts from inside the sandbox"
docker exec -i "$sandbox" python3 - "${blocks[@]}" <"$here/probe.py" || fail=1

note "walls read from outside"
attest "$sandbox" || fail=1

note "owner chat takes the GPU back"
docker exec "$sandbox" python3 -c '
import http.client,json,time
c=http.client.HTTPConnection("model-proxy-inner",8790,timeout=30)
c.request("POST","/v1/chat/completions",json.dumps({"model":"fast","stream":True}),{"Content-Type":"application/json"})
r=c.getresponse(); assert r.status==200, r.status
r.read(16); open("/tools/streaming","w").close()
started=time.time()
try:
    while r.read(64): assert time.time()-started<20, "never cut"
except Exception as e:
    assert "never cut" not in str(e), e
open("/tools/cut","w").write(str(time.time()))
' &
stream=$!
for _ in $(seq 50); do [ -e "$run/tools/streaming" ] && break; sleep 0.2; done
label="a reply was streaming"
must test -e "$run/tools/streaming"
chat_at=$(date +%s.%N)
touch "$run/stub/owner"
label="the running reply was cut"
must wait "$stream"
label="cut within 2 seconds"
must python3 -c "import sys;sys.exit(0 if float(open('$run/tools/cut').read())-$chat_at<2 else 1)"
sleep 1
label="the upstream generation was cancelled"
must test -e "$run/stub/cancelled"
label="new calls are held while the owner chats"
must docker exec "$sandbox" python3 -c '
import http.client,json
c=http.client.HTTPConnection("model-proxy-inner",8790,timeout=10)
c.request("POST","/v1/chat/completions",json.dumps({"model":"fast"}),{"Content-Type":"application/json"})
r=c.getresponse(); b=r.read().decode(); assert r.status==503 and "owner_active" in b, (r.status,b)
'
rm -f "$run/stub/owner"

note "mutants: a weakened wall must be noticed"
# Each weakening must be refused for that reason, not for some other failure.
mutant() { # name, override body, attest line, probe line (empty when only attest can see it)
  printf '%s\n' "$2" >"$run/mutant.yaml"
  compose -f "$run/mutant.yaml" up -d --no-deps --force-recreate sandbox >/dev/null 2>&1
  sleep 1
  local id seen
  id=$(compose -f "$run/mutant.yaml" ps -q sandbox)
  label="attest refuses: $1"
  seen=$(attest "$id" || true)
  must grep -q -- "MISSING WALL: $3" <<<"$seen"
  [ -n "$4" ] || return 0
  label="probe notices: $1"
  seen=$(docker exec -i "$id" python3 - "${blocks[@]}" <"$here/probe.py" 2>&1 || true)
  must grep -q -- "FAIL $4" <<<"$seen"
}
mkdir -p "$run/fake-secret"
mutant "an open network" $'services:\n  sandbox:\n    networks: [inner, outer]' \
  "must be on exactly one network" "no route to"
mutant "a docker socket mount" "services:
  sandbox:
    volumes:
      - $run/fake-secret:/var/run/docker.sock:ro" "unexpected mount at .*docker.sock" "absent /var/run/docker.sock"
mutant "a secrets mount" "services:
  sandbox:
    volumes:
      - $run/fake-secret:/run/secrets:ro" "unexpected mount at /run/secrets" "absent /run/secrets"
mutant "a writable root" $'services:\n  sandbox:\n    read_only: false\n    user: "0:0"' \
  "root filesystem is writable" "read-only /etc/probe"
mutant "a database address in the environment" \
  $'services:\n  sandbox:\n    environment:\n      DATABASE_URL: postgres://synthetic' \
  "environment variable DATABASE_URL is not allowed" ""
mutant "the host cgroup namespace" $'services:\n  sandbox:\n    cgroup: host' \
  "shares the host cgroup namespace" ""
mutant "a sandbox answering to the gateway's name" \
  $'services:\n  sandbox:\n    networks:\n      inner:\n        aliases: [stub]' \
  "answers to the gateway's or the gate's name" ""

# The sandbox as compose.yaml has it, again; now weaken the proxy.
compose up -d --no-deps --force-recreate sandbox >/dev/null 2>&1
sandbox=$(compose ps -q sandbox)
proxy_mutant() { # name, override body, attest line
  printf '%s\n' "$2" >"$run/mutant.yaml"
  compose -f "$run/mutant.yaml" up -d --no-deps --force-recreate model-proxy >/dev/null 2>&1
  sleep 2
  label="attest refuses: $1"
  local seen
  seen=$(attest "$sandbox" || true)
  must grep -q -- "MISSING WALL: $3" <<<"$seen"
}
proxy_mutant "a proxy with another mount" "services:
  model-proxy:
    volumes:
      - $run/fake-secret:/extra:ro" "proxy: unexpected or writable mount at /extra"
label="attest refuses: a proxy set to another gateway than the expected one"
seen=$(attest "$sandbox" gateway:8000 || true)
must grep -q -- "MISSING WALL: proxy: not the expected gateway" <<<"$seen"
label="attest refuses: another sandbox image"
seen=$(attest "$sandbox" stub:8000 "python@sha256:$(printf '%064d' 0)" || true)
must grep -q -- "MISSING WALL: not the expected sandbox image" <<<"$seen"
label="attest refuses: a proxy set to another gate than the expected one"
seen=$(attest "$sandbox" stub:8000 "$SANDBOX_IMAGE" gate:11445 || true)
must grep -q -- "MISSING WALL: proxy: not the expected gate\$" <<<"$seen"
# The gate is only asked through a proxy that is otherwise accepted.
compose up -d --no-deps --force-recreate model-proxy >/dev/null 2>&1
sleep 2
label="attest refuses: a gate that answers callers without the agent token"
touch "$run/stub/open-gate"
seen=$(attest "$sandbox" || true)
rm -f "$run/stub/open-gate"
must grep -q -- "MISSING WALL: proxy: the gate does not answer as the inference gate" <<<"$seen"
proxy_mutant "a proxy told where the gateway is" \
  $'services:\n  model-proxy:\n    extra_hosts: ["stub:host-gateway"]' "proxy: ExtraHosts is not empty"
# A second container on the way out that also answers to the gateway's name.
printf '%s\n' "services:
  standin:
    image: $STUB_IMAGE
    command: [\"sleep\", \"600\"]
    networks:
      outer:
        aliases: [stub]" >"$run/standin.yaml"
compose up -d --no-deps --force-recreate model-proxy >/dev/null 2>&1
compose -f "$run/standin.yaml" up -d --no-deps standin >/dev/null 2>&1
sleep 2
label="attest refuses: a stand-in gateway on the outer network"
seen=$(attest "$sandbox" || true)
must grep -q -- "MISSING WALL: proxy: the containers on the outer network" <<<"$seen"
compose -f "$run/standin.yaml" rm -sf standin >/dev/null 2>&1
label="attest accepts the walls again"
must attest "$sandbox"
proxy_mutant "a full-scope token" "services:
  model-proxy:
    volumes:
      - $run/secrets/full:/run/smp/gateway-token:ro" "proxy: the gateway does not confirm"
label="with a full-scope token no model call is served"
must docker exec "$sandbox" python3 -c '
import http.client,json,time
for _ in range(50):
    c=http.client.HTTPConnection("model-proxy-inner",8790,timeout=10)
    c.request("POST","/v1/chat/completions",json.dumps({"model":"auto"}),{"Content-Type":"application/json"})
    r=c.getresponse(); b=r.read().decode()
    if r.status!=503: break
    time.sleep(0.2)
assert r.status==403 and "token_too_broad" in b, (r.status,b)
'

if [ "$fail" = 0 ]; then echo "WALLS: PASS"; else echo "WALLS: FAIL"; fi
exit "$fail"
