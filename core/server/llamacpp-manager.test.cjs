'use strict';
const test = require('node:test'), assert = require('node:assert/strict');
const {createModelManager}=require('./model-manager.cjs');
const {resolveRuntimeLimit}=require('./chat-context.cjs');
const {fakeGate,gateRefusal}=require('./fixtures/fake-inference-gate.cjs');
function fixture(){
 const calls=[];let loaded=false;
 const manager=createModelManager({gate:fakeGate(),fetchStream:async()=>({ok:false}),kind:'llamacpp',baseUrl:'http://synthetic-router/v1/',apiKey:'fixture-key',fetchJson:async(url,options)=>{
  calls.push({url,options});const path=new URL(url).pathname;
  if(path==='/models/load')loaded=true;
  return {ok:true,status:200,body:path==='/models'?{data:[{id:'fixture/model:Q8_0',status:{value:loaded?'loaded':'unloaded'},meta:{n_ctx_train:262144}}]}:path==='/props'?{default_generation_settings:{n_ctx:32768},total_slots:4}:{success:true}};
 }});return{manager,calls};
}
test('native model lifecycle uses router endpoints and model keys',async()=>{
 const {manager,calls}=fixture();await manager.load('fixture/model:Q8_0');await manager.unload('fixture/model:Q8_0');
 const loadCall=calls.find(c=>c.url.endsWith('/models/load')),unloadCall=calls.find(c=>c.url.endsWith('/models/unload'));
 assert.equal(loadCall.url,'http://synthetic-router/models/load');assert.deepEqual(JSON.parse(loadCall.options.body),{model:'fixture/model:Q8_0'});
 assert.equal(unloadCall.url,'http://synthetic-router/models/unload');assert.equal(loadCall.options.headers.Authorization,'Bearer fixture-key');
 assert.equal((await manager.load('fixture/model',{save_options:true})).status,501);
});
test('cold model loads before live allocation check; architecture maximum is not used',async()=>{
 const {manager,calls}=fixture();const value=await resolveRuntimeLimit({manager,model:'fixture/model:Q8_0'});
 assert.equal(value.limit,32768);assert.ok(calls.some(c=>c.url.endsWith('/models/load')));
 for(const c of calls.filter(c=>c.url.includes('/props')))assert.equal(new URL(c.url).searchParams.get('autoload'),'false');
});
test('model polling does not load cold models or invent unsupported telemetry',async()=>{
 const {manager,calls}=fixture();await manager.listModels();const health=await manager.health();assert.deepEqual(health.body.all_models_loaded,[]);
 assert.ok(calls.every(c=>c.url.endsWith('/models')));assert.equal((await manager.systemStats()).ok,false);assert.equal((await manager.stats()).body.output_tokens_total,null);
});
test('native cache downloads and deletes use router identities',async()=>{
 const {manager,calls}=fixture();await manager.pull({checkpoint:'fixture/model:Q8_0'});await manager.deleteModel('fixture/model:Q8_0');
 assert.equal(calls[0].url,'http://synthetic-router/models');assert.equal(calls[0].options.method,'POST');
 assert.equal(new URL(calls[1].url).searchParams.get('model'),'fixture/model:Q8_0');assert.equal(calls[1].options.method,'DELETE');
 const count=calls.length;assert.equal((await manager.pull({checkpoint:'https://untrusted.invalid/file'})).status,400);assert.equal(calls.length,count);
});

test('public variant discovery excludes projectors, ambiguous quants and incomplete splits',async()=>{
 const {variants}=require('./llamacpp-variants.cjs');let options;
 const files=[['model-Q8_0.gguf',100],['mmproj-F16.gguf',20],['a-Q4_K_M.gguf',30],['b-Q4_K_M.gguf',40],['model-Q5_K_M-00001-of-00002.gguf',50],['model-IQ4_XS-00001-of-00002.gguf',70],['model-IQ4_XS-00002-of-00002.gguf',80]];
 const r=await variants('synthetic/model',async(url,opts)=>{options=opts;assert.ok(url.startsWith('https://huggingface.co/api/models/'));return {ok:true,body:{siblings:files.map(([rfilename,size])=>({rfilename,lfs:{size}}))}};});
 assert.deepEqual(r.body.variants.map(v=>v.name),['IQ4_XS','Q8_0']);assert.equal(r.body.variants[0].size_bytes,150);assert.deepEqual(options,{});
});
test('native metrics preserve unknown values and use actual speculative counters',()=>{
 const {parseMetrics,summarize}=require('./llamacpp-metrics.cjs');
 const values=parseMetrics('llamacpp:tokens_predicted_total 20\nllamacpp:spec_decode_num_draft_tokens_total 10\nllamacpp:spec_decode_num_accepted_tokens_total 6\nllamacpp:predicted_tokens_seconds NaN');
 const result=summarize([{model:'synthetic',values}]);assert.equal(result.output_tokens_total,20);assert.equal(result.tokens_per_second,null);assert.equal(result.mtp[0].rate,.6);assert.equal(result.input_tokens_total,null);
});
test('download tracking distinguishes completion, failure, unknown and restart',t=>{
 const fs=require('node:fs'),os=require('node:os'),path=require('node:path');
 const {createDownloadTracker}=require('./llamacpp-downloads.cjs');
 const dir=fs.mkdtempSync(path.join(os.tmpdir(),'native-downloads-'));t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));
 const config={base:'http://synthetic',headers:()=>({}),file:path.join(dir,'jobs.json'),fetchStream:async()=>({ok:false})};
 const tracker=createDownloadTracker(config);
 tracker.requested('synthetic/a:Q8_0');assert.equal(tracker.snapshot([])[0].status,'unknown');
 tracker.event({model:'synthetic/a:Q8_0',event:'download_failed'});assert.equal(tracker.snapshot([])[0].status,'failed');
 tracker.requested('synthetic/b:Q8_0');tracker.event({model:'synthetic/b:Q8_0',event:'download_finished'});assert.equal(tracker.snapshot([])[0].status,'completed');
 const restored=createDownloadTracker(config);assert.deepEqual(restored.snapshot([]).map(j=>j.status),['completed','failed']);
 tracker.requested('synthetic/c:Q8_0');assert.equal(tracker.snapshot([{id:'synthetic/c:Q8_0',source:'cache',status:{value:'unloaded'}}])[0].status,'completed');
 tracker.close();restored.close();
});
// #266: a metadata-import hook wired to onCompleted is best-effort by contract. Even when
// the hook itself throws synchronously or returns a rejected promise, the job the tracker
// just finished must stay 'completed' — a broken import must never make a finished download
// look unfinished — and it must fire exactly once per fresh completion, not on every snapshot.
test('onCompleted throwing or rejecting never reverts or re-marks a completed download',async t=>{
 const fs=require('node:fs'),os=require('node:os'),path=require('node:path');
 const {createDownloadTracker}=require('./llamacpp-downloads.cjs');
 const dir=fs.mkdtempSync(path.join(os.tmpdir(),'native-downloads-onCompleted-'));t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));
 const calls=[];
 const tracker=createDownloadTracker({base:'http://synthetic',headers:()=>({}),file:path.join(dir,'jobs.json'),fetchStream:async()=>({ok:false}),
  onCompleted:model=>{calls.push(model);throw Error('metadata source unavailable');}});
 tracker.requested('synthetic/a:Q8_0');
 tracker.event({model:'synthetic/a:Q8_0',event:'download_finished'});
 assert.equal(tracker.snapshot([])[0].status,'completed');
 assert.deepEqual(calls,['synthetic/a:Q8_0']);
 // A duplicate 'download_finished' (or any other update while already completed) is not a
 // fresh transition and must not re-fire the hook.
 tracker.event({model:'synthetic/a:Q8_0',event:'download_finished'});
 assert.equal(tracker.snapshot([])[0].status,'completed');
 assert.deepEqual(calls,['synthetic/a:Q8_0']);
 const rejecting=createDownloadTracker({base:'http://synthetic',headers:()=>({}),file:path.join(dir,'jobs2.json'),fetchStream:async()=>({ok:false}),
  onCompleted:()=>Promise.reject(Error('metadata source unavailable'))});
 rejecting.requested('synthetic/b:Q8_0');
 rejecting.event({model:'synthetic/b:Q8_0',event:'download_finished'});
 assert.equal(rejecting.snapshot([])[0].status,'completed');
 await new Promise(r=>setImmediate(r)); // let the rejected promise settle; must not surface as an unhandled rejection
 tracker.close();rejecting.close();
});

