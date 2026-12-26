#!/usr/bin/env python3
"""restore-real-app-lib.py: synthetic data seeding, mock loopback server and verification helpers
for deploy/backups/restore-real-app.sh (Priority 6A real-app restore-startup reconcile check).

SYNTHETIC DATA ONLY. Never reads any real path, backup, Diary store or production key.
Prints counts, status codes, ids and hashes only; never prints tokens, passwords or key material.
"""
import hashlib
import http.server
import json
import os
import secrets
import socket
import sqlite3
import stat
import sys
import tarfile
import time
import urllib.error
import urllib.parse
import urllib.request


def sha_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def sha_str(s):
    return hashlib.sha256(s.encode("utf-8")).hexdigest()


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        print(s.getsockname()[1])


# ------------------------------------------------------------------ mock inference + external sink
def run_mock_server(port, sink_log, ready_file):
    """Loopback-only HTTP server:
    - GET /v1/models -> 200 synthetic model list (for GET /api/health inferenceUp check)
    - Any other request -> appends method + path to sink_log (proving 0 unintended external calls).
    """
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, fmt, *args):
            pass

        def _handle(self, method):
            length = int(self.headers.get("Content-Length", "0") or "0")
            if length > 0:
                self.rfile.read(min(length, 65536))
            if method == "GET" and self.path.split("?", 1)[0] == "/v1/models":
                body = json.dumps({
                    "object": "list",
                    "data": [{"id": "synthetic-restore-model", "object": "model"}],
                }).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return
            with open(sink_log, "a", encoding="utf-8") as f:
                f.write(f"{method} {self.path}\n")
            body = json.dumps({"recorded": True}).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            self._handle("GET")

        def do_POST(self):
            self._handle("POST")

        def do_PUT(self):
            self._handle("PUT")

        def do_DELETE(self):
            self._handle("DELETE")

    srv = http.server.ThreadingHTTPServer(("127.0.0.1", int(port)), Handler)
    with open(ready_file, "w", encoding="utf-8") as f:
        f.write("ready\n")
    try:
        srv.serve_forever(poll_interval=0.2)
    except KeyboardInterrupt:
        pass
    finally:
        srv.server_close()


def session_cookie_header(base_url, cookie_value):
    """Adjust a single `name=raw` session cookie for http (legacy) or https (`__Host-`)."""
    ck = cookie_value.strip()
    if "=" not in ck or ";" in ck:
        return ck
    name, val = ck.split("=", 1)
    if base_url.lower().startswith("https://") and name.strip() == "cowork_session":
        return f"__Host-noevia_session={val}"
    if base_url.lower().startswith("http://") and name.strip() == "__Host-noevia_session":
        return f"cowork_session={val}"
    return ck


# ------------------------------------------------------------------ HTTP helper (never prints secrets)
def http_req(base_url, method, path, token_file=None, cookie_file=None, body_file=None):
    url = base_url.rstrip("/") + path
    headers = {"Accept": "application/json", "Origin": base_url.rstrip("/")}
    if token_file and token_file != "-":
        tok = open(token_file, "r", encoding="utf-8").read().strip()
        headers["Authorization"] = f"Bearer {tok}"
    if cookie_file and cookie_file != "-":
        ck = session_cookie_header(base_url, open(cookie_file, "r", encoding="utf-8").read())
        headers["Cookie"] = ck
    data = None
    if body_file and body_file != "-":
        data = open(body_file, "rb").read()
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=10) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            print(json.dumps({"status": resp.status, "body": raw}))
    except urllib.error.HTTPError as e:
        raw = e.read().decode("utf-8", errors="replace")
        print(json.dumps({"status": e.code, "body": raw}))
    except Exception as e:
        print(json.dumps({"status": 0, "error": type(e).__name__}))


