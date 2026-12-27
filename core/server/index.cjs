// sbstndalton/noevia#2210, #2218, #4174: read and close NOEVIA_PROJECT_STORE_TOKEN_FD (or _FILE/env)
// on line 1 before any other module loads so no child spawned during require() can inherit the fd.
const FRONT_SECRET = require('./project-store-client.cjs').takeTokenFromEnv(process.env);
// Owner-loop Option (c) C1 (Spec §1.4, #4199): read and close NOEVIA_OWNER_LOOP_VERIFY_KEY_FD on
// boot before any other module loads. Core holds only the ephemeral public verifying key, never a
// signing secret, and never falls back to env/file variables.
const OWNER_LOOP_VERIFY_KEY = require('./owner-loop.cjs').takeLoopVerifyKeyFromEnv(process.env);
const reasoningEffort = require('./reasoning-effort.cjs');
const diaryExtras = require('./diary-extras.cjs');
// Cowork UI proxy server — zero-dependency Node http server.
//
// This server IS the app's backend:
//   - Router: space → model dispatch through OpenAI-compatible providers
//     (/v1/chat/completions) with the space's
//     system prompt + memories injected; the Diary tab routes through the
//     diary-companion sidecar (called exactly ONCE per exchange — it logs
//     every call, no retry).
//   - Optional model manager: adapter for provider-specific management verbs
//     (list installed + loaded, HF search, variant enumeration, pull with
//     progress, delete, load, unload). DANGEROUS verbs (delete/pull) are
//     proxied verbatim; the UI is the only client on this network.
//   - Spaces config: JSON file (model, system prompt, memories per space).
//
// Secrets enter only via environment (ui.env on the server). Never hardcoded.

'use strict';
// Defer scheduled work until the configured native authority proves Ready.
const readyRuntime = [];
const afterNativeReady = (start) => readyRuntime.push(start);
const { createMcpWiring, createDirectoryUrlAllowed, createCredentialOriginCheck } = require('./mcp-wiring.cjs');

const http = require('http');
const crypto = require('crypto');
const fs = require('fs');
const path = require('path');
const { URL } = require('url');
const { AsyncLocalStorage } = require('async_hooks');
const rag = require('./rag.cjs');
const mcp = require('./mcp.cjs');
const prefill = require('./prefill.cjs');
const { reduceToolResult } = require('./tool-result-reduce.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const storageClient = require('./storage-client.cjs');
const documents = require('./documents.cjs');
const documentSources = require('./document-sources.cjs');
const { TOOL_RESULT_CAP, TOOL_PREFILL_TARGET_MS, estimateToolTokens, toolCapFor, createToolboxes } = require('./toolboxes.cjs');
const { createVisionProbe } = require('./vision.cjs');
const { createModelManager } = require('./model-manager.cjs');
const { createAuth } = require('./auth.cjs');
const { createWorkspaceStore } = require('./workspace.cjs');
const { createSecretStore } = require('./secrets.cjs');
const { isPublicUrl, createEndpointApproved } = require('./ssrf.cjs');
// One JSON reply shape, the 401, a bounded body read and the JSON fetch (http.cjs).
const { json, unauthorized, fetchJson, readBody, readJson, authResult, errorResponse, answerUnhandled, parseRequestUrl, badRequestUrl, readCappedJson } = require('./http.cjs');

const PORT = Number(process.env.UI_PORT || 8021);
const HOST = process.env.UI_HOST || '0.0.0.0';
const INFERENCE_BASE = process.env.INFERENCE_BASE_URL || process.env.LEMONADE_BASE_URL || 'http://host.docker.internal:11434';
const INFERENCE_KEY = process.env.INFERENCE_API_KEY || process.env.LEMONADE_API_KEY || '';
const DEFAULT_PROVIDER_ID = process.env.DEFAULT_PROVIDER_ID || 'default';
const DEFAULT_PROVIDER_LABEL = process.env.DEFAULT_PROVIDER_LABEL || 'Local inference';
const MODEL_MANAGER_KIND = process.env.MODEL_MANAGER_KIND || (process.env.LEMONADE_BASE_URL ? 'lemonade' : 'none');
const MODEL_MANAGER_BASE = process.env.MODEL_MANAGER_BASE_URL || process.env.LEMONADE_BASE_URL || INFERENCE_BASE;
const DIARY_BASE = process.env.DIARY_BASE_URL || 'http://cowork-diary-companion:8010';
// Per-request Diary tenant assertion key (M2, docs/spec-managed-diary.md). Deploy the sidecar first.
const DIARY_TENANT_KEY = (process.env.DIARY_TENANT_KEY || '').trim();
const DIARY_SOURCE = process.env.DIARY_SOURCE || 'sidecar';
// #996, #1071: dav-parse.wasm is always required (the retired switches' Rust paths have no JS twin):
// a missing or tampered module refuses to start, rather than failing closed on every request (the
// storage path rules and every stored credential's envelope, among others). Checked
// first, before the auth tokens (decided in Rust since POLICY_LEAVES_IMPL was retired) and the code
// network guard below read the module, so a missing module stops startup with this one clear line.
if (require.main === module) {
  const davParseWasm = require('./dav-parse-wasm.cjs');
  davParseWasm.warnRetiredFlags();
  try {
    const wasmFlags = davParseWasm.verifyAtStartup();
    console.log(`[dav-parse] dav-parse.wasm verified${wasmFlags.length ? ` for ${wasmFlags.join(', ')}` : ''}`);
  } catch (err) {
    console.error(`FATAL: ${err.message}. Restore the pinned module (server/dav-parse.lock).`);
    process.exit(1);
  }
}
// #294: DIARY_AUTH_TOKEN and UI_AUTH_TOKEN are independent — see auth-tokens.cjs.
const authTokens = require('./auth-tokens.cjs').resolveAuthTokens(process.env);
const DIARY_TOKEN = authTokens.diaryToken;
const UI_AUTH_TOKEN = authTokens.uiAuthToken;
const DIST_DIR = path.join(__dirname, '..', 'dist');
const DATA_DIR = process.env.UI_DATA_DIR || path.join(__dirname, 'ui-data');
// Messages offered to the context projection per request. Compaction summarizes whatever does not
// fit (and refuses beyond 1000), so this is a safety bound, not a silent cut at 20 exchanges.
const HISTORY_CAP = 1000;
// The saved transcript is the record, not the model window: keep it whole within generous bounds.
const STORED_HISTORY_CAP = 5000;
const STORED_HISTORY_BYTES = 32 * 1024 * 1024;
const staticFiles = require('./static-files.cjs').createStaticFiles(DIST_DIR);
// The build, with index.html for the client's own places (/c/<id>, /p/<id>, /settings/<section>…, #359).
const serveStatic = require('./spa-routes.cjs').createStaticFallback({ staticFiles, indexFile: path.join(DIST_DIR, 'index.html'), json });
const secretStore = createSecretStore(DATA_DIR);
// M3 of the full-Rust migration, permanent since sbstndalton/noevia#1071: the Rust front owns
// sign-in, the account routes and their tables (rust-auth.cjs); this process only reads them.
const rustAuth = require('./rust-auth.cjs').createRustAuthGuard();
// M4, permanent since sbstndalton/noevia#1071 (rust-projects.cjs): the Rust front always serves the
// project images, chat lists, free-chat list and chat attachments context; it alone writes projects.json
// and free-chats.json. NOEVIA_RUST_PROJECTS is retired; a leftover value only warns.
require('./rust-projects.cjs').warnRetired(process.env);
// sbstndalton/noevia#1264: both files are written through the Rust front's internal store, never by
// Node itself, so without the store (its port and secret, from the web supervisor) nothing starts.
if (!require('./project-store-client.cjs').enabledFrom(process.env, undefined, FRONT_SECRET)) {
  console.error('FATAL: the Rust project store is required (NOEVIA_PROJECT_STORE_PORT and NOEVIA_PROJECT_STORE_TOKEN_FD / _FILE / NOEVIA_PROJECT_STORE_TOKEN, set by the web supervisor): Node writes projects.json and free-chats.json only through it (sbstndalton/noevia#1071).');
  process.exit(2);
}
require('./native-machines-client.cjs').configure({port: process.env.NOEVIA_PROJECT_STORE_PORT, token: FRONT_SECRET});
require('./cli-turn-client.cjs').configure({port: process.env.NOEVIA_PROJECT_STORE_PORT, token: FRONT_SECRET});
const FRONT_PORT = Number(process.env.NOEVIA_PROJECT_STORE_PORT);
const PROJECT_STORE = require('./project-store-client.cjs').clientFromEnv(process.env, { token: FRONT_SECRET }); // #1916/#4174: secret read once and never left in process.env
const authService = createAuth({
  rustAuth,
  dataDir: DATA_DIR,
  publicOrigin: process.env.PUBLIC_ORIGIN || '',
  rpId: process.env.WEBAUTHN_RP_ID || '',
  legacyToken: UI_AUTH_TOKEN,
  legacyCompat: authTokens.legacyCompat,
  secrets: secretStore,
  trustProxy: process.env.TRUST_PROXY === 'true',
  // Lets password/session login also work from e.g. a bare LAN IP alongside
  // the primary (tunnel/HTTPS) origin. Passkeys are exempt from this: the RP
  // ID is fixed to the primary origin's hostname and WebAuthn refuses
  // IP-address origins outright, so passkey sign-in only ever works from the
  // primary origin.
  additionalOrigins: String(process.env.ADDITIONAL_TRUSTED_ORIGINS || '')
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean),
});
// #1638: Settings → Inference machines: which machine each service runs on (default: all on this one). The decision
// service and the reranker read their address from it; embeddings move only through the #1636 re-index.
const ownerLoopRoute = require('./owner-loop.cjs').createOwnerLoopRoute({
  verifyKey: OWNER_LOOP_VERIFY_KEY,
  startId: process.env.NOEVIA_START_ID,
  env: process.env,
  dataDir: DATA_DIR,
  authService,
  json,
  log: (entry) => console.log('[owner-loop]', JSON.stringify(entry)),
});
const featureSourceStore = require('./feature-setting-source.cjs').createStore(authService.db);
const inferenceMachines = require('./inference-machines.cjs').createInferenceMachines({
  onChange: (service) => { if (service === 'reranker') rag.reloadRerank(); } });
// #1638/#1840: one health-probe cache for the Settings page and the chat turns of roles on a machine.
const machineHealth = require('./machine-health.cjs').createMachineHealth();
// #1840: chat roles (Fast, Smart, Code, Creative) and Vision on an Inference machine (chat-machines.cjs).
const chatMachines = require('./chat-machines.cjs').createChatMachines({ machines: inferenceMachines, health: machineHealth });
// #1880: an administrator-started measurement of a chat role's model on its machine (nothing on this machine changes).
const machineTune = require('./machine-tune.cjs').createMachineTune();
const decisionSettings = require('./decision-settings.cjs').createDecisionSettings({ store: featureSourceStore, machineUrl: () => inferenceMachines.urlFor('decision'), sensitivityMachineUrl: () => inferenceMachines.urlFor('sensitivity') });
// #1841: OCR and Docling read their address from the same registry (document-workers.cjs), the environment being the fallback.
require('./document-workers.cjs').useMachines((kind) => inferenceMachines.urlFor(kind));
// #1665: the reranker's on/off and model, saved in Settings over the deployment's RERANK_* environment.
const rerankSettings = require('./rerank-settings.cjs').install(require('./rerank-settings.cjs').createClient({
  // clientFromEnv already removed the secret; keep only this private binding,
  // never put it back into process.env or a child process environment.
  env: { NOEVIA_PROJECT_STORE_PORT: process.env.NOEVIA_PROJECT_STORE_PORT, NOEVIA_PROJECT_STORE_TOKEN: FRONT_SECRET },
  onChange: () => { rag.reloadRerank(); modelService.invalidateModelReads(); },
}));
// #697: the inference memory budget (admin setting; INFERENCE_MEMORY_BUDGET_GIB is its initial value).
const inferenceBudget = require('./inference-budget.cjs').createInferenceBudget({ store: require('./features.cjs').settingsStore(authService.db), audit: (action,actor,detail)=>authService.audit(action,actor,actor,detail) });
let featureRuntime;
const featureSetup = require('./features.cjs').createReadOnlyFeatures({ db:authService.db, runtime:()=>featureRuntime, availability:{stepSupervision:()=>decisionSettings.unavailable('choice'),toolGate:()=>decisionSettings.unavailable('choice'),systemOneRouting:()=>decisionSettings.unavailable() && require('./system-one-router.cjs').configuration().reason,chatFraming:()=>decisionSettings.unavailable('choice'),framingReasoner:()=>decisionSettings.unavailable('choice')} });
const features = featureSetup.features, featureConstruction = featureSetup.construction;
featureRuntime = require('./feature-runtime.cjs').createFeatureRuntime({
  db:authService.db, storeClient:PROJECT_STORE, bootFacts:featureSetup.bootFacts, start:process.env.NOEVIA_START_ID,
  collector:require('./feature-runtime.cjs').createContextCollector({db:authService.db,store:featureSourceStore,decisionSettings,inferenceMachines}),
});
// One initial barrier, shared by real startup and the existing imported request API.
// Ordinary enabled/flags/describe never initiate an RPC or bypass the live lease.
let autoRolesProof=null;
// The native auto-roles write pairing proof is remembered once established or definitively
// refused; a busy or unreachable store is not, so the next request asks again.
const autoRolesReady=()=>autoRolesProof ||= PROJECT_STORE.autoRolesReady().catch((err)=>{ if (err && err.code==='PROJECTS_BUSY') autoRolesProof=null; throw err; });
// #3099: featureRuntime.ready() is synchronous/zero-RPC while the active lease and source
// fingerprints still match, and immediately renews when decision:configuration or inference:machines
// changed (so requests like POST /api/chat never 503 waiting for the 5 s maintenance tick).
const readyFeatures=()=>Promise.all([featureRuntime.ready(), autoRolesReady()]);

const featureRoutes = require('./routes/features.cjs').createFeatureRoutes({ json });
// Settings → Data: the signed-in user's conversations as a ZIP (routes/export.cjs).
// GET /api/export/conversations is the Rust front's (#1071): this mount only refuses a bypass.
const exportRoutes = require('./routes/export.cjs').createExportRoutes({ json });
// Settings → Data → Import conversations: the POST is the Rust front's (#2191 round 4,
// rust-conversation-import.cjs); this mount keeps the other methods' 405.
const importRoutes = require('./routes/import.cjs').createImportRoutes({ json });
// Google Drive as a chat connector (sbstndalton/noevia#2190 round 7): the Rust front is the token authority
// (rust-google-drive.cjs) and the off-site backup (rust-offsite-backup.cjs); this process asks it for access
// tokens (gdrive-broker.cjs) and holds no Google credential. Per-account, per-tool allow/ask/block is a table
// only the front writes; mode() reads it here on every call.
const toolPolicy = require('./tool-policy.cjs').createToolPolicy({ db: authService.db });
const driveAccounts = require('./gdrive-broker.cjs').createDriveAccounts({
  broker: PROJECT_STORE, dataDir: DATA_DIR,
  apiBase: process.env.GOOGLE_DRIVE_API_BASE_URL || undefined, uploadBase: process.env.GOOGLE_DRIVE_UPLOAD_BASE_URL || undefined,
});
const webAddressRoutes = require('./routes/web-address.cjs').createWebAddressRoutes({ auth: authService, json });
// Account schema bootstrap only; the native listener owns sharing requests.
require('./dav-settings.cjs').createDavSettings({ auth: authService });
if (process.env.LEMONADE_BASE_URL && !process.env.INFERENCE_BASE_URL) console.warn('LEMONADE_BASE_URL is deprecated; use INFERENCE_BASE_URL');
if (process.env.LEMONADE_API_KEY && !process.env.INFERENCE_API_KEY) console.warn('LEMONADE_API_KEY is deprecated; use INFERENCE_API_KEY');
// The default row's capabilities come from the engine kind the deployment declares (providers.cjs).
const DEFAULT_PROVIDER_CAPABILITIES = require('./providers.cjs').engineCapabilities(MODEL_MANAGER_KIND);
// Set once the chat vault mirror exists (below); until then there is nothing to nudge.
let projectsChangedElsewhere = () => {};
const DEFAULT_PROVIDER_ROW = { id: DEFAULT_PROVIDER_ID, label: DEFAULT_PROVIDER_LABEL, baseUrl: INFERENCE_BASE, apiKey: INFERENCE_KEY, shared: true,
  ...(DEFAULT_PROVIDER_CAPABILITIES ? { capabilities: DEFAULT_PROVIDER_CAPABILITIES } : {}) };
