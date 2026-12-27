'use strict';

// Native llama-server router API. Model processes, routing and eviction remain
// owned by llama.cpp; noevia never launches a process through this adapter.
// Router status.args is effective argv, available before a model is loaded.
// Match complete flag tokens only; paths and model names are not capabilities.
function nativeLabels(model) {
  const args = Array.isArray(model.status?.args) ? model.status.args : [];
  return [
    ...(args.some(arg => ['--embedding', '--embeddings'].includes(arg)) ? ['embeddings'] : []),
    ...(args.some(arg => ['--rerank', '--reranking'].includes(arg)) ? ['reranking'] : []),
    ...(model.architecture?.input_modalities?.includes('image') ? ['vision'] : []),
  ];
}
// Small models that may stay beside the chat model on a multi-slot engine: the embedding model,
// only while embeddings are served by this engine (no EMBEDDING_BASE_URL sidecar), and the RAG
// reranker, only where it is allowed on the shared engine (rerank-target.cjs, #697).
// #1636: the process's embedding configuration (embedding-config.cjs) decides once installed; the
// environment is the fallback (tests, tools). A re-index embedding on the engine keeps both models.
function keepAlongside(env = process.env) {
  const config = require('./embedding-config.cjs').current();
  const onEngine = config ? [config.active(), config.next()].filter((t) => t && !t.baseUrl).map((t) => t.model) : null;
  const e = onEngine ? onEngine.join('\u0000') : (String(env.EMBEDDING_BASE_URL || '').trim() ? '' : (env.EMBEDDING_MODEL || env.EMBED_MODEL || ''));
  // #1638: the reranker's effective configuration (its Settings switch and inference machine) once installed: a
  // reranker assigned to another machine is not on this engine, so it is not kept beside the chat model.
  const rerankSettings = require('./rerank-settings.cjs').current();
  let renv = env;
  if (rerankSettings && env === process.env) renv = rerankSettings.effectiveEnv();
  const target = require('./rerank-target.cjs').rerankTarget(renv);
  const r = target.enabled && target.shared ? target.model || '' : '';
  return [...String(e || '').split('\u0000').filter((m) => m && m !== 'default'), ...(r ? [r] : [])];
}

const { pinnedBrainModel } = require('./route-preload.cjs');
// #1758: a model llama.cpp put to sleep (--sleep-idle-seconds) is available: its process is
// running, and the next request wakes it (the router's is_running() counts it, so POST
// /models/load answers 400 "already running"). Its weights are freed, so it is NOT resident for
// the memory budget or the one-chat-model eviction, which keep counting only loaded/loading.
const AVAILABLE_STATES = new Set(['loaded', 'sleeping']);
// `model.status` (not `model?.`) keeps the old answer for a null row: the listing is invalid (#1650 corpus).
const isAvailable = model => AVAILABLE_STATES.has(model.status?.value);
const alreadyRunning = result => result?.status === 400 && /already running/i.test(JSON.stringify(result?.body ?? ''));

