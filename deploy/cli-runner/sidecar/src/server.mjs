// The sidecar's local API: one process per account, started by the runner under that account's uid, listening on a unix
// socket inside the account's own directory (mode 0600). No TCP, no other listener.
//
//   GET  /health                -> {ok:true}
//   GET  /login/status          -> {cli:"claude", loggedIn, email, subscriptionType}   (from `claude auth status`, passive)
//   POST /turn {prompt, model?, effort?, mcpConfigFile?, allowedTools?} -> NDJSON stream of events (turn-claude.mjs), one turn
//        at a time. `mcpConfigFile` and `allowedTools` go together (the file's content is checked; the list is exact and
//        read-only). Refused (503) when no egress proxy is configured, unless the test flag is set.
//   POST /turn/cancel           -> {ok:true}
//
// Login itself (`claude auth login`, the owner pastes the code) stays with the runner's terminal flow for now.

import { createServer } from "node:http";
import { execFile } from "node:child_process";
import { chmodSync, existsSync, lstatSync, mkdirSync, readFileSync, realpathSync, rmSync, unlinkSync } from "node:fs";
import { join } from "node:path";
import { checkedToolList, runTurn, turnEnv } from "./turn-claude.mjs";

const PROMPT_LIMIT = 200 * 1024;
// A prompt of PROMPT_LIMIT bytes still fits with every byte JSON-escaped (\u00XX): the cap is on the prompt itself.
const BODY_LIMIT = 6 * PROMPT_LIMIT + 16 * 1024;
const EFFORTS = new Set(["low", "medium", "high", "xhigh", "max"]);
// A model name starts with a letter or digit (never "-": it reaches the CLI's options).
const MODEL = /^[A-Za-z0-9][A-Za-z0-9._:\-\[\]]{0,79}$/;
const CONFIG_LIMIT = 8 * 1024;
/** Hosts the MCP server may be on unless the runner names the gate address (SIDECAR_MCP_HOSTS). */
export const LOOPBACK_HOSTS = Object.freeze(["127.0.0.1", "localhost", "[::1]"]);
const BEARER = /^Bearer [A-Za-z0-9._~+/=-]{1,1024}$/;

function reply(res, status, body) {
  const text = JSON.stringify(body);
  res.writeHead(status, { "content-type": "application/json", "content-length": Buffer.byteLength(text) });
  res.end(text);
}

async function readJson(req) {
  let size = 0;
  const chunks = [];
  for await (const chunk of req) {
    size += chunk.length;
    if (size > BODY_LIMIT) throw Object.assign(new Error("too large"), { status: 413 });
    chunks.push(chunk);
  }
  try {
    return JSON.parse(Buffer.concat(chunks).toString("utf8"));
  } catch {
    throw Object.assign(new Error("bad json"), { status: 400 });
  }
}

/** The MCP config file: inside the account's tmp dir, a regular file, private to us. */
export function checkedConfigFile(path, tmp) {
  if (typeof path !== "string" || path.length > 512) return null;
  try {
    const real = realpathSync(path);
    const root = realpathSync(tmp);
    if (!real.startsWith(root + "/")) return null;
    const st = lstatSync(real);
    if (!st.isFile() || (st.mode & 0o077) !== 0 || st.uid !== process.getuid()) return null;
    return real;
  } catch {
    return null;
  }
}

/**
 * What the MCP config file may hold: exactly one server, named `noevia`, of type `http`, at a URL on an allowed host, with
 * at most an `authorization: Bearer ...` header. No `command`, `args`, `env`, `headersHelper` or any other key: a stdio
 * server would make the CLI run any binary under the account's uid, outside the tool gate. Returns the host (for
 * NO_PROXY) or `null` when the content is not acceptable.
 */
export function checkedConfigContent(file, hosts = LOOPBACK_HOSTS) {
  try {
    const text = readFileSync(file, "utf8");
    if (text.length > CONFIG_LIMIT) return null;
    const cfg = JSON.parse(text);
    const only = (o, keys) => o && typeof o === "object" && !Array.isArray(o) && Object.keys(o).every((k) => keys.includes(k));
    if (!only(cfg, ["mcpServers"]) || !only(cfg.mcpServers, ["noevia"])) return null;
    const server = cfg.mcpServers.noevia;
    if (!only(server, ["type", "url", "headers"]) || server.type !== "http" || typeof server.url !== "string") return null;
    if (server.headers !== undefined && (!only(server.headers, ["authorization"]) || !BEARER.test(String(server.headers.authorization)))) return null;
    const url = new URL(server.url);
    if (!["http:", "https:"].includes(url.protocol) || url.username || url.password || !hosts.includes(url.hostname)) return null;
    return url.hostname;
  } catch {
    return null;
  }
}

/** `claude auth status` (passive: no session, no MCP server, no hook). Only three fields are read from its output. */
function status({ binary, home, tmp }) {
  return new Promise((resolve) => {
    if (!binary) return resolve({ cli: "claude", installed: false, loggedIn: false });
    execFile(binary, ["auth", "status", "--json"], { env: turnEnv({ home, tmp }), timeout: 15_000, maxBuffer: 64 * 1024, shell: false }, (error, stdout) => {
      let parsed = {};
      try {
        parsed = JSON.parse(stdout);
      } catch {
        // not JSON: signed out or an old CLI
      }
      resolve({
        cli: "claude",
        installed: !error || error.code !== "ENOENT",
        loggedIn: parsed.loggedIn === true,
        email: typeof parsed.email === "string" ? parsed.email : undefined,
        subscriptionType: typeof parsed.subscriptionType === "string" ? parsed.subscriptionType : undefined,
      });
    });
  });
}