test('native launch acknowledgement is not readiness; failed asynchronous load rejects',async()=>{
 let listed=0;
 const manager=createModelManager({gate:fakeGate(),kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:async url=>({ok:true,status:200,body:url.endsWith('/models/load')?{success:true}:{data:[{id:'fixture',status:++listed===1?{value:'loading'}:{value:'unloaded',failed:true}}]}})});
 const result=await manager.load('fixture');assert.equal(result.ok,false);assert.equal(listed,2);
});

test('cancelling a pending native load stops waiting without unloading shared models',async()=>{
 const abort=new AbortController(),calls=[];
 const manager=createModelManager({gate:fakeGate(),kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:async url=>{calls.push(url);if(url.endsWith('/models'))abort.abort();return {ok:true,status:200,body:{data:[{id:'fixture',status:{value:'loading'}}]}};}});
 await assert.rejects(manager.load('fixture',{},abort.signal),{name:'AbortError'});assert.ok(!calls.some(c=>c.includes('unload')));
});

test('native loaded and cold capability labels use effective flags without leaking argv',async()=>{
 const data=['loaded','unloaded'].flatMap(value=>[
  {id:'opaque-embedding-'+value,status:{value,args:['--embeddings','--model','/private/weights.gguf','--api-key','PRIVATE-CANARY']}},
  {id:'opaque-ranker-'+value,status:{value,args:['--reranking']}},
  {id:'nomic-name-is-not-a-capability-'+value,status:{value,args:['--model','/models/embedding.gguf']},architecture:{input_modalities:['text','image']}},
 ]);
 const manager=createModelManager({gate:fakeGate(),kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:async()=>({ok:true,status:200,body:{data}})});
 const rows=(await manager.listModels()).body.data;
 assert.deepEqual(rows.map(m=>m.id),data.map(m=>m.id));
 for(let i=0;i<rows.length;i+=3){assert.deepEqual(rows[i].labels,['embeddings']);assert.deepEqual(rows[i+1].labels,['reranking']);assert.deepEqual(rows[i+2].labels,['vision']);}
 assert.doesNotMatch(JSON.stringify(rows),/PRIVATE-CANARY|private\/weights|status.*args/);
});
test('qualification evidence is tied to the live configuration and goes stale when it changes',async()=>{
 const fs=require('node:fs'),os=require('node:os'),path=require('node:path');
 const root=fs.mkdtempSync(path.join(os.tmpdir(),'noevia-evidence-mgr-'));
 try{
  const models=path.join(root,'models'),ev=path.join(root,'evidence');fs.mkdirSync(path.join(models,'fx'),{recursive:true});
  fs.writeFileSync(path.join(models,'fx','fx.gguf'),Buffer.alloc(2048,7));
  const ini=path.join(root,'models.ini');
  fs.writeFileSync(ini,'version = 1\n\n[fx]\nmodel = /models/fx/fx.gguf\nctx-size = 8192\n');
  const manager=createModelManager({gate:fakeGate(),kind:'llamacpp',baseUrl:'http://synthetic-router/v1/',presetPath:ini,evidenceDir:ev,autoconfig:{modelsPath:models},fetchStream:async()=>({ok:false}),
   fetchJson:async(url)=>{const p=new URL(url).pathname;return {ok:true,status:200,body:p==='/models'?{data:[{id:'fx',status:{value:'unloaded',args:[]}}]}:p==='/props'?{build_info:'b-synthetic'}:{}};}});
  const unverified=(await manager.evidence('fx')).body;
  assert.equal(unverified.categories.find(c=>c.category==='context_capacity').state,'unverified');
  assert.deepEqual(unverified.samplingRecommendation,{state:'unverified',values:null,source:null,provenance:null,limitations:[]});
  assert.equal(unverified.samplingPlan.tier,'preset','no source and no family: task preset fallback');assert.equal(unverified.samplingPlan.sourceId,'task-preset');assert.deepEqual(unverified.samplingPlan.values,{});
  const artifact=require('./evidence.cjs').fileFingerprint(path.join(models,'fx','fx.gguf'));
  require('./evidence.cjs').createStore(ev).append({model:'fx',category:'external_sampling_config',result:'reported',
    identityHash:require('./model-evidence-import.cjs').artifactIdentityHash(artifact),value:{temperature:0.7,top_p:0.9},
    provenance:{sourceUrl:'https://huggingface.co/acme/fx/resolve/'+'a'.repeat(40)+'/generation_config.json',revision:'a'.repeat(40),retrievedAt:1000},
    limitations:['Source-reported, not measured locally']});
  const reported=(await manager.evidence('fx')).body.samplingRecommendation;
  assert.equal(reported.state,'reported');
  assert.deepEqual(reported.values,{temperature:0.7,top_p:0.9});
  assert.equal(reported.source,'generation_config.json');
  const plan=(await manager.evidence('fx')).body.samplingPlan;
  assert.equal(plan.tier,'model-card');assert.deepEqual(plan.values,{temperature:0.7,top_p:0.9});assert.equal(plan.provenance.revision,'a'.repeat(40));
  // #2210: the Rust front writes the store (under the live identity); this plays its part.
  const filed=async(rec)=>require('./evidence.cjs').createStore(ev).append({model:'fx',identityHash:(await manager.evidence('fx')).body.identityHash,...rec});
  await filed({category:'context_capacity',result:'passed',value:{ctx:8192},suite:{name:'native-calibration',version:1},source:'calibration'});
  const verified=(await manager.evidence('fx')).body.categories.find(c=>c.category==='context_capacity');
  assert.equal(verified.state,'verified');assert.equal(verified.value.ctx,8192);
  assert.deepEqual(verified.limitationKeys,[],'no limitations, no keys');
  await filed({category:'vision',result:'passed',value:null,suite:{name:'vision-probe',version:1},source:'probe',limitations:['1×1 image accepted; not an accuracy test','A new sentence nobody translated']});
  const vision=(await manager.evidence('fx')).body.categories.find(c=>c.category==='vision');
  assert.deepEqual(vision.limitations,['1×1 image accepted; not an accuracy test','A new sentence nobody translated'],'the English sentences stay for older clients');
  assert.deepEqual(JSON.parse(JSON.stringify(vision.limitationKeys)),[{id:'vision-probe',params:{}},null],'#598: a stable id beside each known sentence, null for the rest');
  assert.ok(!fs.readFileSync(path.join(ev,'evidence.jsonl'),'utf8').includes('synthetic-router'),'raw endpoint must not be stored');
  fs.writeFileSync(ini,'version = 1\n\n[fx]\nmodel = /models/fx/fx.gguf\nctx-size = 16384\n');
  assert.equal((await manager.evidence('fx')).body.categories.find(c=>c.category==='context_capacity').state,'stale','preset change');
  fs.writeFileSync(ini,'version = 1\n\n[fx]\nmodel = /models/fx/fx.gguf\nctx-size = 8192\n');
  assert.equal((await manager.evidence('fx')).body.categories.find(c=>c.category==='context_capacity').state,'verified','restored preset matches again');
  fs.writeFileSync(path.join(models,'fx','fx.gguf'),Buffer.alloc(4096,9));
  assert.equal((await manager.evidence('fx')).body.categories.find(c=>c.category==='context_capacity').state,'stale','replaced artifact');
  const stale=(await manager.evidence('fx')).body.samplingRecommendation;
  assert.equal(stale.state,'stale');assert.equal(stale.values,null,'old artifact recommendation is never offered as current');
  assert.equal((await manager.evidence('fx')).body.samplingPlan.tier,'preset','a stale source claim is not the plan');
  fs.rmSync(path.join(models,'fx','fx.gguf'));
  assert.equal((await manager.evidence('fx')).body.categories.find(c=>c.category==='context_capacity').state,'unavailable','missing file');
 }finally{fs.rmSync(root,{recursive:true,force:true});}
});