const workspaceStore = createWorkspaceStore(DATA_DIR, DEFAULT_PROVIDER_ROW, secretStore, { projectStore: PROJECT_STORE,
  // The front seals a plaintext provider key itself (rust-provider-key-seal; off by default).
  frontKeySeal: process.env.NOEVIA_RUST_PROVIDER_KEY_SEAL === '1',
  // #1264: each store save is counted against the request that caused it (holdForStoreSaves).
  onStoreSave: (promise) => { const scope = requestScope.getStore(); if (scope && scope.storeSaves) scope.storeSaves.push(promise); },
  // M4: the front saved a project or free-chat write Node's request would have followed with a
  // mirror nudge (chat-vault-mirror.cjs mirrorTrigger: any successful write under /api/projects or
  // /api/freechats).
  onProjectsChanged: (userId) => projectsChangedElsewhere(userId),
  // The Rust front deletes accounts (rust-admin-users.cjs): a workspace is never made for a user the database no longer has.
  userExists: (userId) => !!authService.db.prepare('SELECT 1 FROM users WHERE id=?').get(userId) });

// Chat port S6: the per-user `llm:` budget that chat and the Diary local exchange share (LLM_RATE_LIMIT a minute) is
// the Rust front's (rust-chat-edge.cjs); this process keeps no limiter for it. This require is also the edge's pairing
// marker for the launch supervisor and assemble-release.
// eslint-disable-next-line no-unused-vars
const chatEdge = require('./rust-chat-edge.cjs');
// Chat port S7: a relayed turn's failure after the headers is written on the wire its front reads.
const chatWire = require('./rust-chat-wire.cjs');
const requestScope = new AsyncLocalStorage();
function currentWorkspace() {
  const workspace = requestScope.getStore()?.workspace;
  if (!workspace) throw new Error('authenticated workspace context required');
  return workspace;
}
function arrayProxy(field) {
  return new Proxy([], {
    get(_target, property) {
      const value = currentWorkspace()[field][property];
      return typeof value === 'function' ? value.bind(currentWorkspace()[field]) : value;
    },
    set(_target, property, value) { currentWorkspace()[field][property] = value; return true; },
    ownKeys() { return Reflect.ownKeys(currentWorkspace()[field]); },
    getOwnPropertyDescriptor() { return { enumerable: true, configurable: true }; },
  });
}
// #1636/#1638: the one embedding configuration (endpoint, model, profile), seeded from the environment
// and saved beside the data once changed through /api/embedding (embedding-migration.cjs).
const embeddingBackground = require('./rust-embedding-background.cjs');
const embeddingOwner = embeddingBackground.createOwner({ env: process.env, frontSecret: FRONT_SECRET, dataDir: DATA_DIR, verifyPair: require.main === module,
  sourceMember: embeddingBackground.createSourceMembershipGuard({
    userExists: user => !!authService.db.prepare('SELECT 1 FROM users WHERE id=?').get(user) && !workspaceStore.isRemoved(user),
    workspaceFor: user => workspaceStore.get(user),
  }),
});
const embeddingConfig = require('./embedding-config.cjs').install(require('./embedding-config.cjs').loadEmbeddingConfig({
  env: process.env, nativeOwner: embeddingOwner, stateFile: path.join(DATA_DIR, 'embedding-config.json'),
  // Track R11: the front writes the file under NOEVIA_RUST_EMBEDDING_ADMIN=rust; read it again when it changes.
  reread: require('./rust-embedding-admin.cjs').frontOwns() }));
rag.init({ dataDir: DATA_DIR, inferenceUrl: INFERENCE_BASE, headersFn: () => inferenceHeaders(), userDataDirFn: workspaceStore.userDir,
  userActive: (userId) => !workspaceStore.isRemoved(userId), inferenceGuard: () => modelManager.enterInference?.() || (() => {}),
  embeddingConfig, listUserIds: () => authService.db.prepare('SELECT id FROM users').all().map((r) => r.id) });
rag.configureRerank(() => rerankSettings.effectiveEnv());
// Rust port track R4: the paired front's native project search, off unless NOEVIA_RUST_RETRIEVAL asks (rust-retrieval.cjs).
rag.configureNativeSearch(require('./rust-retrieval.cjs').createClient({ env: process.env, token: FRONT_SECRET }));
// An address the environment seeded must be on this network (embedding-address.cjs); one that is not
// is logged and not used. Asynchronous (DNS), so it settles just after start-up, before the first re-index pass.
require('./embedding-address.cjs').guardSeededAddresses(embeddingConfig);
// #1762: embeddings are local-only; say so at start-up if the address they would use (the inference one when no embeddings URL is set) is public.
require('./embedding-address.cjs').warnPublicEmbeddingUrl({ inferenceBase: INFERENCE_BASE });
const embeddingMigration = require('./embedding-migration.cjs').createEmbeddingMigration({ config: embeddingConfig, rag, nativeOwner: embeddingOwner });
// #1668: the embedding service as the model manager runs it (which models cowork-embed serves, or
// off). Refreshed in the background so the delete guard (model-system.cjs) follows it.
const embeddingService = require('./embedding-service.cjs').install(require('./embedding-service.cjs').createEmbeddingService({ env: process.env, fetchJson, nativeOwner: embeddingOwner,
  // Track R11: under NOEVIA_RUST_EMBEDDING_ADMIN=rust the front changes the service and announces it here.
  intentFile: require('./rust-embedding-admin.cjs').frontOwns() ? path.join(DATA_DIR, 'embedding-service-intent.json') : null }));
// A re-index under way also covers files indexed meanwhile; with none under way nothing runs.
rag.onIndexed(() => { if (embeddingConfig.next()) embeddingMigration.kick(); });

// What runs when the process is told to stop (shutdown-hooks.cjs): the sweeps below, and the inference gate leases
// further down. One handler runs them all, bounded, and then lets the process end.
const writeFences = require('./tool-write-fence.cjs');
const shutdownHooks = require('./shutdown-hooks.cjs').createShutdownHooks();
const closeServer = (srv) => () => {
  try { if (srv.listening) srv.close(); } catch { /* already closed */ }
  try { srv.closeIdleConnections?.(); } catch { /* unsupported */ }
};
// sbstndalton/noevia#3276: close write fences and abort in-flight writes first, synchronously, on shutdown.
shutdownHooks.add(() => writeFences.beginShutdown());
shutdownHooks.add(require('./rust-embedding-background.cjs').scheduleLegacy({ owner: embeddingOwner, env: process.env, config: embeddingConfig, service: embeddingService, migration: embeddingMigration, afterReady: afterNativeReady }));
shutdownHooks.install();

// Native media/figure/document workers share the embedding background owner.
// Node only posts source-change hints; it owns no timer, batch or retry loop.
require('./multimodal-rag.cjs').install(require('./rust-media-background.cjs').createClient({ dataDir: DATA_DIR, start: process.env.NOEVIA_START_ID || '' }));
shutdownHooks.add(() => require('./multimodal-rag.cjs').current()?.stop());

// User-created projects; the earlier fixed demo spaces were removed.
// spaces were deleted per user request — projects are user-created only.
// Each project: goal/description, custom instructions,
// and text files (pasted/uploaded text injected into context; true doc-RAG is a
// later feature — flagged in MIGRATION.md).

// #223: an evaluator fault reading LLAMACPP_MEMORY_LIMIT must not stop the service. The budget is then
// unknown (0, which sizes nothing), the reason is kept and logged once, and the features that need it
// refuse per request with that reason (llamacpp-manager.cjs). A fault never yields a guessed figure.
const autoconfigBudget = (() => {
  const explicit = Number(process.env.LLAMACPP_AUTOCONFIG_MEMORY_GIB);
  if (explicit) return { budgetGib: explicit };
  try { return { budgetGib: require('./llamacpp-autoconfig.cjs').parseMemoryLimit(process.env.LLAMACPP_MEMORY_LIMIT) || 0 }; }
  catch (err) {
    const budgetFault = `the container memory limit (LLAMACPP_MEMORY_LIMIT) could not be evaluated at startup: ${err?.message || err}`;
    console.error(`Autoconfig: ${budgetFault}. Memory suggestions, estimates and auto-tune refuse until the service is restarted; nothing else is affected.`);
    return { budgetGib: 0, budgetFault };
  }
})();

// Row J: the Rust front is the one maintenance lease authority; this process's gate asks it.
const maintenanceAuthority = require('./model-maintenance-lease.cjs').createNativeLeaseClient({ port: Number(process.env.NOEVIA_PROJECT_STORE_PORT), token: FRONT_SECRET });
// The front runs auto-tune (the autoengine planner, or the trial runner with AUTOTUNE_RUNNER_IMPL=rust); this
// process only asks it what prepareLoad and tuningActive need (rust-autotune-runner.cjs).
const frontAutotune = require('./rust-autotune-runner.cjs').frontOwnsRunner(process.env) && PROJECT_STORE
  ? require('./rust-autotune-runner.cjs').createFrontAutotune({ client: PROJECT_STORE }) : null;
frontAutotune?.start();
const modelManager = createModelManager({
  maintenanceAuthority,
  kind: MODEL_MANAGER_KIND,
  presetPath: process.env.LLAMACPP_PRESET_PATH,
  // MODELS_INI_WRITER=model-loader makes the sidecar the single models.ini writer (#295).
  presetWriter: require('./models-ini-writer.cjs').createModelsIniWriter({ mode: process.env.MODELS_INI_WRITER, url: process.env.MODEL_LOADER_URL, token: process.env.MODEL_LOADER_TOKEN, fetchJson }),
  autoconfig: {
    modelsPath: process.env.LLAMACPP_MODELS_PATH || '',
    budgetGib: autoconfigBudget.budgetGib,
    // #223: set when the memory limit could not be evaluated at boot; the sizing features then refuse per request.
    ...(autoconfigBudget.budgetFault ? { budgetFault: autoconfigBudget.budgetFault } : {}),
    // #697: with an inference budget only this explicit figure may lower autoconfig's sizing.
    explicitBudgetGib: Number(process.env.LLAMACPP_AUTOCONFIG_MEMORY_GIB) || 0,
    // #697: the prompt-cache cap autoconfig and new presets write, and the hard maximum every write keeps.
    cacheRamMaxMib: require('./inference-budget.cjs').cacheRamLimits(process.env).capMib,
    cacheRam: require('./inference-budget.cjs').cacheRamLimits(process.env),
    cachePath: process.env.LLAMACPP_CACHE_PATH || '',
    memoryFloorGib: Number(process.env.LLAMACPP_CALIBRATION_MEMORY_FLOOR_GIB) || 2,
  },
  budgetWatchDir: path.join(DATA_DIR,'budget-watch-'+require('node:crypto').createHash('sha256').update(MODEL_MANAGER_BASE).digest('hex').slice(0,16)),
  evidenceDir: path.join(DATA_DIR,'evidence-'+require('node:crypto').createHash('sha256').update(MODEL_MANAGER_BASE).digest('hex').slice(0,16)),
  calibrationStatePath: path.join(DATA_DIR,'native-calibration-'+require('node:crypto').createHash('sha256').update(MODEL_MANAGER_BASE).digest('hex').slice(0,16)+'.json'),
  // #1012: the models.ini text the router last read after a reload noevia made.
  // noevia-rs model_maint/reload.rs: the front holds that baseline when it serves it (preset-reload.cjs).
  presetBaselineClient: PROJECT_STORE,
  // #2516: a front-owned run's re-read and "tuning" flag (null while Node owns auto-tune).
  frontAutotune: frontAutotune,
  reloadStatePath: path.join(DATA_DIR,'native-preset-reload-'+require('node:crypto').createHash('sha256').update(MODEL_MANAGER_BASE).digest('hex').slice(0,16)+'.json'),
  downloadStatePath: path.join(DATA_DIR,'native-downloads-'+require('node:crypto').createHash('sha256').update(MODEL_MANAGER_BASE).digest('hex').slice(0,16)+'.json'),
  baseUrl: MODEL_MANAGER_BASE,
  apiKey: process.env.MODEL_MANAGER_API_KEY || INFERENCE_KEY,
  fetchJson,
  inferenceBudget,
  // noevia#2115: the inference gate's admin token, for an admin's "unload anyway" and the memory watchdog.
  gateAdminToken: process.env.INFERENCE_GATE_ADMIN_TOKEN || null,
});
const folderSync = process.env.MODEL_LOADER_URL ? require('./model-folder-sync.cjs').createFolderSync({
  stateFile: path.join(DATA_DIR, 'model-folder-sync.json'),
  listUnregistered: async () => {
    const r = await modelService.managerFetch('models');
    if (!r?.ok) throw Object.assign(Error(r?.body?.error || r?.body?.detail || `model manager HTTP ${r?.status || 'unreachable'}`), { status: r?.status });
    return Array.isArray(r.body?.unregistered) ? r.body.unregistered : [];
  },
  register: async (stem) => {
    const r = await modelService.managerFetch(`sections/${encodeURIComponent(stem)}/safe-defaults`, 'POST');
    if (!r?.ok) throw Object.assign(Error(r?.body?.error || r?.body?.detail || `model manager HTTP ${r?.status || 'unreachable'}`), { status: r?.status, ...(r?.body?.code ? { code: r.body.code } : {}) });
  },
  reloadPresets: () => modelManager.reloadPresets ? modelManager.reloadPresets({ unload: false }) : { ok: false },
  writePresets: modelManager.writePresets ? (write, reloadIf) => modelManager.writePresets(write, reloadIf) : null,
  // #872: never write models.ini while calibration/auto-tune runs or the maintenance gate is held.
  busy: () => typeof modelManager.tuningActiveFresh === 'function' ? modelManager.tuningActiveFresh() : !!modelManager.tuningActive?.(),
  log: (message) => console.log(message),
}) : null;

// noevia#2115: leases still held when the process is told to stop are given back (best effort, a short wait); the
// gate would otherwise end them only after its idle time, holding its queue for that long.
if (typeof modelManager.releaseLeases === 'function') shutdownHooks.add(() => modelManager.releaseLeases({ timeoutMs: 1500 }));
// #2187: so is the inference gate's maintenance hold; a sweep that outlives the restart is adopted again (benchmark-sweep-guard.cjs).
if (typeof modelManager.releaseMaintenanceHold === 'function') shutdownHooks.add(() => modelManager.releaseMaintenanceHold({ timeoutMs: 1500 }));
// Without the admin token the memory watchdog and "unload anyway" cannot end a model that is answering a request.
{
  const warning = typeof modelManager.gateAdmin === 'function' && !modelManager.gateAdmin() ? require('./inference-gate-client.cjs').adminTokenWarning() : null;
  if (warning) console.warn(warning);
}
// noevia#1863: the chat-model idle unload time (admin setting, stored by the model manager).
const idleUnload = process.env.MODEL_LOADER_URL ? require('./idle-unload-setting.cjs').createIdleUnloadSetting({ env: process.env, fetchJson,
  reloadPresets: (o) => modelManager.reloadPresets ? modelManager.reloadPresets(o) : { ok: false },
  writePresets: modelManager.writePresets || null,
  presetsInRouter: () => modelManager.presetsInRouter ? modelManager.presetsInRouter() : null,
  audit: (action, actor, detail) => authService.audit(action, actor, actor, detail) }) : null;
