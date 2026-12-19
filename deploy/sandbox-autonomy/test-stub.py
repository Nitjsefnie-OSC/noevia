#!/usr/bin/env python3
"""Synthetic model gateway and inference gate for test-walls.sh. No model, no real data.

`/stub/owner` present means the owner is chatting. `/stub/open-gate` present makes the gate
answer callers without the agent token, as a stand-in for it would. A chat with `"stream": true` sends events until
the caller hangs up, and records that it did.
"""
import json
import os
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, value, status=200):
        body = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/gate/v1/health":
            self.reply({"ok": True, "router_up": True})
        elif self.path == "/gate/v1/user-active":
            token = self.headers.get("x-noevia-class-token")
            if token == "synthetic-gate-token" or os.path.exists("/stub/open-gate"):
                self.reply({"userActive": os.path.exists("/stub/owner")})
            elif token is None:
                self.reply({"error": {"code": "token_required"}}, 401)
            else:
                self.reply({"error": {"code": "forbidden"}}, 403)
        elif self.path == "/v1/token":
            # The second token stands for a full one: it lists only roles, so a check of names passes it.
            token = self.headers.get("Authorization", "").removeprefix("Bearer ")
            scopes = {"synthetic-gateway-token": ["inference:local"], "synthetic-full-token": ["inference"]}
            self.reply({"object": "token", "scopes": scopes.get(token, [])})
        elif self.path == "/v1/models":
            self.reply({"data": [{"id": "fast"}]})
        else:
            self.reply({"canary": True})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        if not body.get("stream"):
            self.reply({"ok": True})
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        try:
            while True:
                self.wfile.write(b"data: {}\n\n")
                self.wfile.flush()
                time.sleep(0.05)
        except OSError:
            open("/stub/cancelled", "w").close()


ThreadingHTTPServer(("0.0.0.0", 8000), Handler).serve_forever()