// removeModel (#302 follow-up): unload and delete inside a single mutate() gate, with the
// delete retried once (after one more unload attempt) if the router refuses it the first time.
test('removeModel unloads then deletes as one call, and reports unloaded:true on success',async()=>{
 const calls=[];
 const manager=createModelManager({gate:fakeGate(),fetchStream:async()=>({ok:false}),kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:async(url,options)=>{
  const path=new URL(url).pathname;calls.push(`${options?.method||'GET'} ${path}`);
  if(path==='/models/unload')return {ok:true,status:200,body:{success:true}};
  if(path==='/models'&&options?.method==='DELETE')return {ok:true,status:200,body:{deleted:true}};
  return {ok:true,status:200,body:{}};
 }});
 const r=await manager.removeModel('gone');
 assert.equal(r.ok,true);assert.equal(r.unloaded,true);
 assert.deepEqual(calls,['POST /models/unload','DELETE /models'],'unload happens before delete, exactly once each on the happy path');
});

test('removeModel retries the unload once, then retries the delete, if the first delete is refused',async()=>{
 const calls=[];let deleteAttempts=0;
 const manager=createModelManager({gate:fakeGate(),fetchStream:async()=>({ok:false}),kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:async(url,options)=>{
  const path=new URL(url).pathname;calls.push(`${options?.method||'GET'} ${path}`);
  if(path==='/models/unload')return {ok:true,status:200,body:{success:true}};
  if(path==='/models'&&options?.method==='DELETE'){deleteAttempts+=1;return deleteAttempts===1?{ok:false,status:409,body:{error:'busy'}}:{ok:true,status:200,body:{deleted:true}};}
  return {ok:true,status:200,body:{}};
 }});
 const r=await manager.removeModel('busy-model');
 assert.equal(r.ok,true);assert.equal(deleteAttempts,2);
 assert.deepEqual(calls,['POST /models/unload','DELETE /models','POST /models/unload','DELETE /models'],'a refused delete gets one more unload+delete attempt, inside the same mutate() gate');
});

test('removeModel gives up after the retry and still reports whether anything actually unloaded',async()=>{
 const manager=createModelManager({gate:fakeGate(),fetchStream:async()=>({ok:false}),kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:async(url,options)=>{
  const path=new URL(url).pathname;
  if(path==='/models/unload')return {ok:false,status:404,body:{error:'not loaded'}};
  if(path==='/models'&&options?.method==='DELETE')return {ok:false,status:409,body:{error:'still busy'}};
  return {ok:true,status:200,body:{}};
 }});
 const r=await manager.removeModel('stuck-model');
 assert.equal(r.ok,false);assert.equal(r.status,409);assert.equal(r.unloaded,false,'the manager never reported a successful unload, on either attempt');
});

test('forgetIdentity drops a cached identity without needing a live request',async()=>{
 const manager=createModelManager({gate:fakeGate(),fetchStream:async()=>({ok:false}),kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:async()=>({ok:true,status:200,body:{}})});
 assert.doesNotThrow(()=>manager.forgetIdentity('whatever-not-cached'));
});

