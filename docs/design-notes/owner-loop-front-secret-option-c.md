# Design Note: Owner-Loop Option (c) — Move Secret Custody into the Front (`noevia-server`)

- **Related:** sbstndalton/noevia#4199, #4190, #4205
- **Status:** Design only (awaiting independent security review before implementation; `NOEVIA_OWNER_LOOP` remains default-off)
- **Spec references:** Owner-account loop Spec §1.2 item 2, §1.4, §6.5, §7, §9, AT-1, AT-3, AT-3b, AT-35, AT-45, AT-46, AT-47
- **Goal:** Remove the long-lived owner-loop secret from Node Core (`core/server/owner-loop.cjs`) so **every** process holding owner-loop secret material runs with `RLIMIT_CORE=0/0` and `PR_SET_DUMPABLE=0`, while preserving Core's independent, fail-closed refusal of public and forged requests to `POST /internal/owner-loop/turn`.

---

## 1. Threat Model & Current Dumpability Gap

### 1.1 Single-UID Container Reality

Inside the `web` container, every process — supervisor, Rust front (`noevia-server`), Node Core, and any short-lived helper child (`git`, embedding helper) — runs under the **same UID** (`10001:10001` in the unprivileged profile, or `0:0` with `CHOWN`/`DAC_OVERRIDE`/`FOWNER` in legacy `reduced-root`). File permissions (`0600`/`0700`) therefore do not separate sibling processes.

The kernel mechanism protecting one process's memory and descriptors from a compromised same-UID sibling (without `CAP_SYS_PTRACE`, which is dropped in both hardened profiles) is:

1. `setrlimit(RLIMIT_CORE, {0, 0})` — inherited across `execve`, prevents core dumps containing secrets;
2. `prctl(PR_SET_DUMPABLE, 0)` — **reset to `1` by the kernel on every `execve`**; makes `/proc/<pid>/{mem,environ,fd,maps}` owned by `root:root` (`EACCES` for non-root same-UID readers) and denies `ptrace(PTRACE_ATTACH)` / `process_vm_readv`.

### 1.2 Slice 1 Secret Holders vs. Dumpability