# ------------------------------------------------------------------ offline state seeding
def seed_offline(src_root, owner_uid, project_id, blob_mb, meta_out, member_cookie_out):
    """Add synthetic projects file, member user + session, agents.db runs (including one with
    external tool activity), Code/Browser task journals (including one with external tool activity),
    permission-checked files, n8n workflow export, and conversation import fixture."""
    web_root = os.path.join(src_root, "noevia-web")
    ui_data = os.path.join(web_root, "ui-data")
    n8n_root = os.path.join(src_root, "n8n")

    for d, mode in [
        (os.path.join(web_root, "private"), 0o700),
        (os.path.join(web_root, "config"), 0o750),
        (os.path.join(web_root, "blobs"), 0o750),
        (os.path.join(n8n_root, "workflows"), 0o750),
    ]:
        os.makedirs(d, exist_ok=True)
        os.chmod(d, mode)

    def put(path, content, mode):
        with open(path, "wb") as f:
            f.write(content if isinstance(content, bytes) else content.encode("utf-8"))
        os.chmod(path, mode)

    put(os.path.join(web_root, "private", "owner-note.txt"), "synthetic private note\n", 0o600)
    put(os.path.join(web_root, "config", "settings.json"), json.dumps({"synthetic": True, "drill": "6a-real"}), 0o640)
    put(os.path.join(web_root, "blobs", "attachment.bin"), os.urandom(int(blob_mb) * 1024 * 1024), 0o640)

    # 1. Add a searchable source file to the synthetic project's projects.json
    user_dir = os.path.join(ui_data, "users", owner_uid)
    os.makedirs(user_dir, mode=0o700, exist_ok=True)
    proj_file = os.path.join(user_dir, "projects.json")
    raw_projects = json.load(open(proj_file, "r", encoding="utf-8"))
    proj_list = raw_projects.get("projects", []) if isinstance(raw_projects, dict) else raw_projects
    matched = False
    for p in proj_list:
        if isinstance(p, dict) and p.get("id") == project_id:
            files = p.setdefault("files", [])
            files.append({
                "name": "restore-notes.md",
                "size": 92,
                "content": "Synthetic restore drill source document containing synthetic cobalt index needle 6a.",
                "addedAt": int(time.time() * 1000),
            })
            matched = True
            break
    if not matched:
        raise RuntimeError(f"project {project_id} not found in projects.json")
    put(proj_file, json.dumps(raw_projects, indent=2), 0o600)

    # 2. Add a non-admin member user + valid session cookie in cowork.db (for RBAC tests)
    now_ms = int(time.time() * 1000)
    member_uid = "00000000-0000-4000-8000-000000000002"
    raw_sid = secrets.token_hex(32)
    sid_hash = hashlib.sha256(raw_sid.encode("utf-8")).hexdigest()
    csrf_hash = hashlib.sha256(secrets.token_hex(16).encode("utf-8")).hexdigest()
    cdb = sqlite3.connect(os.path.join(ui_data, "cowork.db"))
    cdb.execute(
        "INSERT INTO users(id, username, username_norm, display_name, role, password_hash, "
        "webauthn_user_id, disabled_at, created_at, updated_at) VALUES(?,?,?,?,?,?,?,NULL,?,?)",
        (
            member_uid,
            "qa-member",
            "qa-member",
            "QA Member",
            "member",
            "$argon2id$v=19$m=19456,t=2,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "webauthn-qa-member-synth",
            now_ms,
            now_ms,
        ),
    )
    cdb.execute(
        "INSERT INTO sessions(id_hash, user_id, csrf_hash, created_at, last_seen_at, expires_at, user_agent, ip) "
        "VALUES(?,?,?,?,?,?,?,?)",
        (sid_hash, member_uid, csrf_hash, now_ms, now_ms, now_ms + 86_400_000, "synthetic-drill", "127.0.0.1"),
    )
    cdb.commit()
    cdb.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    cdb.close()
    put(member_cookie_out, f"cowork_session={raw_sid}\n", 0o600)

    # 3. Seed agents.db with completed, queued, and running-with-external-effect runs
    run_done = "11111111111111111111111111111111"
    run_queued = "22222222222222222222222222222222"
    run_external = "33333333333333333333333333333333"
    run_started = "44444444444444444444444444444444"
    adb = sqlite3.connect(os.path.join(ui_data, "agents.db"))
    adb.execute(
        "INSERT INTO runs(id,user_id,agent_id,routine_id,trig,kind,state,channel,title,"
        "created_at,started_at,ended_at,model,tokens_in,tokens_out,tool_calls,error_code,reason,archived) "
        "VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        (run_done, owner_uid, "noevia", None, "manual", "brief", "done", "brief",
         "Completed synthetic brief", now_ms - 5000, now_ms - 4000, now_ms - 3000,
         "synthetic-restore-model", 120, 40, 1, None, None, 0),
    )
    adb.execute(
        "INSERT INTO runs(id,user_id,agent_id,routine_id,trig,kind,state,channel,title,"
        "created_at,started_at,ended_at,model,tokens_in,tokens_out,tool_calls,error_code,reason,archived) "
        "VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        (run_queued, owner_uid, "noevia", None, "manual", "brief", "queued", "brief",
         "Queued synthetic brief", now_ms - 2000, None, None,
         None, 0, 0, 0, None, None, 0),
    )
    adb.execute(
        "INSERT INTO runs(id,user_id,agent_id,routine_id,trig,kind,state,channel,title,"
        "created_at,started_at,ended_at,model,tokens_in,tokens_out,tool_calls,error_code,reason,archived) "
        "VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        (run_external, owner_uid, "noevia", None, "manual", "brief", "running", "brief",
         "External dispatch already sent before backup", now_ms - 1000, now_ms - 900, None,
         "synthetic-restore-model", 200, 60, 1, None, None, 0),
    )
    # a run that had started (no tool calls yet) when the backup was taken: must come back interrupted
    adb.execute(
        "INSERT INTO runs(id,user_id,agent_id,routine_id,trig,kind,state,channel,title,"
        "created_at,started_at,ended_at,model,tokens_in,tokens_out,tool_calls,error_code,reason,archived) "
        "VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        (run_started, owner_uid, "noevia", None, "manual", "brief", "running", "brief",
         "Started synthetic brief", now_ms - 1500, now_ms - 1400, None,
         "synthetic-restore-model", 10, 0, 0, None, None, 0),
    )
    adb.execute(
        "INSERT INTO run_events(run_id,user_id,seq,at,event,step,tool,arg,ok) VALUES(?,?,?,?,?,?,?,?,?)",
        (run_external, owner_uid, 1, now_ms - 850, "tool.started", "dispatch", "external_webhook", "idem-agent-0001", None),
    )
    adb.execute(
        "INSERT INTO run_events(run_id,user_id,seq,at,event,step,tool,arg,ok) VALUES(?,?,?,?,?,?,?,?,?)",
        (run_external, owner_uid, 2, now_ms - 800, "tool.completed", "dispatch", "external_webhook", "idem-agent-0001", 1),
    )
    adb.commit()
    adb.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    adb.close()

    # 4. Seed users/<owner_uid>/jobs/*.jsonl with Code & Browser task journals
    jobs_dir = os.path.join(user_dir, "jobs")
    os.makedirs(jobs_dir, mode=0o700, exist_ok=True)
    task_code_ext = "00000000-0000-4000-8000-000000000101"
    task_code_wait = "00000000-0000-4000-8000-000000000102"
    task_browser_run = "00000000-0000-4000-8000-000000000103"
    task_code_done = "00000000-0000-4000-8000-000000000104"

    def write_journal(tid, events):
        lines = []
        for idx, (etype, data) in enumerate(events, start=1):
            row = {"job": tid, "seq": idx, "type": etype, "at": now_ms - 1000 + idx * 10, "data": data}
            lines.append(json.dumps(row, separators=(",", ":")))
        put(os.path.join(jobs_dir, f"{tid}.jsonl"), "\n".join(lines) + "\n", 0o600)

    write_journal(task_code_ext, [
        ("job.created", {"kind": "code", "projectId": project_id, "parentId": None, "capabilities": []}),
        ("job.started", {}),
        ("tool.started", {"tool": "external_dispatch", "idemKey": "idem-code-0001"}),
        ("tool.completed", {"tool": "external_dispatch", "idemKey": "idem-code-0001", "ok": True}),
    ])
    write_journal(task_code_wait, [
        ("job.created", {"kind": "code", "projectId": project_id, "parentId": None, "capabilities": []}),
        ("job.started", {}),
        ("approval.requested", {"tool": "write_file", "target": "synthetic.txt"}),
    ])
    write_journal(task_browser_run, [
        ("job.created", {"kind": "browser", "projectId": project_id, "parentId": None, "capabilities": []}),
        ("job.started", {}),
    ])
    write_journal(task_code_done, [
        ("job.created", {"kind": "code", "projectId": project_id, "parentId": None, "capabilities": []}),
        ("job.started", {}),
        ("job.completed", {"result": {"summary": "synthetic completed task"}}),
    ])

    # 5. Seed synthetic n8n workflow export (active=True in export; restore import must hold active=0)
    wf_obj = {
        "id": "wf-synth-6a-001",
        "name": "Synthetic Restore Daily Brief",
        "active": True,
        "nodes": [
            {"id": "n1", "name": "Schedule Trigger", "type": "n8n-nodes-base.scheduleTrigger", "position": [0, 0]},
            {"id": "n2", "name": "Noevia Brief", "type": "n8n-nodes-noevia.noevia", "position": [240, 0]},
        ],
        "connections": {
            "Schedule Trigger": {"main": [[{"node": "Noevia Brief", "type": "main", "index": 0}]]}
        },
        "settings": {"executionOrder": "v1"},
    }
    wf_path = os.path.join(n8n_root, "workflows", "synthetic-daily-brief.json")
    wf_bytes = json.dumps(wf_obj, indent=2, sort_keys=True) + "\n"
    put(wf_path, wf_bytes, 0o640)

    # 6. Seed synthetic conversation import fixture (to test POST /api/import/conversations post-restore)
    conv_fixture = {
        "format": "noevia-conversations-v1",
        "chats": [
            {
                "id": "c-synth-postrestore-wf1",
                "title": "Restored Workflow Import Verification",
                "project": "Synthetic Restore Project",
                "history": [
                    {"role": "user", "content": "Verify restored-workflow-beacon import after recovery."},
                    {"role": "assistant", "content": "Confirmed restored-workflow-beacon imported cleanly."},
                ],
            }
        ],
    }
    put(os.path.join(web_root, "config", "import-fixture.json"), json.dumps(conv_fixture, indent=2), 0o640)

    meta = {
        "owner_uid": owner_uid,
        "member_uid": member_uid,
        "project_id": project_id,
        "run_done": run_done,
        "run_queued": run_queued,
        "run_started": run_started,
        "run_external": run_external,
        "task_code_ext": task_code_ext,
        "task_code_wait": task_code_wait,
        "task_browser_run": task_browser_run,
        "task_code_done": task_code_done,
        "workflow_digest": sha_str(json.dumps(wf_obj, sort_keys=True)),
    }
    put(meta_out, json.dumps(meta, indent=2, sort_keys=True), 0o600)
    print(f"seeded offline state: runs=3 tasks=4 project={project_id}")