// noevia#2115, #2117: the inference gate decides which chat model runs; this manager no longer evicts anything.
const routerFake=(state,calls,{answer}={})=>async(url,options={})=>{
 const route=new URL(url).pathname,body=options.body?JSON.parse(options.body):{};
 calls.push({route,method:options.method||'GET',body,lease:options.headers?.['X-Noevia-Lease']||null,admin:options.headers?.['X-Noevia-Gate-Admin']||null});
 const custom=answer?.(route,body,options);if(custom)return custom;
 if(route==='/models/load'){for(const id of Object.keys(state))if(state[id]==='loaded')state[id]='unloaded';state[body.model]='loaded';}
 if(route==='/models/unload')state[body.model]='unloaded';
 return {ok:true,status:200,body:route==='/models'?{data:Object.entries(state).map(([id,value])=>({id,status:{value}}))}:{success:true}};
};
const tick=()=>new Promise(resolve=>setImmediate(resolve));

test('noevia#2115: a load waits for its own lease, carries it and gives it back; it never unloads another model',async()=>{
 const gate=fakeGate({hold:true}),calls=[],state={'chat-a':'loaded','chat-b':'unloaded'};
 const manager=createModelManager({gate,kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:routerFake(state,calls)});
 const loading=manager.load('chat-b');
 await tick();
 assert.deepEqual(calls,[],'nothing reaches the router while the lease waits');
 assert.equal(manager.inferenceBusy(0),true,'a lease being waited for makes the engine busy (an optional title skips)');
 assert.equal(gate.grant(),true);
 assert.equal((await loading).ok,true);
 const load=calls.find(c=>c.route==='/models/load');
 assert.equal(load.body.model,'chat-b');assert.match(load.lease,/^[0-9a-f]{32}$/);
 assert.ok(!calls.some(c=>c.route==='/models/unload'),'the switch is the gate\'s; nothing here unloads the other model');
 assert.deepEqual(gate.log.acquired,['chat-b']);assert.deepEqual(gate.log.released,['chat-b'],'the load\'s own lease is given back');
 assert.equal(manager.inferenceBusy(0),false);
});

test('noevia#2115: a turn\'s explicit load runs under the turn\'s lease and leaves it held',async()=>{
 const gate=fakeGate(),calls=[],state={'chat-b':'unloaded'};
 const manager=createModelManager({gate,kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:routerFake(state,calls)});
 const lease=await manager.acquireLease('chat-b');
 assert.equal((await manager.load('chat-b',{},undefined,{lease})).ok,true);
 assert.equal(calls.find(c=>c.route==='/models/load').lease,lease.token);
 assert.deepEqual(gate.log.acquired,['chat-b'],'no second lease');assert.deepEqual(gate.log.released,[],'the turn gives it back, not the load');
 const value=await resolveRuntimeLimit({manager,model:'chat-b',lease});
 assert.ok(value.limit>0);assert.deepEqual(gate.log.acquired,['chat-b']);
});

test('noevia#2115: a refusal from the gate fails the load with its code and loads nothing',async()=>{
 const refuse={code:'engine_switch_stuck',status:503,retryable:true,message:'The local model engine is still releasing the previous model. Try again shortly.'};
 const calls=[],manager=createModelManager({gate:fakeGate({refuse}),kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:routerFake({beta:'unloaded'},calls)});
 const r=await manager.load('beta');
 assert.equal(r.ok,false);assert.equal(r.status,503);assert.deepEqual(r.body,{error:refuse.message,code:'engine_switch_stuck',retryable:true});
 assert.deepEqual(calls,[]);
 await assert.rejects(manager.acquireLease('beta'),e=>e.name==='GateError'&&e.code==='engine_switch_stuck'&&e.retryable===true&&e.publicMessage===refuse.message);
 // A refusal the gate answers to the load request itself (a lease that ended meanwhile) is passed on the same way.
 const late=createModelManager({gate:fakeGate(),kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:routerFake({beta:'unloaded'},[],{answer:route=>route==='/models/load'?gateRefusal(503,'inference_queue_timeout','Another chat was still using the local model. Try again when it has finished.',true):null})});
 const lateResult=await late.load('beta');
 assert.equal(lateResult.status,503);assert.equal(lateResult.body.code,'inference_queue_timeout');assert.equal(lateResult.body.retryable,true);
});

test('noevia#2115: a load waiting for its lease observes cancellation and loads nothing',async()=>{
 const gate=fakeGate({hold:true}),calls=[];
 const manager=createModelManager({gate,kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:routerFake({beta:'unloaded'},calls)});
 const controller=new AbortController();
 const waiting=manager.load('beta',{},controller.signal);
 await tick();
 controller.abort();
 await assert.rejects(waiting,{name:'AbortError'});
 assert.deepEqual(gate.log.aborted,['beta'],'the wait left the gate\'s queue');assert.deepEqual(calls,[]);
 assert.equal(manager.inferenceBusy(0),false);
});

test('noevia#2115: the gate\'s refusal to unload a model in use reaches the caller; unloading it anyway needs the admin token',async()=>{
 const answer=(route,body,options)=>route==='/models/unload'&&!(body.force===true&&options.headers?.['X-Noevia-Gate-Admin'])?gateRefusal(409,'model_in_use','The model is answering a request. Unload it when it is idle, or unload it anyway as an admin.',true):null;
 const calls=[],plain=createModelManager({gate:fakeGate(),kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:routerFake({alpha:'loaded'},calls,{answer})});
 const refused=await plain.unload('alpha');
 assert.equal(refused.status,409);assert.equal(refused.body.error.code,'model_in_use');
 assert.equal(plain.gateAdmin(),false);
 const noAdmin=await plain.unloadAnyway('alpha');
 assert.equal(noAdmin.status,403);assert.equal(noAdmin.body.code,'admin_required');
 assert.equal(calls.filter(c=>c.route==='/models/unload').length,1,'nothing is sent without the admin token');
 // The memory watchdog without the token: a plain unload, which the gate refuses for a model in use.
 assert.equal((await plain.emergencyUnload('alpha')).status,409);
 assert.deepEqual(calls.at(-1).body,{model:'alpha'});
 const adminCalls=[],admin=createModelManager({gate:fakeGate({admin:'synthetic-admin-0001'}),kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:routerFake({alpha:'loaded'},adminCalls,{answer})});
 assert.equal(admin.gateAdmin(),true);
 assert.equal((await admin.unload('alpha')).status,409,'a plain unload stays refused with a token configured');
 assert.equal((await admin.unloadAnyway('alpha')).ok,true);
 assert.deepEqual(adminCalls.at(-1).body,{model:'alpha',force:true});assert.equal(adminCalls.at(-1).admin,'synthetic-admin-0001');
 assert.equal((await admin.emergencyUnload('alpha')).ok,true);
 assert.deepEqual(adminCalls.at(-1).body,{model:'alpha',force:true});assert.equal(adminCalls.at(-1).admin,'synthetic-admin-0001');
});

