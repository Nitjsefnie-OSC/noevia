'use strict';
const FEATURE_CONTEXT_SOURCE_WRITE_SQL = require('./feature-setting-source.cjs').WRITE_SQL;
// The cross-runtime single-writer guard for M3 of the full-Rust migration (noevia
// docs/adr-0001-rust-and-repo-split.md, "Amendment 2026-10-10"): the Rust front (noevia-rs
// bins/noevia-server) owns sign-in and the account routes and the tables they write, and this
// process refuses to write them, so every owned row has one writer.
//
// Permanent since sbstndalton/noevia#1071: the deployment switch NOEVIA_RUST_AUTH and its
// confirmation are retired and not read here; the guard is always installed. Node's copies of
// the routes are gone (OWNED_ROUTES below are refused before anything else runs), and the web
// supervisor refuses to start without NOEVIA_FRONT=rust and a front that lists rust-auth.
//
// Always:
//   - every statement prepared on the auth database that INSERTs into, UPDATEs or DELETEs from an
//     owned table (or writes an owned settings key) throws when it runs: status 503, code
//     RUST_AUTH_OWNED. Reads are untouched. Writes made at boot (migrations, the first-run setup
//     code) happen before the guard is installed.
//   - the request gate is read-only: a session's last_seen_at, a rejected session's deletion and
//     a device grant's last_used_at are written by the front before it proxies (server-auth
//     upkeep), not here.
//   - the public address is re-read from settings on every use, since first-run setup now runs in
//     Rust (auth.cjs).
//
// What stays Node's and runs inside exempt(): the DAV listener's app_passwords.last_used_at. (Deleting an account was
// the other, because its cleanup spanned Node's own stores; the Rust front deletes accounts since #2190/#2191 round 9,
// rust-admin-users.cjs, and `users` is refused to every Node statement.) Feature/device-off writes are native. audit_events is
// shared, append-only, by both. noevia-rs crates/server-store OWNED_TABLES is the other half of
// this list; keep them equal.

const OWNED_TABLES = Object.freeze(new Set([
  'sessions', 'users', 'user_features', 'user_appearance', 'passkeys', 'challenges', 'invitations', 'recoveries',
  'device_authorizations', 'device_grants', 'device_tokens', 'app_passwords',
  // The Settings -> Sharing opt-in (#1071): dav-settings.cjs creates the table at boot (before the
  // guard) and the DAV listener only reads it.
  'dav_settings',
]));
const OWNED_SETTING_KEYS = Object.freeze(new Set(['setup_code_hash', 'public_origin', 'public_origin_admin', 'previous_origins', 'passkey_decoy_key']));

// An identifier, bare or quoted ("x", `x`, [x]); a schema qualifier (main.users, "main"."users") is
// allowed in front and ignored.
const IDENT = '(?:"[^"]+"|`[^`]+`|\\[[^\\]]+\\]|[A-Za-z_][A-Za-z0-9_$]*)';
const WRITE_RE = new RegExp(
  `\\b(?:(?:INSERT|UPSERT|REPLACE)(?:\\s+OR\\s+[A-Za-z]+)?\\s+INTO|UPDATE(?:\\s+OR\\s+[A-Za-z]+)?|DELETE\\s+FROM)\\s+(?:${IDENT}\\s*\\.\\s*)?(${IDENT})`, 'gi');
const SETTING_KEY_RE = /\bkey\s*=\s*'([^']*)'|VALUES\s*\(\s*'([^']*)'/i;

/** `sql` without comments and string literals, so a quoted "DELETE FROM users" is not a write. */
function scrub(sql) {
  // One token pass: comment delimiters inside quoted values/identifiers are not comments.
  // SQLite accepts a single-quoted identifier in a table position. Preserve lexical identifier
  // tokens as double-quoted names; a quoted write verb has no following whitespace, so ordinary
  // string payloads cannot become a write. All non-identifier string contents are removed.
  return String(sql).replace(/--[^\n]*|\/\*[\s\S]*?\*\/|"(?:[^"]|"")*"|`(?:[^`]|``)*`|\[[^\]]*\]|'(?:[^']|'')*'/g, (token) => {
    if (token.startsWith('--') || token.startsWith('/*')) return ' ';
    if (!token.startsWith("'")) return token;
    return /^'[A-Za-z_][A-Za-z0-9_$]*'$/.test(token) ? `"${token.slice(1, -1)}"` : "''";
  });
}

