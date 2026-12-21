'use strict';
const test=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),os=require('node:os'),path=require('node:path');
const {createModelManager}=require('./model-manager.cjs');
const {ladder}=require('./llamacpp-calibration.cjs');

// Synthetic llama.cpp router: a model loads only while its preset context is at or below
// `loadCap`, and recalls the start marker only at or below `longCap`.
function fixture(t,{loadCap=40960,longCap=Infinity,native=131072,memory=()=>20,other=false,onLoad,speed=100000,presetWriter,extra={},bridge=null,reloadStatePath=null,managerExtra={},onStream=null,onRequest=null}={}){
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),'calibration-'));t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));
  const ini=path.join(dir,'models.ini'),stateFile=path.join(dir,'state.json');
  const original='version = 1\n[*]\ncache-type-k = q8_0\n[synthetic]\n; operator note stays\nmodel = /models/s.gguf\nc = 8192\nparallel = 1\n[other]\nc = 4096\n';
  fs.writeFileSync(ini,original);
  const router={status:{synthetic:'unloaded',other:other?'loaded':'unloaded'},calls:[],loads:[]};
  const ctxOf=()=>Number(/\[synthetic\][^[]*?(?:^|\n)(?:c|ctx-size)\s*=\s*(\d+)/.exec(fs.readFileSync(ini,'utf8'))?.[1]);
  const fetchJson=async(url,opts={})=>{
    const u=new URL(url),body=opts.body?JSON.parse(opts.body):{};router.calls.push(u.searchParams.has('reload')?'RELOAD':u.pathname);
    onRequest?.(u, opts);
    if(opts.signal?.aborted)throw Object.assign(Error('aborted'),{name:'AbortError'});
    if(u.pathname==='/models'&&(!opts.method||opts.method==='GET'))return {ok:true,status:200,body:{data:Object.entries(router.status).map(([id,value])=>({id,status:{value},meta:id==='synthetic'?{n_ctx_train:native}:{}}))}};
    if(u.pathname==='/models/load'){const ctx=ctxOf();router.loads.push(ctx);await onLoad?.(ctx,router);router.status.synthetic=ctx<=loadCap?'loaded':'unloaded';return {ok:true,status:200,body:{}};}
    if(u.pathname==='/models/unload'){router.status[body.model]='unloaded';return {ok:true,status:200,body:{}};}
    if(u.pathname==='/tokenize')return {ok:true,status:200,body:{tokens:Array(600).fill(1)}};
    if(u.pathname==='/props')return {ok:true,status:200,body:{build_info:'b-synthetic'}};
    if(u.pathname==='/v1/chat/completions'){
      const text=body.messages[0].content,marker=/start marker: (CAL-[\d-]+)/.exec(text)?.[1];
      if(!marker)return {ok:true,status:200,body:{choices:[{message:{content:'OK'}}],usage:{prompt_tokens:12}}};
      const ctx=ctxOf();return {ok:true,status:200,body:{choices:[{message:{content:ctx<=longCap?marker:'I do not know'}}],usage:{prompt_tokens:Math.floor(text.length/5.3)}}};
    }
    return {ok:true,status:200,body:{}};
  };
  // Streaming completion: emits prompt progress every 1024 tokens at `speed` tokens/s on a
  // fake clock, then the answer. Recalls the marker only at or below `longCap`.
  const clock={t:0};
  const fetchStream=async(url,opts={})=>{
    onRequest?.(new URL(url), opts, true);
    const body=JSON.parse(opts.body),text=body.messages[0].content,marker=/start marker: (CAL-[\d-]+)/.exec(text)[1];
    assert.equal(body.stream,true);assert.equal(body.return_progress,true);
    const total=Math.floor(text.length/5.3),ctx=ctxOf(),enc=new TextEncoder();router.streams=(router.streams||0)+1;
    async function* events(){
      // Like llama.cpp: a zero and a one-token event before the first real batch.
      yield enc.encode(`data: ${JSON.stringify({prompt_progress:{total,cache:0,processed:0,time_ms:0}})}\n\n`);
      yield enc.encode(`data: ${JSON.stringify({prompt_progress:{total,cache:0,processed:1,time_ms:23}})}\n\n`);
      for(let processed=Math.min(1024,total);;processed=Math.min(total,processed+1024)){
        await onStream?.(opts.signal);
        if(opts.signal?.aborted)throw Object.assign(Error('aborted'),{name:'AbortError'});
        clock.t+=1024/speed*1000;
        yield enc.encode(`data: ${JSON.stringify({prompt_progress:{total,cache:0,processed,time_ms:processed/speed*1000}})}\n\n`);
        if(processed>=total)break;
      }
      yield enc.encode(`data: ${JSON.stringify({choices:[{delta:{content:ctx<=longCap?marker:'I do not know'}}],timings:{prompt_n:total,prompt_ms:total/speed*1000,prompt_per_second:speed}})}\n\ndata: [DONE]\n\n`);
    }
    // Like Node's fetch body: aborting errors the stream, so leaving a read loop after an
    // abort re-throws. A stop must therefore exit the loop before aborting.
    const iterator=events();
    const readable=new ReadableStream({
      start(ctl){opts.signal?.addEventListener('abort',()=>{try{ctl.error(Object.assign(Error('aborted'),{name:'AbortError'}));}catch{}},{once:true});},
      async pull(ctl){const {value,done}=await iterator.next();if(done)ctl.close();else ctl.enqueue(value);},
      async cancel(){await iterator.return?.();},
    });
    return new Response(readable,{status:200});
  };
  const presetBaselineClient=bridge?bridge(router.calls):null;
  const manager=createModelManager({...managerExtra,kind:'llamacpp',baseUrl:'http://synthetic',presetPath:ini,fetchJson,fetchStream,publicCalibrator:true,calibrationStatePath:stateFile,autoconfig:{},presetWriter,presetBaselineClient,reloadStatePath,calibrationOptions:{identityFor:async()=>({arch:null,quant:null,artifact:'synthetic-artifact',build:null,profile:require('node:crypto').createHash('sha256').update(fs.readFileSync(ini)).digest('hex'),hardware:null}),sleep:async()=>{},readMemory:memory,now:()=>clock.t,timeouts:{memoryPoll:5},...extra}});
  return {manager,ini,stateFile,original,router,ctxOf};
}
// Existing worker tests launch an explicit synthetic plan. Public confirmation, numeric
// coercion, eligibility, method and HTTP policy now live in native route/wire tests.
async function launch(calibration, model, {promptBudgetSeconds=120}={}) {
  const {token}=calibration.stateFacts();
  const listing=await calibration.listingFacts(model,token);
  const facts=await calibration.preparationFacts(model,token,listing.rowToken);
  const result=await calibration.compareAndLaunch({model,token,rowToken:listing.rowToken,preparedToken:facts.preparedToken,
    plan:{promptBudgetSeconds,native:Number(facts.row?.meta?.n_ctx_train)||0,base:{}}});
  return {...result,status:result.applied?202:409,body:result.job};
}
async function finished(manager){for(let i=0;i<2000;i++){const job=manager.calibration.stateFacts().job;if(job&&job.status!=='running')return job;await new Promise(r=>setImmediate(r));}throw Error('calibration did not finish');}