function createLlamaCppManager({ budgetWatchDir = null, baseUrl, apiKey, fetchJson, presetPath, downloadStatePath, fetchStream, autoconfig = {}, calibrationStatePath, calibrationOptions = {}, publicCalibrator = false, evidenceDir, autotuneOptions = {}, presetWriter = null, inferenceBudget = null, reloadStatePath = null, reloadGuard: reloadGuardOption = null, presetBaselineClient = null, frontAutotune = null, gate = null, gateAdminToken = null, gateAgentToken = process.env.INFERENCE_GATE_AGENT_TOKEN, gateUserToken = process.env.INFERENCE_GATE_USER_TOKEN, maintenanceAuthority = null, maintenanceGateOptions = {} }) {
  const base = String(baseUrl || '').replace(/\/+$/, '').replace(/\/v1$/, '');
  const url = new URL(base);
  if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.search || url.hash) throw Error('Invalid llama.cpp router URL');
  // #2187: while this process holds the inference gate's maintenance hold, its requests to the
  // engine carry it (set once the maintenance gate exists, below).
  let holdHeaders = () => ({});
  function headers(extra) {
    const out = { 'Content-Type': 'application/json', ...(apiKey && apiKey !== 'local' ? { Authorization: `Bearer ${apiKey}` } : {}), ...holdHeaders(), ...(extra || {}) };
    if (!Object.keys(out).some((k) => k.toLowerCase() === 'x-noevia-client')) {
      out['X-Noevia-Client'] = 'model-mgr';
    }
    return out;
  }
  // Delta review P1: every engine dispatch of this process, while it holds a lease of the front's
  // authority, starts only while that lease covers it and carries the lease's loss signal, so work in
  // flight is aborted when it is lost (set once the maintenance gate exists, below).
  let dispatchSignal = (signal) => signal;
  let lostReason = () => null;
  const covered = (send) => async (path, options = {}, timeout) => {
    const signal = dispatchSignal(options.signal);
    try { return await send(path, signal === options.signal ? options : { ...options, signal }, timeout); }
    catch (e) { throw lostReason(signal) || e; }
  };
  // noevia#2115: the inference gate in front of the router decides which chat model runs and is the
  // only process that unloads one in use (inference-gate-client.cjs). `gate` is for tests.
  const { createGateClient, parseGateToken, checkedGateToken } = require('./inference-gate-client.cjs');
  const gateClient = gate || createGateClient({ baseUrl: base, adminToken: gateAdminToken, userToken: gateUserToken });
  const adminToken = parseGateToken(gateAdminToken);
  const laneToken = [gateAgentToken, gateUserToken].map(parseGateToken)
    .find(token => token !== null && (typeof token !== 'string' || token !== adminToken));
  function laneHeaders() {
    const token = checkedGateToken(laneToken);
    return token ? { 'X-Noevia-Class': 'background', 'X-Noevia-Class-Token': token } : {};
  }
  const isReload = (path, method) => ['GET', 'HEAD'].includes(method)
    && ['/models', '/v1/models'].includes(path.split('?')[0])
    && !!new URL(base + path).searchParams.get('reload');
  const rawRequest = covered((path, options = {}, timeout = 8000) => {
    if (!path.startsWith('/')) throw Error('Invalid llama.cpp router path');
    const method = String(options.method || 'GET').toUpperCase();
    const endpoint = path.split('?')[0];
    const forcedUnload = endpoint === '/models/unload' && options.headers?.['X-Noevia-Gate-Admin'];
    let credential;
    if (endpoint === '/models' && method === 'DELETE') {
      credential = gateClient.adminHeaders?.();
    } else if (!forcedUnload && (isReload(path, method) || (method === 'POST' && ['/models/load', '/models/unload', '/tokenize'].includes(endpoint)))) {
      // A reload carrying the admin token would force it through active inference.
      credential = laneHeaders();
    }
    return fetchJson(base + path, { ...options, headers: headers({ ...credential, ...options.headers }), redirect: 'error' }, timeout);
  });
  // Only the private calibration worker makes this streamed probe.
  const stream = covered((path, opts = {}) => {
    if (path !== '/v1/chat/completions') throw Error('Invalid calibration stream path');
    return (fetchStream || fetch)(base + path, { ...opts, headers: headers({ ...laneHeaders(), ...opts.headers }), redirect: 'error' });
  });
  // #697: every load this process asks for (the Models page, calibration, auto-tune) passes the
  // inference memory budget first. Chat turns pass it in prepareLoad, before they ask for a lease.
  async function request(path, options = {}, timeout = 8000) {
    if (path === '/models/load' && String(options.method || 'GET').toUpperCase() === 'POST') {
      let model = null;
      try { model = JSON.parse(options.body || '{}').model; } catch {}
      const refusal = typeof model === 'string' ? await overBudget(model) : null;
      if (refusal) return { ok: false, status: 409, body: refusal.body };
    }
    // Every reload noevia sends (preset apply, calibration and auto-tune recovery) passes the models.ini guard first.
    if (isReload(path, String(options.method || 'GET').toUpperCase())) {
      const bad = rawIniProblem();
      if (bad) return { ok: false, status: 422, body: { error: `The presets file is invalid, so the router was not reloaded: ${bad}` } };
    }
    return rawRequest(path, options, timeout);
  }
  const post = (path, body, timeout = 120000, signal) => request(path, { method: 'POST', body: JSON.stringify(body), signal }, timeout);
  // An unload that may end a request in progress: the admin header, and `force` for the gate.
  const forcedUnload = (model, timeout, extra = null) => request('/models/unload', { method: 'POST', body: JSON.stringify(extra ? { model, force: true, ...extra } : { model, force: true }), headers: gateClient.adminHeaders() || {} }, timeout);
  const unsupported = operation => Promise.resolve({ ok: false, status: 501, body: { error: `${operation} is not exposed by this llama.cpp adapter` } });
  const modelQuery = model => '?model=' + encodeURIComponent(model) + '&autoload=false';
  const rawModels = signal => request('/models', {signal});
  // Set once evidenceStore/importEvidence exist below; the tracker is created first because
  // presets/evidence require the request() helper this closure also builds.
  let onDownloadCompleted=null;
  const trackerHeaders=extra=>headers({...(gateClient.adminHeaders?.()||{}),...extra});
  const tracker=require('./llamacpp-downloads.cjs').createDownloadTracker({base,headers:trackerHeaders,file:downloadStatePath,fetchStream,onCompleted:model=>onDownloadCompleted?.(model)});
  const store=presetPath ? require('./llamacpp-presets.cjs').createPresetStore(presetPath,{writer:presetWriter,cacheRam:autoconfig.cacheRam||null}) : null;
  // Every commit (apply, calibration, auto-tune, restores) settles an uncertain Model Loader
  // write by reading models.ini back instead of assuming nothing changed (#339).
  const {commitReconciled}=require('./models-ini-writer.cjs');
  const presets=store ? {...store,commit:(candidate,options)=>commitReconciled(store,candidate,options)} : null;
  // #2187: the inference gate is the maintenance authority whenever it is configured (and has the
  // hold API); this process's own gate is the fallback without one (inference-maintenance.cjs).
  // Row J: without one, the Rust front's lease authority (model-maintenance-lease.cjs createNativeLeaseClient).
  const gateRemote=typeof gateClient.holdMaintenance==='function'&&gateClient.hasAdmin?.()===true?gateClient:null;
  const maintenanceRemote=gateRemote&&maintenanceAuthority?require('./model-maintenance-lease.cjs').chainRemotes(gateRemote,maintenanceAuthority):(gateRemote||maintenanceAuthority||null);
  // Row J review P1: the longest preset step (a write and its 120 s router reload) a lease must cover.
  const PRESET_STEP_MS=Number.isFinite(maintenanceGateOptions.presetStepMs)?maintenanceGateOptions.presetStepMs:150000;
  const maintenance=require('./inference-maintenance.cjs').createMaintenanceGate({remote:maintenanceRemote,observeMs:gate?0:3000,...maintenanceGateOptions});
  holdHeaders=maintenance.holdHeaders;
  dispatchSignal=signal=>maintenance.dispatchSignal(signal);
  // Delta review P1: the settle step of every recovery from lost coverage, under the fresh lease: the
  // engine confirmed idle (every model unloaded, as the router itself reports), not just our HTTP call
  // cancelled. A load or unload still running is waited for, bounded; then the recovery is retried.
  const RECOVERY_SETTLE_MS=Number.isFinite(maintenanceGateOptions.recoverySettleMs)?maintenanceGateOptions.recoverySettleMs:120000;
  const RECOVERY_POLL_MS=Number.isFinite(maintenanceGateOptions.recoveryPollMs)?maintenanceGateOptions.recoveryPollMs:500;
  maintenance.setRecoverySettle(async()=>{
    const deadline=Date.now()+RECOVERY_SETTLE_MS;
    for(;;){
      const listing=await rawModels();
      if(!listing.ok||!Array.isArray(listing.body?.data))throw Error('The model server did not answer.');
      const pinned=pinnedBrainModel();
      const isPinnedRow=m=>!!pinned&&(String(m.id||'').trim()===pinned||(Array.isArray(m.aliases)&&m.aliases.some(a=>typeof a==='string'&&a.trim()===pinned)));
      const live=listing.body.data.filter(m=>['loaded','loading','sleeping','unloading'].includes(m.status?.value)&&!isPinnedRow(m));
      if(!live.length)return;
      for(const m of live)if(['loaded','sleeping'].includes(m.status.value))await forcedUnload(m.id,60000).catch(e=>{if(e?.coverageLost)throw e;});
      if(Date.now()>=deadline)throw Error('The model server did not confirm every model stopped.');
      await new Promise(r=>setTimeout(r,RECOVERY_POLL_MS));
    }
  });
  lostReason=signal=>{const lost=maintenance.coverageSignal();return lost?.aborted&&signal?.aborted&&lost.reason?.coverageLost?lost.reason:null;};
  // #1012: what the router last read, so a reload can keep loaded models (preset-reload.cjs, #1071: always on).
  // With the front's store client the baseline is the front's (bridge mode, preset-reload.cjs
  // createBridgeReloadGuard); an older front keeps this process's own guard on the same file.
  const reloadGuard=reloadGuardOption||(()=>{
    const {createReloadGuard,createBridgeReloadGuard}=require('./preset-reload.cjs');
    const legacy=()=>createReloadGuard({stateFile:reloadStatePath,log:m=>console.log(m)});
    return presetBaselineClient?createBridgeReloadGuard({client:presetBaselineClient,legacy,log:m=>console.log(m)}):legacy();
  })();
  // Every router preset reload noevia makes goes through here: re-read the file just before the
  // call, open a reload ticket (the baseline is unknown while it is open), and afterwards settle it
  // with that text and the router's own view of it (or as forget when the outcome is unclear), so
  // the next reload can be judged. No ticket, no reload: it answers as a failed reload.
  // `expectText`: the text a
  // reload that keeps loaded models was judged on; the file is re-read here and must still match.
  // The raw file on disk (the parsed snapshot throws on a duplicate section): a reason it must not reach the router, or null.
  function rawIniProblem() {
    if(!presetPath)return null;
    let buffer;try{const fs=require('node:fs');if(!fs.statSync(presetPath).isFile())return null;buffer=fs.readFileSync(presetPath);}catch{return null;}
    let text;try{text=new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(buffer);}catch{return 'the file is not valid UTF-8';}
    return require('./models-ini-guard.cjs').summary(text);
  }
  async function routerReload(timeout=120000,{expectText=null}={}) {
    {const bad=rawIniProblem();if(bad)return {ok:false,status:422,body:{error:`The presets file is invalid, so the router was not reloaded: ${bad}`}};}
    let before=null;try{before=presets?.snapshot().text??null;}catch{}
    if(expectText!==null&&before!==expectText)return {ok:false,status:409,refused:'file_changed',body:{}};
    let ticket;
    try{ticket=await reloadGuard.begin('node');}
    catch{return {ok:false,status:502,body:{error:'The preset reload baseline is unavailable, so the engine was not asked to reload.'}};}
    let settled=false;
    const settle=async(outcome,detail)=>{if(settled)return;settled=true;try{await reloadGuard.settle(ticket,outcome,detail);}catch{}};
    let result;
    try {result=await request('/models?reload=1',{},timeout);}
    catch(e){await settle('forget');throw e;}
    if(!result.ok){await settle('forget');return result;}
    try {
      const after=await rawModels();
      let textAfter=null;try{textAfter=presets?.snapshot().text??null;}catch{}
      if(after.ok&&Array.isArray(after.body?.data)&&before!==null)await settle('record',{before,rows:after.body.data,after:textAfter});
      else await settle('forget');
    } catch {await settle('forget');}
    return result;
  }
  // Before a raw router re-read that skips routerReload (calibration and auto-tune restores, #1068):
  // the baseline is unknown from then on. True only when that was acknowledged (saved); on false the
  // caller must not re-read, or the router would run on text the baseline may still vouch for.
  // Never throws; a failure is logged by the guard.
  const invalidateBaseline=async origin=>{try{return (await reloadGuard.invalidate(origin))?.saved===true;}catch{return false;}};
  async function mutate(fn) {const leave=maintenance.enter();try{return await fn();}finally{leave();}}
  // #1079: which rows are a model and its `<model>-long` profile (Rust's pairing; none on failure).
  const longProfiles=autotuneOptions.longProfiles||require('./long-profile.cjs').createLongProfiles();
  async function listModels() {
    const response = await rawModels();
    if (!response.ok) return response;
    if (!Array.isArray(response.body?.data)) throw Error('Invalid llama.cpp model listing');
    const pairs = longProfiles.pairsOf(response.body.data, presets);
    const longOf = new Map(pairs.map(p => [p.long, p.base])), longFor = new Map(pairs.map(p => [p.base, p.long]));
    return { ...response, body: { data: response.body.data.map(model => ({
      // A model's long-context profile, or (on the profile's own row) the model it belongs to.
      long_variant: longFor.get(model.id) || null, long_of: longOf.get(model.id) || null,
      id: model.id,
      status: { value: model.status?.value || 'unknown', failed: model.status?.failed === true },
      source: model.source || null, can_remove: model.can_remove === true,
      loaded: isAvailable(model),
      labels: nativeLabels(model),
      // Router metadata is an architecture ceiling, never a live allocation.
      max_context_window: Number.isFinite(model.meta?.n_ctx_train) ? model.meta.n_ctx_train : null,
      size: Number.isFinite(model.meta?.size) ? model.meta.size / 1e9 : null,
      recipe: 'llamacpp',
    })) } };
  }
  async function health() {
    const response = await rawModels();
    if (!response.ok) return response;
    if (!Array.isArray(response.body?.data)) throw Error('Invalid llama.cpp model listing');
    const loaded = response.body.data.filter(isAvailable);
    const models = [];
    // Bound concurrent router requests. autoload=false is essential: polling
    // must not evict an active model or wake an unloaded one on a small GPU.
    for (let i = 0; i < loaded.length; i += 4) {
      models.push(...await Promise.all(loaded.slice(i, i + 4).map(async model => {
        let props;
        try { props = await request('/props' + modelQuery(model.id)); } catch {}
        const propsCtx = props?.ok ? Number(props.body?.default_generation_settings?.n_ctx) : NaN;
        const argsCtx = require('./chat-context.cjs').extractHardCtxFromModelEntry(model);
        const freshCtx = Number.isSafeInteger(propsCtx) && propsCtx >= 2048 ? propsCtx : (argsCtx ?? NaN);
        const chatCtx = require('./chat-context.cjs');
        if (Number.isSafeInteger(freshCtx) && freshCtx >= 2048) chatCtx.rememberHardCtx(model.id, freshCtx);
        const context = Number.isSafeInteger(freshCtx) && freshCtx >= 2048 ? freshCtx : (chatCtx.recallHardCtx(model.id) ?? NaN);
        const slots = props?.ok ? Number(props.body?.total_slots) : NaN;
        return { model_name: model.id, loaded: true, ...(model.status?.value === 'sleeping' ? { sleeping: true } : {}), backend_alive: props?.ok === true,
          recipe_options: { native_profile: require('node:crypto').createHash('sha256').update(JSON.stringify([model.id,model.status?.args,model.meta])).digest('hex'), ...(Number.isSafeInteger(context) && context > 0 ? { ctx_size: context } : {}) },
          slots: Number.isSafeInteger(slots) && slots > 0 ? slots : null,
          engineVersion: props?.ok ? props.body?.build_info || null : null };
      })));
    }
    return { ...response, body: { manager: 'llamacpp', version: null, all_models_loaded: models } };
  }
  const alreadyRunningLogged = new Set();
  function logAlreadyRunning(model) {
    if (alreadyRunningLogged.has(model)) return;
    alreadyRunningLogged.add(model);
    if (alreadyRunningLogged.size > 64) alreadyRunningLogged.delete(alreadyRunningLogged.values().next().value);
    console.log('[llamacpp] ' + JSON.stringify({ event: 'load-already-running', model }));
  }
  // noevia#2115: what stays in this process before a chat model is used. A restored models.ini the
  // router has not re-read yet is re-read first (#1068), and a model above the inference memory
  // budget is refused before anything is switched (#697; phase 1 keeps the estimate here). Throws a
  // 409 with a publicMessage and a code. Switching models is the gate's: it unloads the previous
  // model only once no request and no lease is using it.
  async function prepareLoad(model) {
    // #2516: a front-owned run's owed re-read is the front's (rust-autotune-runner.cjs createFrontAutotune).
    await frontAutotune?.flushReload?.(model);
    const refusal = await overBudget(model);
    if (refusal) throw Object.assign(Error(refusal.body.error), { status: 409, publicMessage: refusal.body.error, code: refusal.body.code });
  }
  // A lease on `model` from the gate (null without a gate): prepareLoad, then the gate's queue.
  // `onQueued({ position, waitedMs })` reports the wait; a GateError is a refusal.
  async function acquireLease(model, options = {}) {
    await prepareLoad(model);
    options.signal?.throwIfAborted();
    return gateClient.acquire(model, options);
  }
  const failure = error => ({ ok: false, status: error.status || 502, body: { error: error.publicMessage || 'Could not prepare the selected model.',
    ...(error.code ? { code: error.code } : {}), ...(error.retryable ? { retryable: true } : {}) } });
  // `lease`: a chat turn's own lease, so its explicit load is part of the turn. Without one the load
  // takes its own lease for as long as it runs (the Models page, the route pre-load).
  async function load(model, options = {}, signal, { lease = null } = {}) {
    if (Object.keys(options).length) return unsupported('Runtime option changes; configure a native model preset');
    const leave=maintenance.enter();
    let own=null;
    try {
      signal?.throwIfAborted();
      if(!lease){
        try { own = await acquireLease(model, { signal }); }
        catch (error) {
          if (signal?.aborted) throw error;
          return failure(error);
        }
      }
      const held=lease||own;
      signal?.throwIfAborted();
      // #1758: never ask the router to load a sleeping model; the next request wakes it.
      const before=await rawModels(signal);
      signal?.throwIfAborted();
      if(before.ok&&Array.isArray(before.body?.data)&&before.body.data.find(m=>m.id===model)?.status?.value==='sleeping')return {ok:true,status:200,body:{success:true,sleeping:true}};
      let started=await request('/models/load',{method:'POST',body:JSON.stringify({model}),signal,headers:held?held.headers():{}},120000);
      // Woke or slept between the listing and the load: the router already runs it (#1758).
      if(alreadyRunning(started)){
        logAlreadyRunning(model);
        started={ok:true,status:200,body:{success:true,alreadyRunning:true}};
      }
      if(!started.ok){
        const refusal=gateClient.refusal(started.status,started.body);
        return refusal?failure(refusal):started;
      }
      // Native load acknowledges launch; readiness must be observed separately.
      const deadline=Date.now()+120000;
      while(Date.now()<deadline) {
        signal?.throwIfAborted();
        const listing=await rawModels(signal);
        if(!listing.ok)return listing;
        const entry=listing.body?.data?.find(m=>m.id===model);
        if(entry&&isAvailable(entry))return started;
        if(!entry || entry.status?.failed || entry.status?.value==='unloaded')return {ok:false,status:502,body:{error:'The native model failed to become ready. Check its artifact and preset.'}};
        await new Promise(resolve=>setTimeout(resolve,200));
      }
      return {ok:false,status:504,body:{error:'Native model loading is still unconfirmed. Check its status before retrying.'}};
    }finally{leave();if(own)await own.release();}
  }
  async function downloads() {
    tracker.connect();
    const response=await rawModels();
    if(!response.ok)return response;
    if(!Array.isArray(response.body?.data))throw Error('Invalid router download listing');
    return {...response,body:{jobs:tracker.snapshot(response.body.data)}};
  }
  async function stats() {
    const listing=await rawModels();
    if (!listing.ok) return listing;
    const loaded=(listing.body?.data || []).filter(m=>m.status?.value==='loaded');
    const rows=[];
    for (let i=0;i<loaded.length;i+=4) {
      rows.push(...await Promise.all(loaded.slice(i,i+4).map(async m=>{
        let result;try { result=await request('/metrics'+modelQuery(m.id),{},6000); } catch {}
        return {model:m.id,values:result?.ok ? require('./llamacpp-metrics.cjs').parseMetrics(result.body) : {}};
      })));
    }
    return {ok:true,status:200,body:require('./llamacpp-metrics.cjs').summarize(rows)};
  }
  async function applyPreset(body) {
    if(!presets)return unsupported('Native preset editing; configure LLAMACPP_PRESET_PATH');
    if(body?.confirmReload!==true) return {ok:false,status:400,body:{error:'Confirm that other clients and Diary background inference are stopped before reloading.'}};
    return maintenance.exclusive(async()=>{
      const {isSystemModel,modelPathFromArgs,SYSTEM_MODEL_REASON}=require('./model-system.cjs');
      const listing=await rawModels();
      if(listing.ok){
        const row=(listing.body?.data||[]).find(m=>m.id===body?.model);
        if(row && isSystemModel(row.id, modelPathFromArgs(row.status?.args))) return {ok:false,status:400,body:{error:SYSTEM_MODEL_REASON}};
      }
      // #697: a dry run of the same write, estimated before anything is committed.
      let section=null;
      try {const candidate=presets.prepare(body);section=require('./llamacpp-presets.cjs').parse(candidate.text).sections.get(body.model)?.options||null;} catch {}
      const refusal=section?await presetRefusal(body.model,section):null;
      if(refusal)return {ok:false,status:409,body:refusal};
      return applyUnlocked(body);
    });
  }
  // Caller must hold the maintenance gate (applyPreset or a calibration job).
  // writeOptions.backup:false is auto-tune's alone (#1003); request bodies cannot ask for it.
  async function applyUnlocked(body, writeOptions = {}) {
    const listing=await rawModels();
    if(!listing.ok) return listing;
    const models=listing.body?.data;
    if(!Array.isArray(models))throw Error('Invalid router model listing');
    if(!models.some(m=>m.id===body.model))return {ok:false,status:404,body:{error:'Choose an installed model'}};
    if(models.some(m=>!['unloaded'].includes(m.status?.value)))return {ok:false,status:409,body:{error:'Unload all router models and finish downloads before applying a profile. Other clients must remain stopped.'}};
    const candidate=presets.prepare(body);
    // Row J review P1: the write and its reload are one step; it starts only while this process's lease
    // of the front's authority (if that is what it holds) covers it. The restore below settles that step.
    maintenance.assertCovered(PRESET_STEP_MS);
    // #1003: auto-tune asks for one recovery copy per run (backup:false on its later writes).
    try {await presets.commit(candidate,writeOptions.backup===false?{backup:false}:undefined);}
    catch(e) {
      // A settled Model Loader outcome carries its own message; a 5xx would otherwise reach
      // the admin as "Internal error". Nothing was reloaded: the file is not ours to apply.
      if(e?.publicMessage&&e.status>=500)return {ok:false,status:e.status,body:{error:e.publicMessage,...(e.retryable?{retryable:true}:{})}};
      throw e;
    }
    try {
      const result=await routerReload(120000);
      if(!result.ok)throw Error('Native reload failed');
      return {ok:true,status:200,body:{...presets.get(body.model),applied:true,qualification:'unqualified; load and test this profile before relying on its capacity'}};
    } catch (e) {
      // Delta review P1: the lease was lost after the write: nothing more runs on it. The restore below
      // becomes a recovery under a fresh lease (chat stays closed until it has run).
      if (e?.coverageLost || maintenance.coverageSignal()?.aborted) {
        maintenance.requireRecovery(`apply:${candidate.revision}`, async () => {
          if (presets.snapshot().revision === candidate.revision) await presets.commit({baseRevision:candidate.revision,text:candidate.before});
          const again=await routerReload(120000);
          if(!again.ok)throw Error('The router did not re-read the restored presets.');
        }, 'Chat is paused while noevia restores the presets an interrupted change left behind.');
        throw e?.coverageLost ? e : Object.assign(Error('The maintenance lease was lost, so this change stopped.'), {status:503,code:'maintenanceCoverageLost',coverageLost:true});
      }
      // Restore only our own version; never overwrite an operator's later edit.
      try {await presets.commit({baseRevision:candidate.revision,text:candidate.before});}
      catch(e) {
        if(e?.status===409)return {ok:false,status:503,body:{error:'Reload outcome is uncertain and the file changed again. Stop inference and inspect native presets before retrying.'}};
        if(e?.retryable)return {ok:false,status:503,body:{error:'Reload failed or timed out, and the previous preset file could not be restored: models.ini still holds the new settings. Check router and Model Loader health before retrying.'}};
        return {ok:false,status:503,body:{error:'Reload failed or timed out, and restoring the previous preset file could not be confirmed. Stop inference and inspect native presets before retrying.'}};
      }
      try {await routerReload(120000);}catch {}
      return {ok:false,status:503,body:{error:'Reload failed or timed out. Previous preset file restored; check router health before retrying.'}};
    }
  }
  // Re-read models.ini after an edit made outside noevia's own preset editor. With a model
  // loaded this refuses unless the caller asked to unload it: the router must not swap the
  // settings under a running instance. #1012: it may reload with models
  // loaded when the router cannot change them (see preset-reload.cjs); they stay loaded.
  async function reloadPresets({unload=false}={}) {
    return maintenance.exclusive(()=>reloadHeld({unload}));
  }
  // #2219: a models.ini write and its reload under one hold, so no reload runs between them. A hold
  // that is refused (409) rejects with holdRefused; any other failure (502 engine_unavailable) passes as is and write never runs: the file stays as it was.
  async function writePresets(write,reloadIf=()=>true) {
    let release;
    try{release=await maintenance.hold();}catch(e){throw e?.status===409?Object.assign(e,{holdRefused:true}):e;}
    try{
      // Row J review P1: no write once the lease cannot cover it (delete, prune, manager section writes).
      maintenance.assertCovered(PRESET_STEP_MS);
      const written=await write();
      if(!reloadIf(written))return{written,reload:null};
      // The write stands whatever the reload does; its failure is the same "not applied yet".
      let reload;
      try{reload=await reloadHeld({unload:false});}catch(e){if(e?.coverageLost)throw e;reload={ok:false};}
      return{written,reload};
    }finally{release();}
  }
  // The body of a reload; the caller holds the gate.
  async function reloadHeld({unload=false}={}) {
    maintenance.assertCovered(PRESET_STEP_MS);
    // The router would load a file with a duplicate section or key unpredictably: refuse before it is asked to reload.
    {const bad=rawIniProblem();
      if(bad)return {ok:false,status:422,body:{error:`The presets file is invalid, so the router was not reloaded: ${bad}`}};}
    const {liveIds}=require('./preset-reload.cjs');
    const refuse=(ids,reason)=>({ok:false,status:409,body:{error:'A model is loaded. Unload it to apply the new settings.',loaded:ids,...(reason?{reason}:{})}});
    const listing=await rawModels();
    if(!listing.ok)return listing;
    const rows=Array.isArray(listing.body?.data)?listing.body.data:[];
    // Sleeping models are running too: a reload unloads them if their preset changed (#1038).
    const loaded=liveIds(rows);
    let kept=[],expectText=null;
    if(loaded.length&&!unload){
      let judged=null;try{judged=presets?.snapshot().text??null;}catch{}
      const verdict=await reloadGuard.verdict(judged,rows,loaded);
      if(!verdict.safe)return refuse(loaded,verdict.reason);
      // Right before the call: list again; a model that started loading meanwhile, or a moved
      // router, refuses (#1040). The file itself is re-read inside routerReload.
      const again=await rawModels();
      if(!again.ok||!Array.isArray(again.body?.data))return refuse(loaded,'unknown');
      const now=liveIds(again.body.data);
      if(now.some(id=>!loaded.includes(id)))return refuse(now,'loaded_changed');
      const recheck=await reloadGuard.verdict(judged,again.body.data,now);
      if(!recheck.safe)return refuse(now,recheck.reason);
      kept=now;expectText=judged;
    }
    if(!kept.length)for(const id of loaded)await post('/models/unload',{model:id},60000).catch(()=>null);
    const result=await routerReload(120000,{expectText});
    if(result.refused)return refuse(kept,result.refused);
    if(result.status===422&&!result.ok)return {ok:false,status:422,body:result.body};
    if(!result.ok)return {ok:false,status:502,body:{error:'The engine did not reload its settings. Check the Hardware tab.'}};
    return {ok:true,status:200,body:{reloaded:true,unloaded:kept.length?[]:loaded,...(kept.length?{kept}:{})}};
  }
  // Maps an engine-side path (/models/..., /cache/...) onto noevia's read-only mounts.
  function localFile(containerPath) {
    const fs=require('node:fs'),path=require('node:path');
    const roots=[['/models/',autoconfig.modelsPath],['/cache/',autoconfig.cachePath]];
    for(const [prefix,root] of roots){
      if(!root||typeof containerPath!=='string'||!containerPath.startsWith(prefix))continue;
      let real,base;
      try{base=fs.realpathSync(root);real=fs.realpathSync(path.join(root,containerPath.slice(prefix.length)));}catch{return null;}
      if(!real.startsWith(base+path.sep))return null;
      const stat=fs.statSync(real);return stat.isFile()?{file:real,size:stat.size}:null;
    }
    return null;
  }
  // #545: a preset-sourced router row whose GGUF is not on the read-only models mount. Unknown
  // (no mount configured, or a path outside /models/) never counts as missing.
  function presetFileMissing(row) {
    if (!autoconfig.modelsPath || row?.source !== 'preset') return false;
    const args = row.status?.args || [];
    const i = args.findIndex(a => a === '--model' || a === '-m');
    const file = (i >= 0 ? args[i + 1] : undefined) || (presets ? presets.files(row.id).model : undefined);
    return typeof file === 'string' && file.startsWith('/models/') && !localFile(file);
  }
  // The router reports each model's effective argv, which names its files even when the
  // model came from the download cache and has no preset section of its own.
  async function modelFiles(model) {
    let args=[];
    try {const listing=await rawModels();args=listing.body?.data?.find(m=>m.id===model)?.status?.args||[];}catch {}
    const flag=names=>{const i=args.findIndex(a=>names.includes(a));return i>=0?args[i+1]:undefined;};
    const fromPreset=presets?presets.files(model):{};
    return {model:flag(['--model','-m'])||fromPreset.model,mmproj:flag(['--mmproj','-mm'])||fromPreset.mmproj};
  }
  // noevia#3595: for a split GGUF (<stem>-NNNNN-of-MMMMM.<ext>), sum every part 1..=total under the
  // read-only mounts and read GGUF metadata from shard 1; refuse when any part is missing or invalid.
  function localModelFile(containerPath) {
    const primary = localFile(containerPath);
    if (!primary) return { error: "The model file is not visible under noevia's read-only model mounts.", status: 404 };
    const slash = containerPath.lastIndexOf("/") + 1;
    const baseName = containerPath.slice(slash);
    const m = /^(.*)-(\d{5})-of-(\d{5})(\.[^.]+)$/.exec(baseName);
    if (!m) return { modelFile: primary };
    const stem = containerPath.slice(0, slash) + m[1];
    const idx = Number(m[2]), total = Number(m[3]), ext = m[4];
    const missing = { error: "A split model part is missing under noevia's read-only model mounts.", status: 404 };
    if (!(idx >= 1 && total >= 1 && idx <= total && total <= 256)) return missing;
    if (total === 1) return { modelFile: primary };
    let size = 0;
    let firstFile = primary.file;
    for (let part = 1; part <= total; part += 1) {
      const hit = part === idx ? primary : localFile(`${stem}-${String(part).padStart(5, "0")}-of-${String(total).padStart(5, "0")}${ext}`);
      if (!hit) return missing;
      if (part === 1) firstFile = hit.file;
      size += hit.size;
      if (!Number.isSafeInteger(size)) return missing;
    }
    return { modelFile: { file: firstFile, size } };
  }
  async function readModel(model) {
    const files=await modelFiles(model);
    const resolved=localModelFile(files.model);
    if(resolved.error)return resolved;
    const modelFile=resolved.modelFile;
    const mmproj=files.mmproj?localFile(files.mmproj):null;
    if(files.mmproj&&!mmproj)return {error:'The vision projector is not visible under noevia\'s read-only model mounts.',status:404};
    const {readSummary}=require('./gguf-meta.cjs');
    try{return {meta:readSummary(modelFile.file),modelFile,mmproj};}catch(e){return {error:'Could not read model metadata: '+e.message,status:422};}
  }
  // #697: the budget autoconfig sizes against: the inference budget (an admin setting), lowered
  // only by an explicit LLAMACPP_AUTOCONFIG_MEMORY_GIB. The engine container's memory limit
  // (autoconfig.budgetGib's fallback source) does not count GTT, so it applies only without one.
  function sizingBudgetGib() {
    const inference = Number(inferenceBudget?.budgetGib?.());
    const explicit = Number(autoconfig.explicitBudgetGib);
    if (inference > 0) return explicit > 0 ? Math.min(inference, explicit) : inference;
    return Number(autoconfig.budgetGib) > 0 ? Number(autoconfig.budgetGib) : 0;
  }
  // #223: when the boot-time memory limit could not be evaluated and no other budget exists, the
  // features that size against it refuse with that reason. A budget that is known (the inference budget
  // or the explicit figure) is unaffected, and a fault never stands in for a figure.
  function budgetFaultReason() {
    return autoconfig.budgetFault && !(sizingBudgetGib() > 0) ? String(autoconfig.budgetFault) : null;
  }
  const budgetFaultBody = (prefix, reason) => ({ error: `${prefix}: ${reason}`, code: 'autoconfig_impl' });
  // noevia#1132: ctx-size (c), ubatch-size and batch-size, when set, must be whole numbers (a leading
  // '+' allowed, as llama.cpp reads them): positive, except that ctx-size 0 means the model's native
  // context (llama.cpp's meaning, and how estimateFootprint sizes it). -1, Infinity, 1e400 or NaN
  // would make the estimate meaningless. The reason, or null.
  function sizeKnobProblem(options) {
    for (const key of ['ctx-size', 'c', 'ubatch-size', 'batch-size']) {
      const raw = options[key];
      if (raw === undefined || raw === null || String(raw).trim() === '') continue;
      const text = String(raw).trim(), n = Number(text), ctx = key === 'ctx-size' || key === 'c';
      if (!/^\+?\d+$/.test(text) || !Number.isSafeInteger(n) || n < 0 || (n === 0 && !ctx)) {
        return `${key} must be ${ctx ? 'a whole number (0 for the native context)' : 'a positive whole number'} (got ${JSON.stringify(String(raw).slice(0, 40))}).`;
      }
    }
    return null;
  }
  const footprints = new Map();
  // What loading `model` with its current preset would use, or null when it cannot be told
  // (no read-only model mount, file not visible, unreadable metadata). Cached per preset revision.
  async function footprint(model) {
    if (!presets || !autoconfig.modelsPath) return null;
    let profile;
    try { profile = presets.get(model); } catch { return null; }
    const hit = footprints.get(model);
    if (hit && hit.revision === profile.revision && Date.now() - hit.at < 60000) return hit.value;
    const read = await readModel(model).catch(() => ({ error: 'unreadable' }));
    const value = read.error ? null : require('./llamacpp-autoconfig.cjs').estimateFootprint({ meta: read.meta, modelBytes: read.modelFile.size,
      mmprojBytes: read.mmproj?.size || 0, options: { ...profile.defaults, ...profile.options }, model });
    footprints.set(model, { revision: profile.revision, at: Date.now(), value });
    if (footprints.size > 64) footprints.delete(footprints.keys().next().value);
    return value;
  }
  // #697: models the runtime watchdog unloaded, with the preset revision and budget they were
  // running under. They stay refused until one of the three changes (a different model is
  // simply a different key), so the next chat cannot reload the same overload straight away.
  const quarantined = new Map();
  function quarantine(model, budgetGib) {
    let revision = null;
    try { revision = presets ? presets.get(model).revision : null; } catch {}
    quarantined.set(model, { revision, budgetGib: Number(budgetGib), at: Date.now() });
    if (quarantined.size > 64) quarantined.delete(quarantined.keys().next().value);
  }
  function quarantineRefusal(model, budgetGib) {
    const q = quarantined.get(model);
    if (!q) return null;
    let revision = null;
    try { revision = presets ? presets.get(model).revision : null; } catch {}
    if (q.revision !== revision || q.budgetGib !== budgetGib) { quarantined.delete(model); return null; }
    const error = `${model} was unloaded by the memory safety net because measured inference memory ran more than the allowed margin over the ${budgetGib} GiB budget. It stays unloaded until its settings or the budget change: lower its context or prompt cache, or raise the budget, in Settings → Models & routing.`;
    return { body: { error, code: 'inference_budget_unloaded', budgetGib, unloadedAt: new Date(q.at).toISOString() } };
  }
  // The refusal for a load whose estimate is above the budget, or null (fits, no budget, or no
  // estimate: the runtime watchdog still covers what cannot be estimated).
  async function overBudget(model) {
    // noevia#1132: a context or batch size that is not a positive integer never loads, budget or not.
    let effective = null;
    try { effective = presets ? { ...presets.get(model).defaults, ...presets.get(model).options } : null; } catch { effective = null; }
    const badKnob = effective && sizeKnobProblem(effective);
    if (badKnob) return { body: { error: `${model} was not loaded: ${badKnob}`, code: 'invalid_size' } };
    const budgetGib = Number(inferenceBudget?.budgetGib?.());
    if (!(budgetGib > 0)) return null;
    let liveRevision = null;
    try { liveRevision = presets ? presets.get(model).revision : null; } catch { return { body: { error: 'Preset state is unavailable.', code: 'inference_budget_pending' } }; }
    const pending = require('./budget-watch-pending.cjs').pendingRefusal(budgetWatchDir, model, liveRevision, budgetGib);
    if (pending) return pending;
    const held = quarantineRefusal(model, budgetGib);
    if (held) return held;
    // The Rust-owned estimator returns either its confirmed footprint or a fail-closed 503;
    // unrelated sizing-source failures still mean no estimate, as before.
    let est;
    try { est = await footprint(model); } catch (err) {
      if (err?.code !== 'autoconfig_impl') est = null;
      else return { body: { error: `${model} was not loaded: ${err.message}`, code: 'autoconfig_impl', budgetGib } };
    }
    if (!est) return null;
    if (est.cacheRamUnbounded) {
      const error = `${model} has an unbounded prompt cache (cache-ram = -1), so it cannot be loaded within the ${budgetGib} GiB inference memory budget. Set its prompt cache in Settings → Models & routing.`;
      return { body: { error, code: 'inference_budget', budgetGib, estimate: est } };
    }
    // noevia#1132: an estimate that is not a finite number (an infinite context) never fits.
    if (!Number.isFinite(est.totalGib)) {
      const error = `${model} was not loaded: its memory need cannot be estimated as a finite figure (context ${est.ctx === null ? 'unbounded' : est.ctx} tokens), so it cannot be checked against the ${budgetGib} GiB inference memory budget. Set a whole-number context in Settings → Models & routing.`;
      return { body: { error, code: 'inference_budget', budgetGib, estimate: est } };
    }
    if (est.totalGib <= budgetGib) return null;
    const error = `${model} needs about ${est.totalGib} GiB to load (weights ${est.modelGib}, context ${est.kvGib} at ${est.ctx.toLocaleString('en-US')} tokens, prompt cache ${est.cacheRamGib}, runtime ${est.extraGib}), above the ${budgetGib} GiB inference memory budget. Lower its context or prompt cache, use a smaller quantization, or raise the budget in Settings → Models & routing.`;
    return { body: { error, code: 'inference_budget', budgetGib, estimate: est } };
  }
  // #697: refuse to SAVE settings whose estimate is above the budget. Clients outside web (Diary,
  // Nextcloud Assistant) load presets straight from the router, so a preset that cannot fit must
  // not be written at all. `options` are the section's own options after the save; the global
  // section and the explicit prompt cache every write adds are applied here as the write would.
  async function presetRefusal(model, options) {
    const badKnob = sizeKnobProblem(options || {});
    if (badKnob) return { error: `Not saved: ${badKnob}`, code: 'invalid_size' };
    // #1234: the micro batch is split out of the batch, so it cannot be larger. Checked over the
    // effective values (the global [*] section under the section's own), as prepare() does.
    {
      let globals = {};
      try { globals = presets?.get(model).defaults || {}; } catch {}
      const eff = { ...globals, ...(options || {}) };
      if (require('./llamacpp-presets.cjs').microBatchExceedsEffective(String(eff['ubatch-size'] ?? '').trim() || undefined, String(eff['batch-size'] ?? '').trim() || undefined)) {
        return { error: 'Not saved: Micro batch cannot exceed batch size', code: 'invalid_size' };
      }
    }
    const budgetGib = Number(inferenceBudget?.budgetGib?.());
    if (!(budgetGib > 0) || !presets || !autoconfig.modelsPath) return null;
    const read = await readModel(model).catch(() => ({ error: 'unreadable' }));
    if (read.error) return null;
    let defaults = {};
    try { defaults = presets.get(model).defaults || {}; } catch {}
    const opts = { ...defaults, ...options };
    let est;
    try {
      // isPromptCacheFree is a Rust evaluator call too: its fault is the same fail-closed refusal, not a thrown error.
      if (opts['cache-ram'] === undefined || opts['cache-ram'] === '') opts['cache-ram'] = require('./llamacpp-autoconfig.cjs').isPromptCacheFree(model, opts) ? '0' : String((autoconfig.cacheRam || require('./inference-budget.cjs').cacheRamLimits()).capMib);
      est = require('./llamacpp-autoconfig.cjs').estimateFootprint({ meta: read.meta, modelBytes: read.modelFile.size, mmprojBytes: read.mmproj?.size || 0, options: opts, model });
    } catch (err) {
      if (err?.code !== 'autoconfig_impl') throw err;
      return { error: `Not saved: ${err.message}`, code: 'autoconfig_impl', budgetGib };
    }
    if (!est.cacheRamUnbounded && Number.isFinite(est.totalGib) && est.totalGib <= budgetGib) return null;
    const error = est.cacheRamUnbounded
      ? `Not saved: an unbounded prompt cache (cache-ram = -1) cannot fit the ${budgetGib} GiB inference memory budget.`
      : !Number.isFinite(est.totalGib) ? `Not saved: with these settings the memory need of ${model} cannot be estimated as a finite figure, so it cannot be checked against the ${budgetGib} GiB inference memory budget. Set a whole-number context.`
      : `Not saved: with these settings ${model} needs about ${est.totalGib} GiB (weights ${est.modelGib}, context ${est.kvGib} at ${est.ctx.toLocaleString('en-US')} tokens, prompt cache ${est.cacheRamGib}, runtime ${est.extraGib}), above the ${budgetGib} GiB inference memory budget. Lower the context or prompt cache, or raise the budget.`;
    return { error, code: 'inference_budget', budgetGib, estimate: est };
  }
  // Starting settings for calibration: structural values from the model file; the context
  // itself is measured, so an unconfigured memory budget is not an obstacle here.
  async function conservativeFor(model) {
    // #223: on a budget fault there is nothing to size against and no figure is invented, so this returns null. The
    // cost is that calibration then gets neither the file-derived native context nor the suggested starting values
    // (it falls back to the engine's n_ctx_train and the profile's own settings); it still measures the context.
    if(budgetFaultReason())return null;
    const read=await readModel(model);
    if(read.error)return null;
    const profile=presets.get(model);
    const result=require('./llamacpp-autoconfig.cjs').suggest({meta:read.meta,modelBytes:read.modelFile.size,mmprojBytes:read.mmproj?.size||0,budgetGib:sizingBudgetGib()||1e6,current:{...profile.defaults,...profile.options},cacheRamMaxMib:autoconfig.cacheRamMaxMib});
    return {native:read.meta.contextLength||0,values:result.values||null};
  }
  // Live identity of a model's current configuration (spec-agent-execution §1). Null when
  // the engine or the model file cannot be read: evidence is then `unavailable`.
  const evidenceLib=require('./evidence.cjs');
  // #2210: the Rust front writes the evidence store; this process reads it and queues what its producers record.
  const evidenceStore=evidenceDir?evidenceLib.createReader(evidenceDir):null;
  const evidenceInbox=evidenceDir?require('./evidence-inbox.cjs').createInbox({dir:require('./evidence-inbox.cjs').inboxDirFor(evidenceDir)}):null;
  const identityCache=new Map();
  async function evidenceIdentity(model) {
    const hit=identityCache.get(model);
    if(hit&&Date.now()-hit.at<30000)return hit.value;
    const value=await computeIdentity(model);
    identityCache.set(model,{at:Date.now(),value});
    if(identityCache.size>64)identityCache.delete(identityCache.keys().next().value);
    return value;
  }
  async function computeIdentity(model) {
    const files=await modelFiles(model);
    const artifact=evidenceLib.fileFingerprint(localFile(files.model)?.file);
    if(!artifact)return null;
    let build=null;try{const props=await request('/props',{},8000);build=props?.body?.build_info||null;}catch{}
    const profile=presets?presets.get(model):{options:{},defaults:{}};
    const options={...(profile.defaults||{}),...(profile.options||{})};
    const draftPath=presets?.draftFile?.(model);
    const draft=draftPath?evidenceLib.fileFingerprint(localFile(draftPath)?.file):null;
    const identity={backend:'llamacpp',build,endpoint:evidenceLib.identityHash(base).slice(0,16),model,artifact,
      projector:files.mmproj?evidenceLib.fileFingerprint(localFile(files.mmproj)?.file):null,preset:evidenceLib.presetHash(options),
      context:{ctx:options['ctx-size']||null,parallel:options.parallel||null,cacheK:options['cache-type-k']||null,cacheV:options['cache-type-v']||null},
      mtp:options['spec-type']?{type:options['spec-type'],draft}:null};
    return {identity,identityHash:evidenceLib.identityHash(identity)};
  }
  // Queued for the front (the store's one writer); resolves to a handle for evidenceApplied, or null when it
  // was not queued. Producers are best effort and ignore the result.
  // A result is true of the configuration it was measured on, so a non-reported record carries that configuration's
  // identity and the time; the front files it only if the live identity still equals it. A frequent reported rate
  // is filed under the identity live when it is drained, and asks nothing of the router here.
  async function recordEvidence(model,record){
    if(!evidenceInbox)return null;
    if(record?.result==='reported')return evidenceInbox.put({kind:'record',model,record});
    let live=null;
    try{live=await computeIdentity(model);}catch(e){console.warn(`[evidence] no identity for a record: ${e?.message||e}`);}
    if(!live)return null;
    // A /props that failed here is no change of configuration: the front compares without the build.
    return evidenceInbox.put({kind:'record',model,record,identityHash:live.identityHash,at:Date.now(),...(live.identity.build==null?{buildUnknown:true}:{})});
  }
  async function evidence(model){
    const live=evidenceStore?await computeIdentity(model):null;
    if(evidenceStore)identityCache.set(model,{at:Date.now(),value:live});
    const records=evidenceStore?evidenceStore.list():[];
    const importLib=require('./model-evidence-import.cjs');
    const artifactHash=live?.identity?.artifact?importLib.artifactIdentityHash(live.identity.artifact):null;
    const external=importLib.deriveExternal(records,{model,artifactHash});
    const sampling=importLib.deriveSampling(records,{model,artifactHash});
    const recommendation=resolveSampling(model,sampling);
    return {ok:true,status:200,body:{model,tracked:!!evidenceStore,identityHash:live?.identityHash||null,
      categories:evidenceLib.CATEGORIES.map(category=>{const d=evidenceLib.derive(records,{model,category,liveHash:live?.identityHash||null});
        return {category,state:d.state,value:d.record?.value??null,result:d.record?.result??null,at:d.record?.at??null,suite:d.record?.suite??null,limitations:d.record?.limitations||[],limitationKeys:require('./evidence-limitations.cjs').limitationKeys(d.record?.limitations)};}),
      external:{category:'external_model_card',state:external.state,value:external.record?.value??null,at:external.record?.at??null,suite:external.record?.suite??null,
        provenance:external.record?.provenance??null,limitations:external.record?.limitations||[],limitationKeys:require('./evidence-limitations.cjs').limitationKeys(external.record?.limitations)},
      samplingRecommendation:{state:sampling.state,values:sampling.state==='reported'?sampling.record?.value??null:null,
        source:sampling.record?'generation_config.json':null,provenance:sampling.record?.provenance??null,
        limitations:sampling.record?.limitations||[]},
      // What auto-tune would apply, with its source tier (#308). Separate from the raw source
      // claim above so that claim's shape stays as #508 published it.
      samplingPlan:{tier:recommendation.tier,source:recommendation.source,sourceId:recommendation.sourceId,values:recommendation.values,family:recommendation.familyId,
        familyLabel:recommendation.familyLabel,presetId:recommendation.presetId??null,
        quirks:recommendation.quirks,note:recommendation.note,noteId:recommendation.noteId,provenance:recommendation.provenance}}};
  }
  // The recommendation the tuner applies and the pre-flight shows (#308). Only a current source
  // claim counts as tier 1; a stale or unverified one falls through to the family table.
  function resolveSampling(model,sampling){
    const current=sampling?.state==='reported'?sampling.record:null;
    return require('./sampling-recommendation.cjs').resolveSamplingRecommendation({model,sourceValues:current?.value??null,sourceProvenance:current?.provenance??null});
  }
  // Best-effort import of attributable model-card evidence for one model (#266, #2210): the front fetches the
  // card and records it (noevia-rs model_maint/evidence_live.rs `import_evidence`); this queues the request.
  async function importEvidence(model,{checkpoint}={}){
    if(!evidenceInbox)return {ok:false,reason:'evidence is not tracked'};
    const queued=evidenceInbox.put({kind:'import',model,checkpoint:typeof checkpoint==='string'?checkpoint:null});
    return queued?{ok:true,queued}:{ok:false,reason:'the evidence inbox did not take the request'};
  }
  onDownloadCompleted=evidenceStore?(model=>importEvidence(model).catch(()=>{})):null;
  // Identity for the auto-tune lookup table: architecture, quantisation and hardware class.
  async function tuneIdentity(model){
    const read=await readModel(model);
    const file=read.modelFile?.file||'';
    const quant=(/(?:^|[-_.])((?:UD-)?(?:IQ\d[\w]*|Q\d(?:_[\dKSMLX]+)*|F16|BF16|F32|MXFP4))(?:[-_.]|\.gguf$)/i.exec(require('node:path').basename(file))||[])[1]||null;
    let build=null;try{build=(await request('/props',{},8000))?.body?.build_info||null;}catch{}
    let memGiB=null;try{memGiB=Math.round(Number(/^MemTotal:\s+(\d+)/m.exec(require('node:fs').readFileSync('/proc/meminfo','utf8'))[1])/1048576);}catch{}
    const parsed=presets?require('./llamacpp-presets.cjs').parse(presets.snapshot().text):null;
    const sectionText=name=>{const s=parsed?.sections.get(name);return s?parsed.lines.slice(s.start,s.end).join('\n'):'';};
    return {arch:read.meta?.arch||null,quant:quant&&quant.toUpperCase(),artifact:evidenceLib.fileFingerprint(file),build,
      profile:evidenceLib.identityHash([sectionText('*'),sectionText(model)]),
      hardware:[autoconfig.hardwareLabel||null,memGiB?`${memGiB}GiB`:null,JSON.stringify(build)].filter(Boolean).join(' ')||null};
  }
  // #2303: the public calibration job is the Rust front's (bins/noevia-server model_maint), which writes the same
  // native-calibration-<hash>.json and recovers it at boot. Production (index.cjs) never sets publicCalibrator; the
  // worker stays constructible here for its tests and the oracle fixtures the native worker is checked against.
  // Auto-tune's private calibrator (contextFactory below) is unaffected. The front's calibration hold shows in
  // maintenance.held(): at once when it is this process's lease (no inference gate, the default), and within
  // observeMs (3 s) when the front holds the inference gate itself. Inside that window #872's presetWriter.busy()
  // can still read false; chat and inference are excluded by the gate regardless, and a preset write that lands
  // then only fails the run's revision check, which is safe.
  // Row J review P1: every router step of a calibration or tune first checks this process's lease coverage,
  // so a job whose lease of the front's authority ended stops before its next step.
  // Delta review P2: the dispatch itself is covered (rawRequest); the step's whole timeout is not
  // required to fit one renewal window, only the lease's hard cap.
  const coveredRequest = (path, options = {}, timeout) => {
    try { maintenance.assertCovered(Number(timeout) || 0); } catch (e) { return Promise.reject(e); }
    if (path === '/v1/chat/completions' && options.method === 'POST') {
      return request(path, { ...options, headers: { ...laneHeaders(), ...options.headers } }, timeout);
    }
    return request(path, options, timeout);
  };
  const calibrator=presets&&publicCalibrator?require('./llamacpp-calibration.cjs').createCalibrator({request:coveredRequest,rawModels,presets,maintenance,applyUnlocked,invalidateBaseline,conservativeFor,identityFor:tuneIdentity,onResult:({model,status,entry})=>recordEvidence(model,status==='passed'?{category:'context_capacity',result:'passed',value:{ctx:entry.verifiedCtx,appliedCtx:entry.appliedCtx,slots:entry.slots},suite:{name:'native-calibration',version:1},source:'calibration',limitations:[`prompt budget ${entry.promptBudgetSeconds} s`]}:{category:'context_capacity',result:'failed',value:null,suite:{name:'native-calibration',version:1},source:'calibration',limitations:[String(entry.error||'').slice(0,200)]}),stream,stateFile:calibrationStatePath,memoryFloorGib:autoconfig.memoryFloorGib||2,...calibrationOptions}):null;
  // Auto-tune is the Rust front's (the autoengine planner, noevia-rs autoengine_tune.rs); no auto-tuner runs here.
  return {
    kind: 'llamacpp', enabled: true, baseUrl: base, headers, request,
    capabilities: { routing: true, load: true, unload: true, download: true, deleteCached: true, runtimeOptions: false, hardware: false, presets: !!presets, autotune: !!(presets && frontAutotune) },
    requireEnabled() {},
    listModels, health, load, downloads,
    // noevia#2115: the budget check before a model is used, a lease from the inference gate, and a
    // lease's requests (inference-gate-client.cjs).
    prepareLoad, acquireLease,
    close:tracker.close,
    // Track R11: the Rust front's native pull (NOEVIA_RUST_MODEL_WRITES=rust) records its download here, so the
    // downloads list and its event stream stay this tracker's (rust-model-downloads-bridge.cjs).
    trackDownload: Object.freeze({ requested: model => tracker.requested(model), rejected: model => tracker.rejected(model) }),
    enterInference: maintenance.enter,
    enterInferenceWithin: maintenance.enterWithin,
    enterInferenceBackground: maintenance.enterBackground, // work that gives way as soon as maintenance waits
    // #1785: read-only. Busy when the maintenance gate is held, more inference requests than the caller's own `own`
    // are in flight, or this process is waiting for a lease (another model may be about to load; noevia#2115).
    // Optional work (a chat title) checks it and skips.
    inferenceBusy: (own = 0) => maintenance.held() || (typeof maintenance.active === 'function' && maintenance.active() > own) || gateClient.waiting() > 0,
    // #872: read-only views for writers outside this process's gate (the model folder sync):
    // the gate itself, or any calibration/auto-tune job still running (auto-tune releases the
    // gate between models but still restores settings by revision).
    maintenanceHeld: () => maintenance.held(),
    // #873: the throughput sweep runs outside this process; the proxy holds the gate while it runs.
    // Throws a 409 when requests are in flight or the gate is already held; with the inference
    // gate as the authority (#2187) it returns a promise of the release instead (callers await it).
    holdMaintenance: (reason, options) => maintenance.hold(reason, options),
    // Row J: the latch the Rust front's lease takes (model-maintenance-lease.cjs createLeaseRoutes).
    maintenanceBarrier: reason => maintenance.barrier(reason,{recovery:true}),
    holdMaintenanceLocal: (reason, options) => maintenance.holdLocal(reason, options),
    // Row J review: the coverage check of this process's lease, and a chat barrier (sweep recovery).
    assertMaintenanceCovered: stepMs => maintenance.assertCovered(stepMs),
    maintenanceCoverageSignal: () => maintenance.coverageSignal(),
    chatBarrier: reason => maintenance.barrier(reason),
    requireMaintenanceRecovery: (key, repair, message) => maintenance.requireRecovery(key, repair, message),
    maintenanceRecoveryPending: () => maintenance.recoveryPending(),
    tuningActive: () => maintenance.held() || calibrator?.stateFacts().job?.status === 'running' || frontAutotune?.tuningActive?.() === true,
    tuningActiveFresh: async (options) => maintenance.held() || calibrator?.stateFacts().job?.status === 'running'
      || (typeof frontAutotune?.tuningActiveFresh === 'function'
        ? (await frontAutotune.tuningActiveFresh(options)) === true
        : frontAutotune?.tuningActive?.() === true),
    presetFacts: model => presets?.get(model) ?? null,
    applyPreset,
    // #697: the load guard and the budget, for the proxied benchmark start and the watchdog.
    loadRefusal: model => overBudget(model).then(r => r ? r.body : null),
    // LLAMACPP_PRESETS_IMPL=wasm: an entry the Rust port folds differently is refused (400), never dropped.
    presetRefusal: (model, options) => {
      const checked = require('./llamacpp-presets.cjs').checkedCanonicalOptions(options);
      if (checked.refused !== null) return Promise.resolve({ error: `Not saved: the preset option ${JSON.stringify(String(checked.refused).slice(0, 40))} could not be checked.`, code: 'invalid_size' });
      return presetRefusal(model, checked.options);
    },
    quarantine,
    // A replay must never quarantine a newer revision or a different effective budget.
    acknowledgeQuarantine(model, budgetGib, revision) {
      const current = presets ? presets.get(model).revision : null;
      if (current !== revision || Number(inferenceBudget?.budgetGib?.()) !== budgetGib) return { ok: true, invalidated: true };
      const previous = quarantined.get(model);
      if (!previous || previous.revision !== revision || previous.budgetGib !== budgetGib) quarantine(model, budgetGib);
      return { ok: true, invalidated: false };
    },
    sizingBudgetGib,
    reloadPresets,
    writePresets,
    // noevia#1863: the models.ini text the router is known to run on, or null when unknowable.
    async presetsInRouter(){try{const l=await rawModels();return l.ok&&Array.isArray(l.body?.data)?await reloadGuard.routerText(l.body.data):null;}catch{return null;}},
    evidence, recordEvidence, importEvidence,
    // #2210: waits (bounded) until the front has applied a queued record (recordEvidence's handle).
    evidenceApplied: (handle,options)=>evidenceInbox?evidenceInbox.applied(handle,options):Promise.resolve(true),
    calibration: calibrator ? { stateFacts: calibrator.stateFacts, listingFacts: calibrator.listingFacts, preparationFacts: calibrator.preparationFacts, compareAndLaunch: calibrator.compareAndLaunch, cancellationFacts: calibrator.cancellationFacts, compareAndAbort: calibrator.compareAndAbort, recover: calibrator.recover } : null,
    autotune: null,
    // noevia#2115: the gate refuses to unload a model in use (409 `model_in_use`); `unloadAnyway` is the
    // admin's choice to end what it is answering, and needs INFERENCE_GATE_ADMIN_TOKEN.
    unload: (model, opts) => mutate(() => opts?.allowPinnedUnload === true
      ? request('/models/unload', { method: 'POST', body: JSON.stringify({ model, allow_pinned_unload: true }), headers: gateClient.adminHeaders() || {} }, 120000)
      : post('/models/unload', { model })),
    unloadAnyway: (model, opts) => gateClient.hasAdmin()
      ? mutate(() => forcedUnload(model, 60000, opts?.allowPinnedUnload === true ? { allow_pinned_unload: true } : null))
      : Promise.resolve({ ok: false, status: 403, body: { error: 'Unloading a model in use is not set up on this server.', code: 'admin_required' } }),
    gateAdmin: () => gateClient.hasAdmin(),
    // A shutdown: every lease still held is given back (best effort; the gate ends the rest by idle time).
    releaseLeases: options => typeof gateClient.releaseAll === 'function' ? gateClient.releaseAll(options) : Promise.resolve(0),
    // #2187: at shutdown, the gate's maintenance hold (a sweep, calibration or tune) is given back so the
    // next process can take it at once instead of waiting for it to expire. Bounded; never throws.
    releaseMaintenanceHold: options => maintenance.releaseRemote(options),
    // #697 watchdog: unload without waiting behind maintenance; memory is running out. With the admin
    // token it ends a model in use (the gate logs it); without one the gate unloads only an idle model.
    emergencyUnload: model => gateClient.hasAdmin() ? forcedUnload(model, 60000) : post('/models/unload', { model }, 60000),
    pull: ({ checkpoint }) => mutate(async () => {
      if (!/^[\w.-]+\/[\w.-]+(?::[\w.-]+)?$/.test(checkpoint || '')) return { ok: false, status: 400, body: { error: 'Choose a Hugging Face repository and quantization' } };
      const credential = gateClient.adminHeaders?.();
      tracker.requested(checkpoint);
      const response = await request('/models', { method: 'POST', body: JSON.stringify({ model: checkpoint }), headers: credential }, 120000);
      if(!response.ok)tracker.rejected(checkpoint);
      return response.ok ? { ...response, body: { ...response.body, id: checkpoint, modelName: checkpoint } } : response;
    }),
    deleteModel: model => mutate(async () => { const r = await request('/models?model=' + encodeURIComponent(model), { method: 'DELETE' }, 60000); if (r.ok) identityCache.delete(model); return r; }),
    // Unload, then delete. A request from another client can load the model again in between, so
    // retry once if deletion is refused. The gate refuses to unload a model in use.
    removeModel: model => mutate(async () => {
      gateClient.adminHeaders?.();
      let unloaded = !!(await post('/models/unload', { model }).catch(() => null))?.ok;
      let del = await request('/models?model=' + encodeURIComponent(model), { method: 'DELETE' }, 60000);
      if (!del.ok) {
        if ((await post('/models/unload', { model }).catch(() => null))?.ok) unloaded = true;
        del = await request('/models?model=' + encodeURIComponent(model), { method: 'DELETE' }, 60000);
      }
      if (del.ok) identityCache.delete(model);
      return { ...del, unloaded };
    }),
    // Exposed so callers that delete a model's files through a different path (the raw
    // model-manager folder-scan proxy, routes/models.cjs) can still drop its cached identity.
    forgetIdentity: model => identityCache.delete(model),
    props: model => request('/props' + modelQuery(model)),
    metrics: model => model ? request('/metrics' + modelQuery(model), {}, 6000) : unsupported('Aggregate metrics'),
    stats,
    systemStats: () => unsupported('Host telemetry'),
    variants: repo => require('./llamacpp-variants.cjs').variants(repo, fetchJson),
  };
}
module.exports = { createLlamaCppManager, keepAlongside };