const unquote = (id) => id.replace(/^["`[]|["`\]]$/g, '').toLowerCase();

// The routes the Rust front answers for sign-in and the account (noevia-rs
// contracts/http/routes.toml, the owner = "rust" account entries; keep them equal). A method that
// is not listed stays Node's (it answers as before). Node has no handler for these any more: a
// request that reaches it bypassed the front and is refused with 503 RUST_AUTH_OWNED.
const ALL = null;
const OWNED_ROUTES = Object.freeze([
  [/^\/api\/chat-framing\/preferences$/, ALL],
  [/^\/api\/account\/(?:instructions|memory|preferences)$/, ALL],
  // Settings -> Data -> Delete old chats: the native preview and retention writer.
  [/^\/api\/account\/retention$/, ['GET', 'PUT']],
  [/^\/api\/admin\/invitations$/, ['POST']],
  [/^\/api\/admin\/users$/, ['GET']],
  [/^\/api\/admin\/users\/[^/]+\/disabled$/, ['PUT']],
  [/^\/api\/admin\/users\/[^/]+\/recovery$/, ['POST']],
  [/^\/api\/auth\/device\/(?:approve|code|token|lookup)$/, ALL],
  [/^\/api\/auth\/devices(?:\/[^/]+)?$/, ALL],
  [/^\/api\/auth\/invitations\/accept$/, ['POST']],
  [/^\/api\/auth\/login\/(?:password|passkey\/options|passkey\/verify)$/, ['POST']],
  [/^\/api\/auth\/logout$/, ['POST']],
  [/^\/api\/auth\/passkeys\/register\/(?:options|verify)$/, ['POST']],
  [/^\/api\/auth\/passkeys\/[^/]+$/, ['DELETE', 'PATCH']],
  [/^\/api\/auth\/recovery\/complete$/, ['POST']],
  [/^\/api\/auth\/session$/, ['GET']],
  [/^\/api\/auth\/sessions\/[^/]+$/, ['DELETE']],
  [/^\/api\/profile$/, ['GET', 'PATCH']],
  [/^\/api\/profile\/app-passwords$/, ['GET', 'POST']],
  [/^\/api\/profile\/app-passwords\/[^/]+$/, ['DELETE']],
  [/^\/api\/profile\/appearance$/, ALL],
  [/^\/api\/profile\/features$/, ['PUT']],
  [/^\/api\/profile\/onboarding$/, ['POST']],
  [/^\/api\/profile\/sharing$/, ['GET', 'PUT']],
  [/^\/api\/setup\/complete$/, ['POST']],
  [/^\/api\/setup\/status$/, ['GET']],
]);

const ROUTE_REFUSAL = Object.freeze({ error: 'Sign-in and the account are owned by the Rust front.', code: 'RUST_AUTH_OWNED' });

/** Whether `method path` (a WHATWG pathname) is one of the Rust front's sign-in and account routes. */
function ownedRoute(method, pathname) {
  const m = String(method || 'GET').toUpperCase();
  return OWNED_ROUTES.some(([re, methods]) => re.test(pathname) && (methods === ALL || methods.includes(m)));
}

/** Refuses a Rust-owned sign-in or account route (503 RUST_AUTH_OWNED); false for anything else. */
function refuseOwned(req, res, pathname, json) {
  if (!ownedRoute(req.method, pathname)) return false;
  json(res, 503, ROUTE_REFUSAL);
  return true;
}

/** Every table one SQL statement writes (WITH ... INSERT/UPDATE/DELETE, schema-qualified and quoted
 *  names, INSERT OR REPLACE / REPLACE / UPSERT included), each with the settings key it names
 *  literally. A statement that merely mentions a write verb in a comment or string writes nothing. */
function writeTargets(sql) {
  const raw = String(sql);
  const clean = scrub(raw);
  const out = [];
  for (const m of clean.matchAll(WRITE_RE)) {
    const table = unquote(m[1]);
    if (table === 'set') continue; // ON CONFLICT DO UPDATE SET
    // sbstndalton/noevia#2190 rounds 4-5: a front table's one allowed statement is matched exactly.
    if (Object.hasOwn(FRONT_TABLES, table)) { out.push(Object.defineProperty({ table, key: null }, 'sql', { value: raw })); continue; }
    if (table !== 'settings') { out.push({ table, key: null }); continue; }
    const k = SETTING_KEY_RE.exec(raw);
    out.push(Object.defineProperty({ table, key: k ? (k[1] ?? k[2]) : null }, 'sql', { value: raw }));
  }
  return out;
}

/** The first table one SQL statement writes, and the settings key it names literally, or null. */
function writeTarget(sql) {
  return writeTargets(sql)[0] || null;
}

/** The statements of a db.exec() script (no quoted ';' occurs in this codebase's scripts). */
function statements(sql) {
  return String(sql).split(';').map((s) => s.trim()).filter(Boolean);
}

// Recognize only single-key SQL shapes proven by current Node callers. Other settings writes
// may affect any native key and fail closed; this is not a general SQL parser.
function singleSettingKey(sql, args) {
  const source = String(sql).trim().replace(/;$/, '').trim();
  // Exactly the two context-source owners' complete statement, not arbitrary RETURNING SQL.
  if (source === FEATURE_CONTEXT_SOURCE_WRITE_SQL) {
    const key = Array.isArray(args[0]) ? args[0][0] : args[0];
    return key === 'decision:configuration' || key === 'inference:machines' ? key : null;
  }
  const insert = /^(?:INSERT(?: OR (?:REPLACE|IGNORE))?|REPLACE) INTO settings\s*\(\s*key\s*,\s*value\s*\) VALUES\s*\(\s*(\?|'[^']*')\s*,\s*\?\s*\)$/i.exec(source);
  if (insert) {
    if (insert[1] !== '?') return insert[1].slice(1, -1);
    const value = Array.isArray(args[0]) ? args[0][0] : args[0];
    return typeof value === 'string' ? value : null;
  }
  const del = /^DELETE FROM settings WHERE key='([^']*)'(?: AND value=\?)?$/i.exec(source);
  return del ? del[1] : null;
}
// sbstndalton/noevia#1071: the routing allowed list, the reasoning default and the sampling-presets
// switch are written only by the Rust front (their routes left Node). This connection refuses those
// keys too, even inside exempt(), with their own codes.
const FRONT_SETTING_KEYS = Object.freeze({
  'inference:machines': ['Inference machines are owned by the Rust front.', 'RUST_INFERENCE_MACHINES_OWNED'],
  'inference:machineTune': ['Machine tuning is owned by the Rust front.', 'RUST_INFERENCE_MACHINES_OWNED'],
  ...Object.fromEntries(require('./feature-catalog.cjs').loadCatalog().features.flatMap(row => [row.id,...(row.legacy?[row.legacy]:[])].map(name => [`feature:${name}`,['Feature settings are owned by the Rust front.','RUST_FEATURES_OWNED']]))),
  'native:feature-runtime:incarnation': ['Feature runtime state is owned by the Rust front.', 'RUST_FEATURE_RUNTIME_OWNED'],
  public_origin_admin: ['Web address changes are owned by the Rust front.', 'RUST_WEB_ADDRESS_WRITE_OWNED'],
  previous_origins: ['Web address changes are owned by the Rust front.', 'RUST_WEB_ADDRESS_WRITE_OWNED'],
  routing_modes_allowed: ['Routing settings are owned by the Rust front.', 'RUST_ROUTING_MODE_OWNED'],
  reasoning_effort_default: ['Reasoning settings are written by the Rust front', 'RUST_REASONING_SETTINGS_OWNED'],
  reasoning_effort_max: ['Reasoning settings are written by the Rust front', 'RUST_REASONING_SETTINGS_OWNED'],
  auto_sampling_presets_enabled: ['Sampling settings are written by the Rust front', 'RUST_SAMPLING_SETTINGS_OWNED'],
  // #2190: Settings -> Models -> Decision service; decision-settings.cjs only re-reads it.
  'rerank:configuration': ['Reranker settings are owned by the Rust front.', 'RUST_RERANKER_SETTINGS_OWNED'],
  'rerank:revision': ['Reranker settings are owned by the Rust front.', 'RUST_RERANKER_SETTINGS_OWNED'],
  'decision:configuration': ['Decision settings are owned by the Rust front.', 'RUST_DECISION_SETTINGS_OWNED'],
});
// Tables only the Rust front writes, each refused with its own code even inside exempt(); `allowed`
// is the one exact statement Node may still run on it.
const FRONT_TABLES = Object.freeze({
  storage_connections: Object.freeze({
    message: require('./rust-storage-connection.cjs').ROUTE_REFUSAL.error,
    code: require('./rust-storage-connection.cjs').ROUTE_REFUSAL.code,
    allowed: require('./rust-storage-connection.cjs').RESEAL_SQL,
  }),
  // sbstndalton/noevia#2202: the MCP credential broker owns these three tables outright; the
  // secrets rotation re-seals them through it, so no Node statement is allowed (allowed: null).
  ...Object.fromEntries(require('./rust-mcp-credentials.cjs').TABLES.map((table) => [table, Object.freeze({
    message: require('./rust-mcp-credentials.cjs').ROUTE_REFUSAL.error,
    code: require('./rust-mcp-credentials.cjs').ROUTE_REFUSAL.code,
    allowed: null,
  })])),
  // sbstndalton/noevia#2190 round 5: the ChatGPT token broker (rust-chatgpt-oauth.cjs).
  chatgpt_oauth_tokens: Object.freeze({
    message: require('./rust-chatgpt-oauth.cjs').ROUTE_REFUSAL.error,
    code: require('./rust-chatgpt-oauth.cjs').ROUTE_REFUSAL.code,
    allowed: require('./rust-chatgpt-oauth.cjs').RESEAL_SQL,
  }),
  // sbstndalton/noevia#2190 round 7: Settings -> Connectors' per-tool permissions; the front writes them
  // (rust-google-drive.cjs). No Node statement is allowed: not even inside exempt().
  tool_policies: Object.freeze({
    message: require('./rust-google-drive.cjs').ROUTE_REFUSAL.error,
    code: require('./rust-google-drive.cjs').ROUTE_REFUSAL.code,
    allowed: null,
  }),
  // sbstndalton/noevia#2206: the Diary connector credentials (rust-diary-routes.cjs). Created at boot by
  // diary-connectors.cjs (DDL is not a write the guard sees); the front makes, lists, revokes and verifies
  // them, so no Node statement is allowed. An account's rows go with it by cascade.
  [require('./rust-diary-routes.cjs').TABLE]: Object.freeze({
    message: require('./rust-diary-routes.cjs').ROUTE_REFUSAL.error,
    code: require('./rust-diary-routes.cjs').ROUTE_REFUSAL.code,
    allowed: null,
  }),
  // sbstndalton/noevia#2190, #2191 round 9: the Rust front deletes accounts (rust-admin-users.cjs), the one write of
  // `users` that was Node's under exempt(). No Node statement of any kind writes the table now, exempt or not
  // (the code stays RUST_AUTH_OWNED: it is the same single-writer rule as the rest of the account's tables).
  users: Object.freeze({ message: 'users is written by the Rust front', code: 'RUST_AUTH_OWNED', allowed: null }),
});
/** The guard. It takes no options: Rust always owns these tables (sbstndalton/noevia#1071). */
function createRustAuthGuard() {
  const enabled = true;
  let exemptDepth = 0;

  function refuse(what) {
    throw Object.assign(new Error(`${what} is written by the Rust front`), { status: 503, code: 'RUST_AUTH_OWNED' });
  }

  /** Throws when running `target` (with `args`) would write what Rust owns. */
  function check(targets, args) {
    if (!targets) return;
    for (const target of Array.isArray(targets) ? targets : [targets]) checkOne(target, args);
  }

  function checkOne(target, args) {
    // sbstndalton/noevia#2190 round 4: the Rust front is the only writer of the storage connection
    // (rust-storage-connection.cjs); refused even inside exempt(), but for the same-plaintext reseal.
    if (Object.hasOwn(FRONT_TABLES, target.table) && String(target.sql || '').trim().replace(/;$/, '').trim() !== FRONT_TABLES[target.table].allowed) {
      const { message, code } = FRONT_TABLES[target.table];
      throw Object.assign(new Error(message), { status: 503, code });
    }
    if (['device_authorizations','device_grants','device_tokens'].includes(target.table) || (exemptDepth === 0 && OWNED_TABLES.has(target.table))) refuse(target.table);
    if (target.table === 'settings') {
      const key = singleSettingKey(target.sql, args);
      // An unrecognised settings write may touch any key, the front's included: refused even
      // inside exempt(). The front's own keys are refused with their own codes, exempt or not.
      if (key === null) refuse('settings key unknown');
      if (Object.hasOwn(FRONT_SETTING_KEYS, key)) {
        const [message, code] = FRONT_SETTING_KEYS[key];
        throw Object.assign(new Error(message), { status: 503, code });
      }
      if (exemptDepth === 0 && OWNED_SETTING_KEYS.has(key)) refuse(`settings key ${key}`);
    }
  }

  const RUNS = new Set(['run', 'get', 'all', 'iterate']);

  function guardStatement(stmt, target) {
    let boundArgs = null;
    const proxy = new Proxy(stmt, {
      get(t, prop) {
        const value = Reflect.get(t, prop, t);
        if (typeof value !== 'function') return value;
        if (RUNS.has(prop)) return (...args) => { check(target, boundArgs ?? args); return value.apply(t, args); };
        if (prop === 'bind') return (...args) => {
          const out = value.apply(t, args);
          // SQLite has already copied its bindings. Snapshot the only supported bound key now,
          // so later caller-array mutation cannot change the guard's view of that binding.
          boundArgs = [Array.isArray(args[0]) ? [args[0][0]] : args[0]];
          return out === t ? proxy : out;
        };
        // pluck(), raw(), safeIntegers() return the statement itself: keep the guard on it.
        return (...args) => { const out = value.apply(t, args); return out === t ? proxy : out; };
      },
    });
    return proxy;
  }

  return {
    enabled,
    OWNED_TABLES,
    OWNED_SETTING_KEYS,
    /** Runs `fn` (synchronously) with the guard lifted: one of the Node writers listed above. */
    exempt(fn) {
      exemptDepth += 1;
      try { return fn(); } finally { exemptDepth -= 1; }
    },
    /** Installs the guard on a better-sqlite3 database (once per connection). */
    install(db) {
      if (db.__rustAuthGuard) return db;
      const prepare = db.prepare.bind(db);
      const exec = db.exec.bind(db);
      // TEMP triggers protect this Node connection, including indirect trigger writes. Rust's
      // separate connection remains the sole feature and epoch writer.
      let hasSettings = false;
      try { hasSettings = !!prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='settings'").get(); } catch { /* no schema yet */ }
      if (hasSettings) {
        const keys=Object.keys(FRONT_SETTING_KEYS).filter(key=>key.startsWith('feature:'));
        const list=keys.map(key=>`'${key}'`).join(',');
        exec(`CREATE TEMP TRIGGER rust_features_insert BEFORE INSERT ON main.settings WHEN NEW.key IN (${list}) BEGIN SELECT RAISE(ABORT,'RUST_FEATURES_OWNED'); END;
          CREATE TEMP TRIGGER rust_features_update BEFORE UPDATE ON main.settings WHEN OLD.key IN (${list}) OR NEW.key IN (${list}) BEGIN SELECT RAISE(ABORT,'RUST_FEATURES_OWNED'); END;
          CREATE TEMP TRIGGER rust_features_delete BEFORE DELETE ON main.settings WHEN OLD.key IN (${list}) BEGIN SELECT RAISE(ABORT,'RUST_FEATURES_OWNED'); END;`);
      }
      if (hasSettings) exec(`
        CREATE TEMP TRIGGER rust_feature_epoch_insert BEFORE INSERT ON main.settings WHEN NEW.key='native:feature-runtime:incarnation' BEGIN SELECT RAISE(ABORT,'RUST_FEATURE_RUNTIME_OWNED'); END;
        CREATE TEMP TRIGGER rust_feature_epoch_update BEFORE UPDATE ON main.settings WHEN OLD.key='native:feature-runtime:incarnation' OR NEW.key='native:feature-runtime:incarnation' BEGIN SELECT RAISE(ABORT,'RUST_FEATURE_RUNTIME_OWNED'); END;
        CREATE TEMP TRIGGER rust_feature_epoch_delete BEFORE DELETE ON main.settings WHEN OLD.key='native:feature-runtime:incarnation' BEGIN SELECT RAISE(ABORT,'RUST_FEATURE_RUNTIME_OWNED'); END;
        CREATE TEMP TRIGGER rust_routing_insert BEFORE INSERT ON main.settings WHEN NEW.key='routing_modes_allowed' BEGIN SELECT RAISE(ABORT,'RUST_ROUTING_MODE_OWNED'); END;
        CREATE TEMP TRIGGER rust_routing_update BEFORE UPDATE ON main.settings WHEN OLD.key='routing_modes_allowed' OR NEW.key='routing_modes_allowed' BEGIN SELECT RAISE(ABORT,'RUST_ROUTING_MODE_OWNED'); END;
        CREATE TEMP TRIGGER rust_routing_delete BEFORE DELETE ON main.settings WHEN OLD.key='routing_modes_allowed' BEGIN SELECT RAISE(ABORT,'RUST_ROUTING_MODE_OWNED'); END;
      `);
      db.prepare = (sql, ...rest) => {
        const stmt = prepare(sql, ...rest);
        const target = writeTargets(sql);
        return target.length ? guardStatement(stmt, target) : stmt;
      };
      db.exec = (sql) => {
        for (const s of statements(sql)) check(writeTargets(s), []);
        return exec(sql);
      };
      Object.defineProperty(db, '__rustAuthGuard', { value: true });
      return db;
    },
  };
}

module.exports = { createRustAuthGuard, ownedRoute, refuseOwned, OWNED_ROUTES, ROUTE_REFUSAL, writeTarget, writeTargets, OWNED_TABLES, OWNED_SETTING_KEYS, FRONT_SETTING_KEYS, FRONT_TABLES };
