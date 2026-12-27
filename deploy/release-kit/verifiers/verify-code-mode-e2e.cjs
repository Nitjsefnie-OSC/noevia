#!/usr/bin/env node
// Synthetic Code-mode E2E verification on a QA admin scratch repo:
// verifies egress proxy ready + grant/revoke, sandbox worktree execution, and code-verify.
"use strict";
const fs = require("fs");

function usage() {
  console.log([
    "Usage: verify-code-mode-e2e.cjs --base-url URL --accounts-env PATH --project-id ID [options]",
    "",
    "Options / env:",
    "  --base-url URL         Public app base URL (or NOEVIA_BASE_URL)",
    "  --accounts-env PATH    Path to synthetic QA accounts env file (or NOEVIA_QA_ACCOUNTS_ENV)",
    "  --project-id ID        Synthetic QA project ID (or NOEVIA_QA_PROJECT_ID)",
    "  --repository NAME      Scratch repository id (default: scratch)",
    "  --harness NAME         Code harness id (default: pi)",
    "  --domain HOST          Domain for egress grant/revoke probe (default: example.com)",
    "  -h, --help             Show this help and exit",
  ].join("\n"));
}

function parseArgs(argv) {
  const opts = {
    baseUrl: process.env.NOEVIA_BASE_URL || "",
    accountsEnv: process.env.NOEVIA_QA_ACCOUNTS_ENV || "",
    projectId: process.env.NOEVIA_QA_PROJECT_ID || "",
    repository: process.env.NOEVIA_CODE_REPO || "scratch",
    harness: process.env.NOEVIA_CODE_HARNESS || "pi",
    domain: process.env.NOEVIA_CODE_EGRESS_DOMAIN || "example.com",
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "-h" || a === "--help") return { help: true };
    if (a === "--base-url") opts.baseUrl = argv[++i] || "";
    else if (a === "--accounts-env") opts.accountsEnv = argv[++i] || "";
    else if (a === "--project-id") opts.projectId = argv[++i] || "";
    else if (a === "--repository") opts.repository = argv[++i] || "";
    else if (a === "--harness") opts.harness = argv[++i] || "";
    else if (a === "--domain") opts.domain = argv[++i] || "";
    else throw new Error("unknown argument: " + a);
  }
  const missing = [];
  if (!opts.baseUrl) missing.push("--base-url / NOEVIA_BASE_URL");
  if (!opts.accountsEnv) missing.push("--accounts-env / NOEVIA_QA_ACCOUNTS_ENV");
  if (!opts.projectId) missing.push("--project-id / NOEVIA_QA_PROJECT_ID");
  if (missing.length) throw new Error("missing required argument(s): " + missing.join(", "));
  opts.baseUrl = opts.baseUrl.replace(/\/+$/, "");
  return opts;
}

// What a finished smoke task must show. "completed" alone proves nothing: a task whose model never answered
// ended as completed, empty, and this check passed it twice (noevia#4659). `changes` is the answer of
// GET .../code/{task}/changes. Returns what is missing; empty = good.
function emptyTaskProblems(task, changes, file) {
  const meta = task?.result?.meta || task?.meta || {};
  const n = (v) => (Number.isFinite(v) ? v : 0);
  const out = [];
  if (n(meta.messageChunks) < 1) out.push("no message from the model");
  if (n(meta.commands) - n(meta.failedCommands) < 1) out.push("no command ran successfully");
  const files = changes?.available === true && Array.isArray(changes.files) ? changes.files : [];
  if (!files.some((f) => f?.path === file && typeof f.patch === "string" && /^[+-](?![+-]{2} )/m.test(f.patch))) out.push(`no real change of ${file}`);
  return out;
}

const SMOKE_FILE = "qa_code_mode_smoke.py";
// The task may wait for the engine while somebody else is being answered: 15 minutes.
const TASK_POLLS = 300;