test('#339 calibration survives Model Loader replies lost after every commit',async t=>{
  // Each PUT commits and then its reply is lost; the manager reads models.ini back instead of failing.
  const crypto=require('node:crypto'),sha=x=>crypto.createHash('sha256').update(x).digest('hex');
  let ini,writes=0;
  const presetWriter=require('./models-ini-writer.cjs').createModelsIniWriter({mode:'model-loader',url:'http://ml',fetchJson:async(_u,opts)=>{
    const {baseRevision,text}=JSON.parse(opts.body);writes++;
    if(baseRevision!==sha(fs.readFileSync(ini,'utf8')))return {ok:false,status:409,body:{}};
    fs.writeFileSync(ini,text);throw Error('socket hang up after commit');
  }});
  const f=fixture(t,{loadCap:131072,presetWriter});ini=f.ini;
  assert.equal((await launch(f.manager.calibration,'synthetic',{promptBudgetSeconds:60,confirmPause:true})).status,202);
  const job=await finished(f.manager);
  assert.equal(job.status,'passed',job.error);assert.ok(writes>1);
  assert.equal(f.ctxOf(),job.result.appliedCtx);assert.match(fs.readFileSync(f.ini,'utf8'),/; operator note stays/);
});

test('ladder covers 4096 up to the trained context, or 128K when unknown',()=>{
  assert.equal(ladder(32768).at(-1),32768);assert.equal(ladder(0).at(-1),131072);assert.ok(ladder(100000).includes(100000));assert.equal(ladder(262144)[0],4096);
});