| Process | Holds Slice 1 loop secret? | `RLIMIT_CORE` | `PR_SET_DUMPABLE` | Same-UID `/proc/<pid>/{mem,environ,fd}` |
| --- | --- | --- | --- | --- |
| `noevia-web-supervisor` (`rs/bins/web-supervisor`) | Transiently; wiped before spawn | `0/0` | `0` | Refused (`EACCES`/`EPERM`) |
| `noevia-server` (`rs/bins/noevia-server`, #4190) | Yes (`NOEVIA_OWNER_LOOP_SECRET_FD`) | `0/0` | `0` | Refused (`EACCES`/`EPERM`) |
| Node Core (`core/server/owner-loop.cjs`) | **Yes** (`NOEVIA_OWNER_LOOP_SECRET_FD`) | `0/0` (inherited) | **`1` (dumpable)** | **Readable (recorded gap in AT-46)** |

Because Node cannot invoke `prctl(PR_SET_DUMPABLE, 0)` from pure JavaScript and `execve` resets the flag on launch, Core stays dumpable for its entire lifetime.

### 1.3 Exploit Enabled Today

In Slice 1, `noevia-web-supervisor` writes the same 32-byte symmetric per-start secret into two pipes — one for the front and one for Core — and Core authenticates `POST /internal/owner-loop/turn` by comparing `x-noevia-owner-loop-secret` against that shared secret (`core/server/owner-loop.cjs:trustedLoopAuthority`).

Any same-UID process able to read Core's `/proc/<core_pid>/mem` (under `yama.ptrace_scope=0`), read `/proc/<core_pid>/fd/<n>` during startup, or trigger a memory/heap disclosure in Core recovers the **reusable symmetric secret** valid for the container's entire uptime. With that secret, a local sibling can post arbitrary `POST /internal/owner-loop/turn` requests directly to `127.0.0.1:<legacy_port>` with any `run`, `phase` (`"private"`), and `prompt` (up to 8 KiB) — bypassing the front's scheduler, rolling 24 h budget (4 starts / 60 min spacing), quiet window, hold check, and admin orchestration.

### 1.4 Scope & Honest Residual Threat Boundary

- **What Option (c) closes:** Eliminates all long-lived secret material from dumpable Core. Passive or read-only disclosure of Core's `/proc/<core_pid>/{mem,environ,fd,maps}`, V8 heap, startup descriptors, or crash output yields **zero material capable of minting or forging a turn**. 100% of processes holding loop-signing secret material are non-dumpable (`PR_SET_DUMPABLE=0`, `RLIMIT_CORE=0/0`).
- **What Option (c) does *not* close (residual controls retained):**
  - Option (c) does **not** set `PR_SET_DUMPABLE=0` on the `node` process itself; under `ptrace_scope=0`, a same-UID attacker with active `PTRACE_ATTACH` / `/proc/<core_pid>/mem` **write** access can still patch Core in memory or tamper with `<state_dir>/{enabled,off,ledger}`. Therefore, the **Spec §1.4 untrusted-process gate** (no Code spawn mode, HTTP-only MCP, AT-3/AT-3b spawner inventory, no operator `docker exec` while enabled) remains mandatory. Flipping Node's own kernel dumpability flag requires either an in-process `prctl` hook (Option (b)) or retiring Node Core via the Rust port.
  - `NOEVIA_PROJECT_STORE_TOKEN` (still handed to Core for legacy `/internal/*` bridges via `core/server/trusted-front.cjs`) is out of scope for `#4199`. That token cannot invoke `POST /internal/owner-loop/turn`, which verifies only the dedicated owner-loop authority.

---

## 2. Candidate Architecture Comparison

| Property | C1: Per-Turn Ed25519 Capability over Loopback HTTP *(Recommended)* | C2a: Path-Based UDS + `SO_PEERCRED` | C2b: Supervisor-Created `socketpair(AF_UNIX)` | C3: Hybrid (Ed25519 + UDS) |
| --- | --- | --- | --- | --- |
| Core holds zero long-lived secrets | **Yes** (32-byte public verifying key `pk` only) | Yes | Yes | Yes |
| Same-UID sibling blocked from forging turns | **Yes** (`sk` only in non-dumpable front) | **No** (`SO_PEERCRED.uid` matches every sibling; same-UID can unlink/squat path) | Partial (`front_fd` in non-dumpable front, but `pidfd_getfd` can dupe `core_fd` under `ptrace_scope=0`) | Yes (from Ed25519, not UDS) |
| Pure Node 22 stdlib (zero native C++ addons) | **Yes** (`node:crypto` native Ed25519) | **No** (`node:net` does not expose `SO_PEERCRED`) | Partial (`SCM_RIGHTS` unsupported in pure `node:net`) | No (if `SO_PEERCRED`) |
| Zero new Rust dependencies | **Yes** (`ed25519-dalek` 2.2.0 already in `rs/Cargo.lock`, `#![forbid(unsafe_code)]`) | Yes | Yes | Yes |
| Preserves existing Core-first boot order (`supervise.rs`) | **Yes** (supervisor generates `(sk, pk)` before spawning either child) | **No** (`front_pid` unknown when Core boots) | Yes | Partial |
| Preserves HTTP/1.1 per-turn connections & AT-35 socket-close abort (`<= 2 s`) | **Yes** | Yes | **No** (closing single `socketpair` kills channel permanently; requires custom mux protocol) | Only with path UDS |
| Per-turn payload binding (`SHA-256(body)`) & single-use replay protection (`jti`) | **Yes** | **No** (transport auth only) | **No** (transport auth only) | Yes (from Ed25519) |
| Core independently refuses public/proxied requests (Spec §1.2 item 2) | **Yes** (pre-body, zero body bytes read) | Yes (separate listener) | Yes (separate fd) | Yes |

### Why C2 and C3 Are Rejected

1. **Path-based UDS + `SO_PEERCRED` (C2a) fails inside a single-UID container.** Checking `peer.uid == getuid()` accepts every sibling process in the container. Checking `peer.pid == front_pid` cannot be done in pure Node (`node:net` exposes no `SO_PEERCRED` binding — adding a native C++ addon just to call `getsockopt` would be strictly worse than calling `prctl(PR_SET_DUMPABLE, 0)` directly), conflicts with `supervise.rs` starting Core before `noevia-server`, and leaves a path-based socket in `/run` open to same-UID unlink/squatting.
2. **Pre-connected `socketpair` (C2b) breaks AT-35 abort semantics.** `socketpair(AF_UNIX, SOCK_STREAM)` yields one connected stream, not a listener. Any `Connection: close` (already used on oversized bodies in `core/server/owner-loop.cjs`) or mid-tool socket-close abort (Spec AT-35: front closes socket to abort a stalled tool within 2 s) permanently terminates the channel for the container's life unless replaced by a bespoke multiplexed framing protocol or `SCM_RIGHTS` per-turn FD passing (unavailable in pure Node `node:net`).
3. **Hybrid (C3) adds transport complexity with zero net security gain over C1.** Public and proxied traffic is already blocked at three independent layers in C1 (front `is_internal_path` 404, `legacy_proxy` `x-noevia-owner-loop*` stripping + `x-noevia-client-ip` injection, and Core's pre-body loopback + `Host:<port>` + Ed25519 + `jti` verification). Same-UID siblings cannot forge an Ed25519 signature (front is non-dumpable) and cannot sniff loopback without `CAP_NET_RAW` (dropped).

**Recommendation:** Adopt **C1 (Per-Turn Ed25519 Capability over Existing Loopback HTTP)**. It is the smallest, fail-closed design with zero new dependencies, zero native Node addons, zero startup-order changes, and full preservation of Spec §1.2 item 2, AT-35, and AT-47.

---

## 3. Recommended Design (C1): Per-Turn Ed25519 Capability

### 3.1 Ephemeral Keypair Lifecycle & One-Shot Pipe Handoff

At container start, when `NOEVIA_OWNER_LOOP=1`:

1. **`noevia-web-supervisor` (hardened, non-dumpable):**
   - Calls `harden_process_memory()` (`RLIMIT_CORE=0/0` + `PR_SET_DUMPABLE=0`) and verifies `verify_supervisor_hardened()` before touching key material.
   - Reads 32 CSPRNG bytes into `Zeroizing<[u8; 32]>`, builds `ed25519_dalek::SigningKey::from_bytes(&seed)` (compiled with `features = ["std", "zeroize"]`), derives `VerifyingKey` (`vk`), and fails closed (exit 2) if `vk.is_weak()`.
   - Opens **two distinct `FD_CLOEXEC` anonymous pipes** and closes both write ends before spawning either child:
     - **Front pipe (`NOEVIA_OWNER_LOOP_SIGNING_KEY_FD`):** receives 64 lowercase hex ASCII bytes encoding the 32-byte private Ed25519 seed (`sk`). Shared **only** with `noevia-server`; remains `FD_CLOEXEC` when Node Core is spawned and is closed in the supervisor immediately after spawning `noevia-server`.
     - **Core pipe (`NOEVIA_OWNER_LOOP_VERIFY_KEY_FD`):** receives 64 lowercase hex ASCII bytes encoding the 32-byte public verifying key (`pk`). Shared **only** with Node Core; closed in the supervisor immediately after spawning Core.
   - Immediately **drops and zeroizes** `seed`, `SigningKey`, and the hex encoding buffer before either child spawns. Neither secret nor hex string remains in supervisor memory.

2. **Why `pk` is still delivered over a one-shot `S_ISFIFO` pipe:**
   - Although `pk` is not confidential, pipe-only delivery preserves **AT-47** (the shell supervisor `build/web-supervisor.sh` never creates the pipe and scrubs all `NOEVIA_OWNER_LOOP_*` env vars, so Core still independently refuses to run under the shell supervisor) and prevents env-var or file-based public-key substitution.

3. **Strict pipe-only validation on both receivers (Spec v2.4 B1, v2.5 C5):**
   - **Front (`noevia-server`):** after `harden_process_memory()` and before starting Tokio, consumes `NOEVIA_OWNER_LOOP_SIGNING_KEY_FD` (must be `fd >= 3`, `fstat` `S_ISFIFO`, exact 64 lowercase hex ASCII bytes -> `Zeroizing<[u8; 32]>` -> `Arc<SigningKey>`). Unconditionally closes the FD and scrubs `NOEVIA_OWNER_LOOP_SIGNING_KEY*`, `NOEVIA_OWNER_LOOP_VERIFY_KEY*`, and legacy `NOEVIA_OWNER_LOOP_SECRET*` while single-threaded. If any forbidden env/file variable (`*_SIGNING_KEY`, `*_SIGNING_KEY_FILE`, `*_SECRET`, `*_SECRET_FILE`, `*_SECRET_FD`) is set, closes any inherited FD, logs `owner_loop.refused reason=secret`, and refuses (`None`).
   - **Core (`core/server/owner-loop.cjs`):** at boot (`index.cjs`), consumes `NOEVIA_OWNER_LOOP_VERIFY_KEY_FD` (`fd >= 3`, `fstat` `S_ISFIFO`, exact 64 lowercase hex ASCII bytes -> 32-byte `Buffer`), rejects the 8 low-order Edwards25519 points (mirroring `VerifyingKey::is_weak()`), wraps it with the 12-byte RFC 8410 Ed25519 SPKI DER prefix (`302a300506032b6570032100`) via `crypto.createPublicKey({ key, format: 'der', type: 'spki' })`, unconditionally closes the FD, and scrubs all `NOEVIA_OWNER_LOOP_{VERIFY_KEY,SIGNING_KEY,SECRET}*` keys from `process.env`. If any forbidden env/file variable (including `NOEVIA_OWNER_LOOP_SECRET_FD` or `NOEVIA_OWNER_LOOP_SIGNING_KEY_FD`) is present, closes any inherited FD, logs `owner_loop.refused reason=secret`, and refuses (`null`).

### 3.2 Capability Wire Format & Canonical Signing Input

When `noevia-server` dispatches a turn to `NOEVIA_LEGACY_UPSTREAM/internal/owner-loop/turn` (after all front-side gates pass: switch, explicit state dir, valid `NOEVIA_BACKUP_WINDOW_TZ`, Code not in spawn mode, signing key loaded, sticky `off` clear, `enabled` marker present, rolling 24 h ledger check, quiet window, hold, active admin owner):

1. Serialize the exact strict JSON body `raw_body` (`{ v: 1, run, phase, prompt, model }`, `<= 16 KiB`).
2. Compute `body_sha256_hex = lower_hex(SHA-256(raw_body))` (64 hex chars).
3. Mint fresh single-use claims:
   - `iat_ms`: current Unix epoch milliseconds (13–15 decimal digits).
   - `exp_ms = iat_ms + 30_000` (30 s TTL; Core enforces a hard ceiling of `30_000 ms`).
   - `jti_hex`: 16 CSPRNG bytes from `OsRng`, lowercase hex (32 hex chars).
4. Construct the **canonical domain-separated signing message** (exact 8 newline-separated UTF-8 lines, no trailing newline; every field has a fixed restricted charset without whitespace or `\n`, preventing canonicalization ambiguity):

```text
noevia-owner-loop-cap-v1
<start_id>
POST
/internal/owner-loop/turn
<iat_ms>
<exp_ms>
<jti_hex>
<body_sha256_hex>
```

   where `<start_id>` is the per-start `NOEVIA_START_ID` (32 lowercase hex chars) already issued to both front and Core by `web-supervisor`, binding every capability to this exact supervisor pair start in addition to the ephemeral keypair.

5. Sign the canonical bytes with `SigningKey::sign(&canonical_bytes)` -> 64-byte RFC 8032 Ed25519 signature -> `sig_hex` (128 lowercase hex chars).
6. Attach a single HTTP header:

```text
x-noevia-owner-loop-cap: v1.<iat_ms>.<exp_ms>.<jti_hex>.<body_sha256_hex>.<sig_hex>
```

   Because the header name starts with `x-noevia-owner-loop` (`HEADER_PREFIX`), `rs/bins/noevia-server/src/owner_loop.rs::strip_owner_loop_headers` (invoked across `legacy_proxy.rs`) and Core's `createTurnBridge` **already strip it** from every client-facing forwarded or relayed request.

7. **Front non-retry rule:** `noevia-server` must never auto-retry a turn POST reusing the same capability header. Any retry (if permitted by the scheduler/ledger) mints a fresh `jti` and signature.

### 3.3 Core Verification & Independent Refusal Order (Spec §1.2 Item 2)

`handleOwnerLoop(req, res)` in `core/server/owner-loop.cjs` preserves Spec §1.2 item 2 ("the module's own authority check is the first thing in the handler, and the only thing that refuses public requests") via a strict two-phase check:

#### Phase 1 — Pre-Body Independent Authority Check (0 body bytes read, 0 FS reads, 0 replay-table writes on failure)

On any failure in steps 1–6, return `404 { error: "Not found" }` immediately:

1. `verifyKeyObj` was loaded from `NOEVIA_OWNER_LOOP_VERIFY_KEY_FD` at boot and `NOEVIA_START_ID` matches `/^[0-9a-f]{32}$/`.
2. `req.method === 'POST'`.
3. Loopback peer (`LOOPBACK.test(req.socket?.remoteAddress || '')`), neither `x-noevia-client-ip` nor `x-forwarded-for` present, `hasExplicitArrivalPort(req.headers.host, req.socket?.localPort)`, and `loopbackAuthority(req.headers.host, req.socket?.localPort)`.
4. `req.headers['x-noevia-owner-loop-cap']` is a single string (`typeof raw === 'string'`, rejecting duplicate header arrays, `raw.length <= 512`) matching:
   `^v1\.([0-9]{13,15})\.([0-9]{13,15})\.([0-9a-f]{32})\.([0-9a-f]{64})\.([0-9a-f]{128})$`
5. Time-window bounds against `nowMs = Date.now()`:
   - `expMs > iatMs`
   - `expMs - iatMs <= 30_000`
   - `nowMs >= iatMs - 2_000` (2 s jitter tolerance)
   - `nowMs <= expMs`
6. Reconstruct the 8-line canonical bytes and verify `crypto.verify(null, canonicalBytes, verifyKeyObj, Buffer.from(sigHex, 'hex')) === true`. (OpenSSL 3 / Node 22 enforces canonical `S < L`; additionally, replay protection keys on `jti`, not signature bytes.)
7. **Single-use `jti` replay table (`seenJti: Map<string, { wallExpMs, monoExpMs }>`):**
   - Runs **only after** step 6 succeeds, so unauthenticated callers cannot fill the replay table.
   - Prune entries only when **both** `Date.now() > entry.wallExpMs` **and** `performance.now() > entry.monoExpMs` (so neither forward nor backward wall-clock steps can prematurely evict an active `jti`).
   - If `seenJti.has(jtiHex)`: a **validly signed** capability was replayed -> trip sticky `off` (`REASON_CODES.SECRET`) and return `403 { ok: false, reason: "secret" }`.
   - If `seenJti.size >= MAX_SEEN_JTI` (`1024`): fail closed (`403 { ok: false, reason: "secret" }`); never evict unexpired entries.
   - Insert `seenJti.set(jtiHex, { wallExpMs: expMs, monoExpMs: performance.now() + Math.max(0, expMs - nowMs) + 2_000 })` **synchronously** before any `await` (eliminates concurrent replay TOCTOU).

#### Phase 2 — Switch, Bounded Body Read, Body-Hash Binding, and Core Gates

8. Check `env.NOEVIA_OWNER_LOOP === '1'` (else `403 { ok: false, reason: "disabled" }`).
9. Read raw body bytes capped at `MAX_BODY_BYTES = 16 KiB` with a bounded body-read timeout (`5 s`; `Connection: close` + `400 bad-request` on oversize/timeout).
10. Compute `actualDigest = crypto.createHash('sha256').update(rawBodyBuf).digest()` and compare with `Buffer.from(bodySha256Hex, 'hex')` via `crypto.timingSafeEqual`.
    - On mismatch: a **validly signed** front capability arrived with an altered body -> trip sticky `off` (`REASON_CODES.SECRET`) and return `403 { ok: false, reason: "secret" }`.
11. Parse JSON from `rawBodyBuf` and validate strict schema via `validateTurnBody` (unknown keys -> `400 bad-request`).
12. Run `checkTurnGates({ env, dataDir, authService, verifyKey: verifyKeyObj, autoSetOff: true })` (sticky `off`, `enabled` marker, Code not in spawn mode, live active admin `NOEVIA_OWNER_LOOP_USER`).
13. Execute turn (Slice 1 skeleton `501 not-implemented`; Slice 2+ local model/tool loop).

---

## 4. Exact Component Changes

### 4.1 `rs/bins/web-supervisor/` and `build/web-supervisor.sh`

- **`rs/bins/web-supervisor/Cargo.toml`**: add `ed25519-dalek = { version = "2", default-features = false, features = ["std", "zeroize"] }` (already pinned at `2.2.0` in `rs/Cargo.lock`; zero new lockfile entries; preserves `#![forbid(unsafe_code)]`).
- **`rs/bins/web-supervisor/src/env.rs`**: extend scrub list with `NOEVIA_OWNER_LOOP_SIGNING_KEY`, `NOEVIA_OWNER_LOOP_SIGNING_KEY_FD`, `NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE`, `NOEVIA_OWNER_LOOP_VERIFY_KEY`, `NOEVIA_OWNER_LOOP_VERIFY_KEY_FD`, `NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE` (while keeping the legacy `NOEVIA_OWNER_LOOP_SECRET*` entries scrubbed).
- **`build/web-supervisor.sh`** (and `rs/bins/web-supervisor/tests/parity/web-supervisor.sh`): mirror the same 6 new variables in the `unset` scrub line so the shell supervisor never forwards any loop key or FD (AT-47).
- **`rs/bins/web-supervisor/src/pairing.rs`**:
  - Replace the `owner-loop-secret-fd` feature check with a paired contract check: when `NOEVIA_OWNER_LOOP=1`, require **both** front feature `owner-loop-cap-ed25519-v1` **and** Core `server/owner-loop.cjs` exporting `takeLoopVerifyKeyFromEnv`. Refuse mismatched images with exit 2.
- **`rs/bins/web-supervisor/src/plan.rs` & `lib.rs`**:
  - Replace `owner_loop_secret: Option<StoreToken>` with `owner_loop_keypair: Option<OwnerLoopKeypair>` holding `signing_seed_hex: StoreToken` (`Zeroizing<String>`, 64 hex chars) and `verify_key_hex: String` (64 hex chars, derived via `SigningKey::from_bytes`, validated `!vk.is_weak()`).
  - Add `NOEVIA_OWNER_LOOP_SIGNING_KEY*` and `NOEVIA_OWNER_LOOP_VERIFY_KEY*` to `describe()`'s `SECRET` redaction list.
- **`rs/bins/web-supervisor/src/supervise.rs`**:
  - Replace `open_secret_pipes(loop_token)` with `open_owner_loop_key_pipes(keypair)`:
    - Verify `verify_supervisor_hardened()` first;
    - Write `signing_seed_hex` into `front_signing_fd` (`FD_CLOEXEC`) and drop/zeroize `signing_seed_hex` immediately;
    - Write `verify_key_hex` into `node_verify_fd` (`FD_CLOEXEC`).
  - Pass `NOEVIA_OWNER_LOOP_VERIFY_KEY_FD` **only** to Node Core (`command()` for `node`) and `NOEVIA_OWNER_LOOP_SIGNING_KEY_FD` **only** to `noevia-server` (`command()` for `front`). Never set `NOEVIA_OWNER_LOOP_SECRET_FD` on either child.

### 4.2 `rs/bins/noevia-server/`

- **`rs/bins/noevia-server/Cargo.toml`**: add `ed25519-dalek = { version = "2", default-features = false, features = ["std", "zeroize"] }`.
- **`rs/bins/noevia-server/src/lib.rs`**: replace `"owner-loop-secret-fd"` with `"owner-loop-cap-ed25519-v1"` in `FEATURES`.
- **`rs/bins/noevia-server/src/main.rs`**:
  - After `harden_process_memory()`, read `NOEVIA_OWNER_LOOP_SIGNING_KEY_FD` via `owner_loop::resolve_signing_key_from_fd` (strictly pipe-only `S_ISFIFO`, exact 64 hex chars, closes FD unconditionally) and scrub all `NOEVIA_OWNER_LOOP_{SIGNING_KEY,VERIFY_KEY,SECRET}*` env vars while single-threaded.
  - Keep `--check-secret-handoff` reporting `loop_loaded`, `loop_fd_closed`, and `loop_env_scrubbed` against the signing key FD and full scrubbed variable set.
- **`rs/bins/noevia-server/src/owner_loop.rs`**:
  - Replace `SECRET_HEADER` with `CAP_HEADER = "x-noevia-owner-loop-cap"` (under `HEADER_PREFIX = "x-noevia-owner-loop"`, so `strip_owner_loop_headers` in `legacy_proxy.rs` strips it automatically).
  - Store `signing_key: Option<Arc<ed25519_dalek::SigningKey>>` inside `Settings` (redacted in `Debug` as `has_signing_key: bool`; cloning `Settings` clones the `Arc`, never copying key bytes).
  - Add `mint_turn_capability(&self, start_id: &str, raw_body: &[u8], now_ms: u64) -> Result<String, &'static str>` implementing §3.2 (`OsRng` 16-byte `jti`, `SHA-256(raw_body)`, 30 s TTL, 8-line canonical Ed25519 signature).
  - Preserve `/api/admin/agents/owner-loop/status` JSON compatibility (`hasSecret` reflects `settings.has_signing_key()`).

### 4.3 `core/server/`

- **`core/server/owner-loop.cjs`**:
  - Replace `takeLoopSecretFromEnv` with `takeLoopVerifyKeyFromEnv(env, logLine)`: pipe-only `S_ISFIFO` reader for `NOEVIA_OWNER_LOOP_VERIFY_KEY_FD` (exact 64 lowercase hex chars -> 32 bytes -> weak-point check -> RFC 8410 SPKI DER `crypto.createPublicKey`), unconditional FD close, scrubs all `NOEVIA_OWNER_LOOP_{VERIFY_KEY,SIGNING_KEY,SECRET}*` keys, refuses if any forbidden env/file var is set.
  - Replace `trustedLoopAuthority(req, secret)` with `verifyLoopCapability(req, { verifyKey, startId, seenJti, nowMs, monoMs })` + post-body `verifyBodyDigest(rawBodyBuf, bodySha256Hex)` implementing the 13-step Phase 1 + Phase 2 sequence in §3.3.
  - Update `checkTurnGates` to require `verifyKey` instead of `secret`.
  - Keep `stripOwnerLoopHeaders` unchanged (`x-noevia-owner-loop*` already covers `x-noevia-owner-loop-cap`).
- **`core/server/index.cjs`**:
  - Call `takeLoopVerifyKeyFromEnv(process.env)` on boot (no secret held in Core) and pass `{ verifyKey: OWNER_LOOP_VERIFY_KEY, startId: process.env.NOEVIA_START_ID, ... }` into `createOwnerLoopRoute`.

### 4.4 Spec & AT-46 Update (Flipping Core Half to "Refused")

- **Spec §1.2 item 2:** Update the last condition from *"constant-time compare against the dedicated loop secret (§1.4)"* to *"Ed25519 signature verification of `x-noevia-owner-loop-cap` against the per-start verifying public key from `NOEVIA_OWNER_LOOP_VERIFY_KEY_FD`, bound to `NOEVIA_START_ID`, `POST /internal/owner-loop/turn`, a `<= 30 s` validity window, a single-use `jti`, and `SHA-256(raw_body)`"*.
- **Spec §1.4 item 1:** State that the supervisor generates an ephemeral Ed25519 keypair per start, pipes the private signing seed **only** to the non-dumpable front (`NOEVIA_OWNER_LOOP_SIGNING_KEY_FD`), pipes the public verifying key to Core (`NOEVIA_OWNER_LOOP_VERIFY_KEY_FD`), and wipes the seed before spawning. Core holds **no** long-lived secret.
- **AT-46 (`rs/bins/web-supervisor/tests/owner_loop_slice1.rs`, `rs/bins/noevia-server/tests/owner_loop_slice1.rs`, Spec §10):**
  - **Every loop-secret holder (`noevia-web-supervisor`, `noevia-server`):** `Max core file size 0 0`, `PR_SET_DUMPABLE=0`, same-UID `/proc/<pid>/{mem,environ,fd}` and `ptrace(ATTACH)` **refused** (`EACCES`/`EPERM`).
  - **Core half (flipped from "holds secret in readable process (recorded)" to "refused"):**
    1. Core still inherits `Max core file size 0 0` and closes `NOEVIA_OWNER_LOOP_VERIFY_KEY_FD` before spawning any child.
    2. Core never receives `NOEVIA_OWNER_LOOP_SIGNING_KEY_FD` or `NOEVIA_OWNER_LOOP_SECRET_FD`; `verifyKey !== signingSeed` and `ed25519_pubkey(signingSeed) === verifyKey`.
    3. Scanning Core's `/proc/<core_pid>/{environ,cmdline,fd,maps,mem}` (when readable) finds **zero bytes of the signing seed** (`flSigningKey`).
    4. Every turn request forged using 100% of Core's readable state — including requests using the extracted `pk` as a secret/seed, replaying an observed valid `x-noevia-owner-loop-cap` header, altering a single byte of the body under a valid capability, using an expired window, or mismatching `NOEVIA_START_ID` — is **refused** (`404` on unauthenticated/invalid/expired; `403 secret` + sticky `off` on valid-sig replay or body tamper).
    5. *Honest kernel note:* Node's kernel `PR_SET_DUMPABLE` flag itself remains `1` (`NODE_ENVIRON_READABLE=YES`) because Node cannot call `prctl`; AT-46 explicitly asserts that Core is **not** a secret holder rather than misclaiming `PR_SET_DUMPABLE=0` on Node.

---

## 5. Verification Plan & Cutover / Rollback Safety

### 5.1 Verification Matrix (Required on Implementation PR)

1. **Rust unit & integration suites (on build host):**
   - `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings`.
   - `cargo test -p web-supervisor`:
     - `at3_and_at46_*`: pre-start watcher sees zero bytes of `signing_seed_hex` in `/proc/*/environ`, `cmdline`, files, or stderr; supervisor & front non-dumpable (`RLIMIT_CORE=0/0`, `PR_SET_DUMPABLE=0`); Core receives only `verify_key_hex` matching `ed25519_pubkey(signing_seed_hex)` and zero bytes of `signing_seed_hex`; forged/replayed requests using Core's readable state are refused.
     - `at47_*` / shell-supervisor parity: shell supervisor scrubs all 9 `NOEVIA_OWNER_LOOP_*` variables and delivers no pipe, so both front and Core refuse with `secret`.
     - Pairing matrix: mismatched old front / new Core and new front / old Core both fail closed with exit 2 when `NOEVIA_OWNER_LOOP=1`; `NOEVIA_OWNER_LOOP=0` unaffected.
   - `cargo test -p noevia-server --test owner_loop_slice1`:
     - AT-1 / AT-45: public `/internal/owner-loop*` returns 404; `x-noevia-owner-loop-cap` stripped on forward and relay.
     - AT-3 / AT-46: real `noevia-server` binary loads signing key from `S_ISFIFO` pipe only, closes FD, scrubs env, refuses non-FIFO / forbidden env vars, refuses same-UID `/proc` reads + `ptrace(ATTACH)`.
     - Cross-language vector test: real `noevia-server::owner_loop::Settings::mint_turn_capability` signature verified end-to-end by real Node `core/server/owner-loop.cjs` (including body binding, replay refusal, and body-tamper refusal).
2. **Node unit tests:**
   - `node --test core/server/owner-loop.test.cjs`:
     - Valid Ed25519 capability + matching body passes into gates (`501 not-implemented` in Slice 1).
     - Negative matrix (all refused): missing/malformed/duplicate `x-noevia-owner-loop-cap`; wrong key; small-order/all-zero `pk` rejected at boot; non-FIFO FD / `fd < 3` / forbidden env vars rejected at boot; wrong `NOEVIA_START_ID`; non-loopback peer; `x-noevia-client-ip` / `x-forwarded-for`; missing/forged `Host` port; `GET` instead of `POST`; `exp <= iat`; `exp - iat > 30_000`; expired `exp`; future `iat > now + 2_000`; replayed `jti` (`403 secret` + sticky `off`); tampered body byte (`403 secret` + sticky `off`); replay cache at capacity (`1024` unexpired entries -> fail closed); forward and backward wall-clock jump around `seenJti` pruning; unauthenticated bad-signature flood does **not** grow `seenJti` or trip sticky `off`.
3. **Host hygiene:** `python3 tools/host-hygiene/scan.py --diff origin/main..HEAD` exits `0`.
4. **Follow-up pin bump:** Because the implementation PR modifies `rs/`, follow the standard `noevia-rs` / `model-manager` pin-bump step after merge.

### 5.2 Cutover & Rollback Safety

- **Zero production blast radius:** `NOEVIA_OWNER_LOOP` is default OFF (`0`/unset) in production. While off, neither keypair nor pipes are created, and `web-supervisor` / `noevia-server` / Core behavior is unchanged.
- **Atomic cutover guarded by boot-time pairing:** Supervisor, front, and Core ship in one paired `cowork-web` image. Because `pairing.rs` checks both `owner-loop-cap-ed25519-v1` (front) and `takeLoopVerifyKeyFromEnv` (Core), any partial or mismatched deployment fails closed with exit 2 before listening rather than silently degrading.
- **Clean rollback:** Persistent state files in `NOEVIA_OWNER_LOOP_STATE_DIR` (`enabled`, `off`, `ledger`) have **zero schema changes**. Rolling back to a prior paired image restores Slice 1 cleanly with no migration or state cleanup required.