test('noevia#2115: nothing here evicts: a switch with another model loaded sends no unload, and a refused load disturbs nothing',async()=>{
 // The deleted local eviction unloaded the loaded model to make room. Now the router sees a load of the new model
 // under a lease and nothing else; the gate decides when the old one goes.
 const gate=fakeGate(),calls=[],state={'chat-a':'loaded','chat-b':'unloaded','chat-big':'unloaded'};
 const manager=createModelManager({gate,kind:'llamacpp',baseUrl:'http://synthetic',inferenceBudget:{budgetGib:()=>64},fetchJson:routerFake(state,calls)});
 manager.quarantine('chat-big',64);
 const refused=await manager.load('chat-big');
 assert.equal(refused.ok,false);assert.equal(refused.status,409);assert.equal(refused.body.code,'inference_budget_unloaded');
 await assert.rejects(manager.acquireLease('chat-big'),e=>e.status===409&&e.code==='inference_budget_unloaded');
 assert.deepEqual(gate.log.acquired,[],'a model over the budget never takes a lease');
 assert.deepEqual(calls.filter(c=>c.route==='/models/load'||c.route==='/models/unload'),[],'nothing was loaded or unloaded');
 assert.equal(state['chat-a'],'loaded','the model in use stays');
 assert.equal((await manager.load('chat-b')).ok,true);
 assert.deepEqual(calls.filter(c=>c.route==='/models/unload'),[],'a switch asks the router to load only');
 assert.deepEqual(calls.filter(c=>c.route==='/models/load').map(c=>c.body.model),['chat-b']);
});

test('noevia#2115: a shutdown gives back the gate leases still held, with the options it was given',async()=>{
 const asked=[];
 const gate={...fakeGate(),releaseAll:async options=>{asked.push(options);return 2;}};
 const manager=createModelManager({gate,kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:routerFake({},[])});
 assert.equal(await manager.releaseLeases({timeoutMs:2000}),2);
 assert.deepEqual(asked,[{timeoutMs:2000}]);
 // A gate without the call (a test double) has nothing to give back.
 const bare=createModelManager({gate:fakeGate(),kind:'llamacpp',baseUrl:'http://synthetic',fetchJson:routerFake({},[])});
 assert.equal(await bare.releaseLeases(),0);
});
test('#2210: a non-reported record carries the identity it was measured on and the time; a reported one does not',async()=>{
 const fs=require('node:fs'),os=require('node:os'),path=require('node:path');
 const root=fs.mkdtempSync(path.join(os.tmpdir(),'noevia-evidence-carry-'));
 try{
  const models=path.join(root,'models'),ev=path.join(root,'evidence-0123');fs.mkdirSync(path.join(models,'fx'),{recursive:true});
  fs.writeFileSync(path.join(models,'fx','fx.gguf'),Buffer.alloc(2048,7));
  fs.writeFileSync(path.join(models,'fx','draft.gguf'),Buffer.alloc(1024,3));
  const ini=path.join(root,'models.ini');
  fs.writeFileSync(ini,'version = 1\n\n[fx]\nmodel = /models/fx/fx.gguf\nspec-type = draft-mtp\nspec-draft-model = /models/fx/draft.gguf\n');
  let props=0;
  const manager=createModelManager({gate:fakeGate(),kind:'llamacpp',baseUrl:'http://synthetic-router/v1/',presetPath:ini,evidenceDir:ev,autoconfig:{modelsPath:models},fetchStream:async()=>({ok:false}),
   fetchJson:async(url)=>{const p=new URL(url).pathname;if(p==='/props')props++;return {ok:true,status:200,body:p==='/models'?{data:[{id:'fx',status:{value:'unloaded',args:[]}}]}:p==='/props'?{build_info:'b-synthetic'}:{}};}});
  const inboxDir=require('./evidence-inbox.cjs').inboxDirFor(ev);
  const read=name=>JSON.parse(fs.readFileSync(path.join(inboxDir,name),'utf8'));
  const before=Date.now();
  const passed=await manager.recordEvidence('fx',{category:'vision',result:'passed',value:null,suite:{name:'s',version:1},source:'recheck',limitations:[]});
  const entry=read(passed);
  assert.equal(entry.identityHash,(await manager.evidence('fx')).body.identityHash);
  assert.ok(entry.at>=before&&entry.at<=Date.now());
  // Taken when recorded: a preset change afterwards does not change what the queued entry carries.
  fs.writeFileSync(ini,'version = 1\n\n[fx]\nmodel = /models/fx/fx.gguf\nspec-type = draft-mtp\nctx-size = 4096\n');
  const again=read(await manager.recordEvidence('fx',{category:'vision',result:'failed',value:null,suite:{name:'s',version:1},source:'recheck',limitations:[]}));
  assert.notEqual(again.identityHash,entry.identityHash);
  assert.equal(read(passed).identityHash,entry.identityHash);
  // The draft file enters the identity through its own line (#2215).
  fs.writeFileSync(ini,'version = 1\n\n[fx]\nmodel = /models/fx/fx.gguf\nspec-type = draft-mtp\nspec-draft-model = /models/fx/draft.gguf\n');
  const drafted=(await manager.evidence('fx')).body.identityHash;
  fs.writeFileSync(path.join(models,'fx','draft.gguf'),Buffer.alloc(4096,9));
  assert.notEqual((await manager.evidence('fx')).body.identityHash,drafted,'a replaced draft file is a new identity');
  const asked=props;
  const reported=read(await manager.recordEvidence('fx',{category:'throughput',result:'reported',value:{rate:5},suite:{name:'s',version:1},source:'chat',limitations:[]}));
  assert.equal(reported.identityHash,undefined);assert.equal(reported.at,undefined);
  assert.equal(props,asked,'a rate asks the router nothing');
  assert.equal(await manager.recordEvidence('gone',{category:'vision',result:'passed',value:null,suite:{name:'s',version:1},source:'recheck',limitations:[]}),null,'no identity: not queued');
 }finally{fs.rmSync(root,{recursive:true,force:true});}
});
test('#2215: Node\'s identity for a preset with a draft model is the hash noevia-rs\'s replay case expects',async()=>{
 const fs=require('node:fs'),os=require('node:os'),path=require('node:path');
 const root=fs.mkdtempSync(path.join(os.tmpdir(),'noevia-draft-pin-'));
 try{
  const models=path.join(root,'models');fs.mkdirSync(path.join(models,'fx'),{recursive:true});
  // noevia-rs tests/fixtures/model-maint/evidence-cases.json, "a speculative draft model in the preset".
  for(const [f,n,b] of [['fx.gguf',2048,7],['draft.gguf',512,9]]){fs.writeFileSync(path.join(models,'fx',f),Buffer.alloc(n,b));fs.utimesSync(path.join(models,'fx',f),1700000000,1700000000);}
  const ini=path.join(root,'models.ini');
  fs.writeFileSync(ini,'version = 1\n\n[fx]\nmodel = /models/fx/fx.gguf\nctx-size = 8192\nspec-type = draft-simple\nspec-draft-model = /models/fx/draft.gguf\n');
  const manager=createModelManager({gate:fakeGate(),kind:'llamacpp',baseUrl:'http://127.0.0.1:18517/v1',presetPath:ini,evidenceDir:path.join(root,'evidence-0'),autoconfig:{modelsPath:models},fetchStream:async()=>({ok:false}),
   fetchJson:async(url)=>{const p=new URL(url).pathname;return {ok:true,status:200,body:p==='/models'?{data:[{id:'fx',status:{value:'unloaded',preset:'p',args:['--model','/models/fx/fx.gguf']}}]}:p==='/props'?{build_info:"b-synthetic"}:{}};}});
  assert.equal((await manager.evidence('fx')).body.identityHash,'020672eed05cd79afff0a83eb80abfcfb682271e57a2a7585caf35736c02a9d7');
 }finally{fs.rmSync(root,{recursive:true,force:true});}
});