// #697 runtime safety net (the memory watchdog) is the Rust front's (rust-budget-watch.cjs
// BUDGET_WATCH_OWNER, --features rust-budget-watch): it samples, unloads through the inference gate and
// asks this process only for the maintenance state and the quarantine (budgetWatchBridge below). It is
// not started here, so it never runs twice; the release and the supervisor refuse a mixed pair.
// #697: every web caller of the shared engine checks its model first against the inference memory
// budget. Throws a 409 with a publicMessage when the model would not fit. A no-op for other managers.
// noevia#2115: switching models is the inference gate's. A request for another model waits in the
// gate's queue until the model in use is idle; nothing in this process unloads it.
async function admitEngineModel(model, signal) {
  if (!model || typeof modelManager.prepareLoad !== 'function') return;
  signal?.throwIfAborted();
  await modelManager.prepareLoad(model);
}
// The auto-router's classifier must never cause a swap: it runs only on the resident model, and
// only if that model fits the budget. Null to proceed, or a text-free { cause } to skip.
async function classifierAdmission(model) {
  if (modelManager.kind !== 'llamacpp' || !model) return null;
  if (await modelManager.loadRefusal?.(model)) return { cause: 'over-budget' };
  const listing = await modelManager.listModels();
  if (!listing.ok) return { cause: 'engine-unavailable' };
  return listing.body.data.some(m => m.id === model && m.loaded) ? null : { cause: 'not-resident' };
}
// MODELS_INI_WRITER=web with a read-only /llamacpp-config: log it once; saves then fail explicitly (#269).
require('./models-ini-writer.cjs').reportModelsIniWriter({ mode: process.env.MODELS_INI_WRITER, presetPath: process.env.LLAMACPP_PRESET_PATH });

// What index.cjs builds on the adapter: the installed list and the first loaded model as the
// default, the auto-router roles, the manager service call and the cached folder scan (models.cjs).
const modelService = require('./models.cjs').createModelService({
  fetchJson, env: process.env, modelManager, currentWorkspace,
  roleOnMachine: (role) => !!chatMachines.target(role),
  autoRolesWriter: (user, name) => PROJECT_STORE.clearAutoRoles(user, name),
  modelStateWriter: (name) => PROJECT_STORE.forgetModelState(name),
});
const { autoRoles, ensureRolesLoaded, servedCatalogue, modelsInstalled, lastLoadedModel } = modelService;

function inferenceHeaders(extra) {
  const h = { 'Content-Type': 'application/json' };
  if (INFERENCE_KEY && INFERENCE_KEY !== 'local') h.Authorization = `Bearer ${INFERENCE_KEY}`;
  return { ...h, ...extra };
}

// The member-origin policy for providers, storage connections and the Diary corpus (ssrf.cjs).
const endpointApproved = createEndpointApproved();
// The Diary sidecar client: tenant headers, the corpus reads and the connector file bridge (diary.cjs).
const diary = require('./diary.cjs').createDiary({ fs, path, fetchJson, DIARY_BASE, DIARY_TOKEN, DIARY_TENANT_KEY, DIARY_SOURCE, requestScope, authService, endpointApproved });
const { diaryHeaders, diaryFetchJson } = diary;
// The Diary files client (/api/file, /api/directory, /api/workspace-ops), always as one user and
// with that user's tenant headers. Shared by the DAV listener and the chat mirror (#741).
function diaryAsUser(userId, fn) {
  const workspace = workspaceStore.get(userId);
  const user = authService.publicUser(authService.db.prepare('SELECT * FROM users WHERE id=?').get(userId));
  return requestScope.run({ workspace, authn: { user, legacy: false } }, fn);
}
const diaryFileCall = (userId, endpoint, method, body) => diaryAsUser(userId, async () => {
  const r = await diaryFetchJson(`${DIARY_BASE}/api${endpoint}`, { method, body: body === undefined ? undefined : JSON.stringify(body) }, 15000);
  if (!r.ok) throw Object.assign(Error(r.body?.detail || 'Diary file request failed'), { status: r.status });
  return r.body;
});
const diaryFiles = {
  list: async (id, path) => (await diaryFileCall(id, '/files?path='+encodeURIComponent(path), 'GET')).files,
  read: (id, path) => diaryFileCall(id, '/file', 'POST', { path }),
  write: (id, body) => diaryFileCall(id, '/file', 'PUT', body),
  mkdir: (id, path) => diaryFileCall(id, '/directory', 'POST', { path }),
  ops: (id, body) => diaryFileCall(id, '/workspace-ops', 'POST', body),
};
const PROJECTS = arrayProxy('projects');

const PROVIDERS = arrayProxy('providers');
// The provider registry: lookup and request headers (providers.cjs). The files are the Rust front's.
const providerRegistry = require('./providers.cjs').createProviderRegistry({ PROVIDERS, DEFAULT_PROVIDER_ID });
const { getProvider, providerHeaders } = providerRegistry;
const FREE_CHATS = arrayProxy('freeChats');

// Usage accounting (daily rollups per tenant) lives in usage.cjs; its routes are the front's.
const { USAGE_RETENTION_DAYS, usageDayKey, readUsage, recordUsage, recordToolUse } = require('./usage.cjs');
// Track R12: NOEVIA_RUST_USAGE_WRITES=1 (off by default) makes the Rust front the usage file's only writer.
if (process.env.NOEVIA_RUST_USAGE_WRITES === '1') require('./usage.cjs').useFront((user, record) => PROJECT_STORE.usageRecord(user, record));

// D9: read-only offline Wikipedia box, only with features.kiwix and an internal KIWIX_URL.
// Track R5: NOEVIA_RUST_KIWIX_TOOLS=1 (off by default) hands the Offline Wikipedia tools to the Rust front.
const RUST_KIWIX_TOOLS = process.env.NOEVIA_RUST_KIWIX_TOOLS === '1';
const kiwixTools = featureConstruction.kiwix && process.env.KIWIX_URL ? require('./kiwix.cjs').createKiwixTools({ baseUrl: process.env.KIWIX_URL, cap: TOOL_RESULT_CAP,
  native: { enabled: () => RUST_KIWIX_TOOLS, tool: (payload) => PROJECT_STORE.kiwixTool(payload) } }) : null;
// Offered per request only to accounts with a connected Drive (connectedBoxes).
// Track R5: NOEVIA_RUST_DRIVE_TOOLS=1 (off by default) hands the chat's Drive tools to the Rust front.
const RUST_DRIVE_TOOLS = process.env.NOEVIA_RUST_DRIVE_TOOLS === '1';
const driveTools = require('./gdrive-tools.cjs').createDriveTools({ accounts: driveAccounts, cap: TOOL_RESULT_CAP,
  native: { enabled: () => RUST_DRIVE_TOOLS, tool: (payload) => PROJECT_STORE.gdriveTool(payload), target: (payload) => PROJECT_STORE.gdriveTarget(payload) } });
// Toolboxes, the resolver, the read/write gate and the built-in executor live in toolboxes.cjs.
// MCP state and the executor are injected as closures: mcpState and toolboxOffered are declared
// further down and only read at call time.
const {
  TOOLBOXES, CONNECTOR_BOXES, DEFAULT_TOOLBOXES, connectedBoxes, allToolboxes, builtinToolboxes, toolTokenBudgetFor,
  resolveTools, isWriteTool, sanitizeToolboxes, executeToolCall,
} = createToolboxes({
  boxes: [kiwixTools && kiwixTools.box, driveTools.box].filter(Boolean),
  kiwixTools, driveTools,
  // A directory server the Rust front added (or removed) meanwhile is rediscovered in the background and shows from
  // the next look; otherwise the look asks the front, at most every few seconds, whether discovery moved
  // (discovery itself is the front's, mcp_discovery_actor.rs).
  specialistTools: require('./specialist-page-save.cjs').createPageSave({ store: PROJECT_STORE }), // #2446 slice 4b
  mcpBoxes: () => { if (mcpWiring.refreshDirectory()) discoverMcpTools(true).catch(() => undefined); else mcpWiring.refreshSoon(); return mcpState.boxes; },
  mcpTools: () => mcpState.tools,
  mcpOffers: () => mcpState.offers,
  offered: (id) => toolboxOffered(id),
  prefill,
  scope: requestScope,
  getProject: (id) => getProject(id),
  documentSources,
  workspace: () => currentWorkspace(),
  serverRemote: (id) => require('./diary-scope.cjs').remoteServer(mcpWiring.serverById(id)),
  storageConnection: () => { const id = requestScope.getStore()?.authn?.user?.id || currentWorkspace().userId; return id ? authService.getStorage(id) : null; },
  executeMcp: (name, args, signal, serverId) => executeMcpToolCall(name, args, signal, serverId),
});
// GET /api/toolboxes/permitted is the Rust front's (sbstndalton/noevia#2202 round 2, rust-toolboxes-permitted.cjs):
// it reads every account-level fact itself at the time of the request, so there is no cache to clear here.
const { nextcloudStorageConnected } = require('./tools-mode.cjs');
// #1550: whether Automatic may add a box for this account (a Nextcloud box needs its own usable connection).
const automaticToolsReady = require('./tools-mode.cjs').createAutomaticToolsReady({
  getStorage: (userId) => authService.getStorage(userId, true), originAllowed: (url) => mcpCredentialOriginAllowed(url) });
// GET /api/connectors and PUT /api/connectors/nextcloud/policy are the Rust front's (sbstndalton/noevia#2202 round 2,
// rust-connectors.cjs); the Nextcloud tools it lists come from the discovery snapshot published below.
// Account-level connectors are not a project choice: they join every chat of an account that
// connected them, and never appear in a project's toolbox picker.
// Skill auto-loading shares the router's switch and embedding model (chat-skill-routing.cjs).
const chatSkillRouter = require('./chat-skill-routing.cjs').createChatSkillRouter({ enabled: () => features.enabled('toolRouter'), embed: (texts, opts) => rag.embed(texts, opts), embedIdentity: () => rag.embeddingIdentity() });
// Roadmap E: narrows each message's toolboxes to the matching ones when features.toolRouter is on.
const chatToolRouter = require('./chat-tool-routing.cjs').createChatToolRouter({
  enabled: () => features.enabled('toolRouter'), boxes: () => allToolboxes(), embed: (texts, opts) => rag.embed(texts, opts),
  embedModel: () => rag.embeddingIdentity(),
});

// Endpoint-scoped probes expire, so repairing a model or its projector does
// not require restarting noevia before images work again.
const isEngineUrl = (baseUrl) => String(baseUrl || '').replace(/\/+$/, '').replace(/\/v1$/, '') === String(getProvider(DEFAULT_PROVIDER_ID)?.baseUrl || '').replace(/\/+$/, '').replace(/\/v1$/, '');
const engineVisionProbe = () => createVisionProbe({ admit: (baseUrl, model) => (isEngineUrl(baseUrl) ? admitEngineModel(model) : undefined) });
const visionProbe = engineVisionProbe();
// Cached image descriptions, keyed by model + images + question.
const visionDescriptions = new Map();

// Where a project's own folder lives in the user's storage. One folder per
// project under a single root, so uploads land somewhere the user can open,
// edit and back up like any other folder — rather than inside projects.json
// where only noevia can reach them.
const PROJECT_ROOT_FOLDER = (process.env.PROJECT_ROOT_FOLDER || 'noevia projects').replace(/^\/+|\/+$/g, '');

const { createProjectFolder } = require('./project-folders.cjs');

// The project store: accessors, chat metas, transcripts and the source pipeline (projects.cjs).
const projectStore = require('./projects.cjs').createProjectStore({
  fs, path, rag, storageClient, documentSources, authService, currentWorkspace,
  PROJECTS, FREE_CHATS, PROJECT_ROOT_FOLDER, createProjectFolder, onProjectsChanged: (userId) => projectsChangedElsewhere(userId),
  nativeTextWrite: process.env.NOEVIA_RUST_PROJECT_WRITE === '1' ? (user, projectId, name, text, options) => PROJECT_STORE.textWrite(user, projectId, name, text, options) : null,
});
const {
  saveProjects, getProject, sanitizeChats, loadChats, saveChats, saveFreeChats,
  readHistory, ensureProjectFolder, withSourceLock, pruneDocuments, writeProjectTextFile, indexSource,
} = projectStore;
// The front owns durable RAG outbox execution. Core keeps a read-only lifecycle
// guard for its remaining request-time RAG calls and publishes the toolbox catalogue.
const projectCatalogue = require('./project-catalogue.cjs').createCataloguePublisher({
  dataDir: DATA_DIR,
  current: () => ({
    selectable: sanitizeToolboxes(allToolboxes().map((b) => b.id)) || [],
    known: allToolboxes().map((b) => b.id),
    defaults: DEFAULT_TOOLBOXES,
    icons: Object.keys(require('../contracts/project-icons.json')),
  }),
});
const indexOutbox = require('./rust-index-outbox.cjs').createIndexOutbox({
  userDir: (userId) => workspaceStore.userDir(userId),
});
rag.setLifecycleGuard(indexOutbox);
afterNativeReady(() => {
  projectCatalogue.publish();
});

// ── MCP toolboxes (master step 15): curated, discovered and bound by the Rust front (mcp_manifest.rs) ─────────
// The curation data stays here as the source the front's copy is differential-tested against (noevia-rs
// tests/mcp-discovery-oracle.cjs) and the tests read; nothing in this process binds boxes from it any more.
// noevia#2858: the in-app storage file tools, answered by the Rust front only (off unless both are 1).
const STORAGE_TOOLS = process.env.NOEVIA_RUST_STORAGE_TOOLS === '1' && process.env.NOEVIA_RUST_MCP_CALLS === '1';
// L38 PR 6: the agent schedule tools (schedule_preview, schedule_create), answered through the Rust server's private
// schedules route. Off unless NOEVIA_AGENT_SCHEDULE_TOOLS=1.
const SCHEDULE_TOOLS = process.env.NOEVIA_AGENT_SCHEDULE_TOOLS === '1';
const MCP_TOOLBOX_MANIFEST = require('./mcp-toolbox-manifest.cjs').buildToolboxManifest({ diaryMcpWrite:featureConstruction.diaryMcpWrite, storageTools: STORAGE_TOOLS, scheduleTools: SCHEDULE_TOOLS });

// MCP server list and curated-box filter: parsed in mcp-servers.cjs.
const { parseMcpServers, parseEnabledToolboxes, createToolboxOffered } = require('./mcp-servers.cjs');
const MCP_SERVERS = parseMcpServers(process.env);
const ENABLED_TOOLBOXES = parseEnabledToolboxes(process.env);
const toolboxOffered = createToolboxOffered(ENABLED_TOOLBOXES);

// ── Code mode (spec-agent-execution §3): the Rust front runs every Code task (noevia-rs code_routes.rs: start,
// approve, cancel, the harness, the pipeline, the review gate and the job store). What stays here is what the front
// still asks of this process (rust-code-executor.cjs, rust-task-facts.cjs), the read-only task list for Chat's shared
// context (code-tasks.cjs), the egress proxy Browser tasks share, the code-network guard and the engine relay.
// One proxy per deployment (it binds CODE_EGRESS_PORT): Code and Browser tasks share it, each
// scoped by its own per-task grant/token.
const codeEgress = require('./code-egress.cjs').startEgressFromEnv(process.env, { store: { port: FRONT_PORT, token: FRONT_SECRET }, log: (entry) => console.log('[egress]', JSON.stringify(entry)) });
// #853: the UI and file-sharing listeners refuse requests that arrive over the internal code
// network (COWORK_CODE_NET_ADDR, code-net-guard.cjs). The egress proxy above is not wrapped.
const codeNetGuard = require('./code-net-guard.cjs').createCodeNetGuard({ spec: process.env.COWORK_CODE_NET_ADDR || '',
  log: (entry) => console.warn('[code-net]', JSON.stringify(entry)) });