test('load checks bound the search; long prompts start mid-range and stop at the time limit',async t=>{
  const {manager,ini,router,ctxOf}=fixture(t,{loadCap:131072,speed:1000});
  const started=await launch(manager.calibration,'synthetic',{promptBudgetSeconds:60,confirmPause:true});
  assert.equal(started.status,202);assert.equal(started.body.originalText,undefined);
  const job=await finished(manager);
  assert.equal(job.status,'passed',job.error);
  assert.deepEqual(job.steps.filter(s=>s.kind==='load').map(s=>s.ctx),[8192,16384,32768,65536,131072]);
  const long=job.steps.filter(s=>s.kind==='long');
  // 17 sizes from 8K to 128K: the first long test is the middle one, then it moves up.
  assert.deepEqual(long.map(s=>[s.ctx,s.status]),[[65536,'passed'],[98304,'failed'],[81920,'failed'],[73728,'failed']]);
  for(const s of long.filter(s=>s.status==='failed'))assert.match(s.reason,/over the 60 s limit/);
  // 98K and 80K are clearly over and stop on the forecast; 72K is close, so it runs to
  // the end and fails on the engine's measured time (66 s).
  assert.match(long[1].reason,/would take about/);assert.match(long[3].reason,/took 66 s, over the 60 s limit/);
  assert.ok(long[0].promptSeconds>50&&long[0].promptSeconds<=60,String(long[0].promptSeconds));
  // The calibrated profile is loaded and ready when the run ends.
  assert.equal(job.result.loaded,true);assert.equal(router.status.synthetic,'loaded');assert.equal(router.loads.at(-1),65536);
  assert.equal(long[0].promptPerSecond,1000);
  assert.equal(job.result.loadCtx,131072);assert.equal(job.result.verifiedCtx,65536);assert.equal(job.result.appliedCtx,65536);
  assert.equal(ctxOf(),65536);
  const text=fs.readFileSync(ini,'utf8');assert.match(text,/; operator note stays/);assert.match(text,/\[other\]\nc = 4096/);
  const history=manager.calibration.stateFacts().history.synthetic[0];
  assert.equal(history.appliedCtx,65536);assert.equal(history.promptBudgetSeconds,60);assert.equal(history.build,'b-synthetic');
  const leave=manager.enterInference();leave();
});

test('a size whose long prompt loses the start marker fails even when it is fast',async t=>{
  const {manager,ctxOf}=fixture(t,{loadCap:131072,longCap:32768});
  await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true});
  const job=await finished(manager);
  assert.equal(job.status,'passed',job.error);assert.equal(job.result.verifiedCtx,32768);assert.equal(ctxOf(),32768);
  assert.ok(job.steps.some(s=>s.kind==='long'&&s.status==='failed'&&/marker/.test(s.reason)));
});

test('when no size can be filled in time the run fails and keeps the original profile',async t=>{
  const {manager,ini,original}=fixture(t,{loadCap:131072,speed:10});
  await launch(manager.calibration,'synthetic',{promptBudgetSeconds:60,confirmPause:true});
  const job=await finished(manager);
  assert.equal(job.status,'failed');assert.match(job.error,/No size passed the long-prompt test within 60 s/);
  assert.equal(fs.readFileSync(ini,'utf8'),original);
});

test('chat pauses with an explanation for the whole run and resumes afterwards',async t=>{
  let release;const gate=new Promise(r=>{release=r;});
  const {manager}=fixture(t,{onLoad:ctx=>ctx===16384?gate:undefined});
  await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true});
  for(let i=0;i<50;i++)await new Promise(r=>setImmediate(r));
  assert.throws(()=>manager.enterInference(),e=>e.status===503&&/calibrates synthetic/.test(e.message));
  assert.equal((await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true})).status,409);
  release();await finished(manager);
  const leave=manager.enterInference();leave();
});