export function makeServer({ home, tmp, cwd, binary, proxy, allowNoProxy = false, mcpHosts = LOOPBACK_HOSTS, run = runTurn }) {
  let busy = null; // { abort, file } of the running turn
  /** A token file that will not be used: gone now, unless it is the running turn's own. */
  const discard = (file) => {
    if (!file || file === busy?.file) return;
    try {
      unlinkSync(file);
    } catch {
      // already gone
    }
  };
  return createServer(async (req, res) => {
    try {
      const url = new URL(req.url, "http://sidecar");
      if (req.method === "GET" && url.pathname === "/health") return reply(res, 200, { ok: true });
      if (req.method === "GET" && url.pathname === "/login/status") return reply(res, 200, await status({ binary, home, tmp }));
      if (req.method === "POST" && url.pathname === "/turn/cancel") {
        busy?.abort.abort();
        return reply(res, 200, { ok: true });
      }
      if (req.method === "POST" && url.pathname === "/turn") {
        // The slot is taken before the first await: two requests that arrive together cannot both run.
        const slot = busy ? null : (busy = { abort: new AbortController(), file: null });
        let mcpConfigFile = null;
        try {
          let body;
          try {
            body = await readJson(req);
          } catch (error) {
            return reply(res, error?.status ?? 400, { error: "body" });
          }
          // Whatever happens next, a valid per-turn token file named here is spent or deleted, never left behind.
          mcpConfigFile = body?.mcpConfigFile === undefined ? null : checkedConfigFile(body.mcpConfigFile, tmp);
          if (!slot) return reply(res, 409, { error: "busy" });
          if (!body || typeof body !== "object" || Array.isArray(body)) return reply(res, 400, { error: "body" });
          if (typeof body.prompt !== "string" || !body.prompt || body.prompt.length > PROMPT_LIMIT) return reply(res, 400, { error: "prompt" });
          if (body.model !== undefined && !MODEL.test(String(body.model))) return reply(res, 400, { error: "model" });
          if (body.effort !== undefined && !EFFORTS.has(body.effort)) return reply(res, 400, { error: "effort" });
          // Egress goes through the proxy or not at all (the test flag aside).
          if (!proxy && !allowNoProxy) return reply(res, 503, { error: "no proxy" });
          let allowedTools;
          let mcpHost;
          if (body.mcpConfigFile !== undefined) {
            if (!mcpConfigFile) return reply(res, 400, { error: "mcpConfigFile" });
            mcpHost = checkedConfigContent(mcpConfigFile, mcpHosts);
            if (!mcpHost) return reply(res, 400, { error: "mcpConfigFile" });
            allowedTools = checkedToolList(body.allowedTools);
            if (!allowedTools) return reply(res, 400, { error: "allowedTools" });
          } else if (body.allowedTools !== undefined) {
            return reply(res, 400, { error: "allowedTools" });
          }
          busy.file = mcpConfigFile;
          const abort = busy.abort;
          res.on("close", () => abort.abort());
          res.writeHead(200, { "content-type": "application/x-ndjson", "cache-control": "no-store" });
          for await (const event of run({ prompt: body.prompt, cwd, home, tmp, proxy, noProxy: mcpHost, executable: binary, model: body.model, effort: body.effort, mcpConfigFile: mcpConfigFile ?? undefined, allowedTools, abort })) {
            if (res.writableEnded) break;
            res.write(JSON.stringify(event) + "\n");
          }
          res.end();
          return undefined;
        } finally {
          // The per-turn token file is spent: gone the moment the turn ends (or is refused), whatever happened.
          if (slot) busy = null;
          if (mcpConfigFile) discard(mcpConfigFile);
          if (res.headersSent && !res.writableEnded) res.end();
        }
      }
      return reply(res, 404, { error: "not found" });
    } catch (error) {
      if (!res.headersSent) return reply(res, error?.status ?? 500, { error: "request failed" });
      res.end();
      return undefined;
    }
  });
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const home = process.env.SIDECAR_HOME;
  const tmp = process.env.SIDECAR_TMP;
  const socket = process.env.SIDECAR_SOCKET;
  if (!home || !tmp || !socket) {
    process.stderr.write("sidecar: SIDECAR_HOME, SIDECAR_TMP and SIDECAR_SOCKET are required\n");
    process.exit(64);
  }
  const cwd = join(home, "work");
  mkdirSync(cwd, { recursive: true, mode: 0o700 });
  process.umask(0o177); // the socket is created 0600, not chmodded afterwards
  // The MCP server may be on loopback or on the gate address the runner names (comma-separated host names).
  const extra = (process.env.SIDECAR_MCP_HOSTS ?? "").split(",").map((h) => h.trim()).filter((h) => /^[A-Za-z0-9.\-]{1,253}$/.test(h));
  const server = makeServer({
    home,
    tmp,
    cwd,
    binary: process.env.SIDECAR_CLAUDE_BIN,
    proxy: process.env.SIDECAR_PROXY,
    allowNoProxy: process.env.SIDECAR_ALLOW_NO_PROXY === "1", // test flag only: a turn without a proxy is otherwise refused
    mcpHosts: [...LOOPBACK_HOSTS, ...extra],
  });
  if (existsSync(socket)) rmSync(socket);
  server.listen(socket, () => chmodSync(socket, 0o600));
  for (const sig of ["SIGTERM", "SIGINT"]) process.on(sig, () => server.close(() => process.exit(0)));
}