// #1853: the Code role (or Smart, its fallback) on an Inference machine: every stage of a Code task runs on
// that machine's model (code-machine.cjs). The role engine, Planner and reviewer call it through chatMachines;
// the sandbox Executor reaches it only through web's relay on the code network (CODE_ENGINE_RELAY_PORT).
// Nothing assigned: codeMachineTarget() is null and every endpoint below is exactly what it was.
const codeMachineTarget = () => require('./code-machine.cjs').codeTargetFrom(chatMachines, autoRoles);
// NOEVIA_RUST_CODE_RELAY=1: the Rust front listens on CODE_ENGINE_RELAY_PORT; this process binds nothing.
const codeEngineRelay = require('./code-machine.cjs').startEngineRelayFromEnv(process.env, { chatMachines, target: codeMachineTarget,
  listen: !require('./rust-code-executor.cjs').frontOwnsRelay(process.env),
  log: (entry) => console.log('[code-relay]', JSON.stringify(entry)) });
const codeRoleEndpoint = () => {
  const remote = codeMachineTarget();
  if (remote) return { baseUrl: `${remote.baseUrl}/v1`, apiKey: null, model: remote.model, external: false, provider: chatMachines.provider(remote), machine: remote };
  const provider = getProvider(DEFAULT_PROVIDER_ID);
  const base = String(provider?.baseUrl || '').replace(/\/+$/, '');
  return {
    baseUrl: base ? (/\/v1$/.test(base) ? base : `${base}/v1`) : null,
    apiKey: provider?.apiKey || null,
    model: autoRoles()?.code || autoRoles()?.smart || lastLoadedModel() || null,
    external: require('./provider-egress.cjs').isExternalProvider(provider),
    provider,
  };
};
// Rust port R7: the Rust front runs Code tasks (rust-code-executor.cjs answers what one start needs from here).
const codeExecutor = require('./rust-code-executor.cjs');
const codeEngine = () => {
  // #1853: on a machine, the harness is given the relay (its URL now, its per-run token at start).
  const remote = codeMachineTarget();
  if (remote) return { baseUrl: codeEngineRelay.url, apiKey: null, model: remote.model, relay: codeEngineRelay.relay };
  const provider = getProvider(DEFAULT_PROVIDER_ID);
  const base = (process.env.CODE_ENGINE_URL || provider?.baseUrl || '').replace(/\/+$/, '');
  return {
    baseUrl: base ? (/\/v1$/.test(base) ? base : `${base}/v1`) : null,
    apiKey: process.env.CODE_ENGINE_API_KEY || provider?.apiKey || null,
    model: autoRoles()?.code || autoRoles()?.smart || lastLoadedModel() || null,
    contextTokens: Number(process.env.CODE_CONTEXT_TOKENS) || undefined,
  };
};
const codeSharedContext = async (workspace, project) => {
  const shared = require('./shared-context.cjs');
  return shared.read(project).code ? shared.forCode(project, await shared.shareableChats(workspace.dir, loadChats(project.id))) : '';
};
const codeTasks = require('./code-tasks.cjs').createCodeTasks({ repos: process.env.CODE_REPOS });

// ── Browser mode (issue #274, spec-agent-execution §6 wired to §4): service in
// browser-service.cjs, routes in routes/browser.cjs. Off (404) unless features.browserExecutor
// is on, and every task still needs the egress proxy (D15) exactly as a networked Code task does.
// `playwright` is an operator-installed dependency, never a hard one: a deployment without it
// simply cannot start a browser task, and says so, rather than falling back to something
// unsandboxed.
// Rust port R5: NOEVIA_RUST_BROWSER=1 hands Browser tasks to the Rust front (rust-browser-executor.cjs).
const browserExecutor = require('./rust-browser-executor.cjs');
const browserService = require('./browser-service.cjs').createBrowserService({
  frontOwned: browserExecutor.frontOwnsBrowser(),
  launch: async () => {
    let playwright;
    try { playwright = require('playwright'); }
    catch { throw Object.assign(Error('Browser mode needs Playwright installed on this server.'), { status: 503, publicMessage: 'Browser mode needs Playwright installed on this server.' }); }
    return playwright.chromium.launch({ headless: true });
  },
  egress: codeEgress,
  log: (entry) => console.log('[browser]', JSON.stringify(entry)),
});
const browserRoutes = require('./routes/browser.cjs').createBrowserRoutes({
  features, getProject, workspace: () => currentWorkspace(), json, readJson, service: browserService,
});

// #2257: the Code and Browser task reads are the Rust front's; this is what they cannot read from disk.
const taskFactsBridge = require('./rust-task-facts.cjs').createTaskFactsBridge({
  secret: FRONT_SECRET, json, readJson, features, services: { browser: browserService },
  workspace: () => currentWorkspace(), asUser: (userId, fn) => diaryAsUser(userId, fn), frontOwns: () => codeExecutor.frontOwnsCode(),
  browserOwns: () => browserExecutor.frontOwnsBrowser(),
});
// Rust port R7: what the front's Code start still needs from this process (the tune state, the last loaded model).
const codeEngineBridge = codeExecutor.createCodeEngineBridge({
  secret: FRONT_SECRET, json, readJson, asUser: (userId, fn) => diaryAsUser(userId, fn), getProject, engine: codeEngine,
  machine: () => !!codeMachineTarget(), paused: () => typeof modelManager.tuningActiveFresh === 'function' ? modelManager.tuningActiveFresh() : modelManager.tuningActive?.() === true,
  context: (project) => codeSharedContext(currentWorkspace(), project), role: codeRoleEndpoint,
  roleWanted: () => features.enabled('codePipeline') || features.enabled('plannerReview'),
});

// #2262: GET inference-budget and GET installed are the Rust front's; this is what they cannot read for themselves.
const modelFactsBridge = require('./rust-model-facts.cjs').createModelFactsBridge({
  secret: FRONT_SECRET, json, readJson, inferenceBudget, service: modelService,
});
// #697: the memory watchdog's facts and quarantine, for the Rust front that runs it (rust-budget-watch.cjs).
const budgetWatchBridge = require('./rust-budget-watch.cjs').createBudgetWatchBridge({
  secret: FRONT_SECRET, json, readJson, modelManager,
});

// ── Deep research (#2218): the Rust front's (rust-research.cjs); what its jobs still need from this process ──
// Port contract row H: the front issues every admission lease; this process latches its own holds for them only
// while it has a session with the front's authority (fails closed without one).
const inferenceAdmissionSession = require('./inference-admission-lease.cjs').createAuthoritySession({
  port: Number(process.env.NOEVIA_PROJECT_STORE_PORT), token: FRONT_SECRET,
});
inferenceAdmissionSession.start();
const inferenceAdmission = require('./inference-admission-lease.cjs').createAdmissionRoutes({
  secret: FRONT_SECRET, modelManager, admitEngineModel, chatMachines, json, readJson, authority: inferenceAdmissionSession,
  // The front's Diary local exchange (rust-diary-local-exchange.cjs): the backfill's pause. Its share of the `llm:`
  // budget is counted by the front (chat port S6, rust-chat-edge.cjs), so the lease charges nothing here.
  diaryExchange: { foreground: () => rag.foreground() },
});
const researchBridge = require('./rust-research-bridge.cjs').createResearchBridge({
  secret: FRONT_SECRET, json, readJson,
  asUser: (userId, fn) => diaryAsUser(userId, fn),
  // The tool half of core's old `available()`; the model half reads the roles and machines row on the front.
  availability: () => {
    let reason = null;
    if (!toolboxOffered('web-search') || !mcpState.tools.has('tavily_search') || !mcpState.tools.has('tavily_extract')) reason = 'Deep research needs the web-search toolbox (tavily_search and tavily_extract) on this server.';
    else if (operatorServerFor('tavily_search') === undefined || operatorServerFor('tavily_extract') === undefined) reason = 'Web search is not configured on this server.';
    return { reason, lastLoaded: lastLoadedModel() || null };
  },
  // The operator's own search server, even if a directory server offers the same name (#865);
  // with none, research fails rather than reaching a directory server (#891).
  executeOperatorToolCall: (name, args, signal) => executeOperatorToolCall(name, args, signal),
  retrieve: async (projectId, question, userId) => {
    const project = getProject(projectId);
    if (!project || !rag.ragAvailable()) return [];
    return require('./listed-hits.cjs').listedHits(project, await rag.searchProject(project.id, question, userId)).slice(0, 5).map((h) => ({ file: h.file, text: h.body }));
  },
});

// noevia's own capabilities, offered over the same MCP path as everything
// else. Default 0 means the listener never binds, no `internal` entry can
// work, both boxes lose every tool and vanish — the ordinary unconfigured
// state, identical to today for every existing deployment.
const mcpInternal = require('./mcp-internal.cjs');
const { missingRoles, staleRolesError } = require('./auto-roles-check.cjs');
const MCP_INTERNAL_PORT = Number(process.env.MCP_INTERNAL_PORT || 0);
const MCP_INTERNAL_SERVER = MCP_SERVERS.find((sv) => sv.auth === 'internal') || null;
// Derived, not the storage key itself: a signing bug must not become a
// credential-disclosure bug.
const MCP_INTERNAL_KEY = secretStore.derive('mcp-internal-token');
// noevia#2987: NOEVIA_RUST_MCP_INTERNAL=1 (read once) moves the loopback listener to the Rust front; this
// process then binds nothing on MCP_INTERNAL_PORT and answers the front's relayed calls (mcpInternalRelay).
const MCP_INTERNAL_NATIVE = mcpInternal.relayEnabled(process.env);
let mcpInternalRelay = null;

// The directory table is the Rust front's (sbstndalton/noevia#2202 round 2, rust-mcp-directory.cjs); this process re-reads it.
const directoryMcp = require('./directory-mcp.cjs').createDirectoryMcp({ db: authService.db, secrets: secretStore });
const directoryUrlAllowed = createDirectoryUrlAllowed({ isPublicUrl, allowLoopback: process.env.NOEVIA_QA_ALLOW_LOOPBACK_MCP === '1' });
// Every request to a directory/custom server and its OAuth endpoints: the address is checked
// again at connect time, so a name that re-resolves after directoryUrlAllowed (DNS rebinding,
// #795) cannot reach a private one. The operator's MCP_SERVERS keep the ordinary fetch.
const mcpPublicFetch = require('./public-fetch.cjs').createPublicFetch({ allowLoopbackLiteral: process.env.NOEVIA_QA_ALLOW_LOOPBACK_MCP === '1' });
// Each account's OAuth sign-ins to directory servers and its own server keys are the Rust front's
// (sbstndalton/noevia#2202, rust-mcp-credentials.cjs): discovery, registration, PKCE, the callback,
// the refresh and the revoke all happen there, and this process asks it for one call's access token
// or key headers over the internal store (PROJECT_STORE), holding neither past the request. Who is
// ready is re-read from the file it publishes. The tables are created here either way (Node is the
// schema migrator).
require('./rust-mcp-credentials.cjs').ensureSchema(authService.db);
const mcpCredentials = require('./rust-mcp-credentials.cjs').createMcpCredentials({ broker: PROJECT_STORE, dataDir: DATA_DIR });
const mcpOAuth = mcpCredentials.oauth;
const mcpKeys = mcpCredentials.keys;
// Sign in with ChatGPT (#447), used only while features.chatgptOAuth is on. The Rust front is its
// token broker (sbstndalton/noevia#2190 round 5, rust-chatgpt-oauth.cjs): the sign-in, the tokens,
// their refresh and the model catalogue are its own; chat asks it for an access token through the
// internal store (PROJECT_STORE) and re-asks when the broker's change signal moves. The table is
// created here either way (Node is the schema migrator) so a disconnect always works.
const chatgptOAuth = require('./chatgpt-oauth.cjs').createChatGptOAuth({
  db: authService.db, broker: PROJECT_STORE,
  signal: () => require('./shared-reread.cjs').fileSignal(path.join(DATA_DIR, require('./rust-chatgpt-oauth.cjs').SIGNAL_FILE)),
});
const mcpCredentialOriginAllowed = createCredentialOriginCheck(process.env.MCP_NEXTCLOUD_ORIGINS);
// The live server list, discovery, per-server credentials and the MCP executor: mcp-wiring.cjs.
// It appends the directory servers to MCP_SERVERS itself and keeps that array current.
const RUST_MCP_CALLS = process.env.NOEVIA_RUST_MCP_CALLS === '1';
const mcpWiring = createMcpWiring({
  servers: MCP_SERVERS, mcp, directoryMcp, mcpOAuth, mcpKeys, directoryUrlAllowed,
  // Discovery is the Rust front's (mcp_discovery_actor.rs); this process asks it over the internal store.
  discovery: require('./mcp-native-discovery.cjs').createNativeDiscovery({ broker: PROJECT_STORE }),
  publicFetch: mcpPublicFetch,
  credentialOriginAllowed: mcpCredentialOriginAllowed, scope: requestScope,
  storageFor: (userId) => authService.getStorage(userId, true),
  isWriteTool: (name) => isWriteTool(name),
  internal: mcpInternal, internalKey: MCP_INTERNAL_KEY,
  reduceToolResult, resultCap: TOOL_RESULT_CAP,
  // Track R5: NOEVIA_RUST_MCP_CALLS=1 (off by default) hands each routed tool call to the Rust front.
  nativeCalls: { enabled: () => RUST_MCP_CALLS, call: (payload, opts) => PROJECT_STORE.mcpCall(payload, opts) },
  // Council p21: NOEVIA_RUST_INAPP_SEARCH=1 (off by default) lets the front answer the in-app project_search;
  // it needs this process's wanted versions with the call. Unset, no call changes.
  searchVersions: process.env.NOEVIA_RUST_INAPP_SEARCH === '1' ? (projectId, userId) => rag.wantedVersions(projectId, userId) : null,
});
const { state: mcpState, oauthServerIds, accountReady, discoverMcpTools, warmMcpTools, executeMcpToolCall, operatorServerFor, executeOperatorToolCall } = mcpWiring;

// Port contract S9: the approval gate's state (pending write approvals, routing questions and chat-wide
// grants) is the Rust front's approval registry (rust-approval-registry.cjs); the chat loop below asks
// it through the private store. Node holds none of it.
// port-15 step C: NOEVIA_RUST_TURN_FENCE=1 (strict, read once here) makes the Rust front the turn fences' one owner and
// token issuer (turn-fence-front.cjs); off, turn-fence.cjs stays the owner and nothing below changes.
const turnFenceFront = require('./turn-fence-front.cjs').configure(process.env, {
  call: (op, payload, wait) => PROJECT_STORE.turnFence(op, payload, wait),
});
const approvalRegistry = require('./rust-approval-registry.cjs').createApprovalRegistry({
  approvals: (op, payload, options) => PROJECT_STORE.approvals(op, payload, options),
  log: (message) => console.warn(message),
  ...(turnFenceFront ? { frontFence: turnFenceFront } : {}),
});
const { openApproval, openRouteChoice, chatWideApproved, redeemChatGrant, revokeChatGrant, awaitApproval, awaitRouteChoice } = approvalRegistry;
const approvalRevocation = require('./approval-revocation.cjs').createRevocationRoute({
  secret: FRONT_SECRET, registry: approvalRegistry, json, readJson,
});
// The front's closed push (POST /internal/chat/turn-fence/closed), served only with the switch on.
const turnFenceClosed = turnFenceFront ? turnFenceFront.closedRoute({ secret: FRONT_SECRET, json, readJson }) : null;

// #917: which of the signed-in workspace's lists holds a chat id ('free', a project id, or null).
// Outside an authenticated request it throws, which the chat gate treats as "no chat-wide grant".
const chatListHolder = (chatId) => require('./chat-lists.cjs').listHolding(chatId, Array.from(FREE_CHATS), Array.from(PROJECTS));

// ── SKILL.md awareness (Hermes-style convention, master step 13) ─────────
// A project knowledge file that starts with SKILL.md frontmatter is treated
// as a skill: its name/description go into the system prompt as a always-on
// index (L0), and the model is told it can request the full body through the
// read_project_file tool (L1) — progressive disclosure, zero extra deps.
function skillsIndexFor(project) {
  return require('./instruction-skills.cjs').enabled(project);
}

