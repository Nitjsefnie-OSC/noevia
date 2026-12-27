// App canary helpers: authenticated QA member session + SSE turn runner + synthetic red PNG.
// Never prints secrets or cookies. Takes baseUrl and accountsEnv explicitly or via env.
"use strict";
const fs = require("fs");
const zlib = require("zlib");

function loadEnv(accountsEnv) {
  if (!accountsEnv) throw new Error("missing accounts env file path (set NOEVIA_QA_ACCOUNTS_ENV or pass accountsEnv)");
  return Object.fromEntries(
    fs.readFileSync(accountsEnv, "utf8")
      .split("\n")
      .filter((l) => l.includes("=") && !l.trimStart().startsWith("#"))
      .map((l) => [l.slice(0, l.indexOf("=")), l.slice(l.indexOf("=") + 1)])
  );
}

function getBaseUrl(baseUrl) {
  const b = (baseUrl || process.env.NOEVIA_BASE_URL || "").replace(/\/+$/, "");
  if (!b) throw new Error("missing base URL (set NOEVIA_BASE_URL or pass baseUrl)");
  return b;
}

const session = (baseUrl) => {
  const B = getBaseUrl(baseUrl);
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
  const turn = async (body, ms = 180000) => {
    const t0 = Date.now();
    const out = { types: {}, text: {}, samples: {}, toolResults: [], ms: 0 };
    const r = await fetch(B + "/api/chat", {
      method: "POST",
      headers: hd(),
      body: JSON.stringify(body),
      signal: AbortSignal.timeout(ms),
    });
    keep(r);
    out.st = r.status;
    if (r.status !== 200) {
      out.body = (await r.text()).slice(0, 300);
      return out;
    }
    const rd = r.body.getReader();
    let buf = "";
    try {
      for (;;) {
        const x = await rd.read();
        if (x.done) break;
        buf += Buffer.from(x.value).toString("utf8");
        let k;
        while ((k = buf.indexOf("\n")) >= 0) {
          const line = buf.slice(0, k).trim();
          buf = buf.slice(k + 1);
          if (!line.startsWith("data:")) continue;
          let ev;
          try { ev = JSON.parse(line.slice(5).trim()); } catch { continue; }
          const ty = ev?.type || "?";
          out.types[ty] = (out.types[ty] || 0) + 1;
          if (!out.samples[ty]) out.samples[ty] = JSON.stringify(ev).slice(0, 300);
          if (ty === "meta" && ev.chatId) out.chatId = ev.chatId;
          if (ty === "tool_result") out.toolResults.push({ name: String(ev.name || ""), text: String(ev.text || "").slice(0, 400) });
          for (const f of ["text", "delta", "content", "token"]) {
            if (typeof ev[f] === "string") out.text[ty] = (out.text[ty] || "") + ev[f];
          }
        }
      }
    } catch (e) {
      out.err = String(e.message || e);
    }
    out.ms = Date.now() - t0;
    return out;
  };
  return { call, turn };
};

const login = async (opts = {}) => {
  const baseUrl = getBaseUrl(opts.baseUrl);
  const env = loadEnv(opts.accountsEnv || process.env.NOEVIA_QA_ACCOUNTS_ENV);
  const s = session(baseUrl);
  const r = await s.call("POST", "/api/auth/login/password", {
    username: env.QA_MEMBER_USER,
    password: env.QA_MEMBER_PASSWORD,
  });
  if (r.st !== 200) throw new Error("login " + r.st);
  return s;
};

// The project chats this run makes, by ids it chooses itself, so that it can delete exactly those (noevia#4716).
const ownChats = (s, projectId, wait = (ms) => new Promise((r) => setTimeout(r, ms))) => {
  const list = `/api/projects/${encodeURIComponent(projectId)}/chats`;
  const made = new Set();
  const make = async () => {
    const id = `p-${Date.now()}-${Math.random().toString(36).slice(2, 8).padEnd(6, "0")}`;
    made.add(id); // before the request: a lost answer may still have listed it
    const r = await s.call("POST", list, { chats: [{ id, title: "QA canary", updatedAt: Date.now(), preview: "" }] });
    if (r.st !== 200) throw new Error("canary chat " + r.st);
    return id;
  };
  // Never throws: how many were made and how many could not be deleted.
  const remove = async () => {
    const total = made.size;
    for (let n = 0; n < 3 && made.size; n++) {
      if (n) await wait(2000);
      for (const id of [...made]) {
        const r = await s.call("DELETE", `${list}/${encodeURIComponent(id)}`).catch(() => null);
        if (r && (r.st === 200 || r.st === 404)) made.delete(id);
      }
    }
    return { made: total, left: made.size };
  };
  return { make, remove };
};

// 64x64 solid red PNG, built here (synthetic).
const redPng = () => {
  const w = 64, h = 64;
  const raw = Buffer.alloc((w * 3 + 1) * h);
  for (let y = 0; y < h; y++) {
    raw[y * (w * 3 + 1)] = 0;
    for (let x = 0; x < w; x++) {
      const o = y * (w * 3 + 1) + 1 + x * 3;
      raw[o] = 220; raw[o + 1] = 20; raw[o + 2] = 20;
    }
  }
  const crc = (b) => {
    let c, t = [];
    for (let n = 0; n < 256; n++) {
      c = n;
      for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
      t[n] = c >>> 0;
    }
    c = 0xffffffff;
    for (const x of b) c = t[(c ^ x) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
  };
  const chunk = (ty, d) => {
    const l = Buffer.alloc(4); l.writeUInt32BE(d.length);
    const td = Buffer.concat([Buffer.from(ty), d]);
    const c = Buffer.alloc(4); c.writeUInt32BE(crc(td));
    return Buffer.concat([l, td, c]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4); ihdr[8] = 8; ihdr[9] = 2;
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", ihdr), chunk("IDAT", zlib.deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]);
};

module.exports = { session, login, ownChats, redPng, loadEnv, getBaseUrl };