test('#1062 with a foreignWait hook (auto-tune), another client\'s model is waited for and the step repeated, not failed',async t=>{
  let fired=false;const waits=[];
  const fx=fixture(t,{onLoad:(ctx,router)=>{if(ctx===16384&&!fired){fired=true;router.status.other='loaded';}},
    // What auto-tune's wait ends with once the other model is idle: the router's own unload.
    extra:{foreignWait:async error=>{waits.push(error.message);fx.router.status.other='unloaded';}}});
  await launch(fx.manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true});
  const job=await finished(fx.manager);
  assert.equal(job.status,'passed',job.error);
  assert.deepEqual(waits,['Another client loaded a model during calibration. Stop Diary background jobs and other clients, then retry.']);
  // One record per size: the interrupted attempt at 16384 was dropped and repeated.
  const sizes=job.steps.filter(s=>s.kind==='load').map(s=>s.ctx);
  assert.equal(new Set(sizes).size,sizes.length,JSON.stringify(sizes));
  assert.ok(sizes.includes(16384));
  // Exactly one load more at that size than an undisturbed run makes.
  const control=fixture(t);
  await launch(control.manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true});
  assert.equal((await finished(control.manager)).status,'passed');
  assert.equal(fx.router.loads.filter(c=>c===16384).length,control.router.loads.filter(c=>c===16384).length+1);
  assert.deepEqual(job.steps.map(s=>[s.kind,s.ctx,s.status]),(await finished(control.manager)).steps.map(s=>[s.kind,s.ctx,s.status]));
});

test('#1062 a foreignWait that gives up stops calibration as before',async t=>{
  const {manager,ini,original}=fixture(t,{onLoad:(ctx,router)=>{if(ctx===16384)router.status.other='loaded';},
    extra:{foreignWait:async()=>{throw Object.assign(Error('Another client kept using other for 15 min.'),{fatal:true,foreignTimeout:true});}}});
  await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true});
  const job=await finished(manager);
  assert.equal(job.status,'failed');assert.match(job.error,/kept using other/);assert.equal(job.restored,true);
  assert.equal(fs.readFileSync(ini,'utf8'),original);
});

test('#2187: failed maintenance admission returns raw safe facts and never launches a worker',async t=>{
  const {GateError}=require('./inference-gate-client.cjs');
  for(const err of [new GateError({code:'engine_unavailable',status:502,message:'Engine unavailable'}),
    new GateError({code:'admin_required',status:403,message:'Wrong synthetic admin key'}),Object.assign(Error('busy'),{status:409})]) {
    const {manager,router}=fixture(t,{extra:{maintenance:{hold:async()=>{throw err;}}}});
    const result=await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120});
    assert.equal(result.applied,false);assert.equal(result.reason,'hold');assert.equal(result.hold.status,err.status);
    assert.equal(manager.calibration.stateFacts().job,null);assert.equal(router.loads.length,0);
  }
});

test('calibration will not start while requests are in flight',async t=>{
  const {manager}=fixture(t);
  const leave=manager.enterInference();
  assert.equal((await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true})).status,409);
  leave();
});

test('another client loading a model aborts and restores the original preset',async t=>{
  const {manager,ini,original}=fixture(t,{onLoad:(ctx,router)=>{if(ctx===16384)router.status.other='loaded';}});
  await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true});
  const job=await finished(manager);
  assert.equal(job.status,'failed');assert.match(job.error,/Another client/);assert.equal(job.restored,true);
  assert.equal(fs.readFileSync(ini,'utf8'),original);
});

test('the memory floor turns a size into a failure without crashing the run',async t=>{
  // Free memory drops below the floor only while a 64K-or-larger model is resident.
  let loadedCtx=0,router;
  const f=fixture(t,{loadCap:131072,memory:()=>router?.status.synthetic==='loaded'&&loadedCtx>=65536?1:20,onLoad:ctx=>{loadedCtx=ctx;}});
  router=f.router;const {manager}=f;
  await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true});
  const job=await finished(manager);
  assert.equal(job.status,'passed',job.error+JSON.stringify(job.steps.map(s=>[s.ctx,s.kind,s.status,s.reason])));assert.ok(job.result.appliedCtx<65536,String(job.result.appliedCtx));
  assert.ok(job.steps.some(s=>s.memoryFloorHit&&/below 2 GiB/.test(s.reason)));
});

test('cancelling restores the original preset and releases chat',async t=>{
  let release;const gate=new Promise(r=>{release=r;});
  const {manager,ini,original}=fixture(t,{onLoad:ctx=>ctx===16384?gate:undefined});
  await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true});
  for(let i=0;i<50;i++)await new Promise(r=>setImmediate(r));
  assert.equal(manager.calibration.compareAndAbort(manager.calibration.cancellationFacts().token).applied,true);release();
  const job=await finished(manager);
  assert.equal(job.status,'cancelled');assert.equal(fs.readFileSync(ini,'utf8'),original);
  const leave=manager.enterInference();leave();
  assert.equal(manager.calibration.cancellationFacts().job.status === 'running',false);
});