// Deterministic pre-escalation: obviously complex messages go to the smart
// role without burning a classifier round-trip (zero false negatives on the
// patterns below; everything else falls through to the classifier).
// Tuned against an 8-message battery (2026-09-03): the two misses were a
// multi-step word problem (5 numbers, no keywords) and an explicit
// "write 600 words" request — hence the numbers>=3 and effort-phrase rules.
// The auto router's classifier lives in auto-router.cjs: a heuristic, one cheap call, and how
// to read a verdict. Everything it needs from here is injected.
const autoRouter = require('./auto-router.cjs').createAutoRouter({
  roles: () => autoRoles(),
  provider: () => getProvider(DEFAULT_PROVIDER_ID),
  headers: (p) => providerHeaders(p),
  fetchJson: (url, init, timeoutMs) => fetchJson(url, init, timeoutMs),
  admit: (model) => classifierAdmission(model),
  record: (entry) => recordDecision('route', entry),
  machine: chatMachines, // #1849: Fast on an Inference machine classifies there
});
const { heuristicWantsSmart, heuristicWantsCode, classifierVerdict, CLASSIFIER_MAX_TOKENS } = autoRouter;
// Text-free decision record in the state directory: docker logs do not survive a deploy.
const recordDecision = require('./decision-log.cjs').createDecisionLog({ dir: DATA_DIR });
let systemOneRouter;
try { systemOneRouter = require('./system-one-router.cjs').createSystemOneRouter({
  log: (entry) => recordDecision('route', entry),
  getBackend: decisionSettings.backend,
  enabled: () => features.enabled('systemOneRouting'),
  roles: () => autoRoles(),
  fallback: message => autoRouter.classify(message),
}); } catch (e) { console.error(`[system-one] ${e.message}`); process.exit(1); }
const classifyFastOrSmart = (message) => systemOneRouter.classifyWithDetails(message);
// Tool gate (features.toolGate): rules first, then the same decision service as System-One.
// One decision layer per configured backend, so its deadline benching survives between chats.
let toolGateBackend = null, toolGateDecisions = null;
const toolGate = require('./tool-gate.cjs').createToolGate({
  enabled: () => features.enabled('toolGate'),
  isWriteTool: (name) => isWriteTool(name),
  deadlineMs: () => decisionSettings.get().timeoutMs,
  log: (entry) => recordDecision('tool-gate', entry),
  // #682: what the service accepts (option count, label and token budget), and whether it can
  // answer `choice` at all; an unsupported service is reported once and in Settings.
  limits: () => decisionSettings.backend()?.limits || null,
  // #1639: the question, labels and choice budget follow the model behind the service (decision-models.cjs).
  wording: () => require('./decision-wording.cjs').normalizeWording(decisionSettings.backend()?.wording) || 'standard',
  unavailable: () => decisionSettings.unavailable('choice'),
  decide: (request) => {
    const backend = decisionSettings.backend();
    if (!backend) throw Error('Decision service unavailable');
    if (backend !== toolGateBackend) { toolGateBackend = backend; toolGateDecisions = require('./decision/index.cjs').createDecisions({ backends: { configured: backend }, chains: { 'tool.gate': ['configured'] } }); }
    return toolGateDecisions.decide(request);
  },
});
// Chat framing (features.chatFraming, #737): the router role suggests a frame for a new chat through
// the same decision service; related chats by embedding. Read-only, fails open to no frame.
const framingSettings = require('./chat-framing.cjs').createFramingSettings({ store: require('./features.cjs').settingsStore(authService.db), audit: (action, actor, detail) => authService.audit(action, actor, actor, detail) });
let framingBackend = null, framingDecisions = null;
const chatFraming = require('./chat-framing.cjs').createChatFraming({
  enabled: () => features.enabled('chatFraming') && !decisionSettings.unavailable('choice'),
  roles: () => framingSettings.get(),
  deadlineMs: () => decisionSettings.get().timeoutMs,
  embed: (texts, opts) => rag.embed(texts, opts),
  log: (entry) => recordDecision('chat-frame', entry),
  // decide() aborts its backend at constraints.deadlineMs (never past the suggest deadline); the
  // suggest signal only stops a decision from starting once the deadline has passed (#760).
  decide: (request, { signal } = {}) => {
    if (signal?.aborted) throw Object.assign(Error('deadline'), { deadline: true });
    const backend = decisionSettings.backend();
    if (!backend) throw Error('Decision service unavailable');
    if (backend !== framingBackend) { framingBackend = backend; framingDecisions = require('./decision/index.cjs').createDecisions({ backends: { configured: backend }, chains: { 'chat.frame.kind': ['configured'], 'chat.frame.project': ['configured'], 'chat.frame.tag': ['configured'] } }); }
    return framingDecisions.decide(request);
  },
});
// Chat framing phase 4 (features.framingReasoner, needs chatFraming; #740): the reasoner role
// condenses a pre-run read into a task packet on the local engine. Skips (raw result) unless the
// reasoner model is set and fits the inference budget without swapping the answer model out.
const framingReasoner = require('./framing-reasoner.cjs').createFramingReasoner({
  enabled: () => features.enabled('framingReasoner') && features.enabled('chatFraming'),
  model: () => framingSettings.get().framingReasonerModel,
  complete: require('./framing-reasoner.cjs').createEngineCompletion({ getProvider, providerHeaders, providerId: DEFAULT_PROVIDER_ID, fetch: (...a) => fetch(...a) }),
  admit: async (model, { answerModel, answerIsLocal }) => require('./framing-reasoner.cjs').admitReasoner({ model, answerModel, answerIsLocal,
    keep: await require('./rerank-settings.cjs').withSettings(() => require('./llamacpp-manager.cjs').keepAlongside()), loadRefusal: typeof modelManager.loadRefusal === 'function' ? modelManager.loadRefusal : null }),
  log: (entry) => recordDecision('chat-reasoner', entry),
});
const reasoningTraces = { enabled: (dir) => require('./chat-framing.cjs').readPreferences(dir).keepReasoningTraces === true,
  append: (dir, entry) => require('./framing-reasoner.cjs').appendTrace(dir, entry) };
const chatFramingRoutes = require('./routes/chat-framing.cjs').createChatFramingRoutes({ json, readJson, settings: framingSettings });
// Chat port S4: POST /api/chat-framing/suggest is the Rust front's (its 10-a-minute budget too); this is
// the front's loopback call for what only this process has: the user's lists and the decision service.
// Chat port S5: POST /api/chat is the Rust front's relay; it reaches the unchanged pipeline through this bridge.
const chatTurnBridge = require('./rust-chat-turn.cjs').createTurnBridge({
  secret: FRONT_SECRET, json,
});
// A title is sent to the embedding model, and an old one can be made from the Diary: a chat marked as having used it has none here.
const untitledDiaryChats = (chats) => {
  const { diaryMarked } = require('./diary-scope.cjs'), dir = currentWorkspace().dir;
  return chats.map((c) => (c?.id && diaryMarked(dir, c.id) ? { ...c, title: '' } : c));
};
const chatFramingSuggestBridge = require('./rust-chat-framing-suggest.cjs').createSuggestBridge({
  secret: FRONT_SECRET, json, readJson, framing: chatFraming,
  asUser: (userId, fn) => diaryAsUser(userId, fn),
  // #810: only Chat-mode, unarchived projects are offered as a destination; every own chat still counts for links and tags.
  workspace: () => { const projects = PROJECTS.filter((proj) => !diaryExtras.internalProject(proj)); return { projects: projects.filter(require('./project-modes.cjs').chatDestination).map((proj) => ({ id: proj.id, name: proj.name })), chats: untitledDiaryChats([...Array.from(FREE_CHATS), ...projects.flatMap((proj) => proj.chats || [])]) }; },
});
// #741: "Mirror chats to Diary", per user and off by default. One-way, debounced, through the Diary
// files client above, as the chat's own user. Runs only with chatFraming on and the Diary add-on on.
const vaultMirrorLib = require('./chat-vault-mirror.cjs');
const vaultMirrorAvailable = (userId) => features.enabled('chatFraming') && authService.diaryEnabled(userId);
const chatVaultMirror = vaultMirrorLib.createChatVaultMirror({
  enabled: (userId) => vaultMirrorAvailable(userId) && vaultMirrorLib.readPreferences(workspaceStore.get(userId).dir).enabled,
  lists: (userId) => diaryAsUser(userId, () => ({ freeChats: Array.from(FREE_CHATS), projects: PROJECTS.filter((proj) => !diaryExtras.internalProject(proj)) })),
  deleted: (userId) => diaryAsUser(userId, () => require('./chat-lists.cjs').readTombstones(currentWorkspace().dir)),
  readHistory: (userId, chatId) => diaryAsUser(userId, () => readHistory(chatId)),
  files: diaryFiles,
  index: { read: (userId) => vaultMirrorLib.readIndex(workspaceStore.get(userId).dir), write: (userId, state) => vaultMirrorLib.writeIndex(workspaceStore.get(userId).dir, state) },
  log: (...args) => console.warn(...args),
});
// rust-chat-mirror-v1: the Rust front decides when the mirror runs (it tails the change journal, debounces,
// retries); this process does the work (rust-chat-mirror.cjs) and tells the front what only it sees.
const chatMirrorClient = require('./rust-chat-mirror.cjs').createScheduleClient({ store: PROJECT_STORE });
projectsChangedElsewhere = (userId) => chatMirrorClient.schedule(userId, null);
// #2153: transcripts are written by the Rust store alone; the front tails its per-user change journal and runs
// the mirror schedule (rust-chat-mirror-v1). It calls this executor on loopback.
const chatMirrorBridge = require('./rust-chat-mirror.cjs').createExecutorBridge({ secret: FRONT_SECRET, json, readJson, mirror: chatVaultMirror });
// Track R8: the native chat executor's hand-off and tool bridges (rust-chat-native.cjs; only the front's loopback calls).
const chatWriteTargetFor = (name, rawArgs, { user }) => (driveTools.names.has(name) ? driveTools.describeTarget(user, name, rawArgs) : null);
// #687: the storage account a project file edit is bound to (the chat loop and the native executor's edit-target bridge).
const chatEditStorageAccount = (userId) => { try { const c = userId ? authService.getStorage(userId, true) : null; return c && storageClient.isBrowsable(c) ? require('./project-edit-target.cjs').storageAccount(c) : null; } catch { return null; } };
const chatNativeHandoff = require('./rust-chat-native.cjs').createHandoff({ secret: FRONT_SECRET, supervising: () => features.enabled('stepSupervision') });
// Only an account that exists, is not disabled and whose workspace stands (a 404 refusal otherwise, also for the
// 410 workspaceStore.get throws for a removed account or a folder that is gone).
const chatNativeAsUser = require('./rust-chat-native.cjs').createAsUser({
  userRow: (userId) => authService.db.prepare('SELECT id, disabled_at FROM users WHERE id=?').get(userId),
  runAs: (userId, fn) => diaryAsUser(userId, fn), currentWorkspace: () => currentWorkspace() });
// #546: the skill ledger (every skill version put in front of a model, per account), one per process: chat.cjs and the
// native executor's skill bridges record into and scrub from the same one.
const chatSkillLedger = require('./skill-history.cjs').createSkillHistory({ fs, path });
// Step supervision (features.stepSupervision): the one supervisor chat.cjs asks after a tool round, and the native
// turn asks through the bridge (R15). Its functions read the settings when called.
const chatStepSupervision = require('./step-supervision.cjs').createStepSupervision({
  enabled: () => features.enabled('stepSupervision'),
  log: (entry) => recordDecision('supervise', entry),
  getDeadlineMs:()=>decisionSettings.get().timeoutMs,
  provider: {decide:(...args)=>{const backend=decisionSettings.backend();if(!backend)throw Error('Decision service unavailable');return backend.supervise(...args);}}, deadlineMs:1500,
});
// The framing reasoner, the reasoning trace and the tool gate's log of a native turn are the front's (noevia-rs
// chat_framing_native.rs); the reasoner here runs only for the turns this process runs itself.
const chatNativeTools = require('./rust-chat-native.cjs').createToolBridge({ secret: FRONT_SECRET, json, readJson, asUser: chatNativeAsUser, skillLedger: chatSkillLedger, stepSupervision: chatStepSupervision,
  getProject: (id) => getProject(id), executeToolCall: (...args) => executeToolCall(...args), writeTargetFor: chatWriteTargetFor, editStorageAccount: chatEditStorageAccount,
  recordToolUse: (...args) => recordToolUse(...args), currentWorkspace: () => currentWorkspace(), currentUser: () => requestScope.getStore()?.authn?.user || null,
  recordUsage: (...args) => recordUsage(...args), recordSample: (...args) => prefill.recordSample(...args),
  modelManager, templateToolsGate: require('./chat-template-caps.cjs').toolsGate,
  // The chat-wide grants: the one registry instance chat.cjs uses, whose epochs the front's revokes move.
  chatWideApproved, redeemChatGrant, revokeChatGrant,
  // chat.cjs's write test: the coworker page save is always a write there (#2446); the turn fence uses it.
  isWriteTool: (name) => require('./specialist-page-save.cjs').neverStanding(name) || isWriteTool(name),
  // noevia-core#443: what the bridge's egress rules read (chat.cjs egressToolRefusal) and the audit a refusal writes.
  egressStorage: (userId) => authService.getStorage(userId), audit: (...args) => authService.audit(...args),
  chatTitles: { save: (projectId, chatId, title, firstMessage) => projectStore.setChatTitle(projectId, chatId, title, firstMessage),
    saveAsync: (projectId, chatId, title, firstMessage) => projectStore.setChatTitleAsync(projectId, chatId, title, firstMessage),
    autoNamed: (projectId, chatId, firstMessage) => projectStore.chatAutoNamed(projectId, chatId, firstMessage) },
  chatBodyCap: STORED_HISTORY_BYTES });
// #682: a decision experiment switched on that cannot run (no service, or one without `choice`)
// says so once at startup; Settings shows the same reason, and the chat path skips it silently.
for (const [key, id] of [['COWORK_DECISION_MODEL', process.env.COWORK_DECISION_MODEL], ['COWORK_SENSITIVITY_DECISION_MODEL', process.env.COWORK_SENSITIVITY_DECISION_MODEL]]) {
  if (!require('./decision-models.cjs').knownModel(id)) console.warn(`[system-one] ${key} names no known decision model; the Laya contract and wording are used.`);
}
// #1745: a Kev host behind COWORK_DECISION_URL with a non-Kev model fails every decision; say so once.
for (const line of require('./decision-settings.cjs').startupWarnings(process.env)) console.warn(line);
afterNativeReady(() => { for (const f of features.describe()) {
  if (['toolGate', 'stepSupervision', 'systemOneRouting', 'chatFraming'].includes(f.id) && f.enabled && f.unavailable) console.warn(`[system-one] ${f.id} is on but cannot run: ${f.unavailable}`);
} });