test('live metrics parse all 4 timer-neutral fields and reject bad values (#3621)', () => {
 const {parseMetrics,summarize,summarizeLive}=require('./llamacpp-metrics.cjs');
 const parsed=parseMetrics(
  '# HELP llamacpp:requests_prompt active prompt slots\n'+
  '# TYPE llamacpp:requests_prompt gauge\n'+
  'llamacpp:requests_prompt 1\n'+
  'llamacpp:requests_generating 2\n'+
  'llamacpp:tokens_predicted_live_total 42\n'+
  'llamacpp:predicted_tokens_seconds_live 42.5\n'
 );
 assert.deepEqual(parsed,{
  requests_prompt:1,
  requests_generating:2,
  tokens_predicted_live_total:42,
  predicted_tokens_seconds_live:42.5,
 });
 assert.deepEqual(
  parseMetrics('llamacpp:predicted_tokens_seconds_live NaN\nllamacpp:requests_prompt -1\nllamacpp:requests_generating Infinity\nllamacpp:tokens_predicted_live_total -Infinity\n'),
  {}
 );

 // Prompt phase
 assert.deepEqual(
  summarizeLive(parseMetrics('llamacpp:requests_processing 1\nllamacpp:requests_prompt 1\nllamacpp:requests_generating 0\nllamacpp:predicted_tokens_seconds_live 0\n')),
  {state:'busy',phase:'prompt',tokens_per_second:null,requests_prompt:1,requests_generating:0,tokens_predicted_live_total:null}
 );
 // Generating phase with live tok/s
 assert.deepEqual(
  summarizeLive(parseMetrics('llamacpp:requests_processing 1\nllamacpp:requests_prompt 0\nllamacpp:requests_generating 1\nllamacpp:tokens_predicted_live_total 10\nllamacpp:predicted_tokens_seconds_live 42.5\n')),
  {state:'busy',phase:'generating',tokens_per_second:42.5,requests_prompt:0,requests_generating:1,tokens_predicted_live_total:10}
 );
 // Mixed prompt + generating -> generating
 assert.deepEqual(
  summarizeLive(parseMetrics('llamacpp:requests_processing 2\nllamacpp:requests_prompt 1\nllamacpp:requests_generating 1\nllamacpp:predicted_tokens_seconds_live 88.25\n')),
  {state:'busy',phase:'generating',tokens_per_second:88.25,requests_prompt:1,requests_generating:1,tokens_predicted_live_total:null}
 );
 // Idle
 assert.deepEqual(
  summarizeLive(parseMetrics('llamacpp:requests_processing 0\nllamacpp:requests_prompt 0\nllamacpp:requests_generating 0\nllamacpp:predicted_tokens_seconds_live 0\n')),
  {state:'idle',phase:null,tokens_per_second:null,requests_prompt:0,requests_generating:0,tokens_predicted_live_total:null}
 );
 // Legacy fallback (new metrics absent)
 assert.deepEqual(
  summarizeLive(parseMetrics('llamacpp:requests_processing 1\n')),
  {state:'busy',phase:null,tokens_per_second:null,requests_prompt:null,requests_generating:null,tokens_predicted_live_total:null}
 );
 assert.equal(summarizeLive({predicted_tokens_seconds_live:10}),null);

 // Live counter delta fallback while generating when gauge is 0, NaN, or missing
 const delta=summarizeLive(
  {requests_generating:1,tokens_predicted_live_total:150,predicted_tokens_seconds_live:0},
  {tokens:100,atMs:1000},
  3000
 );
 assert.equal(delta.tokens_per_second,25);
 assert.equal(
  summarizeLive({requests_generating:1,tokens_predicted_live_total:150,predicted_tokens_seconds_live:Number.NaN},{tokens:100,atMs:1000},3000).tokens_per_second,
  25
 );
 // Stale delta or counter reset -> null
 assert.equal(
  summarizeLive({requests_generating:1,tokens_predicted_live_total:150},{tokens:100,atMs:1000},7000).tokens_per_second,
  null
 );
 assert.equal(
  summarizeLive({requests_generating:1,tokens_predicted_live_total:5},{tokens:100,atMs:1000},2000).tokens_per_second,
  null
 );

 // summarize() stays backward-compatible for legacy rows and adds live fields when present
 const legacy=summarize([{model:'old',values:parseMetrics('llamacpp:tokens_predicted_total 20\n')}]);
 assert.equal('phase' in legacy,false);
 assert.equal('predicted_tokens_seconds_live' in legacy,false);
 const live=summarize([
  {model:'a',values:{requests_prompt:1,requests_generating:0,tokens_predicted_live_total:10,predicted_tokens_seconds_live:0}},
  {model:'b',values:{requests_prompt:0,requests_generating:1,tokens_predicted_live_total:25,predicted_tokens_seconds_live:42.5}},
 ]);
 assert.equal(live.requests_prompt,1);
 assert.equal(live.requests_generating,1);
 assert.equal(live.tokens_predicted_live_total,35);
 assert.equal(live.predicted_tokens_seconds_live,42.5);
 assert.equal(live.phase,'generating');
});