test('a model that cannot load at the starting size fails and keeps the original preset',async t=>{
  const {manager,ini,original}=fixture(t,{loadCap:4096});
  await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true});
  const job=await finished(manager);
  assert.equal(job.status,'failed');assert.match(job.error,/did not load even at 8,192/);assert.equal(fs.readFileSync(ini,'utf8'),original);
});

test('an interrupted run is restored on startup only if the file is still the job\'s version',async t=>{
  const {manager,ini,stateFile,original}=fixture(t);
  const written=original.replace('c = 8192','ctx-size = 65536');fs.writeFileSync(ini,written);
  const revision=require('node:crypto').createHash('sha256').update(written).digest('hex');
  fs.writeFileSync(stateFile,JSON.stringify({job:{model:'synthetic',status:'running',steps:[],originalText:original,lastRevision:revision},history:{}}));
  await manager.calibration.recover();
  assert.equal(fs.readFileSync(ini,'utf8'),original);
  const job=manager.calibration.stateFacts().job;assert.equal(job.status,'interrupted');assert.equal(job.originalText,undefined);
  // A later operator edit is never overwritten.
  const edited=original+'\n; edited later\n';fs.writeFileSync(ini,edited);
  fs.writeFileSync(stateFile,JSON.stringify({job:{model:'synthetic',status:'running',steps:[],originalText:original,lastRevision:revision},history:{}}));
  await manager.calibration.recover();
  assert.equal(fs.readFileSync(ini,'utf8'),edited);
  // ...and the admin is told the calibration size may still be in the profile.
  const kept=manager.calibration.stateFacts().job;
  assert.equal(kept.restored,false);assert.match(kept.error,/not restored/);
});

test('calibration raw listing identifies system id/path without model work',async t=>{
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),'calibration-laya-'));t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));
  const ini=path.join(dir,'models.ini'),stateFile=path.join(dir,'state.json');
  fs.writeFileSync(ini,'version = 1\n[laya_multilingual_f16]\nmodel = /models/laya_multilingual_f16.gguf\nctx-size = 8192\n[router_a]\nmodel = /models/laya_multilingual_f16.gguf\nctx-size = 8192\n[synthetic]\nmodel = /models/s.gguf\nctx-size = 8192\n');
  // The role marks the system-one model (the persisted legacy value and the role name both work); a file name never does.
  fs.writeFileSync(path.join(dir,'models.roles.json'),JSON.stringify({laya_multilingual_f16:'laya',router_a:'system-routing'}));
  const status={laya_multilingual_f16:'unloaded',router_a:'unloaded',synthetic:'unloaded'};
  const args={laya_multilingual_f16:[],router_a:['--model','/models/laya_multilingual_f16.gguf'],synthetic:['--model','/models/laya_multilingual_f16.gguf']};
  let unloadCalls=0;
  const fetchJson=async(url,opts={})=>{
    const u=new URL(url),body=opts.body?JSON.parse(opts.body):{};
    if(u.pathname==='/models'&&(!opts.method||opts.method==='GET'))return {ok:true,status:200,body:{data:Object.entries(status).map(([id,value])=>({id,status:{value,args:args[id]},meta:{}}))}};
    if(u.pathname==='/models/unload'){unloadCalls++;status[body.model]='unloaded';return {ok:true,status:200,body:{}};}
    return {ok:true,status:200,body:{}};
  };
  const manager=createModelManager({kind:'llamacpp',baseUrl:'http://synthetic',presetPath:ini,fetchJson,publicCalibrator:true,calibrationStatePath:stateFile,autoconfig:{},calibrationOptions:{sleep:async()=>{},readMemory:()=>20}});
  const {token}=manager.calibration.stateFacts();
  assert.equal((await manager.calibration.listingFacts('laya_multilingual_f16',token)).system,true);
  assert.equal((await manager.calibration.listingFacts('router_a',token)).system,true);
  assert.equal((await manager.calibration.listingFacts('synthetic',token)).system,false,'no role: the --model path decides nothing');
  assert.equal(unloadCalls,0);
  assert.equal(manager.calibration.stateFacts().job,null);
  assert.equal(fs.readFileSync(ini,'utf8'),'version = 1\n[laya_multilingual_f16]\nmodel = /models/laya_multilingual_f16.gguf\nctx-size = 8192\n[router_a]\nmodel = /models/laya_multilingual_f16.gguf\nctx-size = 8192\n[synthetic]\nmodel = /models/s.gguf\nctx-size = 8192\n');
});