// #778: one decision layer for the sensitivity check, rebuilt only when the backend changes.
let sensitivityBackend = null, sensitivityDecisions = null;
// ── Chat: the loop lives in chat.cjs; everything it needs is handed over here ──
const { handleChat, resumeDiaryNotes } = require('./chat.cjs').createChatHandler({
  dataDir: DATA_DIR,
  stepSupervision: chatStepSupervision,
  recordOutcome: (entry) => recordDecision('outcome', entry),
  chatMachines,
  codeTasksFor: (project) => codeTasks.list(currentWorkspace(), project),
  heuristicWantsCode, // #1863: the auto-router's code rule, read before a pre-load
  // fetch is resolved per call, not captured: tests and QA swap the global at runtime.
  fs, path, crypto, fetch: (...args) => globalThis.fetch(...args), reasoningEffort, diaryExtras, createToolExchange, rag, prefill, reduceToolResult,
  HISTORY_CAP, STORED_HISTORY_CAP, DEFAULT_PROVIDER_ID, DIARY_BASE, TOOL_RESULT_CAP,
  authService, toolPolicy, modelManager, requestScope, currentWorkspace, json,
  getProject, getProvider, providerHeaders, saveChats, endpointApproved, diaryHeaders, diaryStorageRetry: diary.withStorageCredential,
  autoRoles, lastLoadedModel, classifyFastOrSmart, servedCatalogue, modelsInstalled, missingRoles, staleRolesError,
  visionProbe, visionDescriptions, skillsIndexFor, chatSkillRouter, chatToolRouter, toolGate,
  // #739: a confirmed frame steers the answer; looked up in the signed-in user's own lists only.
  chatFramingEnabled: () => features.enabled('chatFraming'), freeChats: () => Array.from(FREE_CHATS),
  framingReasoner, reasoningTraces,
  // #769: tainted sensitive arguments of a write always get their own approval card.
  provenancePolicy: { enabled: () => features.enabled('provenancePolicy') },
  // #778: routing modes. The setting is the signed-in account's own; the sensitivity check is the
  // router role through the decision service (cloud forbidden), failing closed to "ask". Its verdict
  // counts only from a model on the qualified list (#1647, decision-qualification.cjs; none today).
  routingModes: {
    enabled: () => features.enabled('routingModes'),
    // #1007: a chat's or project's own override (project.routingMode) replaces the mode and the
    // sensitive handling; an administrator's allowed list still applies to the result.
    settings: (project) => { const rm = require('./routing-modes.cjs'); const s = rm.withProjectOverride(rm.read(currentWorkspace().dir), project); return { ...s, mode: rm.effectiveMode(s, rm.allowedModes(require('./features.cjs').settingsStore(authService.db))) }; },
    sensitivity: require('./routing-modes.cjs').createSensitivity({
      // #1437: a named 2 s deadline (routing-modes.cjs), and the decision layer's own log (outcome, cause, latency) is kept.
      deadlineMs: () => require('./routing-modes.cjs').SENSITIVITY_DEADLINE_MS,
      log: (entry) => recordDecision('sensitivity', entry),
      // #1639: its own service when COWORK_SENSITIVITY_DECISION_URL is set (decision-settings.cjs), else the shared one.
      decide: (request) => {
        const backend = decisionSettings.sensitivityBackend();
        if (!backend) throw Error('Decision service unavailable');
        if (backend !== sensitivityBackend) { sensitivityBackend = backend; sensitivityDecisions = require('./decision/index.cjs').createDecisions({ backends: { configured: backend }, chains: { 'routing.sensitivity': ['configured'] },
          log: (entry) => recordDecision('sensitivity-backend', require('./routing-modes.cjs').decisionCodes(entry)) }); }
        return sensitivityDecisions.decide(request);
      },
    }),
    // #779: each router input is cut to the decision service's real state budget.
    chunkChars: () => require('./routing-modes.cjs').chunkCharsFor(decisionSettings.sensitivityBackend()),
    // Router calls per turn: 1 by default (Laya is single-worker), NOEVIA_ROUTER_CHUNKS 1-4.
    maxChunks: () => require('./routing-modes.cjs').routerMaxChunks(),
    awaitChoice: awaitRouteChoice,
    openChoice: openRouteChoice,
    log: (entry) => recordDecision('routing', entry),
    // projects.cjs: reads the lists again first (sbstndalton/noevia#1426).
    setChatFlags: (projectId, chatId, patch) => projectStore.setChatFlags(projectId, chatId, patch),
  },
  // #1785: a generated title is saved in the signed-in user's own lists, over the derived title only.
  chatTitles: { save: (projectId, chatId, title, firstMessage) => projectStore.setChatTitle(projectId, chatId, title, firstMessage),
    saveAsync: (projectId, chatId, title, firstMessage) => projectStore.setChatTitleAsync(projectId, chatId, title, firstMessage),
    autoNamed: (projectId, chatId, firstMessage) => projectStore.chatAutoNamed(projectId, chatId, firstMessage) },
  DEFAULT_TOOLBOXES, CONNECTOR_BOXES, connectedBoxes, allToolboxes, resolveTools, isWriteTool, executeToolCall,
  oauthServerIds, accountReady, chatWideApproved, redeemChatGrant, openApproval, awaitApproval, revokeChatGrant, recordUsage, recordToolUse, automaticToolsReady, recordChatPath: (entry) => recordDecision('chat-path', entry),
  // #917: which of the signed-in workspace's lists holds a chat id ('free', a project id, or null).
  chatListHolder,
  chatgptOAuth, chatgptEnabled: () => features.enabled('chatgptOAuth'), skillHistory: chatSkillLedger,
  projectEditTool: (name) => require('./project-edit-target.cjs').EDIT_TOOLS.has(name) && !!MCP_INTERNAL_SERVER && mcpState.tools.get(name)?.serverId === MCP_INTERNAL_SERVER.id,
  // #687: a plain-named project file is edited by moving it into the project folder when storage is connected.
  editStorageAccount: chatEditStorageAccount,
  // #659: the Google Drive writes name the Drive file they change on the approval card.
  writeTargetFor: chatWriteTargetFor,
  nativeHandoff: chatNativeHandoff,
});
// POST /api/chat: body cap and the Diary gate, then the loop (routes/chat.cjs); the front answered them first (S6).
const chatRoutes = require('./routes/chat.cjs').createChatRoutes({
  json, readBody, bodyCap: STORED_HISTORY_BYTES,
  diaryEnabled: (userId) => authService.diaryEnabled(userId), handleChat,
  // Cowork sessions (#236): the front starts their task (code_routes.rs `cowork`); one it leaves here is refused.
  harnessEnabled: () => features.enabled('codeHarness'),
  startCoworkTask: async (body) => {
    if (!getProject(String(body.projectId))) throw Object.assign(Error('project not found'), { status: 404, publicMessage: 'project not found' });
    throw Object.assign(Error(codeExecutor.REFUSED), { status: 409, publicMessage: codeExecutor.REFUSED });
  },
});

// A project's configuration and instruction skills, its uploads, documents and folder sync, the Diary context and an
// account's deletion are the Rust front's (#2191, #2190): there is no project route mount left here.
// Provider HTTP responses, including residual broker methods, are owned by the front.
// Statistics, the auto-router roles, the model manager proxy and /api/models/* (routes/models.cjs).
const modelAssignmentsFacts = require('./rust-model-assignments-facts.cjs').createModelAssignmentsFacts({
  secret: FRONT_SECRET, json, readJson, env: process.env, modelsInstalled: modelService.modelsInstalled, decisionSettings, rerankSettings,
});
const modelManagerScanCache = require('./rust-model-manager-scan-cache.cjs').createModelManagerScanCache({
  secret: FRONT_SECRET, json, readJson, service: modelService,
});
const modelRoutes = require('./routes/models.cjs').createModelRoutes({
  json, readBody, readJson, fetchJson, env: process.env, modelManager, currentWorkspace, service: modelService, inferenceBudget, idleUnload,
});
// State only this process knows, published for the Rust front (published-snapshot.cjs): the retrieval
// status behind GET /api/health (rust-health.cjs) and the served catalogue and machine models behind
// GET /api/auto-roles (rust-auto-roles.cjs). Both files age out when this process stops publishing.
{
  // Both run only while the front's demand marker is young: it touches it on each signed-in GET of the two routes.
  const snapshots = require('./published-snapshot.cjs');
  const demand = snapshots.createDemand({ dir: DATA_DIR, pollMs: snapshots.intervalFrom(process.env.SNAPSHOT_DEMAND_POLL_MS, snapshots.DEMAND_POLL_MS, 200, 10000) });
  const ragStatus = require('./rust-health.cjs').createRagStatusPublisher({ dataDir: DATA_DIR, rag, demand, ownerReady: () => embeddingOwner.healthy() });
  ragStatus.watch(embeddingService);
  const autoRolesSnapshot = require('./rust-auto-roles.cjs').createAutoRolesPublisher({
    dataDir: DATA_DIR, servedCatalogue: () => modelService.servedCatalogue(),
    remoteRoles: () => chatMachines.remoteRoles(), machineModels: () => chatMachines.machineModels(), demand,
  });
  autoRolesSnapshot.watch(modelService);
  // And what only this process knows about the toolboxes - the built-in boxes, the coding harness facts and
  // the prefill measurements - for the front's permitted-tools view, connectors page, admin directory listing
  // and picker (toolbox-chat-facts.cjs), on the same demand marker. MCP discovery is the front's own.
  const chatFacts = require('./toolbox-chat-facts.cjs').createChatFactsPublisher({
    dataDir: DATA_DIR, demand,
    facts: () => require('./toolbox-chat-facts.cjs').buildFacts({
      builtin: () => builtinToolboxes(), defaultToolboxes: DEFAULT_TOOLBOXES, connectorBoxes: CONNECTOR_BOXES,
      harnessEnabled: () => features.enabled('codeHarness'),
      hasRepositories: () => codeTasks.repositories().length > 0,
      prefill: { targetMs: TOOL_PREFILL_TARGET_MS, stats: () => prefill.stats() },
    }),
  });
  afterNativeReady(() => chatFacts.start());
  afterNativeReady(() => { ragStatus.start(); autoRolesSnapshot.start(); demand.start(); });
}
// ── Routing ────────────────────────────────────────────────────────────────

// The connector credentials and the connector endpoint are the Rust front's (#2206, rust-diary-routes.cjs);
// the table is still created here, at boot, in the shape a rollback reads.
require('./diary-connectors.cjs').ensureTable(authService.db);
// No Diary route stays in this process: the Diary proxies (files, file, the trash, the history, the operator
// import folders and the entry edit) and the backup loop are the front's (rust-diary.cjs), as is the local
// exchange (rust-diary-local-exchange.cjs), which takes this process's throttle and gate by lease.
// The router's list of the paths a signed-out browser may call. Their sign-in methods are the Rust
// front's (#1071, refused above by rust-auth.cjs); any other method passes the gate as before.
const publicAuthRoutes = new Set([
  '/api/setup/status', '/api/setup/complete', '/api/auth/login/password',
  '/api/auth/login/passkey/options', '/api/auth/login/passkey/verify',
  '/api/auth/invitations/accept', '/api/auth/recovery/complete',
]);
// Native-client sign-in (#555): the device flow is the Rust front's (#1071); this process checks
// device tokens (read-only), revokes every grant when the feature is switched off, and keeps the
// /device page hidden while it is off. requestAuth is the router's single credential check.
const nativeClientAuth = () => features.enabled('nativeClientAuth');
const deviceAuth = require('./device-auth.cjs').createDeviceAuth({
  db: authService.db, publicUser: authService.publicUser,
});
// Native registration commits initial device cleanup before this process becomes ready.
const requestAuth = require('./device-auth.cjs').createRequestAuth({ enabled: nativeClientAuth, deviceAuth, authService });
const deviceRoutes = require('./routes/device-auth.cjs').createDeviceAuthRoutes({ json, enabled: nativeClientAuth });
// The secrets rotation (POST /api/admin/secrets/rotate) is the front's (noevia-rs secrets_rotate_routes.rs).
// The provider-key re-seal pairing marker stays (rust-providers-reseal.cjs; the web supervisor and the release
// assembly pair it with the front's rust-providers-reseal): this Core never rewrites the provider files in a
// rotation, it has no rotation of its own at all.
require('./rust-providers-reseal.cjs');
const authRoutes = require('./routes/auth.cjs').createAuthRoutes({ json, readJson });
// The user's own storage connection is the Rust front's in full (reading, browsing, the folder write,
// the test, the Nextcloud sign-in and the save, #1071/sbstndalton/noevia#2190): routes/storage.cjs
// only refuses a request that bypassed it.
const storageRoutes = require('./routes/storage.cjs').createStorageRoutes({ json });
// Approval decisions and their pending state are the Rust front's (#2282, port contract S9: rust-approval-registry.cjs).
const idleUnloadFacts = require('./rust-idle-unload-read-facts.cjs').createIdleUnloadFacts({
  secret: FRONT_SECRET, json, effectiveSeconds: () => idleUnload?.effectiveSeconds(),
});
// Track R11: the front's native pull records its download in this process's tracker (rust-model-downloads-bridge.cjs).
const modelDownloadsBridge = require('./rust-model-downloads-bridge.cjs').createDownloadsBridge({ secret: FRONT_SECRET, json, readJson, modelManager });
const modelDownloadsFacts = require('./rust-model-downloads-read-facts.cjs').createModelDownloadsFacts({
  secret: FRONT_SECRET, json, manager: () => modelManager,
});
const presetReadBridge = require('./rust-preset-read-bridge.cjs').createPresetReadBridge({
  secret: FRONT_SECRET, json, readJson, manager: () => modelManager,
});
// The workspace view, free-chat metas, context meters and transcripts (routes/chat-lists.cjs).
// The native workspace owns the hourly old-chat sweep.
const chatListRoutes = require('./routes/chat-lists.cjs').createChatListRoutes({
  json, readBody, currentWorkspace, PROJECTS, FREE_CHATS, diaryExtras, crypto, STORED_HISTORY_BYTES, STORED_HISTORY_CAP,
  store: projectStore,
});
// The routing configuration, the sampling-presets switch, the reasoning settings, the routing default and the
// embedding model of retrieval are the Rust front's in full: Node has no mounts for them. Chat still reads the
// settings (routing-modes.cjs, reasoning-effort.cjs, chat.cjs).
// Settings → Inference machines (routes/inference-machines.cjs, #1638), administrators only.
const inferenceMachineRoutes = require('./routes/inference-machines.cjs').createInferenceMachineRoutes({ secret: FRONT_SECRET, json, readJson, machines: inferenceMachines,
  health: machineHealth, chatMachines, machineTune,
  // #1856: the same key the decision client sends, to its own host only (backend().baseUrl must be the probed origin).
  authHeaders: {
    decision: (url) => { const b = decisionSettings.backend(); return b?.baseUrl && new URL(b.baseUrl).origin === new URL(url).origin ? b.healthHeaders : null; },
    sensitivity: (url) => { const b = decisionSettings.sensitivityBackend(); return b?.baseUrl && new URL(b.baseUrl).origin === new URL(url).origin ? b.healthHeaders : null; },
  },
  // #1856/#1894: this machine's own engine: the model loader's /api/v1/health (its token), else the default provider (/v1/models, its key).
  engine: () => require('./local-engine-target.cjs').localEngineTarget({ env: process.env, getProvider, providerHeaders, defaultProviderId: DEFAULT_PROVIDER_ID }),
  effective: {
    decision: () => { const c = require('./decision-endpoint.cjs').configuration({ COWORK_DECISION_URL: decisionSettings.get().url }); return c.reason ? null : c.baseUrl; },
    // #1844: its own address (a machine, else COWORK_SENSITIVITY_DECISION_URL), or null while it is shared with the decision service.
    sensitivity: () => inferenceMachines.urlFor('sensitivity') || (() => { const c = require('./decision-endpoint.cjs').configuration({ COWORK_DECISION_URL: String(process.env.COWORK_SENSITIVITY_DECISION_URL || '').trim() }, { linkLocal: false }); return c.reason ? null : c.baseUrl; })(),
    // #1841: a machine, else OCR_BASE_URL / DOCLING_BASE_URL.
    ocr: () => require('./document-workers.cjs').resolve('ocr').url || null,
    documents: () => require('./document-workers.cjs').resolve('documents').url || null,
    embedding: () => require('./embedding-config.cjs').current()?.active()?.baseUrl || null,
    reranker: () => require('./rerank-settings.cjs').withSettings(() => { const t = require('./rerank-target.cjs').rerankTarget(rerankSettings.effectiveEnv()); return t.enabled ? t.baseUrl : null; }),
  } });
