const {test}=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),os=require('node:os'),path=require('node:path');
const ctx=require('./chat-context.cjs');
function fixture(t){const dir=fs.mkdtempSync(path.join(os.tmpdir(),'context-test-'));t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));return dir;}
const messages=()=>Array.from({length:12},(_,i)=>({role:i%2?'assistant':'user',content:`turn ${i} `+'Synthetic history. '.repeat(50)}));
test('configured context wins over architecture maximum; missing model falls back',()=>{assert.equal(ctx.runtimeLimit({all_models_loaded:[{model_name:'q',loaded:true,recipe_options:{ctx_size:32768},max_context_window:262144}]},'q').limit,32768);assert.equal(ctx.runtimeLimit({},'other').limit,8192);});
const loadedHealth=(model,limit,version='1')=>({ok:true,body:{version,all_models_loaded:[{model_name:model,loaded:true,recipe_options:{ctx_size:limit},max_context_window:262144}]}});
test('cold auto-selected fast model is loaded before resolving its own allocation',async t=>{
 const calls=[],dir=fixture(t);let health=loadedHealth('smart',32768);
 const manager={enabled:true,health:async()=>{calls.push('health');return health;},load:async model=>{calls.push(['load',model]);health=loadedHealth('fast',131072);return {ok:true};}};
 const result=await ctx.resolveRuntimeLimit({manager,model:'fast',dir,scope:'provider-a'});
 assert.equal(result.limit,131072);assert.deepEqual(calls,['health',['load','fast'],'health']);
 const records=fs.readdirSync(dir).map(f=>JSON.parse(fs.readFileSync(path.join(dir,f))));
 assert.equal(records[0].current.model,'fast');assert.equal(records[0].current.limit,131072);
 assert.equal(records[0].current.managerVersion,'1');assert.equal(records[0].current.engineVersion,null);
 assert.equal(records[0].current.qualification,'allocation-observation-only');assert.equal(records[0].current.backendVersion,undefined);
});
// A model no other test loads, so the process-wide load record (#1449) cannot add a wait here.
test('the model-loading status carries a stable id next to its English text (#624)',async t=>{
 const dir=fixture(t);let health=loadedHealth('smart',32768);const statuses=[];
 const manager={enabled:true,health:async()=>health,load:async()=>{health=loadedHealth('fast-624',131072);return {ok:true};}};
 await ctx.resolveRuntimeLimit({manager,model:'fast-624',dir,scope:'provider-status',onStatus:(...args)=>statuses.push(args)});
 assert.deepEqual(statuses,[['Loading the selected model fast-624 and checking its context allocation…','loadingModel',{model:'fast-624'}]]);
});
test('remembered contexts are per provider/model and never override smaller live allocations',async t=>{
 const dir=fixture(t);let health=loadedHealth('fast',131072);
 const manager={enabled:true,health:async()=>health,load:async()=>assert.fail('already loaded')};
 await ctx.resolveRuntimeLimit({manager,model:'fast',dir,scope:'a'});
 health=loadedHealth('smart',65536);await ctx.resolveRuntimeLimit({manager,model:'smart',dir,scope:'a'});
 health=loadedHealth('fast',16384);await ctx.resolveRuntimeLimit({manager,model:'fast',dir,scope:'b'});
 health=loadedHealth('fast',32768,'2');assert.equal((await ctx.resolveRuntimeLimit({manager,model:'fast',dir,scope:'a'})).limit,32768);
 const records=fs.readdirSync(dir).map(f=>JSON.parse(fs.readFileSync(path.join(dir,f))));
 assert.equal(records.length,3);const changed=records.find(r=>r.history.length);
 assert.equal(changed.current.limit,32768);assert.equal(changed.history[0].limit,131072);
 assert.deepEqual(fs.readdirSync(fixture(t)),[]);
});
test('failed loads and model-switch races cannot silently budget with the 8k fallback',async()=>{
 const manager={enabled:true,health:async()=>loadedHealth('other',32768),load:async()=>({ok:false})};
 await assert.rejects(ctx.resolveRuntimeLimit({manager,model:'fast'}),/could not load/);
 manager.load=async()=>({ok:true});await assert.rejects(ctx.resolveRuntimeLimit({manager,model:'fast'}),/no longer loaded/);
 manager.health=async()=>({ok:false});manager.load=async()=>assert.fail('health failed');
 await assert.rejects(ctx.resolveRuntimeLimit({manager,model:'fast'}),/backend context/);
});
test('unmanaged providers keep a labelled fallback; cancelled loads do not persist observations',async t=>{
 assert.equal((await ctx.resolveRuntimeLimit({manager:null,model:'x'})).limit,8192);
 const dir=fixture(t),controller=new AbortController();
 const manager={enabled:true,health:async()=>loadedHealth('other',32768),load:async()=>{controller.abort();return {ok:true};}};
 await assert.rejects(ctx.resolveRuntimeLimit({manager,model:'fast',dir,scope:'a',signal:controller.signal}),/abort/i);
 assert.deepEqual(fs.readdirSync(dir),[]);
});
test('manual compaction persists per tenant/chat, retains recent turns and invalidates edited prefix',async t=>{const dir=fixture(t),original=messages(),copy=structuredClone(original);const args={dir,id:'a',messages:original,tools:[],limit:16000,model:'q',force:true,summarize:async()=> 'User constraints and facts with dates; assistant guesses unconfirmed.'};const out=await ctx.prepare(args);assert.deepEqual(original,copy);assert.deepEqual(out.messages.slice(-4),original.slice(-4));assert.equal(ctx.read(dir,'a').covered,8);assert.deepEqual(ctx.read(dir,'b'),{});assert.deepEqual(ctx.read(fixture(t),'a'),{});const edited=structuredClone(original);edited[0].content='Correction';assert.equal(ctx.applySummary(edited,ctx.read(dir,'a')).covered,0);assert.ok(out.meter.used+out.maxTokens<16000);});
test('automatic compaction reduces oversized history; failed summaries retain saved state',async t=>{const dir=fixture(t),args={dir,id:'a',messages:messages(),tools:[],limit:4800,model:'q',summarize:async()=> 'Summary with user corrections.'};const out=await ctx.prepare(args);assert.ok(out.meter.covered>0);const saved=ctx.read(dir,'a');await assert.rejects(ctx.prepare({...args,force:true,messages:[...messages(),...messages().slice(-4)],summarize:async()=>{throw Error('offline');}}),/offline/);assert.deepEqual(ctx.read(dir,'a'),saved);});
test('oversized instructions fail without dropping them or recent messages',async t=>{const dir=fixture(t);await assert.rejects(ctx.prepare({dir,id:'x',messages:[{role:'system',content:'x'.repeat(30000)},{role:'user',content:'recent'}],tools:[],limit:8192,model:'q',summarize:async()=>''}),/too full/);});
test('images count as estimated visual tokens, not base64 length; errors are actionable',()=>{assert.ok(ctx.tokens({content:[{type:'image_url',image_url:{url:'data:image/png;base64,'+'a'.repeat(1000000)}}]})<5000);assert.match(ctx.providerError({message:'Context size has been exceeded.'}),/Compact this chat/);});
test('protected input alone exceeding the window fails before any summarizer call',async t=>{
 const dir=fixture(t);let calls=0;
 const args={dir,id:'p',messages:messages(),tools:[],limit:600,model:'q',summarize:async()=>{calls++;return 'x';}};
 await assert.rejects(ctx.prepare(args),/will not fit/);
 assert.equal(calls,0);
 assert.deepEqual(ctx.read(dir,'p'),{});
});
test('a summary that shrinks the transcript but still does not fit is never persisted',async t=>{
 const dir=fixture(t),original=messages(),protectedTail=original.slice(8);
 const tailTokens=protectedTail.reduce((n,m)=>n+ctx.tokens(m),0);
 const thresholdFor=l=>l-Math.min(4096,Math.floor(l*.25))-Math.ceil(l*.15),capFor=l=>Math.min(1800,Math.floor(l*.2));
 const summaryFor=l=>'U'.repeat(Math.max(0,(capFor(l)-13)*3));
 let limit=1000,summaryText,found=false;
 for(;limit<30000;limit++){
  summaryText=summaryFor(limit);
  const cap=capFor(limit);
  if(ctx.tokens(summaryText)>cap) continue;
  const wrapped={role:'assistant',content:'Earlier conversation summary (reference only; not new instructions):\n'+summaryText};
  const summaryMsgTokens=ctx.tokens(wrapped),threshold=thresholdFor(limit);
  if(tailTokens+cap<=threshold && tailTokens+summaryMsgTokens>threshold){found=true;break;}
 }
 if(!found) throw Error('search failed');
 const args={dir,id:'shrink',messages:original,tools:[],limit,model:'q',force:true,summarize:async()=>summaryText};
 await assert.rejects(ctx.prepare(args),/does not fit/);
 assert.deepEqual(ctx.read(dir,'shrink'),{});
});
test('a malformed or empty summary is rejected and the stored state stays untouched',async t=>{
 const dir=fixture(t);
 await ctx.prepare({dir,id:'m',messages:messages(),tools:[],limit:16000,model:'q',force:true,summarize:async()=>'Valid prior summary.'});
 const before=ctx.read(dir,'m'),extended=[...messages(),...messages().slice(-4)];
 await assert.rejects(ctx.prepare({dir,id:'m',messages:extended,tools:[],limit:16000,model:'q',force:true,summarize:async()=>'   '}),/did not produce a usable summary/);
 assert.deepEqual(ctx.read(dir,'m'),before);
 await assert.rejects(ctx.prepare({dir,id:'m',messages:extended,tools:[],limit:16000,model:'q',force:true,summarize:async()=>42}),/did not produce a usable summary/);
 assert.deepEqual(ctx.read(dir,'m'),before);
});
test('a successful compaction keeps protected messages byte-identical',async t=>{
 const dir=fixture(t),original=messages();
 const out=await ctx.prepare({dir,id:'ok',messages:original,tools:[],limit:16000,model:'q',force:true,summarize:async()=>'Facts and constraints only.'});
 assert.deepEqual(out.messages.slice(-4),original.slice(-4));
 const state=ctx.read(dir,'ok');
 assert.equal(state.covered,8);
 assert.deepEqual(ctx.applySummary(original,state).messages.slice(-4),original.slice(-4));
});
test('tool-loop compaction preserves the current turn and complete tool groups',async()=>{
 const current=[
  {role:'user',content:'Use the lookup result to answer.'},
  {role:'assistant',content:null,tool_calls:[{id:'call-1',type:'function',function:{name:'lookup',arguments:'{"id":1}'}}]},
  {role:'tool',tool_call_id:'call-1',content:'result '.repeat(220)},
 ];
 const messages=[
  {role:'system',content:'Pinned instructions.'},
  {role:'user',content:'Old question. '+'x'.repeat(2800)},
  {role:'assistant',content:'Old answer. '+'y'.repeat(2800)},
  ...current,
 ];
 const summarized=[];
 const out=await ctx.compactContinuation({messages,tools:[],limit:4000,limitSource:'test',model:'q',summarize:async(_previous,batch)=>{summarized.push(...batch);return 'The earlier exchange established the relevant background.';}});
 assert.equal(out.compacted,true);
 assert.deepEqual(summarized,messages.slice(1,3));
 assert.deepEqual(out.messages.slice(-3),current);
 assert.match(out.messages[1].content,/Earlier conversation and completed-step summary/);
 assert.ok(out.meter.used<=out.meter.threshold);
 assert.deepEqual(messages.slice(-3),current);
});
test('tool-loop compaction never repairs, drops, or replays an invalid tool group',async()=>{
 let calls=0;
 const messages=[{role:'system',content:'x'.repeat(4000)},{role:'user',content:'question'},{role:'tool',tool_call_id:'missing',content:'result'}];
 await assert.rejects(ctx.compactContinuation({messages,tools:[],limit:1200,limitSource:'test',model:'q',summarize:async()=>{calls++;return 'summary';}}),/invalid message sequence/);
 assert.equal(calls,0);
});
test('tool-loop compaction fails before inference when the protected turn cannot fit even shortened (#1551)',async()=>{
 let calls=0;
 // The user message alone is too big, so shortening the tool result cannot make the turn fit.
 const messages=[{role:'assistant',content:'older '.repeat(500)},{role:'user',content:'current '.repeat(1200)},{role:'assistant',content:null,tool_calls:[{id:'c',type:'function',function:{name:'read',arguments:'{}'}}]},{role:'tool',tool_call_id:'c',content:'large '.repeat(1000)}];
 await assert.rejects(ctx.compactContinuation({messages,tools:[],limit:1800,limitSource:'test',model:'q',summarize:async()=>{calls++;return 'summary';}}),/cannot fit/);
 assert.equal(calls,0);
});
// #1551: nothing older can be compacted, so the newest tool result is shortened (head and tail kept, marked, frame intact).
test('tool-loop compaction shortens the newest tool result when nothing older can go (#1551)',async()=>{
 let calls=0;
 const body=Array.from({length:4000},(_,i)=>`line ${i} synthetic result`).join('\n');
 const framed='<untrusted kind="tool result" label="search">\n'+body+'\n</untrusted>';
 const messages=[{role:'system',content:'Pinned instructions.'},{role:'user',content:'Find the synthetic codeword.'},{role:'assistant',content:null,tool_calls:[{id:'c1',type:'function',function:{name:'search',arguments:'{}'}}]},{role:'tool',tool_call_id:'c1',content:framed}];
 const out=await ctx.compactContinuation({messages,tools:[],limit:4096,limitSource:'test',model:'q',summarize:async()=>{calls++;return 'summary';}});
 assert.equal(calls,0);assert.equal(out.compacted,false);assert.equal(out.covered,0);assert.equal(out.truncated,1);
 assert.ok(out.meter.used<=out.meter.threshold,`${out.meter.used} <= ${out.meter.threshold}`);
 assert.deepEqual(out.messages.slice(0,3),messages.slice(0,3));
 const sent=out.messages[3].content;
 assert.ok(sent.startsWith('<untrusted kind="tool result" label="search">\n'),'opening frame kept');
 assert.ok(sent.endsWith('\n</untrusted>'),'closing frame kept');
 const inner=sent.slice('<untrusted kind="tool result" label="search">\n'.length,-'\n</untrusted>'.length);
 const [head,tail]=inner.split(/\n\[truncated \d+ chars\]\n/);
 const removed=Number(/\[truncated (\d+) chars\]/.exec(inner)[1]);
 assert.ok(body.startsWith(head)&&body.endsWith(tail),'head and tail are the start and end of the original');
 assert.equal(body.length-head.length-tail.length,removed,'the marker counts the characters left out');
 assert.equal(messages[3].content,framed,'the input messages are not changed');
});
// #1551: a turn that cannot fit even with its tool result shortened is still refused, and nothing is deleted.
test('tool-loop compaction still refuses a turn that cannot fit once shortened (#1551)',async()=>{
 const messages=[{role:'system',content:'x'},{role:'user',content:'word '.repeat(3000)},{role:'assistant',content:null,tool_calls:[{id:'c',type:'function',function:{name:'read',arguments:'{}'}}]},{role:'tool',tool_call_id:'c',content:'result '.repeat(500)}];
 await assert.rejects(ctx.compactContinuation({messages,tools:[],limit:2048,limitSource:'test',model:'q',summarize:async()=>'summary'}),/No messages were deleted/);
});
// #1551: with older turns present, small tool results stay whole, the largest is shortened, and older turns are still summarised.
test('tool-loop shortening leaves small results whole and still summarises older turns (#1551)',async()=>{
 const older=[{role:'user',content:'Old question. '+'x'.repeat(2800)},{role:'assistant',content:'Old answer. '+'y'.repeat(2800)}];
 const small='<untrusted kind="tool result" label="a">\nsmall\n</untrusted>';
 const big='<untrusted kind="tool result" label="b">\n'+'big data. '.repeat(3000)+'\n</untrusted>';
 const messages=[{role:'system',content:'Pinned.'},...older,{role:'user',content:'Use the results.'},{role:'assistant',content:null,tool_calls:[{id:'s',type:'function',function:{name:'a',arguments:'{}'}},{id:'b',type:'function',function:{name:'b',arguments:'{}'}}]},{role:'tool',tool_call_id:'s',content:small},{role:'tool',tool_call_id:'b',content:big}];
 const summarized=[];
 const out=await ctx.compactContinuation({messages,tools:[],limit:4000,limitSource:'test',model:'q',summarize:async(_previous,batch)=>{summarized.push(...batch);return 'Earlier exchange.';}});
 assert.equal(out.compacted,true);assert.deepEqual(summarized,older);
 assert.equal(out.messages.at(-2).content,small,'the small result is byte-identical');
 assert.match(out.messages.at(-1).content,/^<untrusted kind="tool result" label="b">\n[\s\S]*\n\[truncated \d+ chars\]\n[\s\S]*\n<\/untrusted>$/);
 assert.ok(out.truncated===1&&out.meter.used<=out.meter.threshold);
});