test('memory that stays low with the model unloaded stops the run instead of failing every size',async t=>{
  const {manager,ini,original}=fixture(t,{loadCap:131072,memory:()=>1});
  await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true});
  const job=await finished(manager);
  assert.equal(job.status,'failed');assert.match(job.error,/stayed below 2 GiB even with the model unloaded/);
  assert.equal(job.steps.length,1);assert.equal(fs.readFileSync(ini,'utf8'),original);
});

test('#871 a restart during the first step restores the original profile',async t=>{
  // The first load hangs (as a slow load poll would); noevia "restarts" mid-step.
  let release;const hang=new Promise(r=>{release=r;});
  const {manager,ini,stateFile,original,router,ctxOf}=fixture(t,{onLoad:ctx=>ctx===8192?hang:undefined});
  assert.equal((await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true})).status,202);
  for(let i=0;i<200&&!router.loads.length;i++)await new Promise(r=>setImmediate(r));
  assert.deepEqual(router.loads,[8192]);assert.equal(ctxOf(),8192);
  assert.notEqual(fs.readFileSync(ini,'utf8'),original,'the test profile was written');
  // The revision of the test profile is on disk before the load starts.
  const persisted=JSON.parse(fs.readFileSync(stateFile,'utf8')).job;
  const sha=require('node:crypto').createHash('sha256').update(fs.readFileSync(ini,'utf8')).digest('hex');
  assert.equal(persisted.lastRevision,sha);
  const fetchJson=async url=>new URL(url).pathname==='/models'?{ok:true,status:200,body:{data:[]}}:{ok:true,status:200,body:{}};
  const restarted=createModelManager({kind:'llamacpp',baseUrl:'http://synthetic',presetPath:ini,fetchJson,publicCalibrator:true,calibrationStatePath:stateFile,autoconfig:{},calibrationOptions:{sleep:async()=>{},readMemory:()=>20}});
  await restarted.calibration.recover();
  const job=restarted.calibration.stateFacts().job;
  assert.equal(job.status,'interrupted');assert.equal(job.restored,true);assert.doesNotMatch(job.error,/not restored/);
  assert.equal(fs.readFileSync(ini,'utf8'),original);
  // Let the stranded first run end; it must not overwrite the restored file.
  manager.calibration.compareAndAbort(manager.calibration.cancellationFacts().token);release();await finished(manager);
  assert.equal(fs.readFileSync(ini,'utf8'),original);
});

test('#872 the manager reports a running calibration to the folder sync',async t=>{
  let release;const gate=new Promise(r=>{release=r;});
  const {manager}=fixture(t,{onLoad:ctx=>ctx===16384?gate:undefined});
  assert.equal(manager.tuningActive(),false);assert.equal(manager.maintenanceHeld(),false);
  await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true});
  for(let i=0;i<50;i++)await new Promise(r=>setImmediate(r));
  assert.equal(manager.tuningActive(),true);assert.equal(manager.maintenanceHeld(),true);
  release();await finished(manager);
  assert.equal(manager.tuningActive(),false);assert.equal(manager.maintenanceHeld(),false);
});

test('#1758 a sleeping model is asked to unload before calibration, so the wait for "all unloaded" ends',async t=>{
  // A clock that always moves, so the unload wait ends (with an error) instead of spinning.
  const f=fixture(t,{loadCap:131072,extra:{now:(()=>{let n=0;return ()=>(n+=1000);})()}});
  f.router.status.other='sleeping';
  const unloads=[];const calls=f.router.calls;
  assert.equal((await launch(f.manager.calibration,'synthetic',{promptBudgetSeconds:60,confirmPause:true})).status,202);
  const job=await finished(f.manager);
  assert.doesNotMatch(String(job.error||''),/did not unload in time/);
  assert.equal(f.router.status.other,'unloaded');
  assert.ok(calls.includes('/models/unload'),unloads);
});

// noevia-rs model_maint/reload.rs: calibration's restore re-reads skip the guarded reload, so each one
// first makes the front's preset reload baseline unknown.
const {createFakePresetBaseline}=require('./preset-baseline-fixture.cjs');
const bridge=log=>createFakePresetBaseline({check:()=>({safe:false,reason:'changed',changed:[]}),log});
const reReadsAfter=calls=>calls.flatMap((c,i)=>c==='RELOAD'?[calls[i-1]]:[]);