test('maintenance requests select a lane or admin credential while chat and reads omit both', async () => {
  const admin = 'synthetic-admin-0001';
  const agent = 'synthetic-agent-0001';
  for (const configured of [false, true]) {
    const calls = [];
    const fetchJson = routerFake({ alpha: 'unloaded' }, calls);
    const manager = createModelManager({
      kind: 'llamacpp', baseUrl: 'http://synthetic', gate: fakeGate(configured ? { admin } : {}),
      gateAdminToken: configured ? admin : null, gateAgentToken: configured ? agent : null, gateUserToken: null,
      fetchJson: (url, options) => {
        const reply = fetchJson(url, options);
        Object.assign(calls.at(-1), { lane: options.headers['X-Noevia-Class-Token'], path: new URL(url).pathname + new URL(url).search });
        return reply;
      },
    });
    assert.equal((await manager.load('alpha')).ok, true);
    assert.equal((await manager.emergencyUnload('alpha')).ok, true);
    assert.equal((await manager.deleteModel('alpha')).ok, true);
    assert.equal((await manager.removeModel('alpha')).ok, true);
    await manager.request('/models?reload=1');
    await manager.request('/v1/chat/completions', { method: 'POST', body: '{}' });
    await manager.request('/v1/embeddings', { method: 'POST', body: '{}' });

    const deletes = calls.filter(call => call.method === 'DELETE');
    assert.equal(deletes.length, 2);
    assert.deepEqual(deletes.map(call => call.admin), Array(2).fill(configured ? admin : null));
    const routines = calls.filter(call => call.route === '/models/load' ||
      (call.route === '/models/unload' && !call.body.force) || call.path === '/models?reload=1');
    assert.ok(routines.some(call => call.route === '/models/unload'));
    assert.ok(routines.some(call => call.path === '/models?reload=1'));
    assert.ok(routines.every(call => call.admin === null && call.lane === (configured ? agent : undefined)));
    assert.ok(calls.filter(call => call.path === '/models' || call.path.startsWith('/v1/')).every(call => call.admin === null && call.lane === undefined));
    if (configured) {
      const emergency = calls.find(call => call.body.force);
      assert.equal(emergency.admin, admin);
      assert.equal(emergency.lane, undefined);
    }
  }
});

test('a credential-bearing delete stops at a cross-origin redirect', async t => {
  const { createServer } = require('node:http');
  const { once } = require('node:events');
  const { fetchJson } = require('./http.cjs');
  async function server(handle) {
    const listener = createServer(handle).listen(0, '127.0.0.1');
    t.after(() => listener.close());
    await once(listener, 'listening');
    return `http://127.0.0.1:${listener.address().port}`;
  }
  let forwarded = 0;
  const other = await server((req, res) => { forwarded++; res.end('{}'); });
  let seen;
  const baseUrl = await server((req, res) => {
    seen = req.headers['x-noevia-gate-admin'];
    res.writeHead(307, { Location: other + '/models' }).end();
  });
  const manager = createModelManager({
    kind: 'llamacpp', baseUrl, fetchJson, gateAdminToken: 'synthetic-admin-0001',
  });
  await assert.rejects(manager.request('/models?model=alpha', { method: 'DELETE' }));
  assert.equal(seen, 'synthetic-admin-0001');
  assert.equal(forwarded, 0);
});


test('a malformed admin credential fails deletion and pull without dispatching or appearing in logs', async () => {
  const { Console } = require('node:console');
  const { Writable } = require('node:stream');
  const { errorResponse } = require('./http.cjs');
  const canary = 'synthetic-credential-canary';
  let logs = '';
  const sink = new Writable({ write(chunk, _encoding, done) { logs += chunk.toString(); done(); } });
  const logger = new Console({ stdout: sink, stderr: sink });
  let dispatched = 0;
  const transport = async () => { dispatched++; throw Error('Unexpected router dispatch'); };

  for (const token of [canary + 'αend', canary + '\x01end']) {
    const manager = createModelManager({
      kind: 'llamacpp', baseUrl: 'http://synthetic-router', gateAdminToken: token,
      fetchJson: transport, fetchStream: transport,
    });
    for (const operate of [
      () => manager.deleteModel('synthetic'),
      () => manager.removeModel('synthetic'),
      () => manager.pull({ checkpoint: 'fixture/synthetic:Q4' }),
    ]) {
      await assert.rejects(
        operate().catch(error => {
          if (errorResponse(error).status >= 500) logger.error('[request] unhandled error:', error);
          throw error;
        }),
        { message: 'Invalid inference gate credential configuration' },
      );
    }
  }

  assert.equal(dispatched, 0);
  assert.equal(logs.split('Invalid inference gate credential configuration').length - 1, 6);
  assert.equal(logs.includes(canary), false);
});

test('an invalid configured maintenance lane refuses dispatch even with a valid fallback', async () => {
  let dispatched = 0;
  const manager = createModelManager({
    kind: 'llamacpp', baseUrl: 'http://synthetic-router',
    gateAgentToken: 'synthetic-invalid\x01agent', gateUserToken: 'synthetic-user-0001',
    fetchJson: async () => { dispatched++; throw Error('Unexpected router dispatch'); },
  });
  await assert.rejects(manager.unload('synthetic'), { message: 'Invalid inference gate credential configuration' });
  assert.equal(dispatched, 0);
});