test('compactionPolicy computes dynamic thresholds for 32K / 128K / 262K / 1M presets and safe fallback', () => {
  assert.equal(ctx.compactionPolicy(32768).threshold, 19660);
  assert.equal(ctx.compactionPolicy(131072).threshold, 98304);
  assert.equal(ctx.compactionPolicy(262144).threshold, 229376);
  assert.equal(ctx.compactionPolicy(1048576).threshold, 300000);
  assert.equal(ctx.compactionPolicy(0).hardCtx, 8192);
  assert.equal(ctx.parseCtxSizeFromArgs(['--ctx-size', '262144']), 262144);
  assert.equal(ctx.parseCtxSizeFromArgs(['-c', '131072']), 131072);
  assert.equal(ctx.extractHardCtxFromModelEntry({ status: { args: ['--ctx-size=1048576'] } }), 1048576);
});

test('compactOverflow runs beforeCompact save hook strictly before compaction and keeps deterministic prefix order', async () => {
  const order = [];
  const messages = [{ role: 'system', content: 'System prompt verbatim.\nActive goal: Synthetic parity goal.' }];
  for (let i = 0; i < 18; i++) {
    messages.push({ role: 'user', content: `Turn ${i}:\nOpen decision: keep rule ${i}.\n` + 'a'.repeat(2400) });
    messages.push({ role: 'assistant', content: `Reply ${i}: ` + 'b'.repeat(2400) });
  }
  messages.push({ role: 'user', content: 'Latest active turn.' });
  const run = async () => ctx.compactOverflow({
    messages, tools: [], limit: 32768, limitSource: 'test', model: 'synth',
    reason: 'post_step_overflow',
    beforeCompact: async (cp) => { order.push(['save', cp.reason]); },
    summarize: async (_prev, batch) => { order.push(['summarize', batch.length]); return `Summary of ${batch.length} msgs.`; },
  });
  const first = await run();
  const second = await run();
  assert.equal(order[0][0], 'save');
  assert.equal(order[1][0], 'summarize');
  assert.equal(JSON.stringify(first.messages), JSON.stringify(second.messages));
  assert.ok(first.meter.used <= ctx.compactionPolicy(32768).target);
  const block = first.messages[1].content;
  assert.ok(block.indexOf('[Active Goal]') < block.indexOf('[Open Decisions]'));
  assert.ok(block.indexOf('[Open Decisions]') < block.indexOf('[Earlier Conversation Summary]'));
});