test('a failed run invalidates the baseline before the router re-reads the restored profile',async t=>{
  const {manager,ini,original,router}=fixture(t,{loadCap:4096,bridge});
  await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true});
  const job=await finished(manager);
  assert.equal(job.status,'failed');assert.equal(fs.readFileSync(ini,'utf8'),original);
  const before=reReadsAfter(router.calls);
  assert.ok(before.includes('bridge invalidate:calibration'),router.calls.join(', '));
  for(const c of before)assert.ok(['bridge begin:node','bridge invalidate:calibration'].includes(c),router.calls.join(', '));
});

test('recovery invalidates the baseline before the router re-reads the restored profile',async t=>{
  const {manager,ini,stateFile,original,router}=fixture(t,{bridge});
  const written=original.replace('c = 8192','ctx-size = 65536');fs.writeFileSync(ini,written);
  const revision=require('node:crypto').createHash('sha256').update(written).digest('hex');
  fs.writeFileSync(stateFile,JSON.stringify({job:{model:'synthetic',status:'running',steps:[],originalText:original,lastRevision:revision},history:{}}));
  await manager.calibration.recover();
  assert.equal(fs.readFileSync(ini,'utf8'),original);
  assert.deepEqual(reReadsAfter(router.calls),['bridge invalidate:calibration']);
});

// The same re-reads when the invalidation is not acknowledged: the front cannot be reached (bridge),
// or the local guard cannot write its tombstone (legacy). The router is not asked to re-read, the
// file is still restored, and the job says the reload is not confirmed.
const noFront=log=>createFakePresetBaseline({check:()=>({safe:false,reason:'changed',changed:[]}),log,unreachable:['invalidate']});
const UNCONFIRMED=/Reload failed or timed out\. Previous preset file restored; check router health before retrying\./;
const rawAfterInvalidate=calls=>{const at=calls.indexOf('bridge invalidate:calibration');return at<0?-1:calls.slice(at).filter(c=>c==='RELOAD').length;};

test('an unacknowledged invalidation: a failed run restores the file without asking the router to re-read it',async t=>{
  const {manager,ini,original,router}=fixture(t,{loadCap:4096,bridge:noFront});
  await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120,confirmPause:true});
  const job=await finished(manager);
  assert.equal(job.status,'failed');assert.equal(fs.readFileSync(ini,'utf8'),original);
  assert.equal(rawAfterInvalidate(router.calls),0,router.calls.join(', '));
  assert.equal(job.restored,true);assert.match(job.error,UNCONFIRMED);
});

test('an unacknowledged invalidation: recovery restores the file without asking the router to re-read it',async t=>{
  const {manager,ini,stateFile,original,router}=fixture(t,{bridge:noFront});
  const written=original.replace('c = 8192','ctx-size = 65536');fs.writeFileSync(ini,written);
  const revision=require('node:crypto').createHash('sha256').update(written).digest('hex');
  fs.writeFileSync(stateFile,JSON.stringify({job:{model:'synthetic',status:'running',steps:[],originalText:original,lastRevision:revision},history:{}}));
  await manager.calibration.recover();
  assert.equal(fs.readFileSync(ini,'utf8'),original);
  assert.ok(router.calls.includes('bridge invalidate:calibration'));
  assert.equal(router.calls.filter(c=>c==='RELOAD').length,0);
  const job=manager.calibration.stateFacts().job;assert.equal(job.restored,true);assert.match(job.error,UNCONFIRMED);
});

test('legacy guard: a tombstone that cannot be written is treated the same (no re-read)',async t=>{
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),'calibration-lock-'));t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));
  const reloadStatePath=path.join(dir,'reload.json');
  const {manager,ini,stateFile,original,router}=fixture(t,{reloadStatePath});
  const written=original.replace('c = 8192','ctx-size = 65536');fs.writeFileSync(ini,written);
  const revision=require('node:crypto').createHash('sha256').update(written).digest('hex');
  fs.writeFileSync(stateFile,JSON.stringify({job:{model:'synthetic',status:'running',steps:[],originalText:original,lastRevision:revision},history:{}}));
  // Another writer holds the baseline kernel flock (#3562), so the write waits and gives up.
  const held=await require('./preset-reload.cjs').acquireLock(reloadStatePath);
  t.after(()=>held.release());
  await manager.calibration.recover();
  assert.equal(fs.readFileSync(ini,'utf8'),original);
  assert.equal(router.calls.filter(c=>c==='RELOAD').length,0);
  assert.match(manager.calibration.stateFacts().job.error,UNCONFIRMED);
  assert.equal(fs.existsSync(reloadStatePath),false,'the old state was not replaced');
});