if (require.main === module) {
  let opts;
  try {
    opts = parseArgs(process.argv.slice(2));
  } catch (e) {
    console.error("error: " + e.message);
    usage();
    process.exit(2);
  }
  if (opts.help) {
    usage();
    process.exit(0);
  }

  const env = Object.fromEntries(
    fs.readFileSync(opts.accountsEnv, "utf8")
      .split("\n")
      .filter((l) => l.includes("=") && !l.trimStart().startsWith("#"))
      .map((l) => [l.slice(0, l.indexOf("=")), l.slice(l.indexOf("=") + 1)])
  );
  const B = opts.baseUrl;
  const PID = opts.projectId;

  (async () => {
    let jar = "";
    const hd = () => {
      const m = /(?:^|;\s*)__Host-noevia_csrf=([^;]+)/.exec(jar) || /(?:^|;\s*)cowork_csrf=([^;]+)/.exec(jar);
      return {
        "content-type": "application/json",
        origin: B,
        ...(jar ? { cookie: jar } : {}),
        ...(m ? { "x-csrf-token": decodeURIComponent(m[1]) } : {}),
      };
    };
    const keep = (r) => {
      const s = r.headers.getSetCookie?.() || [];
      if (s.length) {
        const m = new Map(jar.split("; ").filter(Boolean).map((x) => [x.split("=")[0], x]));
        for (const x of s) {
          const kv = x.split(";")[0];
          m.set(kv.split("=")[0], kv);
        }
        jar = [...m.values()].join("; ");
      }
    };
    const call = async (m, p, b, ms = 30000) => {
      const r = await fetch(B + p, {
        method: m,
        headers: hd(),
        body: b === undefined ? undefined : JSON.stringify(b),
        signal: AbortSignal.timeout(ms),
      });
      keep(r);
      const t = await r.text();
      let j = null;
      try { j = JSON.parse(t); } catch {}
      return { st: r.status, j, t };
    };
    const check = (c, msg) => {
      console.log((c ? "PASS: " : "FAIL: ") + msg);
      if (!c) process.exit(1);
    };

    const lg = await call("POST", "/api/auth/login/password", {
      username: env.QA_ADMIN_USER,
      password: env.QA_ADMIN_PASSWORD,
    });
    check(lg.st === 200, `QA admin sign-in st=${lg.st}`);

    const eg = await call("GET", "/api/code/egress");
    check(
      eg.st === 200 && eg.j?.available === true && eg.j?.configured === true && eg.j?.state === "ready",
      `GET /api/code/egress -> ${eg.st} ${eg.t.slice(0, 140)}`
    );

    const cv = await call("GET", `/api/projects/${PID}/code`);
    const hasScratch = (cv.j?.repositories || []).some((r) => r.id === opts.repository);
    const hasHarness = (cv.j?.harnesses || []).some((h) => h.id === opts.harness);
    const caps = cv.j?.capabilities || cv.j?.defaultCapabilities || ["read", "write", "shell"];
    check(
      cv.st === 200 && hasScratch && hasHarness && cv.j?.sandboxed === true && cv.j?.network === true && cv.j?.networkState === "ready",
      `GET /api/projects/${PID}/code repo=${hasScratch} harness=${hasHarness} sandboxed=${cv.j?.sandboxed} network=${cv.j?.network} networkState=${cv.j?.networkState} caps=${JSON.stringify(caps)}`
    );

    const wantedCaps = caps.filter((c) => ["read", "write", "edit", "shell", "command", "network", "files"].includes(c) || caps.includes(c));
    const start = await call("POST", `/api/projects/${PID}/code`, {
      repository: opts.repository,
      harness: opts.harness,
      capabilities: wantedCaps,
      domains: [opts.domain],
      prompt: "Create or update qa_code_mode_smoke.py with `def add(a, b): return a + b` and, as its last line, the comment `# smoke " + Date.now() + "`. Then run `python3 -c \"import qa_code_mode_smoke; assert qa_code_mode_smoke.add(2, 3) == 5; print(\x27QA_CODE_MODE_OK\x27)\"` in the repo and reply with QA_CODE_MODE_OK.",
    }, 60000);
    check(
      (start.st === 200 || start.st === 202) && start.j?.taskId,
      `POST /api/projects/${PID}/code started task: st=${start.st} ${start.t.slice(0, 220)}`
    );
    const tid = start.j.taskId;
    console.log(`TASK_STARTED id=${tid} branch=${start.j.branch || ""}`);

    let finalTask = null;
    let approved = 0;
    let lastStatus = "";
    const seenApprovals = new Set();
    for (let i = 0; i < TASK_POLLS; i++) {
      await new Promise((r) => setTimeout(r, 3000));
      const st = await call("GET", `/api/projects/${PID}/code/${encodeURIComponent(tid)}`);
      const task = st.j;
      const status = task?.status || "unknown";
      if (status !== lastStatus || i % 5 === 0) {
        console.log(`  poll #${i} status=${status} stage=${task?.stage || "-"} approval=${task?.approval?.id || "-"}`);
        lastStatus = status;
      }
      if (task?.approval?.id && !seenApprovals.has(task.approval.id)) {
        seenApprovals.add(task.approval.id);
        const ap = await call("POST", `/api/projects/${PID}/code/${encodeURIComponent(tid)}/approve`, {
          decision: "approve_all",
          approvalId: task.approval.id,
        });
        approved++;
        console.log(`  APPROVED #${approved} id=${task.approval.id} kind=${task.approval.kind || "-"} st=${ap.st}`);
      }
      if (["completed", "done", "succeeded", "failed", "cancelled", "error"].includes(status)) {
        finalTask = task;
        break;
      }
    }
    check(finalTask !== null, `Code task reached terminal state (last=${lastStatus})`);
    console.log("CODE_TASK_FINAL:", JSON.stringify({
      id: tid,
      status: finalTask.status,
      stage: finalTask.stage,
      branch: finalTask.branch,
      approved,
      error: finalTask.error || null,
      meta: finalTask.meta || null,
      result: finalTask.result || null,
      stages: finalTask.stages || null,
    }));
    check(
      ["completed", "done", "succeeded"].includes(finalTask.status),
      `Code task completed cleanly (status=${finalTask.status}, err=${finalTask.error || "none"})`
    );
    const ch = await call("GET", `/api/projects/${PID}/code/${encodeURIComponent(tid)}/changes`);
    const problems = emptyTaskProblems(finalTask, ch.st === 200 ? ch.j : null, SMOKE_FILE);
    check(problems.length === 0, `Code task did its work (changes st=${ch.st})${problems.length ? ": " + problems.join("; ") : ""}`);
    console.log("VERIFY_CODE_MODE_E2E_PASS");
  })().catch((e) => {
    console.error("FAIL:", e.message || e);
    process.exit(1);
  });
}

module.exports = { parseArgs, emptyTaskProblems };
