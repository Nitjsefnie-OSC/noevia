#!/usr/bin/env bash
# The phone app's path against the real Hermes image: Noevia's proxy with a workspace:hermes token, to
# a Hermes that requires sign-in, to a stub model. REST and chat over the gateway socket.
#
#   scripts/test-hermes-phone-path.sh <noevia-server suite_2 test binary>
#
# The binary comes from `cargo test -p noevia-server --test suite_2 --no-run`, built from this checkout.
# Everything is synthetic and disposable: an internal network with no route out, no published port,
# three containers, all removed on exit. The images must already be present.
set -euo pipefail

bin=$(readlink -f "${1:?usage: $0 <suite_2 test binary>}")
root=$(cd "$(dirname "$0")/.." && pwd -P)
hermes=${HERMES_IMAGE:-nousresearch/hermes-agent@sha256:d4d5a7ccb8970eb225a094b96e310c3ab72f7ce271d79e9c54e91b5e7bf2bd7b}
runner=${RUNNER_IMAGE:-ubuntu@sha256:59ece4bf6b7ecc5850550e13c2703fd252715fa4b0108bddb402651f68274c4c}
for image in "$hermes" "$runner"; do
  docker image inspect "$image" >/dev/null || { echo "missing image: $image" >&2; exit 2; }
done

name=noevia-hermes-it-$$
work=$(mktemp -d "${TMPDIR:-/tmp}/$name.XXXXXX")
cleanup() {
  docker rm -f "$name-hermes" "$name-model" "$name-test" >/dev/null 2>&1 || true
  docker network rm "$name" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

mkdir -p "$work/home/workspace"
(umask 077; openssl rand -hex 32 > "$work/token")

cat > "$work/home/config.yaml" <<'YAML'
model:
  provider: custom
  base_url: "http://model:18999/v1"
  default: synthetic-model
  context_length: 131072
  api_key: no-key-required
platform_toolsets:
  cli: [memory]
  api_server: [memory]
auxiliary:
  title_generation:
    enabled: false
telemetry:
  shared_metrics:
    enabled: false
    send: false
model_catalog:
  enabled: false
tools:
  connectors:
    enabled: false
dashboard:
  session_token_auth:
    enabled: true
webapp:
  enabled: true
  host: 0.0.0.0
  port: 9119
  # The Host the test's requests name.
  public_url: "http://front.test/app/hermes"
YAML

cat > "$work/model.py" <<'PY'
import http.server, json

class H(http.server.BaseHTTPRequestHandler):
    def send(self, kind, body):
        self.send_response(200)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        model = {"id": "synthetic-model", "object": "model", "context_length": 131072}
        self.send("application/json", json.dumps({"object": "list", "data": [model]}).encode())

    def do_POST(self):
        asked = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)) or b"{}")
        print("model call", self.path, flush=True)
        base = {"id": "c1", "model": "synthetic-model", "created": 1}
        usage = {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
        text = "SYNTHETIC-REPLY from the stub model."
        if not asked.get("stream"):
            message = {"role": "assistant", "content": text}
            choice = {"index": 0, "message": message, "finish_reason": "stop"}
            body = {**base, "object": "chat.completion", "choices": [choice], "usage": usage}
            return self.send("application/json", json.dumps(body).encode())
        def chunk(delta, finish, **more):
            choice = {"index": 0, "delta": delta, "finish_reason": finish}
            return "data: " + json.dumps({**base, "object": "chat.completion.chunk", "choices": [choice], **more}) + "\n\n"
        stream = chunk({"role": "assistant", "content": text}, None) + chunk({}, "stop", usage=usage) + "data: [DONE]\n\n"
        self.send("text/event-stream", stream.encode())

http.server.ThreadingHTTPServer(("0.0.0.0", 18999), H).serve_forever()
PY

user="$(id -u):$(id -g)"
limits=(--user "$user" --cap-drop ALL --security-opt no-new-privileges:true --pids-limit 512 --pull never)
docker network create --internal "$name" >/dev/null
docker run -d --name "$name-model" --network "$name" --network-alias model "${limits[@]}" --memory 512m \
  -v "$work/model.py:/it/model.py:ro" --entrypoint /opt/hermes/.venv/bin/python "$hermes" -I /it/model.py >/dev/null
docker run -d --name "$name-hermes" --network "$name" --network-alias hermes "${limits[@]}" --memory 4g --cpus 4 \
  --init --tmpfs /tmp:size=256m -w /opt/data/workspace \
  -v "$work/home:/opt/data" -v "$work/token:/run/dashboard-token:ro" \
  -e HERMES_HOME=/opt/data -e HOME=/opt/data -e TERMINAL_CWD=/opt/data/workspace \
  -e XDG_RUNTIME_DIR=/tmp/hermes-runtime -e HERMES_DASHBOARD_SESSION_TOKEN=file:/run/dashboard-token \
  --entrypoint /opt/hermes/.venv/bin/hermes "$hermes" gateway run >/dev/null
up=0
# It listens before its gateway is ready (503 gateway_not_ready until then).
for _ in $(seq 1 90); do
  if docker exec "$name-hermes" /opt/hermes/.venv/bin/python -I -c \
    'import urllib.request as u; u.urlopen(u.Request("http://127.0.0.1:9119/api/status", headers={"Host": "front.test"}), timeout=3)' \
    >/dev/null 2>&1; then up=1; break; fi
  sleep 2
done
if [ "$up" != 1 ]; then
  echo "Hermes did not become ready" >&2
  docker logs --tail 60 "$name-hermes" >&2
  exit 1
fi

status=0
docker run --rm --name "$name-test" --network "$name" "${limits[@]}" --memory 4g \
  -v "$bin:/it/suite_2:ro" -v "$work/token:/it/token:ro" -v "$root:$root:ro" \
  -e NOEVIA_IT_HERMES=hermes:9119 -e NOEVIA_IT_HERMES_TOKEN_FILE=/it/token \
  "$runner" /it/suite_2 --ignored --exact workspace_token::the_real_hermes_serves_the_phone_path \
  --nocapture || status=$?

# What Hermes wrote down, on its output and in its own log files: neither its token nor a Noevia token
# may be there. (The count of ticket addresses says whether this image logs addresses at all; that no
# token is ever put in one is what the proxy's own tests pin.)
docker logs "$name-hermes" > "$work/hermes.log" 2>&1
find "$work/home" -type f -name '*.log' -exec cat {} + >> "$work/hermes.log"
echo "log lines: $(wc -l < "$work/hermes.log"), with a ticket in an address: $(grep -c 'ticket=' "$work/hermes.log" || true)"
echo "model calls: $(docker logs "$name-model" 2>&1 | grep -c 'model call /v1/chat/completions' || true)"
if grep -qF -f "$work/token" "$work/hermes.log"; then echo "FAIL: Hermes' token is in its logs" >&2; status=1; fi
if grep -q 'nvs_[A-Za-z0-9_-]\{20,\}' "$work/hermes.log"; then echo "FAIL: a Noevia token is in Hermes' logs" >&2; status=1; fi
if [ "$status" != 0 ]; then
  grep -iE 'error|refus|reject|denied|traceback' "$work/hermes.log" | grep -vF -f "$work/token" | tail -30 >&2 || true
else
  echo "HERMES PHONE PATH: PASS"
fi
exit "$status"