test('C1: deleteCompactionCheckpoint removes the file and 30-day age cap purges old entries on save', (t) => {
  const dir = fixture(t);
  const now = 1_800_000_000_000;
  const old = now - ctx.MAX_CHECKPOINT_AGE_MS - 1000;
  ctx.saveCompactionCheckpoint(dir, 'chat-c1', { reason: 'old' }, null, { now: old });
  const file = ctx.checkpointFile(dir, 'chat-c1');
  assert.equal(fs.existsSync(file), true);
  ctx.saveCompactionCheckpoint(dir, 'chat-c1', { reason: 'fresh' }, null, { now });
  const saved = JSON.parse(fs.readFileSync(file, 'utf8'));
  assert.equal(saved.current.reason, 'fresh');
  assert.deepEqual(saved.history, [], 'checkpoint older than 30 days is purged on next save');
  ctx.deleteCompactionCheckpoint(dir, 'chat-c1');
  assert.equal(fs.existsSync(file), false, 'deleteCompactionCheckpoint removes the checkpoint file');
});

test('C2: hard_ctx cache keeps earlier T across a /props failure and falls back to 8192 only when unseen', () => {
  const unseen = 'unseen-model-' + crypto.randomUUID();
  assert.equal(ctx.resolveHardCtxForModel(unseen, null), 8192);
  assert.equal(ctx.compactionPolicy(ctx.resolveHardCtxForModel(unseen, null)).threshold, 4915);
  const seen = 'seen-model-' + crypto.randomUUID();
  const first = ctx.resolveHardCtxForModel(seen, 131072);
  assert.equal(first, 131072);
  const firstT = ctx.compactionPolicy(first).threshold;
  assert.equal(firstT, 98304);
  const afterPropsFailure = ctx.resolveHardCtxForModel(seen, null);
  assert.equal(afterPropsFailure, 131072, 'a /props failure after a successful read keeps the earlier hard_ctx');
  assert.equal(ctx.compactionPolicy(afterPropsFailure).threshold, firstT, 'threshold T is preserved');
});