// ---- Row J delta review: calibration under a lease of the Rust front's authority (synthetic). ----
const {createNativeLeaseClient}=require('./model-maintenance-lease.cjs');
const {authority,SECRET}=require('./synthetic-lease-authority.test-helper.cjs');
const pause=ms=>new Promise(r=>setTimeout(r,ms));
async function settled(manager,ms=20000){for(let i=0;i<ms/10;i++){const job=manager.calibration.stateFacts().job;if(job&&job.status!=='running')return job;await pause(10);}throw Error('calibration did not finish');}
async function nativeFixture(t,options={},gateOptions={},authorityOptions={}){
  const a=await authority(t,authorityOptions);
  const client=createNativeLeaseClient({port:a.port,token:SECRET,boot:'cal',startedAt:1});
  const f=fixture(t,{...options,managerExtra:{maintenanceAuthority:client,maintenanceGateOptions:gateOptions}});
  await client.ready();await pause(5);
  return {...f,a,client};
}

test('P2 a calibration on a fresh native lease with the production TTL and default step timeouts passes',async t=>{
  const {manager,a}=await nativeFixture(t,{loadCap:131072,longCap:32768});
  assert.equal((await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120})).status,202);
  const job=await settled(manager);
  assert.equal(job.status,'passed',job.error);
  assert.equal(job.result.verifiedCtx,32768);
  assert.equal(a.acquires(),1,'one lease for the whole run');
  manager.enterInference()();
});

test('P1 a calibration stream in flight when the lease is lost is aborted; chat stays closed until recovery confirms the engine idle',async t=>{
  let tripped=false,abortedInFlight=false,atLoss=0;
  let a;
  const f=await nativeFixture(t,{loadCap:131072,onStream:async signal=>{
    if(tripped)return;
    tripped=true;atLoss=f.router.calls.length;a.setRenew('ended');
    await new Promise(resolve=>{if(signal?.aborted)resolve();signal?.addEventListener('abort',resolve,{once:true});setTimeout(resolve,5000);});
    abortedInFlight=signal?.aborted===true;
  }},{coverageMarginMs:50,recoveryRetryMs:20,recoveryPollMs:5},{ttlMs:600,renewMs:100});
  a=f.a;
  const {manager,router}=f;
  assert.equal((await launch(manager.calibration,'synthetic',{promptBudgetSeconds:120})).status,202);
  const job=await settled(manager);
  assert.equal(abortedInFlight,true,'the stream carried the loss signal');
  assert.notEqual(job.status,'passed');
  const after=atLoss;
  a.setRenew('ok');
  assert.ok(await (async()=>{for(let i=0;i<500;i++){if(!manager.maintenanceHeld())return true;await pause(10);}return false;})(),'recovered');
  assert.ok(router.calls.slice(after).includes('/models')||router.calls.length>after,'the recovery checked the engine');
  assert.equal(router.status.synthetic,'unloaded','the engine is idle before chat resumes');
  assert.equal(fs.readFileSync(f.ini,'utf8'),f.original,'the recovery restored the original profile');
  manager.enterInference()();
});


test('calibration tokenization and both completion probes use only the lane credential', async t => {
  const calls = [];
  const admin = 'synthetic-admin-0001';
  const user = 'synthetic-user-0001';
  const gate = { adminHeaders: () => ({ 'X-Noevia-Gate-Admin': admin }), hasAdmin: () => true };
  const { manager } = fixture(t, {
    managerExtra: { gate, gateAdminToken: admin, gateAgentToken: admin, gateUserToken: user },
    onRequest: (url, options, streaming = false) => calls.push({ path: url.pathname, headers: options.headers, streaming }),
  });
  assert.equal((await launch(manager.calibration, 'synthetic')).status, 202);
  assert.equal((await finished(manager)).status, 'passed');
  const probes = calls.filter(call => ['/tokenize', '/v1/chat/completions'].includes(call.path));
  assert.ok(probes.some(call => call.path === '/tokenize'));
  assert.ok(probes.some(call => call.path === '/v1/chat/completions' && !call.streaming));
  assert.ok(probes.some(call => call.streaming));
  for (const { headers } of probes) {
    assert.equal(headers['X-Noevia-Class'], 'background');
    assert.equal(headers['X-Noevia-Class-Token'], user);
    assert.equal(headers['X-Noevia-Gate-Admin'], undefined);
  }
});