# ------------------------------------------------------------------ manifest & verification
def manifest(root, out_json):
    entries = {}
    for base, dirs, files in os.walk(root):
        dirs.sort()
        files.sort()
        for name in dirs + files:
            full = os.path.join(base, name)
            rel = os.path.relpath(full, root)
            # Skip transient SQLite WAL/SHM/lock files that change on live open
            if rel.endswith(("-wal", "-shm", ".lock")):
                continue
            st = os.lstat(full)
            rec = {"mode": f"{stat.S_IMODE(st.st_mode):04o}", "size": st.st_size}
            if stat.S_ISDIR(st.st_mode):
                rec["kind"] = "dir"
            elif stat.S_ISLNK(st.st_mode):
                rec["kind"] = "link"
                rec["target"] = os.readlink(full)
            else:
                rec["kind"] = "file"
                rec["sha256"] = sha_file(full)
            entries[rel] = rec
    with open(out_json, "w", encoding="utf-8") as f:
        json.dump(entries, f, indent=2, sort_keys=True)
    print(f"manifest entries={len(entries)}")


def compare_manifest(src_json, dst_json):
    a = json.load(open(src_json, "r", encoding="utf-8"))
    b = json.load(open(dst_json, "r", encoding="utf-8"))
    diffs = []
    for k in sorted(set(a) | set(b)):
        if k not in a:
            diffs.append(f"extra: {k}")
        elif k not in b:
            diffs.append(f"missing: {k}")
        elif a[k] != b[k]:
            diffs.append(f"changed: {k} ({a[k]} vs {b[k]})")
    if diffs:
        for d in diffs[:20]:
            print(d)
        sys.exit(1)
    print(f"manifest match entries={len(a)}")