// GET /api/ready (#297): unauthenticated, mounted before the session gate below alongside the
// sign-in routes. isReady is set once startup wiring under require.main finishes (see below).
const readyRoutes = require('./routes/health.cjs').createReadyRoutes({
  json, isReady: () => processReady, version: require('./version-resolve.cjs').resolveVersion(),
});
// #2303: raw calibration facts and conditional launch. The job is native now, so with no public
// calibrator these answer { available: false } (an older front then reports calibration unavailable).
const calibrationRoutesBridge = require('./rust-calibration-routes-bridge.cjs').createCalibrationRoutesBridge({
  secret: FRONT_SECRET, json, readJson, calibration: () => modelManager.calibration,
});
// #2292: public cancellation policy is native; only the live controller stays in Node.
const calibrationCancelBridge = require('./rust-calibration-cancel-bridge.cjs').createCalibrationCancelBridge({
  secret: FRONT_SECRET, json, readJson, calibration: () => modelManager.calibration,
});

// Row J: a lease of the front's authority pauses this process's chat through this latch (a local-only hold).
const maintenanceLeases = require('./model-maintenance-lease.cjs').createLeaseRoutes({
  barrier: () => modelManager.maintenanceBarrier('Interrupted maintenance is being recovered.'),
  secret: FRONT_SECRET, json, hold: typeof modelManager.holdMaintenanceLocal === 'function' ? options => modelManager.holdMaintenanceLocal(undefined, options) : null,
});

// #2303: the front's calibration loads ask this process's load decision (overBudget) first.
const loadRefusalRoute = require('./model-load-refusal.cjs').createLoadRefusalRoute({
  secret: FRONT_SECRET, json, loadRefusal: typeof modelManager.loadRefusal === 'function' ? (model) => modelManager.loadRefusal(model) : null,
});

// The headers every page and API reply carries, the refusals answered before authentication too.
function publicHeaders(res) {
  res.setHeader('X-Content-Type-Options', 'nosniff');
  res.setHeader('Referrer-Policy', 'same-origin');
  res.setHeader('X-Frame-Options', 'DENY');
  res.setHeader('Content-Security-Policy', "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'");
  // #1480: HSTS for six months, no includeSubDomains (nothing else on this host is known to need HTTP).
  res.setHeader('Strict-Transport-Security', 'max-age=15552000');
  // #1480: the browser features this app never calls are switched off for every page and API reply.
  res.setHeader('Permissions-Policy', 'camera=(), microphone=(), geolocation=(), payment=(), usb=(), serial=(), bluetooth=(), hid=(), midi=(), magnetometer=(), gyroscope=(), accelerometer=()');
  if (String(res.req?.url || '').startsWith('/api/')) {
    res.setHeader('Cross-Origin-Resource-Policy', 'same-origin');
  }
}

const autoRolesWriteBridge = require('./rust-auto-roles-write.cjs').createBridge({
  secret: FRONT_SECRET, json, readJson, service: modelService,
  asUser: diaryAsUser, user: id => authService.db.prepare('SELECT role FROM users WHERE id=?').get(id),
});
const modelStateBridge = require('./rust-model-state-bridge.cjs').createBridge({ secret: FRONT_SECRET, json, readJson, service: modelService });
function clearLegacyCookiesIfDisabled(req, res) {
  if (process.env.NOEVIA_OLD_COOKIE_NAMES !== '0') return;
  const raw = String(req.headers?.cookie || '');
  const hasLegacy = raw.split(';').some((part) => {
    const name = part.split('=')[0].trim();
    return name === 'cowork_session' || name === 'cowork_csrf';
  });
  if (!hasLegacy) return;
  const configured = String(authService.origin || '');
  let secure = configured.toLowerCase().startsWith('https://');
  if (!secure && process.env.TRUST_PROXY === 'true') {
    const proto = String(req.headers?.['x-forwarded-proto'] || '')
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean)
      .pop() || '';
    secure = proto.toLowerCase() === 'https';
  }
  const s = secure ? '; Secure' : '';
  const prev = res.getHeader('Set-Cookie');
  const list = Array.isArray(prev) ? prev.slice() : prev ? [String(prev)] : [];
  list.push(`cowork_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0${s}`);
  list.push(`cowork_csrf=; Path=/; SameSite=Lax; Max-Age=0${s}`);
  res.setHeader('Set-Cookie', list);
}