test('llamacpp manager attaches X-Noevia-Client: model-mgr on gate requests and respects caller override', async () => {
  const seen = [];
  const manager = createModelManager({
    kind: 'llamacpp',
    baseUrl: 'http://synthetic-router',
    gateAgentToken: 'synthetic-agent-0001',
    fetchJson: async (url, options) => {
      seen.push({ url, headers: options.headers });
      return { ok: true, status: 200, body: { data: [] } };
    },
  });
  await manager.request('/models');
  await manager.request('/models/load', { method: 'POST', body: JSON.stringify({ model: 'alpha' }) });
  await manager.request('/models', { headers: { 'x-noevia-client': 'custom-mgr' } });

  assert.equal(seen.length, 3);
  assert.equal(seen[0].headers['X-Noevia-Client'], 'model-mgr');
  assert.equal(seen[1].headers['X-Noevia-Client'], 'model-mgr');
  assert.equal(seen[1].headers['X-Noevia-Class'], 'background');
  assert.equal(seen[2].headers['x-noevia-client'], 'custom-mgr');
  assert.equal(seen[2].headers['X-Noevia-Client'], undefined);
});

function withPinnedEnv(t, value) {
  const prev = process.env.NOEVIA_PINNED_BRAIN_MODEL;
  if (value === undefined) delete process.env.NOEVIA_PINNED_BRAIN_MODEL;
  else process.env.NOEVIA_PINNED_BRAIN_MODEL = value;
  t.after(() => {
    if (prev === undefined) delete process.env.NOEVIA_PINNED_BRAIN_MODEL;
    else process.env.NOEVIA_PINNED_BRAIN_MODEL = prev;
  });
}

test('A97 M7: unload and unloadAnyway forward allow_pinned_unload only when allowPinnedUnload is true', async () => {
  const calls = [];
  const state = { 'synthetic-brain': 'loaded', 'synthetic-other': 'loaded' };
  const manager = createModelManager({
    gate: fakeGate({ admin: 'synthetic-admin-0001' }),
    kind: 'llamacpp',
    baseUrl: 'http://synthetic',
    fetchJson: routerFake(state, calls),
  });
  await manager.unload('synthetic-other');
  assert.deepEqual(calls.at(-1).body, { model: 'synthetic-other' });
  assert.equal(calls.at(-1).admin, null);

  await manager.unload('synthetic-brain', { allowPinnedUnload: true });
  assert.deepEqual(calls.at(-1).body, { model: 'synthetic-brain', allow_pinned_unload: true });
  assert.equal(calls.at(-1).admin, 'synthetic-admin-0001');

  await manager.unloadAnyway('synthetic-other');
  assert.deepEqual(calls.at(-1).body, { model: 'synthetic-other', force: true });
  assert.equal(calls.at(-1).admin, 'synthetic-admin-0001');

  await manager.unloadAnyway('synthetic-brain', { allowPinnedUnload: true });
  assert.deepEqual(calls.at(-1).body, { model: 'synthetic-brain', force: true, allow_pinned_unload: true });
  assert.equal(calls.at(-1).admin, 'synthetic-admin-0001');
});

test('A97 M8: recovery settle unloads non-pinned models and terminates cleanly without unloading or spinning on pinned brain', async (t) => {
  withPinnedEnv(t, '  synthetic-brain  ');
  const calls = [];
  const state = { 'synthetic-brain': 'loaded', 'side-a': 'loaded', 'side-b': 'sleeping' };
  const manager = createModelManager({
    gate: fakeGate({ admin: 'synthetic-admin-0001' }),
    kind: 'llamacpp',
    baseUrl: 'http://synthetic',
    fetchJson: routerFake(state, calls),
    maintenanceGateOptions: { recoverySettleMs: 1000, recoveryPollMs: 10, recoveryRetryMs: 10, log: () => {} },
  });

  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('recovery settle timed out (spun on pinned brain)')), 2000);
    Promise.resolve(manager.holdMaintenance('test-pinned-settle')).then((release) => {
      manager.requireMaintenanceRecovery('settle-pinned-test', async () => {
        clearTimeout(timer);
        resolve();
      });
      release();
    }, reject);
  });

  const unloaded = calls.filter(c => c.route === '/models/unload').map(c => c.body.model);
  assert.deepEqual(unloaded.sort(), ['side-a', 'side-b']);
  assert.equal(state['synthetic-brain'], 'loaded', 'pinned brain stays loaded across recovery settle');
  assert.equal(state['side-a'], 'unloaded');
  assert.equal(state['side-b'], 'unloaded');

  // When ONLY the pinned brain is loaded/loading/sleeping, recovery settle completes immediately with zero unloads.
  const callsOnly = [];
  const stateOnly = { 'synthetic-brain': 'loaded' };
  const managerOnly = createModelManager({
    gate: fakeGate({ admin: 'synthetic-admin-0001' }),
    kind: 'llamacpp',
    baseUrl: 'http://synthetic',
    fetchJson: routerFake(stateOnly, callsOnly),
    maintenanceGateOptions: { recoverySettleMs: 1000, recoveryPollMs: 10, recoveryRetryMs: 10, log: () => {} },
  });
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('pinned-only recovery settle timed out')), 2000);
    Promise.resolve(managerOnly.holdMaintenance('test-pinned-only')).then((release) => {
      managerOnly.requireMaintenanceRecovery('settle-pinned-only', async () => {
        clearTimeout(timer);
        resolve();
      });
      release();
    }, reject);
  });
  assert.deepEqual(callsOnly.filter(c => c.route === '/models/unload'), []);
  assert.equal(stateOnly['synthetic-brain'], 'loaded');
});

test('A97 M8 baseline: unset NOEVIA_PINNED_BRAIN_MODEL recovery settle still unloads every live model', async (t) => {
  withPinnedEnv(t, undefined);
  const calls = [];
  const state = { 'synthetic-brain': 'loaded', 'side-a': 'loaded' };
  const manager = createModelManager({
    gate: fakeGate({ admin: 'synthetic-admin-0001' }),
    kind: 'llamacpp',
    baseUrl: 'http://synthetic',
    fetchJson: routerFake(state, calls),
    maintenanceGateOptions: { recoverySettleMs: 1000, recoveryPollMs: 10, recoveryRetryMs: 10, log: () => {} },
  });

  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('baseline recovery settle timed out')), 2000);
    Promise.resolve(manager.holdMaintenance('test-baseline-settle')).then((release) => {
      manager.requireMaintenanceRecovery('settle-baseline-test', async () => {
        clearTimeout(timer);
        resolve();
      });
      release();
    }, reject);
  });

  const unloaded = calls.filter(c => c.route === '/models/unload').map(c => c.body.model);
  assert.deepEqual(unloaded.sort(), ['side-a', 'synthetic-brain']);
  assert.equal(state['synthetic-brain'], 'unloaded');
  assert.equal(state['side-a'], 'unloaded');
});