def import_n8n_workflow(wf_path, out_db, expected_digest):
    """Import a restored n8n workflow JSON into a fresh SQLite workflow store, enforcing active=0
    (disabled on restore so scheduled triggers never fire automatically) and verifying digest."""
    wf = json.load(open(wf_path, "r", encoding="utf-8"))
    if not isinstance(wf.get("nodes"), list) or len(wf["nodes"]) < 2:
        print("workflow invalid: missing nodes")
        sys.exit(1)
    if not isinstance(wf.get("connections"), dict) or not wf["connections"]:
        print("workflow invalid: missing connections")
        sys.exit(1)
    digest = sha_str(json.dumps(wf, sort_keys=True))
    if digest != expected_digest:
        print(f"workflow digest mismatch: {digest} != {expected_digest}")
        sys.exit(1)
    db = sqlite3.connect(out_db)
    db.execute(
        "CREATE TABLE workflow_entity(id TEXT PRIMARY KEY, name TEXT NOT NULL, active INTEGER NOT NULL, "
        "nodes TEXT NOT NULL, connections TEXT NOT NULL, settings TEXT NOT NULL)"
    )
    # Force active=0 on restore so triggers never auto-fire before operator review.
    db.execute(
        "INSERT INTO workflow_entity VALUES(?,?,0,?,?,?)",
        (
            wf["id"],
            wf["name"],
            json.dumps(wf["nodes"], sort_keys=True),
            json.dumps(wf["connections"], sort_keys=True),
            json.dumps(wf.get("settings", {}), sort_keys=True),
        ),
    )
    db.commit()
    row = db.execute("SELECT id, name, active FROM workflow_entity WHERE id=?", (wf["id"],)).fetchone()
    db.close()
    if row != (wf["id"], wf["name"], 0):
        print(f"workflow import row mismatch: {row}")
        sys.exit(1)
    print(f"workflow imported id={row[0]} nodes={len(wf['nodes'])} active={row[2]}")


