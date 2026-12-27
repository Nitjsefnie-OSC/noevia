"""Fake sidecar for the cli-runner tests (synthetic only; never talks to a network).

Speaks what deploy/cli-runner/sidecar/src/server.mjs speaks, on the unix socket in SIDECAR_SOCKET:
  POST /turn {prompt,...} -> 200 NDJSON (init, text "echo:<prompt>", one unknown kind, result); prompt "busy" -> 409;
                             prompt "slow" -> init, then waits for /turn/cancel (at most 10 s), then an error event
  POST /turn/cancel       -> {"ok":true}, and touches <home>/cancelled
It exits by itself when the runner that started it is gone, and after 120 s at most.
At start it records what it was given in <home>/sidecar-env.json (names of every variable, the values of the
SIDECAR_* ones, its pid and uid).
"""
import http.server
import json
import os
import socketserver
import threading
import time

# A fixture never outlives the runner that started it: it exits as soon as its parent changes (the runner died
# without stopping it), and after 120 s whatever happens (no test needs it that long).
parent = os.getppid()


def watchdog():
    end = time.time() + 120
    while os.getppid() == parent and time.time() < end:
        time.sleep(0.2)
    os._exit(0)


threading.Thread(target=watchdog, daemon=True).start()

home = os.environ["SIDECAR_HOME"]
sock = os.environ["SIDECAR_SOCKET"]
with open(os.path.join(home, "sidecar-env.json"), "w") as f:
    json.dump({
        "names": sorted(os.environ),
        "sidecar": {k: v for k, v in os.environ.items() if k.startswith("SIDECAR_")},
        "pid": os.getpid(),
        "uid": os.getuid(),
    }, f)


class Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True


class Handler(http.server.BaseHTTPRequestHandler):
    def address_string(self):
        return "unix"

    def log_message(self, *args):
        pass

    def body(self):
        n = int(self.headers.get("Content-Length") or 0)
        return json.loads(self.rfile.read(n) or b"{}")

    def lines(self, events):
        self.send_response(200)
        self.send_header("content-type", "application/x-ndjson")
        self.end_headers()
        for e in events:
            self.wfile.write((json.dumps(e) + "\n").encode())
            self.wfile.flush()

    def do_POST(self):
        if self.path == "/turn/cancel":
            open(os.path.join(home, "cancelled"), "w").close()
            out = b'{"ok":true}'
            self.send_response(200)
            self.send_header("content-length", str(len(out)))
            self.end_headers()
            self.wfile.write(out)
            return
        if self.path != "/turn":
            self.send_error(404)
            return
        req = self.body()
        with open(os.path.join(home, "turns.jsonl"), "a") as f:
            f.write(json.dumps(req) + "\n")
        prompt = req.get("prompt", "")
        if prompt == "busy":
            self.send_response(409)
            self.send_header("content-length", "2")
            self.end_headers()
            self.wfile.write(b"{}")
            return
        if prompt == "slow":
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{"type":"init","model":"fake"}\n')
            self.wfile.flush()
            end = time.time() + 10
            while time.time() < end and not os.path.exists(os.path.join(home, "cancelled")):
                time.sleep(0.05)
            self.wfile.write(b'{"type":"error","kind":"cancelled"}\n')
            return
        self.lines([
            {"type": "init", "model": req.get("model") or "fake"},
            {"type": "text", "text": "echo:" + prompt},
            {"type": "bogus", "secret": "never relayed"},
            {"type": "result", "ok": True, "usage": {"input_tokens": 3, "output_tokens": 2}},
        ])


# A sidecar still starting: <account>/slow-start holds the socket back.
if os.path.exists(os.path.join(home, "..", "slow-start")):
    # Its pid, whole from the moment the file is there.
    with open(os.path.join(home, "..", "starting.tmp"), "w") as f:
        f.write(str(os.getpid()))
    os.rename(os.path.join(home, "..", "starting.tmp"), os.path.join(home, "..", "starting"))
    time.sleep(30)

old = os.umask(0o177)
if os.path.exists(sock):
    os.remove(sock)
srv = Server(sock, Handler, bind_and_activate=False)
srv.server_bind()
# A sidecar between its two steps: <account>/slow-listen holds back the listening, with the socket's file already there.
if os.path.exists(os.path.join(home, "..", "slow-listen")):
    time.sleep(1)
srv.server_activate()
os.umask(old)
srv.serve_forever()