async function handleRequestInner(req, res) {
  // The ownership refusals below answer before handleRequestScoped; they carry the same headers.
  publicHeaders(res);
  clearLegacyCookiesIfDisabled(req, res);
  if (require('./rust-auto-roles-write.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (await autoRolesWriteBridge(req, res)) return;
  if (await modelStateBridge(req, res)) return;
  if (require('./rust-tool-approvals.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // Track R11: the model writes, MTP artifact check and pull are the front's under NOEVIA_RUST_MODEL_WRITES=rust (rust-model-writes.cjs).
  if (require('./rust-model-writes.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // Track R11: /api/embedding is always the front's (rust-embedding-admin.cjs).
  if (require('./rust-embedding-admin.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-idle-unload-read.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (await idleUnloadFacts(req, res)) return;
  if (require('./rust-model-downloads-read.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (await modelDownloadsFacts(req, res)) return;
  if (await modelDownloadsBridge(req, res)) return;
  if (require('./rust-autotune-read.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (await embeddingOwner.handleSourceChanged(req, res, json)) return;
  if (embeddingOwner.handle(req, res, json)) return;
  if (require('./rust-preset-read.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (await presetReadBridge(req, res)) return;
  if (require('./rust-autotune-resume.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-autotune-clear.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-autotune-untuned.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // Owner-loop Slice 1 (Spec §1.2): dedicated front-only entry, NOT in chatTurnBridge.accept.
  if (await ownerLoopRoute(req, res)) return;
  // The Rust front's maintenance lease on this process's gate (#2210): before everything, and only the front's.
  if (await maintenanceLeases.handle(req, res)) return;
  // ... and the load decision its calibration asks before each load (#2303).
  if (await loadRefusalRoute.handle(req, res)) return;
  // #2191 round 2: a toolbox discovered since the last request reaches the front's next project create
  // (project-catalogue.cjs; written only when it changed).
  projectCatalogue.publish();
  // ... and index or sweep work the front queued in an outbox starts now, not only on the 2 s interval.
  // GET /api/integrations/storage is the Rust front's (#1071): refused before authentication.
  if (require('./features.cjs').refuseRustStorageRead(req, res, { parseRequestUrl, badRequestUrl, json })) return;
  if (require('./routes/chat-framing.cjs').refuseOwnedPreferences(req, res, { parseRequestUrl, json })) return;
  // And the framing suggestion's POST (chat port S4), with the front's loopback call for the lists and the decision.
  if (require('./rust-chat-framing-suggest.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (await chatFramingSuggestBridge(req, res)) return;
  if (await chatMirrorBridge(req, res)) return;
  if (await chatNativeTools(req, res)) return;
  // And the chat turn itself (chat port S5): only the front's relay reaches the pipeline below (rust-chat-turn.cjs).
  if (require('./rust-chat-turn.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./routes/features.cjs').refuseOwnedFeatures(req, res, { parseRequestUrl, json })) return;
  // The Diary routes that are only a proxy and a policy are the Rust front's (#2185).
  if (require('./rust-diary.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And the rest of the Diary routes the web client names but the local exchange (#2206): the storage
  // status, the exchanges, the context, the connector endpoint and the connector credentials.
  if (require('./rust-diary-routes.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And the local exchange: the front relays it and holds this process's throttle and gate by lease.
  if (require('./rust-diary-local-exchange.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // So are the two configuration-only model reads (#2187): GET /api/models/capabilities and /hardware.
  if (require('./rust-models.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-model-state-reads.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-autotune-settings.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And a project source's stored text and originals (#2191): GET sources/text, documents/original, uploads/original.
  if (require('./rust-project-reads.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And a project's create and delete (#2191 round 2): POST /api/projects, DELETE /api/projects/{id}.
  if (require('./rust-project-lifecycle.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-project-files.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And a stored document's page reader (#2191 round 4).
  if (require('./rust-project-document-pages.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And the conversation import (#2191 round 4).
  if (require('./rust-conversation-import.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And a project document's upload, on the front's Docling pipeline (#2191 round 5).
  if (require('./rust-project-documents.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And the background source jobs, whose store the front owns (#2191 round 6).
  if (require('./rust-source-jobs.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And the project source operations themselves: the upload, the folder sync and the folder import's plan (#2191 round 8).
  if (require('./rust-project-source-work.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And deep research, every method, and the front's loopback calls for its jobs (#2218).
  if (require('./rust-research.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (await approvalRevocation(req, res)) return;
  if (turnFenceClosed && await turnFenceClosed(req, res)) return;
  if (mcpInternalRelay && await mcpInternalRelay(req, res)) return;
  if (await inferenceAdmission.handle(req, res)) return;
  if (await researchBridge(req, res)) return;
  // And the Code and Browser task reads, and the front's loopback call for what only this process knows (#2257).
  if (require('./rust-task-reads.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (await taskFactsBridge(req, res)) return;
  if (await codeEngineBridge(req, res)) return;
  if (await modelFactsBridge(req, res)) return;
  if (await budgetWatchBridge(req, res)) return;
  // And a project's configuration, its instruction skills and a published skill's install (#2191 round 9).
  if (require('./rust-project-config.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And an account's deletion, complete (#2190, #2191 round 9): DELETE /api/admin/users/{id}.
  if (require('./rust-admin-users.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And the two read-only sizing reads (#2189): GET /api/models/estimate and /api/models/preset/suggest.
  if (require('./rust-model-sizing.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And the model maintenance authorities (#2210): POST /api/models/presets/reload.
  if (require('./rust-model-maintenance.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-model-evidence-recheck.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // #2190: the public pages and the device approval page, and the plugin directory.
  if (require('./rust-public-pages.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-plugin-directory.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-decision-settings.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-storage-integrations.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-storage-connection.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-provider-test.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-chatgpt-oauth.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-provider-models.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-providers.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-residual-fallbacks.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-mcp-credentials.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  // And the admin MCP directory, the permitted-tools view and the connectors list (#2202 round 2).
  if (require('./rust-mcp-directory.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-toolboxes-permitted.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-toolbox-picker.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-model-assignments.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (await modelAssignmentsFacts(req, res)) return;
  if (req.url?.startsWith('/internal/inference-machines/') && await inferenceMachineRoutes(req, res)) return;
  if (require('./rust-calibration-routes.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (await calibrationRoutesBridge(req, res)) return;
  // Track R11: the model manager proxy is the front's under NOEVIA_RUST_MODEL_MANAGER=rust (rust-model-manager-proxy.cjs).
  if (require('./rust-model-manager-proxy.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-model-manager-scan.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (await modelManagerScanCache(req, res)) return;
  if (require('./rust-autotune-cancel.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-calibration-cancel.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (await calibrationCancelBridge(req, res)) return;
  if (require('./rust-connectors.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-vault-mirror-preferences.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-google-drive.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-offsite-backup.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-health.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-auto-roles.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-workspace.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-chat-search.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  if (require('./rust-chat-export.cjs').refuseOwned(req, res, { parseRequestUrl, json })) return;
  await readyFeatures();
  const chatTurn = require('./rust-chat-turn.cjs');
  const relayUser = chatTurn.relayedUser(req);
  // A service token's turn ('nvs_') is authenticated by the front, which Node cannot re-check: it takes the front's user.
  const preAuth = requestAuth.authenticate(req) || (relayUser && chatTurn.relayedService(req) ? requestAuth.serviceIdentity(relayUser) : null);
  // A relayed turn's credentials must still be those of the user the front authenticated, or it is signed out.
  if (relayUser && (!preAuth || preAuth.user.id !== relayUser)) return unauthorized(res);
  // accountRole: a device token acts as a member, but its account's workspace is the same one.
  const workspace = preAuth ? workspaceStore.get(preAuth.user.id, {
    claim: (preAuth.accountRole || preAuth.user.role) === 'admin',
    // Rust claims hold this same SQLite IMMEDIATE transaction, so an account deletion cannot
    // remove the target between authorization and the completed copy. Keep workspace loading out
    // of the transaction; only the legacy-root copy is serialized.
    claimTransaction: (claim) => authService.db.transaction(() => {
      const live = requestAuth.authenticate(req);
      if (!live || live.user.id !== preAuth.user.id || (live.accountRole || live.user.role) !== 'admin') {
        throw Object.assign(new Error('account authorization changed during legacy setup'), { status: live ? 401 : 410 });
      }
      return claim();
    }).immediate(),
  }) : null;
  if (workspace && preAuth.user.role === 'admin' && authService.diaryEnabled(preAuth.user.id) && fs.existsSync(path.join(workspace.dir, 'migration.json')) &&
      process.env.CORPUS_BACKEND === 'webdav' && authService.getStorage(preAuth.user.id).kind === 'local') {
    // The Rust front saves the row (sbstndalton/noevia#2190 round 4), and only while the account still
    // has none or a local one. A failure leaves the setup for the next request, as before.
    try {
      await PROJECT_STORE.storageLegacyWebdav(preAuth.user.id, { baseUrl: process.env.WEBDAV_BASE_URL || '', username: process.env.WEBDAV_USERNAME || '', secret: process.env.WEBDAV_PASSWORD || '', corpusRoot: process.env.CORPUS_ROOT || '' });
    } catch (err) { console.warn(`legacy WebDAV storage setup was not saved (${err && err.code ? err.code : 'error'})`); }
  }
  const storeSaves = PROJECT_STORE ? [] : null;
  if (storeSaves) require('./project-store-client.cjs').holdForStoreSaves(res, storeSaves);
  return requestScope.run({ workspace, authn: preAuth, storeSaves }, () => handleRequestScoped(req, res));
}


async function handleRequestScoped(req, res) {
  // A Host header that is not a valid host makes this parse fail even when the path did not.
  const url = parseRequestUrl(req, `http://${req.headers.host || 'localhost'}`) || parseRequestUrl(req);
  if (!url) return badRequestUrl(res);
  const p = url.pathname;
  publicHeaders(res);
  if (p.startsWith('/api/')) res.setHeader('Cross-Origin-Resource-Policy', 'same-origin');

  try {
    // Sign-in and the account are the Rust front's (#1071): a request that reaches Node bypassed it.
    if (require('./rust-auth.cjs').refuseOwned(req, res, p, json)) return;
    // So are the M4 project routes (#1071): Node refuses them whoever asks.
    if (require('./rust-projects.cjs').refuseOwnedRoute(req, res, p, json)) return;
    if (require('./rust-web-address.cjs').refuseOwned(req, res, p, json)) return;
    if ((p === '/api/instance' || p === '/.well-known/webauthn') && await webAddressRoutes(req, res, { path: p, authn: null })) return;
    if (await deviceRoutes.open(req, res, { path: p })) return;
    if (await readyRoutes(req, res, { path: p })) return;

    // A relayed service-token turn ('nvs_') has no credential Node can re-check: it keeps the identity the front's
    // marked relay was given above (never admin), for a turn the front deferred (no message, a pinned skill, ...).
    const authn = p.startsWith('/api/')
      ? (requestAuth.authenticate(req) || require('./rust-chat-turn.cjs').relayedServiceAuthn(req, requestScope.getStore()?.authn))
      : null;
    if (p.startsWith('/api/') && !publicAuthRoutes.has(p) && !authn) return unauthorized(res);
    if (authn && !['GET', 'HEAD', 'OPTIONS'].includes(req.method || 'GET') && (!authService.originValid(req) || !requestAuth.csrfValid(req, authn))) {
      return json(res, 403, { error: 'invalid CSRF token' });
    }
    if (requestAuth.browserOnly(authn, p, req.method || 'GET')) {
      return json(res, 403, { error: 'This needs a signed-in browser session.', code: 'browser_session_required' });
    }
    if (authn && await featureRoutes(req, res, { path: p, authn })) return;
    if (authn && await chatFramingRoutes(req, res, { path: p, authn })) return;
    // #741: a successful change to the user's chats nudges their mirror (debounced; a no-op unless opted in).
    const mirrorNudge = authn ? vaultMirrorLib.mirrorTrigger(req.method, p) : null;
    // #2153: a history save is the Rust front's; its journal consumer schedules it (touch: this user is active).
    if (authn) chatMirrorClient.touch(authn.user.id);
    if (mirrorNudge && typeof res.once === 'function') res.once('finish', () => { if (res.statusCode >= 200 && res.statusCode < 300) { chatMirrorClient.schedule(authn.user.id, mirrorNudge.chatId); } });
    if (authn && await exportRoutes(req, res, { path: p, authn })) return;
    if (authn && await importRoutes(req, res, { path: p, authn })) return;
    if (authn && await webAddressRoutes(req, res, { path: p, authn })) return;
    if (authn && p.startsWith('/api/projects/') && await browserRoutes(req, res, { path: p, authn })) return;
    if (await authRoutes.account(req, res, { path: p, authn })) return;
    if (await storageRoutes(req, res, { path: p, authn })) return;

    if (await chatListRoutes(req, res, { path: p, authn, url })) return;



    if (await inferenceMachineRoutes(req, res, { path: p, authn, url })) return;

    if (await modelRoutes(req, res, { path: p, authn, url })) return;

    if (await chatRoutes(req, res, { path: p, authn })) return;

    // Static files with SPA fallback (spa-routes.cjs).
    return serveStatic(req, res, p);
  } catch (err) {
    if (res.destroyed || res.writableEnded) return;
    if (res.headersSent) {
      res.end(chatWire.failedFrame(require('./rust-chat-turn.cjs').relayedWire(req)));
    } else {
      const failure = errorResponse(err);
      if (failure.status >= 500) console.error('[request] unhandled error:', err);
      if (failure.status === 503 && p === '/api/chat') require('./chat-admission.cjs').log503('internal');
      json(res, failure.status, failure.body);
    }
  }
}

async function handleRequest(req,res) {
  // An unparseable request target (e.g. `//[`) is the client's error: 400, no stack logged.
  let parsed=parseRequestUrl(req);
  if(!parsed)return badRequestUrl(res);
  // Chat port S5: the Rust front's relayed turn becomes POST /api/chat here, before the gate,
  // so the turn runs exactly the pipeline below; anything else on those paths is answered by the bridge.
  const relay=chatTurnBridge.accept(req,res);
  if(relay==='done')return;
  if(relay)parsed=parseRequestUrl(req);
  const pathname=parsed.pathname;
  // This is a browser/core contract marker, including unauthenticated and error
  // responses. Set it before the maintenance gate, which may return early.
  if (pathname.startsWith('/api/')) res.setHeader('X-Noevia-API', '1');
  // The Diary routes the Rust front owns (rust-diary.cjs, rust-diary-routes.cjs, rust-diary-local-exchange.cjs) are
  // refused below and never take the gate; the front's local exchange takes it through its admission lease.
  // A POST /api/chat that did not come through the front is refused (rust-chat-turn.cjs) and takes no gate either.
  const chatTurnOwned=!relay && require('./rust-chat-turn.cjs').owned(req.method,pathname);
  const inference=req.method!=='GET' && ((pathname==='/api/chat' && !chatTurnOwned) || (pathname.startsWith('/api/diary/') && !require('./rust-diary.cjs').owned(pathname) && !require('./rust-diary-routes.cjs').owned(req.method,pathname) && !require('./rust-diary-local-exchange.cjs').owned(pathname)));
  let leave;
  // #1896: a chat turn waits a moment (<= 3 s) for a briefly held gate, then answers a retryable 503 and logs its reason.
  const chatAdmission=require('./chat-admission.cjs');
  const aborted=new AbortController();res.once('close',()=>aborted.abort());
  // Chat port S8: a call the front already took the gate for (its admission lease, rust-chat-admission.cjs) does not
  // enter it again: the front's lease is its one gate count, and the front gives it back when the answer has ended.
  const frontAdmitted=inference&&inferenceAdmission.covers(req,require('./rust-chat-admission.cjs').gateRoute(relay,pathname));
  try {if(inference&&!frontAdmitted)leave=await chatAdmission.enterChatInference(modelManager,{signal:aborted.signal});}
  catch(error){
    const status=error.status||503;
    if(pathname==='/api/chat'&&status===503){chatAdmission.log503('maintenance');res.setHeader('Retry-After','3');return json(res,503,chatAdmission.refusalBody(error));}
    return json(res,status,{error:error.message});
  }
  if(leave){res.once('finish',leave);res.once('close',leave);}
  // #1881: while a chat or Diary turn runs, the long-document backfill makes no embed request (rag.cjs foreground).
  if(inference){const fg=rag.foreground();res.once('finish',fg);res.once('close',fg);}
  // Exclusion-settle rule: the front's lease gives its count back only after the covered call has settled.
  // #2952: a turn whose client left while its approval card is open waits on without the engine (it asks the model
  // nothing more), so the covered call counts as settled from then: the front's ended lease gives its count back.
  if(typeof frontAdmitted==='function')res.once('noevia:card-wait',frontAdmitted);
  try {return await handleRequestInner(req,res);}finally{if(leave && (res.writableEnded||res.destroyed))leave();if(typeof frontAdmitted==='function')frontAdmitted();}
}

// #2191 round 2: the catalogue is on disk as soon as this module is loaded (the front's project create
// waits for it while this process starts); discovered MCP boxes follow at the next request start.
projectCatalogue.publish();

// #297: GET /api/ready flips true once startup wiring below has run and the server is listening.
let processReady = false;

if (require.main === module) {
  const { createSteps, listening } = require('./startup-fault.cjs');
  const steps = createSteps('readiness');
  (async () => {
  // Authenticated native readiness precedes listeners and scheduled runtime work (readyFeatures, each half by its name).
  await Promise.all([featureRuntime.ready().catch(steps.failing('feature runtime')), autoRolesReady().catch(steps.failing('auto-roles pairing'))]);
  steps.now('runtime work');
  // Egress is not part of that: without it only network grants are refused. It connects, and reconnects, by itself.
  if (codeEgress) codeEgress.start();
  for (const start of readyRuntime) start();
  steps.now('data folder');
  fs.mkdirSync(DATA_DIR, { recursive: true });
  steps.now('listener setup');
  authTokens.warnings.forEach((w) => console.warn(w));
  if (!DIARY_TENANT_KEY) console.warn('WARNING: DIARY_TENANT_KEY is unset; Diary calls carry no tenant assertion and remote storage secrets ride on every call.');
  // A throw outside handleRequestScoped's own try (authentication, the workspace load) answers 500
  // rather than resetting the connection, so one bad request input cannot look like a dead server (#781).
  const uiHandler = (req, res) => handleRequest(req, res).catch((err) => answerUnhandled(res, err));
  // M0 contract corpus (noevia-rs tools/replay): only when NOEVIA_CONTRACT_RECORD names a directory;
  // unset, the listener gets uiHandler itself.
  const contractRecorder = require('./contract-record.cjs').fromEnv(process.env, { accounts: authService.userCount() });
  const server = http.createServer(codeNetGuard.wrap(contractRecorder ? contractRecorder.wrap(uiHandler) : uiHandler, 'ui'));
  shutdownHooks.add(closeServer(server));
  staticFiles.warm();
  // A chat waiting on a write approval is a legitimately long request. Node's
  // default requestTimeout is 5 minutes measured from the START of the request,
  // so a reply that spent two minutes generating would leave only three for the
  // human — and the connection would be cut mid-decision. Raised to 20 minutes,
  // comfortably past APPROVAL_TIMEOUT_MS, which is the limit that should
  // actually bite. headersTimeout still guards the slow-header attack this
  // setting otherwise protects against.
  // Dedicated sharing is owned by the paired native listener (rust-dav-listener.cjs).
  // ── noevia's own MCP server ──────────────────────────────────────────
  //
  steps.now('own MCP server');
  // Second listener, loopback only, started only when a port is configured
  // AND MCP_SERVERS actually names it. Configuring one without the other is a
  // half-built setup, so say which half is missing rather than binding a port
  // nothing will call or advertising a server that will not answer.
  if (MCP_INTERNAL_PORT && !MCP_INTERNAL_SERVER) {
    console.warn(`[mcp] MCP_INTERNAL_PORT=${MCP_INTERNAL_PORT} is set but no MCP_SERVERS entry uses |internal, so nothing will call it. Add: noevia|http://127.0.0.1:${MCP_INTERNAL_PORT}/mcp|internal`);
  } else if (!MCP_INTERNAL_PORT && MCP_INTERNAL_SERVER) {
    console.warn('[mcp] an MCP_SERVERS entry uses |internal but MCP_INTERNAL_PORT is not set, so noevia\'s own tools will not answer.');
  } else if (MCP_INTERNAL_PORT && MCP_INTERNAL_SERVER) {
    if (MCP_INTERNAL_PORT === PORT || MCP_INTERNAL_PORT === Number(process.env.COWORK_DAV_PORT || 0)) {
      throw new Error('MCP_INTERNAL_PORT must differ from UI_PORT and COWORK_DAV_PORT');
    }
    const definitions = require('./mcp-internal-tools.cjs').createInternalTools({
      cap: TOOL_RESULT_CAP,
      getProject,
      // Reads only. diaryHeaders() carries the tenant header and the storage
      // descriptor, so the sidecar resolves the SAME corpus it would for this
      // user's own browser session and no other.
      diary: async (endpoint) => {
        const userId = requestScope.getStore()?.workspace?.userId;
        if (!userId || !authService.diaryEnabled(userId)) throw new Error('the Diary add-on is not enabled for this account');
        const r = await diaryFetchJson(`${DIARY_BASE}/api${endpoint}`, {}, 15000);
        if (!r.ok) throw new Error(String(r.body?.detail || r.body?.error || `diary sidecar ${r.status}`));
        return r.body || {};
      },
      ...(features.enabled('diaryMcpWrite') ? { diaryAppend: async ({ text, title, timezone }) => {
        const userId = requestScope.getStore()?.workspace?.userId;
        if (!userId || !authService.diaryEnabled(userId)) throw new Error('the Diary add-on is not enabled for this account');
        const body = { text, title, requestId: crypto.randomUUID(), entryTime: require('./mcp-internal-tools.cjs').isoWithOffset(new Date(), timezone) };
        const r = await diaryFetchJson(`${DIARY_BASE}/api/entries/append`, { method: 'POST', body: JSON.stringify(body) }, 30000);
        if (!r.ok) throw new Error(String(r.body?.error || r.body?.detail || `diary sidecar ${r.status}`));
        authService.audit('diary.append', userId, userId, { xid: r.body.xid, chars: text.length });
        return r.body;
      } } : {}),
      readProjectFile: (project, args) => executeToolCall(project, 'read_project_file', JSON.stringify(args), null),
      ragAvailable: () => rag.ragAvailable(),
      search: async (projectId, query, userId) => require('./listed-hits.cjs').listedHits(getProject(projectId), await rag.searchProject(projectId, query, userId)),
      // One write path, the same one a browser upload takes: the file lands in
      // the project's storage folder and is re-indexed identically, rather
      // than a second kind of file that only the model can make.
      writeTextFile: writeProjectTextFile,
      // noevia#2858: list the storage file tools (the Rust front answers them).
      storageTools: STORAGE_TOOLS,
      // L38 PR 6: the agent schedule tools; the account is the token's, never an argument.
      ...(SCHEDULE_TOOLS ? { schedules: (() => {
        const ask = require('./agent-schedules-client.cjs').createScheduleClient({ port: process.env.NOEVIA_PROJECT_STORE_PORT, token: FRONT_SECRET });
        return (args) => ask({ userId: requestScope.getStore()?.workspace?.userId, ...args });
      })() } : {}),
      // #687: the same storage check the chat loop made for the approval card, for this call's account.
      storageAccount: () => { const userId = requestScope.getStore()?.workspace?.userId; try { const c = userId ? authService.getStorage(userId, true) : null; return c && storageClient.isBrowsable(c) ? require('./project-edit-target.cjs').storageAccount(c) : null; } catch { return null; } },
    });
    // The scope comes from the token, never from whatever request happens to
    // be in flight. Same construction the diary backup worker uses.
    const runAs = (userId, fn) => {
      const user = authService.listUsers().find((u) => u.id === userId);
      if (!user) throw new Error('that account no longer exists');
      return requestScope.run({ workspace: workspaceStore.get(userId), authn: { user, legacy: false } }, fn);
    };
    if (MCP_INTERNAL_NATIVE) {
      // noevia#2987: the front listens on MCP_INTERNAL_PORT; the same handler answers its relay.
      mcpInternalRelay = mcpInternal.relayRoute({ secret: FRONT_SECRET, handle: mcpInternal.createHandler({ key: MCP_INTERNAL_KEY, definitions, runAs }) });
      console.log(`[mcp] ${mcpInternal.SWITCH}=1: the front serves noevia's own MCP tools on port ${MCP_INTERNAL_PORT}; this process answers its relay only`);
    } else {
      const internalServer = mcpInternal.startInternalServer({
        port: MCP_INTERNAL_PORT,
        key: MCP_INTERNAL_KEY,
        definitions,
        runAs,
        path: (() => { try { return new URL(MCP_INTERNAL_SERVER.url).pathname || '/mcp'; } catch { return '/mcp'; } })(),
      });
      internalServer.requestTimeout = 120000;
      internalServer.headersTimeout = 15000;
      shutdownHooks.add(closeServer(internalServer));
      await listening(internalServer);
    }
  }

  steps.now('listen');
  // Diary backup is owned by the paired front build (rust-diary.cjs marker).
  server.requestTimeout = 20 * 60 * 1000;
  // A stray rejected promise in one request or task must not take the whole web process (and
  // every other tenant's session) down with it. Logged loudly with its stack, never silent.
  process.on('unhandledRejection', (reason) => {
    console.error('[noevia] unhandled promise rejection:', reason?.stack || reason);
  });
  // Source-text startup migration is owned by the paired native front.
  server.listen(PORT, HOST, () => {
    processReady = true;
    console.log(`cowork-ui listening on http://${HOST}:${PORT} (inference: ${INFERENCE_BASE}, manager: ${modelManager.kind}, diary: ${DIARY_BASE}, mcp: ${mcpWiring.enabled() ? MCP_SERVERS.map((sv) => sv.id).join('+') : 'disabled'})`);
    // Warm the tool catalogue so the first chat does not pay for discovery.
    // Never blocks startup: a side-car that is still booting must not stop
    // noevia from serving.
    warmMcpTools().catch(() => undefined);
    // #2303: a calibration interrupted by a restart is the Rust front's to recover (it owns the job and
    // its state file); recovering it here too would interrupt a job the front is still running.
    // #2516: so is an auto-tune run when the front owns the runner (no Node auto-tuner is built then).
    // A GGUF that appears in the models folder becomes usable without anyone opening a page.
    folderSync?.start();
    console.log(`[diary] talk is on for ${require('./diary-talk.cjs').talkCount(process.env.NOEVIA_DIARY_TALK)}`);
    // The Diary as a conversation: the notes a restart left missing, a minute after the start, one account after the other.
    setTimeout(async () => {
      for (const { id } of authService.listUsers()) {
        try { if (authService.diaryEnabled(id)) await diaryAsUser(id, resumeDiaryNotes); }
        catch (error) { console.warn(`[diary] missing summaries were not looked for (${error?.code || error?.name || 'error'})`); }
      }
    }, 60_000).unref();
  });
  await listening(server);
  // By now timers and connections are at work, which would keep a server without a port alive.
  })().catch((err) => { console.error(`[startup] readiness or initialisation failed: ${steps.fault(err)}`); process.exit(1); });
}

module.exports = { readyFeatures, handleRequest, chatListHolder, sanitizeChats, MCP_SERVERS, toolboxOffered, prefill, TOOL_PREFILL_TARGET_MS, isWriteTool, chatWideApproved, resolveTools, allToolboxes, mcpCredentialOriginAllowed, toolTokenBudgetFor, MCP_TOOLBOX_MANIFEST, estimateToolTokens, toolCapFor, sanitizeToolboxes, executeToolCall, TOOLBOXES, classifierVerdict, heuristicWantsSmart, heuristicWantsCode, CLASSIFIER_MAX_TOKENS, recordUsage, recordToolUse, readUsage, usageDayKey, USAGE_RETENTION_DAYS };