def db_integrity(db_path):
    conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    res = [r[0] for r in conn.execute("PRAGMA integrity_check").fetchall()]
    conn.close()
    if res != ["ok"]:
        print(f"integrity_check failed: {res}")
        sys.exit(1)
    print(f"integrity ok: {os.path.basename(db_path)}")


def zcreate(archive, base, name):
    with tarfile.open(archive, "w:zst") as t:
        t.add(os.path.join(base, name), arcname=name)


def zextract(archive, dest):
    with tarfile.open(archive, "r:zst") as t:
        members = t.getmembers()
        t.extractall(dest, members=members, filter="tar")
        for m in members:
            if not m.issym():
                os.chmod(os.path.join(dest, m.name), m.mode & 0o7777)


def main(args):
    cmd = args[0] if args else ""
    if cmd == "free-port":
        free_port()
    elif cmd == "mock-server":
        run_mock_server(args[1], args[2], args[3])
    elif cmd == "http":
        http_req(
            args[1],
            args[2],
            args[3],
            args[4] if len(args) > 4 else "-",
            args[5] if len(args) > 5 else "-",
            args[6] if len(args) > 6 else "-",
        )
    elif cmd == "seed-offline":
        seed_offline(args[1], args[2], args[3], args[4], args[5], args[6])
    elif cmd == "manifest":
        manifest(args[1], args[2])
    elif cmd == "compare-manifest":
        compare_manifest(args[1], args[2])
    elif cmd == "import-n8n-workflow":
        import_n8n_workflow(args[1], args[2], args[3])
    elif cmd == "db-integrity":
        db_integrity(args[1])
    elif cmd == "zcreate":
        zcreate(args[1], args[2], args[3])
    elif cmd == "zextract":
        zextract(args[1], args[2])
    else:
        print(__doc__)
        sys.exit(2)


if __name__ == "__main__":
    main(sys.argv[1:])
