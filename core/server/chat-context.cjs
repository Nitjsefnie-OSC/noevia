'use strict';
const fs = require('node:fs'), path = require('node:path'), crypto = require('node:crypto');
// Deliberately conservative estimate; never present this as tokenizer output.
// #1792: one image costs the engine at most its --image-max-tokens budget (llamacpp-autoconfig.cjs IMAGE_MAX_TOKENS,
// 1024; gemma caps it lower still), not 4096. At 4096 a single picture took a third of a 12k window, so an
// image turn at about 7.8k of 12.3k was refused as "still too full after compaction". The bytes (base64) are
// never counted as text: the replacer swaps each image_url for a placeholder.
const IMAGE_TOKENS = 1024;
const tokens = value => { let images=0;const text=typeof value==='string'?value:JSON.stringify(value??'',(key,item)=>{if(key==='image_url'){images++;return '[image]';}return item;});return Math.ceil(Buffer.byteLength(text,'utf8')/3)+12+images*IMAGE_TOKENS; };
const fingerprint = value => crypto.createHash('sha256').update(JSON.stringify(value)).digest('hex');
function stateFile(dir, id) { return path.join(dir, 'context-' + fingerprint(String(id)) + '.json'); }
function read(dir, id) { try { return JSON.parse(fs.readFileSync(stateFile(dir,id),'utf8')); } catch { return {}; } }
function save(dir,id,state,assertActive) { assertActive?.(); fs.mkdirSync(dir,{recursive:true}); const file=stateFile(dir,id),tmp=file+'.'+crypto.randomUUID(); fs.writeFileSync(tmp,JSON.stringify(state),{mode:0o600}); fs.renameSync(tmp,file); }
const COMPACTION_THRESHOLD_CAP = 300000;
const OVERFLOW_EXHAUSTED_TEXT = 'This conversation is too long to continue here. Start a new chat; your earlier messages are kept.';
const OVERFLOW_RESERVE_FLOOR = 32768;
const OVERFLOW_RESERVE_PCT = 12;
const FALLBACK_HARD_CTX = 8192;
const MIN_VALID_CTX = 2048;
const lastKnownHardCtx = new Map();
function rememberHardCtx(model, ctx) {
  if (!model || !Number.isSafeInteger(ctx) || ctx < MIN_VALID_CTX) return;
  lastKnownHardCtx.set(String(model), ctx);
  if (lastKnownHardCtx.size > 256) lastKnownHardCtx.delete(lastKnownHardCtx.keys().next().value);
}
function recallHardCtx(model) {
  if (!model) return null;
  return lastKnownHardCtx.get(String(model)) ?? null;
}
function resolveHardCtxForModel(model, observed) {
  if (Number.isSafeInteger(observed) && observed >= MIN_VALID_CTX) {
    rememberHardCtx(model, observed);
    return observed;
  }
  return recallHardCtx(model) ?? FALLBACK_HARD_CTX;
}
const HEADER_ACTIVE_GOAL = '[Active Goal]';
const HEADER_OPEN_DECISIONS = '[Open Decisions]';
const HEADER_TOOL_STATE = '[Tool State]';
const HEADER_SUMMARY = '[Earlier Conversation Summary]';

function compactionPolicy(hardCtx) {
  const h = Number.isFinite(hardCtx) && hardCtx > 0 ? Math.floor(hardCtx) : FALLBACK_HARD_CTX;
  const pctReserve = Math.ceil((h * OVERFLOW_RESERVE_PCT) / 100);
  const rawReserve = Math.max(OVERFLOW_RESERVE_FLOOR, pctReserve);
  const outputReserve = require('./thinking-budget.cjs').outputBudget(h);
  const smallWindowCap = Math.floor(h / 4) + Math.ceil((h * 15) / 100);
  const reserve = Math.min(rawReserve, smallWindowCap);
  const threshold = Math.min(COMPACTION_THRESHOLD_CAP, Math.max(0, h - reserve));
  const target = Math.floor(threshold / 2);
  const hardMargin = Math.min(4096, Math.ceil((h * 5) / 100));
  const hardCeiling = Math.max(0, h - outputReserve - hardMargin);
  return { hardCtx: h, reserve, threshold, target, outputReserve, hardCeiling };
}

function parsePositiveOrZeroInt(raw) {
  if (typeof raw !== 'string' && typeof raw !== 'number') return null;
  const text = String(raw).trim().replace(/^\+/, '');
  if (!/^\d+$/.test(text)) return null;
  const n = Number(text);
  return Number.isSafeInteger(n) ? n : null;
}

function parseCtxSizeFromArgs(args) {
  if (!Array.isArray(args)) return null;
  let found = null;
  for (let i = 0; i < args.length; i++) {
    const arg = typeof args[i] === 'string' ? args[i] : '';
    let value = null;
    if (arg === '--ctx-size' || arg === '-c' || arg === '--n-ctx') {
      value = args[++i];
    } else if (arg.startsWith('--ctx-size=')) {
      value = arg.slice('--ctx-size='.length);
    } else if (arg.startsWith('-c=')) {
      value = arg.slice('-c='.length);
    } else if (arg.startsWith('--n-ctx=')) {
      value = arg.slice('--n-ctx='.length);
    }
    if (value !== null && value !== undefined) {
      const n = parsePositiveOrZeroInt(value);
      if (n !== null && (n === 0 || n >= MIN_VALID_CTX)) found = n;
    }
  }
  return found;
}

function extractHardCtxFromModelEntry(entry) {
  if (!entry || typeof entry !== 'object') return null;
  const fromRecipe = Number(entry?.recipe_options?.ctx_size);
  if (Number.isFinite(fromRecipe) && fromRecipe >= MIN_VALID_CTX) return Math.floor(fromRecipe);
  const args = Array.isArray(entry?.status?.args) ? entry.status.args : Array.isArray(entry?.args) ? entry.args : null;
  if (args) {
    const parsed = parseCtxSizeFromArgs(args);
    if (parsed !== null && parsed >= MIN_VALID_CTX) return parsed;
    if (parsed === 0) {
      const nativeCtx = Number(entry?.meta?.n_ctx_train ?? entry?.meta?.contextLength);
      if (Number.isFinite(nativeCtx) && nativeCtx >= MIN_VALID_CTX) return Math.floor(nativeCtx);
    }
  }
  for (const candidate of [entry.ctx_size, entry.n_ctx, entry.context_length, entry?.status?.ctx_size, entry?.status?.n_ctx]) {
    const n = Number(candidate);
    if (Number.isFinite(n) && n >= MIN_VALID_CTX) return Math.floor(n);
  }
  return null;
}

function runtimeLimit(health, model) {
  const entry=health?.all_models_loaded?.find(m=>m.model_name===model && m.loaded && m.backend_alive!==false);
  const configured=extractHardCtxFromModelEntry(entry);
  return configured !== null && configured >= MIN_VALID_CTX
    ? {limit:configured,limitSource:'Configured backend context'}
    : {limit:FALLBACK_HARD_CTX,limitSource:'Conservative fallback; backend limit unavailable'};
}
// Hosted/custom OpenAI-compatible providers (#536): no backend to ask, so a person's stated
// context size wins, else a default sized for current hosted models rather than the local 8k floor.
const HOSTED_DEFAULT_LIMIT=32768;
function hostedLimit(provider) {
  const stated=require('./providers.cjs').validContextTokens(provider?.contextTokens);
  return stated ? {limit:stated,limitSource:'Provider setting'} : {limit:HOSTED_DEFAULT_LIMIT,limitSource:'Default for hosted providers'};
}
// `hosted` is the provider row for a non-default (hosted/custom) provider, or null for the local
// default. The model-manager path ignores it entirely.
// #1449: the wait for a role change is the model load. Load times are measured in this process (the
// last few per model); the status names a number only when one was measured, else it omits it.
const LOAD_SAMPLES = 5;
const loadSamples = new Map();
function recordLoad(model, ms) {
  if (!Number.isFinite(ms) || ms < 0) return;
  loadSamples.set(model, [...(loadSamples.get(model) || []), ms].slice(-LOAD_SAMPLES));
}
/** Whole seconds from the median recent load of `model`, at least 1, or null when none was measured. */
function expectedLoadSeconds(model) {
  const list = loadSamples.get(model);
  if (!list?.length) return null;
  const sorted = [...list].sort((a, b) => a - b);
  return Math.max(1, Math.round(sorted[Math.floor(sorted.length / 2)] / 1000));
}
function loadingStatus(model, role, seconds) {
  const who = role ? `${model} for the ${role} role` : model;
  return `Loading the selected model ${who} and checking its context allocation…${seconds ? ` Expected wait about ${seconds} s.` : ''}`;
}
// noevia#2115: the turn waits in the inference gate's queue while another chat uses the local model.
function waitingStatus(model, role, position, seconds) {
  const who = role ? `${model} for the ${role} role` : model;
  return `Waiting for another chat to finish with the local model before ${who} can answer (position ${position}${seconds ? `, ${seconds} s so far` : ''})…`;
}
async function resolveRuntimeLimit({manager,model,dir,scope,onStatus=()=>{},signal,assertActive,hosted=null,role=null,lease=null}) {
  assertActive?.();
  if (manager?.enabled) return resolveManagedLimit({manager,model,dir,scope,onStatus,signal,assertActive,role,lease});
  if (hosted) return hostedLimit(hosted);
  return runtimeLimit(null,model);
}
async function resolveManagedLimit({manager,model,dir,scope,onStatus,signal,assertActive,role=null,lease=null}) {
  signal?.throwIfAborted();
  let response=await manager.health();
  assertActive?.();
  if (!response.ok) throw Error('Could not read the model backend context. Try again when the backend is available.');
  let health=response.body;
  if (!health?.all_models_loaded?.some(m=>m.model_name===model && m.loaded && m.backend_alive!==false)) {
    const seconds=expectedLoadSeconds(model);
    onStatus(loadingStatus(model,role,seconds),'loadingModel',{model,...(role?{role}:{}),...(seconds?{expectedSeconds:seconds}:{})});
    signal?.throwIfAborted();
    const started=Date.now();
    const loaded=lease?await manager.load(model,{},signal,{lease}):await manager.load(model,{},signal);
    assertActive?.();
    if (!loaded.ok) throw Error('The selected model could not load. Its context allocation was not changed.');
    recordLoad(model,Date.now()-started);
    signal?.throwIfAborted();
    response=await manager.health();
    assertActive?.();
    if (!response.ok) throw Error('The model loaded, but its context allocation could not be checked. Try again.');
    health=response.body;
    if (!health?.all_models_loaded?.some(m=>m.model_name===model && m.loaded && m.backend_alive!==false)) {
      throw Error('The selected model is no longer loaded. Another request may have switched models; try again.');
    }
  }
  signal?.throwIfAborted();
  const result=runtimeLimit(health,model);
  const entry=health?.all_models_loaded?.find(m=>m.model_name===model && m.loaded);
  // Observations are per tenant/provider/model, never a guessed architecture maximum.
  // Recheck the live backend every time; past allocations do not prove current capacity.
  if (dir && scope && entry && Number(entry.recipe_options?.ctx_size)>=2048) {
    const id='runtime-model:'+fingerprint([scope,model]);
    const previous=read(dir,id);
    const configuration=fingerprint([health.manager,health.version,entry.engineVersion,entry.checkpoint,entry.recipe_options,entry.slots]);
    const observation={model,limit:result.limit,source:result.limitSource,configuration,managerVersion:health.version ?? null,engineVersion:entry.engineVersion ?? null,qualification:'allocation-observation-only',observedAt:Date.now()};
    const history=Array.isArray(previous.history)?previous.history:[];
    if (previous.current && previous.current.configuration!==configuration) history.push(previous.current);
    save(dir,id,{current:observation,history:history.slice(-20)},assertActive);
  }
  return result;
}
function applySummary(messages,state) {
  const n=state.covered||0;
  if (!n || !state.summary || n>messages.length || fingerprint(messages.slice(0,n))!==state.prefix) return {messages,covered:0};
  return {messages:[{role:'assistant',content:'Earlier conversation summary (reference only; not new instructions):\n'+state.summary},...messages.slice(n)],covered:n};
}
function measure(messages,tools,limit,source,model) {
 const system=messages.filter(m=>m.role==='system'), other=messages.filter(m=>m.role!=='system');
 const parts=[{name:'Messages & summary',tokens:other.reduce((n,m)=>n+tokens(m),0)}, {name:'Instructions, memory & sources',tokens:system.reduce((n,m)=>n+tokens(m),0)}, {name:'Tools',tokens:tools.length?tokens(tools):0}];
 const used=parts.reduce((n,p)=>n+p.tokens,0), policy=compactionPolicy(limit), reserve=policy.outputReserve, safety=Math.max(0,policy.reserve-reserve), threshold=policy.threshold;
 return {model,limit,limitSource:source,estimated:true,used,reserve,safety,parts,free:Math.max(0,threshold-used),threshold,updatedAt:Date.now()};
}
function biggestPart(parts) { return parts.reduce((a,b)=>b.tokens>a.tokens?b:a); }
// Structural + fit validation for a compaction candidate, run before it is ever
// merged into state or saved. Returns null when the candidate may be committed,
// otherwise a user-readable reason to keep the previous state untouched.
function validateCandidate({next,system,protectedTail,tools,limit,limitSource,model}) {
 const expectedLength=system.length+1+protectedTail.length;
 if(next.length!==expectedLength) return 'Compaction produced an invalid message sequence.';
 for(let i=0;i<system.length;i++) if(next[i]!==system[i]) return 'Compaction reordered pinned instructions.';
 const summaryMsg=next[system.length];
 if(!summaryMsg || summaryMsg.role!=='assistant') return 'Compaction summary was not positioned correctly.';
 const tail=next.slice(system.length+1);
 if(fingerprint(tail)!==fingerprint(protectedTail)) return 'Compaction altered protected messages.';
 const nextMeter=measure(next,tools,limit,limitSource,model);
 if(nextMeter.used>nextMeter.threshold) return 'Compaction still does not fit the available context.';
 return null;
}
function validToolGroups(messages) {
 let expected=[];
 for(const message of messages) {
  if(expected.length) {
   if(message?.role!=='tool' || message.tool_call_id!==expected[0]) return false;
   expected.shift();
   continue;
  }
  if(message?.role==='tool') return false;
  if(Array.isArray(message?.tool_calls)&&message.tool_calls.length) {
   expected=message.tool_calls.map(call=>call?.id);
   if(expected.some(id=>typeof id!=='string'||!id)) return false;
  }
 }
 return expected.length===0;
}
// #1551: a tool result shortened to its head and tail, with a marker, when the turn cannot fit otherwise.
// The untrusted frame (<untrusted ...> ... </untrusted>) stays on both ends, so it still wraps what is kept.
const TOOL_RESULT_FLOOR=600;
const UNTRUSTED_FRAME=/^(<untrusted\b[^\n]*\n)([\s\S]*)(\n<\/untrusted>)$/;
const isHighSurrogate=code=>code>=0xd800&&code<=0xdbff, isLowSurrogate=code=>code>=0xdc00&&code<=0xdfff;
function keepHeadAndTail(text,keep) {
 const frame=UNTRUSTED_FRAME.exec(text);
 const open=frame?frame[1]:'',close=frame?frame[3]:'',body=frame?frame[2]:text;
 if(body.length<=keep) return text;
 // 70% head, 30% tail; a cut never splits a surrogate pair.
 let head=Math.ceil(keep*.7);if(isHighSurrogate(body.charCodeAt(head-1)))head--;
 let from=body.length-(keep-head);if(isLowSurrogate(body.charCodeAt(from)))from++;
 return `${open}${body.slice(0,head)}\n[truncated ${from-head} chars]\n${body.slice(from)}${close}`;
}
// Shrinks the largest tool results of a protected turn, to one common length, until the turn fits
// `room` tokens beside the system messages. Null when even the floor does not fit. The input is never changed.
function shrinkToolResults({system,tail,tools,limit,limitSource,model,room}) {
 const fits=messages=>{const m=measure([...system,...messages],tools,limit,limitSource,model);return m.used+room<=m.threshold;};
 const isToolText=m=>m?.role==='tool'&&typeof m.content==='string';
 if(fits(tail)) return {tail,truncated:0};
 const capAt=keep=>tail.map(m=>isToolText(m)&&m.content.length>keep?{...m,content:keepHeadAndTail(m.content,keep)}:m);
 let low=TOOL_RESULT_FLOOR, high=Math.max(0,...tail.filter(isToolText).map(m=>m.content.length));
 if(!fits(capAt(low))) return null;
 while(low<high){const mid=Math.ceil((low+high)/2);if(fits(capAt(mid)))low=mid;else high=mid-1;}
 const shrunk=capAt(low);
 return {tail:shrunk,truncated:shrunk.filter((m,i)=>m!==tail[i]).length};
}
// Rebuild the model-facing projection between tool rounds. This is intentionally
// transient: the authoritative transcript and the persisted cross-turn summary do
// not contain an exchange until the turn has completed. The current user message
// and every tool call stay byte-identical and tool groups remain atomic. Only older
// context may become a continuation summary; when nothing older can go, the newest
// tool results are shortened instead (#1551, marked in place, frame kept).
async function compactContinuation({messages,tools,limit,limitSource,model,summarize,onStatus=()=>{}}) {
 const before=measure(messages,tools,limit,limitSource,model);
 if(before.used<=before.threshold) return {messages,meter:before,compacted:false,covered:0,truncated:0};
 let systemCount=0;while(messages[systemCount]?.role==='system')systemCount++;
 const system=messages.slice(0,systemCount),original=messages.slice(systemCount);
 if(messages.slice(systemCount).some(message=>message?.role==='system') || !validToolGroups(original)) {
  throw Error('The tool continuation has an invalid message sequence. No tool was replayed.');
 }
 let protectedStart=-1;
 for(let i=original.length-1;i>=0;i--)if(original[i]?.role==='user'){protectedStart=i;break;}
 const compactable=protectedStart>0?original.slice(0,protectedStart):[];
 const tailBefore=protectedStart>=0?original.slice(protectedStart):original;
 const summaryAllowance=Math.min(1800,Math.floor(limit*.2));
 // The current turn and its tool results must fit, with room for a summary only when there is something
 // older to summarise. Oversized tool results are shortened before the turn is refused (#1551).
 const shrunk=shrinkToolResults({system,tail:tailBefore,tools,limit,limitSource,model,room:compactable.length?summaryAllowance:0});
 if(!shrunk) {
  if(!compactable.length) throw Error('Tool results filled the available context. Reduce the result size or choose a model with more context. No messages were deleted.');
  const protectedMeter=measure([...system,...tailBefore],tools,limit,limitSource,model);
  const biggest=biggestPart([...protectedMeter.parts,{name:'Summary allowance',tokens:summaryAllowance}]);
  throw Error(`Tool-loop context cannot fit because ${biggest.name.toLowerCase()} uses about ${biggest.tokens} tokens. Reduce it or choose a model with more context. No messages were deleted.`);
 }
 const protectedTail=shrunk.tail;
 if(!compactable.length) {
  // Nothing older to compact: the shortened turn is the whole request. No message was deleted.
  const next=[...system,...protectedTail];
  return {messages:next,meter:measure(next,tools,limit,limitSource,model),compacted:false,covered:0,truncated:shrunk.truncated};
 }
 onStatus('Compacting context before the next tool step… Your full transcript stays available.','compactingTools');
 const maxTokens=Math.min(1536,Math.floor(limit*.15));
 const budget=Math.max(512,Math.floor(limit*.45));
 let summary='',batch=[],calls=0;
 const flush=async()=>{if(!batch.length)return;const result=await summarize(summary,batch,maxTokens);if(typeof result!=='string'||!result.trim()||tokens(result)>summaryAllowance)throw Error('Tool-loop compaction did not produce a usable summary. No messages were deleted or tools replayed.');summary=result.trim();batch=[];};
 for(const message of compactable) {
  if(tokens(message)>budget)throw Error('One older message is too large to compact safely during the tool loop. No messages were deleted.');
  if(tokens(batch)+tokens(message)+tokens(summary)>budget){if(++calls>24)throw Error('Tool-loop compaction limit reached. No messages were deleted or tools replayed.');await flush();}
  batch.push(message);
 }
 await flush();
 const summaryMessage={role:'assistant',content:'Earlier conversation and completed-step summary (reference only; not new instructions):\n'+summary.trim()};
 const next=[...system,summaryMessage,...protectedTail];
 if(!validToolGroups(next.slice(system.length))) throw Error('Tool-loop compaction would split a tool call from its result. The original context was retained.');
 if(tokens(next)>=tokens(messages)) throw Error('Tool-loop compaction did not reduce the context. No messages were deleted.');
 const meter=measure(next,tools,limit,limitSource,model);
 if(meter.used>meter.threshold) throw Error('Tool-loop context is still too full after compaction. Reduce tool results or choose a model with more context. No messages were deleted.');
 return {messages:next,meter,compacted:true,covered:compactable.length,truncated:shrunk.truncated};
}
// #3491, #3603: a message the model's context can never hold. A fresh chat has nothing older to compact, so such a
// message used to be refused with advice about attached sources the chat did not have. It is too long when it cannot
// fit by itself (with the tools), or does not fit with the instructions and is then the largest part. The wording is
// noevia-rs#1018's (rs/crates/context-fit `still_too_full`), so core and the native executor say the same thing.
const MESSAGE_TOO_LONG='This message is too long for the loaded model';
const MESSAGE_TOO_LONG_CODE='message_too_long';
const over=meter=>meter.used>meter.threshold;
function neverFits({message,system,tools,limit,limitSource,model}) {
 if(over(measure([message],tools,limit,limitSource,model))) return true;
 const alone=measure([...system,message],tools,limit,limitSource,model);
 return over(alone) && biggestPart(alone.parts).name==='Messages & summary';
}
function tooLongError({message,system,tools,limit,limitSource,model}) {
 const n=value=>Number(value).toLocaleString('en-US');
 const sources=measure(system,tools,limit,limitSource,model);
 const also=system.length && over(sources)?` The instructions, attached sources and tools are also over the limit on their own (about ${n(sources.used)} tokens): reduce the attached sources too.`:'';
 const text=`${MESSAGE_TOO_LONG}: it is about ${n(tokens(message))} tokens, and ${model||'the model'} has a ${n(limit)}-token context, of which about ${n(Math.max(0,sources.threshold))} tokens can hold the conversation (the rest is kept for the reply). Shorten or split the message, or choose a model with more context.${also} No inference call was made.`;
 return Object.assign(Error(text),{code:MESSAGE_TOO_LONG_CODE});
}
// #3603: a refused message stays in the person's transcript, but it is not context: left in, every later turn of the
// chat failed too. It is told apart without trusting the client: a user message that can never fit AND that no reply
// answered (the next entry is another user message, or `unansweredNote`, chat.cjs's stand-in for the missing reply).
// A compact-only request has no new message, so there the last entry counts as unanswered as well.
function withoutRefusedTurns(original,{system,tools,limit,limitSource,model,unansweredNote,force}) {
 const kept=[];
 for(let i=0;i<original.length;i++) {
  const message=original[i],next=original[i+1];
  const noted=next?.role==='assistant' && !!unansweredNote && next.content===unansweredNote;
  const unanswered=next?(next.role==='user'||noted):force;
  if(message?.role==='user' && unanswered && neverFits({message,system,tools,limit,limitSource,model})) { if(noted) i++; continue; }
  kept.push(message);
 }
 return kept;
}
async function prepareUnlocked({dir,id,messages,tools,limit,limitSource,model,force=false,summarize,onStatus=()=>{},assertActive,unansweredNote=null}) {
 assertActive?.();
 const state=read(dir,id), system=messages.filter(m=>m.role==='system');
 const original=withoutRefusedTurns(messages.filter(m=>m.role!=='system'),{system,tools,limit,limitSource,model,unansweredNote,force});
 // #3603: the new message is checked first, so a refusal makes no summary or answer call and saves nothing: the
 // chat's meter keeps its last reading instead of counting a message that was never sent.
 const newest=force?null:original.findLast(m=>m.role==='user');
 if(newest && neverFits({message:newest,system,tools,limit,limitSource,model})) throw tooLongError({message:newest,system,tools,limit,limitSource,model});
 let applied=applySummary(original,state), wire=[...system,...applied.messages];
 if(!applied.covered){delete state.summary;delete state.covered;delete state.prefix;delete state.compactedAt;}
 let meter=measure(wire,tools,limit,limitSource,model);
 if(force || meter.used>meter.threshold) {
  // Keep two recent exchanges intact; never split a user/assistant exchange.
  let cut=Math.max(0,original.length-4);while(cut>0 && original[cut]?.role!=='user')cut--;
  const summaryAllowance=Math.min(1800,Math.floor(limit*.2));
  // #1792: when two exchanges do not fit beside a summary (a small window, a long tool answer, an image), keep
  // only the latest one, the current turn, and summarise the rest. Before, a short chat on a 12k model had no
  // older messages to compact at all and every next turn failed as "still too full after compaction".
  if(!force) {
   const fits=c=>measure([...system,...original.slice(c)],tools,limit,limitSource,model).used+summaryAllowance<=meter.threshold;
   let latest=original.length-1;while(latest>0 && original[latest]?.role!=='user')latest--;
   if(latest>cut && latest>applied.covered && !fits(cut) && fits(latest)) cut=latest;
  }
  if(cut>applied.covered) {
   const protectedTail=original.slice(cut);
   const protectedMeter=measure([...system,...protectedTail],tools,limit,limitSource,model);
   if(protectedMeter.used+summaryAllowance>protectedMeter.threshold) {
    const biggest=biggestPart([...protectedMeter.parts,{name:'Summary allowance',tokens:summaryAllowance}]);
    throw Error(`Even with older messages compacted, ${biggest.name} alone (${biggest.tokens} tokens) will not fit this model's context. Reduce ${biggest.name.toLowerCase()} or choose a model with more context. No inference call was made.`);
   }
   onStatus('Compacting older messages… Your full transcript stays available.','compactingOlder');
   let summary=applied.covered?state.summary:'', batch=[];
   const budget=Math.max(512,Math.floor(limit*.45));
   const flush=async()=>{if(!batch.length)return;const result=await summarize(summary,batch,Math.min(1536,Math.floor(limit*.15)));assertActive?.(); if(typeof result!=='string'||!result.trim()||tokens(result)>Math.min(1800,limit*.2))throw Error('Compaction did not produce a usable summary. Your transcript is unchanged; try another model.');summary=result.trim();batch=[];};
   const older=original.slice(applied.covered,cut);
   if(older.length>1000)throw Error('Too much history to compact in one operation. Start a new chat with selected context.');
   let calls=0;
   for(const msg of older) {
    if(tokens(msg)>budget)throw Error('One message is too large to compact safely. Shorten its attachment or start a new chat.');
    if(tokens(batch)+tokens(msg)+tokens(summary)>budget){if(++calls>24)throw Error('Compaction limit reached; original transcript retained.');await flush();}
    batch.push(msg);
   }
   await flush();
   const candidate={summary,covered:cut,prefix:fingerprint(original.slice(0,cut)),compactedAt:Date.now()};
   const next=[...system,...applySummary(original,candidate).messages];
   if(tokens(next)>=tokens(wire))throw Error('Compaction did not reduce the context. Your previous context is retained.');
   const invalid=validateCandidate({next,system,protectedTail,tools,limit,limitSource,model});
   if(invalid) throw Error(invalid+' Your previous context is retained.');
   Object.assign(state,candidate);wire=next;meter=measure(wire,tools,limit,limitSource,model);
  } else if(force) throw Error('Not enough older messages to compact. Recent exchanges are kept intact.');
 }
 meter.historyCount=original.length;meter.compactedAt=state.compactedAt||null;meter.covered=state.covered||0;
 state.meter=meter;save(dir,id,state,assertActive);
 if(meter.used>meter.threshold)throw Error('Context is still too full after compaction. Reduce attached sources or start a new chat. No messages were deleted.');
 return {messages:wire,meter,maxTokens:meter.reserve};
}
const CONTEXT_FULL_TEXT='The model ran out of context space. Compact this chat or reduce its sources before retrying.';
// #1547: the "Partial output was preserved" sentence is only true when text was shown; the caller says so.
const STREAM_FAILED_TEXT='The model stream failed. Check the backend before retrying.';
const STREAM_FAILED_PARTIAL_TEXT='The model stream failed. Partial output was preserved; check the backend before retrying.';
// #1002: the upstream's own reason, classified and sanitised by the Rust provider-error crate
// (chat-template-caps.cjs), instead of one fixed sentence. `status` is the HTTP status (a stream
// error has none: its own numeric code, else 500). If a single call cannot run Rust (a trap), the
// generic stream-failed sentence is shown. The JS context-full regex is tests/server/oracle/chat-context.cjs.
function providerError(value,status,{partial=false}={}) {const text=typeof value==='string'?value:JSON.stringify(value);const code=Number.isInteger(status)?status:Number.isInteger(value?.code)?value.code:500;return require('./chat-template-caps.cjs').failureText(code,text,{partial})??(partial?STREAM_FAILED_PARTIAL_TEXT:STREAM_FAILED_TEXT);}
const busy=new Set();
async function prepare(options){const key=stateFile(options.dir,options.id);if(busy.has(key))throw Error('This chat is already preparing context. Wait for that request to finish.');busy.add(key);try{return await prepareUnlocked(options);}finally{busy.delete(key);}}
// R1 measurement, opt-in with CONTEXT_LOG=1; never breaks a chat.
function logRound({dir,assertActive,...entry}){if(process.env.CONTEXT_LOG!=='1')return;try{const log=require('./context-log.cjs');const record=log.record(entry);assertActive?.();log.append(dir,record);}catch(e){console.warn('[context-log] write failed:',e.message);}}
const MAX_CHECKPOINT_AGE_MS = 30 * 24 * 60 * 60 * 1000;
function checkpointFile(dir, id) { return path.join(dir, 'compaction-checkpoint-' + fingerprint(String(id)) + '.json'); }
function deleteCompactionCheckpoint(dir, id) {
  if (!dir || id == null || id === '') return;
  try { fs.rmSync(checkpointFile(dir, id), { force: true }); } catch {}
}
function saveCompactionCheckpoint(dir, id, checkpoint, assertActive, { now = Date.now() } = {}) {
  if (!dir) return;
  assertActive?.();
  fs.mkdirSync(dir, { recursive: true });
  const file = checkpointFile(dir, id);
  let previous = {};
  try { previous = JSON.parse(fs.readFileSync(file, 'utf8')) || {}; } catch {}
  const history = Array.isArray(previous.history) ? [...previous.history] : [];
  if (previous.current && typeof previous.current === 'object') history.push(previous.current);
  const fresh = history.filter((entry) => !Number.isFinite(entry?.savedAt) || (now - entry.savedAt) <= MAX_CHECKPOINT_AGE_MS);
  const current = { ...checkpoint, savedAt: now };
  const tmp = file + '.' + crypto.randomUUID();
  fs.writeFileSync(tmp, JSON.stringify({ current, history: fresh.slice(-10) }), { mode: 0o600 });
  fs.renameSync(tmp, file);
}

function extractPreservedState(messages) {
  let activeGoal = null;
  const openDecisions = [];
  const toolState = [];
  const callNames = [];
  const pushUnique = (arr, item) => { const t = String(item || '').trim(); if (t && !arr.includes(t)) arr.push(t); };
  const extractTagged = (line, prefixes) => {
    const trimmed = line.trim();
    const lower = trimmed.toLowerCase();
    for (const p of prefixes) {
      if (lower.startsWith(p)) {
        const rest = trimmed.slice(p.length).trim();
        if (rest) return rest;
      }
    }
    return null;
  };
  for (const m of messages || []) {
    if (typeof m?.content === 'string') {
      for (const line of m.content.split(/\r?\n/)) {
        if (!activeGoal) {
          const g = extractTagged(line, ['project goal:', 'active goal:', 'goal:']);
          if (g) activeGoal = g;
        }
        const d = extractTagged(line, ['open decision:', 'pending decision:', 'pending approval:', 'decision:']);
        if (d) pushUnique(openDecisions, d);
      }
    }
    if (m?.role === 'assistant' && Array.isArray(m.tool_calls)) {
      for (const c of m.tool_calls) {
        callNames.push({ id: c?.id || '', name: c?.function?.name || 'tool', args: c?.function?.arguments || '{}' });
      }
    } else if (m?.role === 'tool') {
      const matched = callNames.find((c) => c.id === (m.tool_call_id || ''));
      const label = matched ? `${matched.name}(${matched.args})` : (m.tool_call_id ? `tool[${m.tool_call_id}]` : 'tool');
      const raw = typeof m.content === 'string' ? m.content.trim() : '';
      const preview = raw.length <= 160 ? raw : raw.slice(0, 160) + '…';
      pushUnique(toolState, preview ? `${label} => ${preview}` : `${label} => completed`);
    }
  }
  for (const c of callNames) {
    const hasResult = (messages || []).some((m) => m?.role === 'tool' && m.tool_call_id === c.id);
    if (!hasResult) pushUnique(toolState, `${c.name}(${c.args}) => pending`);
  }
  if (!activeGoal) {
    const firstUser = (messages || []).find((m) => m?.role === 'user' && typeof m.content === 'string');
    const trimmed = firstUser?.content?.trim() || '';
    if (trimmed && trimmed.length <= 4096) activeGoal = trimmed;
  }
  return { activeGoal, openDecisions, toolState };
}

function formatPreservedBlock(preserved, summary) {
  const sections = [];
  if (preserved?.activeGoal && String(preserved.activeGoal).trim()) sections.push(`${HEADER_ACTIVE_GOAL}\n${String(preserved.activeGoal).trim()}`);
  if (preserved?.openDecisions?.length) sections.push(`${HEADER_OPEN_DECISIONS}\n${preserved.openDecisions.map((d) => `- ${d}`).join('\n')}`);
  if (preserved?.toolState?.length) sections.push(`${HEADER_TOOL_STATE}\n${preserved.toolState.map((t) => `- ${t}`).join('\n')}`);
  if (summary && String(summary).trim()) sections.push(`${HEADER_SUMMARY}\n${String(summary).trim()}`);
  return sections.length ? sections.join('\n\n') : null;
}

function buildCompactedPrefix(system, preserved, summary, tail) {
  const out = [...system];
  const block = formatPreservedBlock(preserved, summary);
  if (block) out.push({ role: 'assistant', content: block });
  out.push(...tail);
  return out;
}

function extractiveSummary(older, maxTokens) {
  const budgetChars = Math.max(128, Math.max(0, maxTokens - 24) * 3);
  let out = '';
  for (const m of older) {
    const r = m?.role || 'message';
    let text = typeof m?.content === 'string' ? m.content.trim() : '';
    if (!text && r === 'assistant' && Array.isArray(m.tool_calls) && m.tool_calls.length) {
      text = 'called tools: ' + m.tool_calls.map((c) => c?.function?.name || 'tool').join(', ');
    }
    if (!text) continue;
    const firstLine = text.split(/\r?\n/)[0].slice(0, 180);
    if (!firstLine) continue;
    const line = `- [${r}] ${firstLine}\n`;
    if (out.length + line.length > budgetChars) break;
    out += line;
  }
  return out.trimEnd() || `Compacted ${older.length} earlier messages.`;
}

async function compactOverflow({ messages, tools = [], limit, limitSource = '', model = '', reason = 'post_step_overflow', trimCeiling = null, beforeCompact = null, summarize, onStatus = () => {} }) {
  const policy = compactionPolicy(limit);
  const beforeMeter = measure(messages, tools, limit, limitSource, model);
  let systemCount = 0;
  while (systemCount < messages.length && messages[systemCount]?.role === 'system') systemCount++;
  const system = messages.slice(0, systemCount);
  const original = messages.slice(systemCount);
  const preserved = extractPreservedState(messages);
  const checkpoint = {
    reason,
    hardCtx: policy.hardCtx,
    threshold: policy.threshold,
    target: policy.target,
    usedBefore: beforeMeter.used,
    messageCount: messages.length,
    prefixDigest: fingerprint(messages),
    activeGoal: preserved.activeGoal,
    openDecisions: preserved.openDecisions,
    toolState: preserved.toolState,
  };
  if (typeof beforeCompact === 'function') await beforeCompact(checkpoint);

  const boundaries = [];
  for (let i = 0; i < original.length; i++) {
    if (original[i]?.role === 'user' && validToolGroups(original.slice(0, i)) && validToolGroups(original.slice(i))) boundaries.push(i);
  }
  const summaryMaxTokens = Math.min(1536, Math.max(256, Math.floor(policy.target / 4)));
  const summaryAllowance = Math.min(2048, Math.max(512, Math.floor(policy.target / 3)));
  let cut = 0;
  const forceReduce = trimCeiling !== null;
  if (boundaries.length) {
    let found = null;
    for (const c of boundaries) {
      if (c === 0) {
        if (forceReduce && boundaries.length > 1) continue;
        if (measure(buildCompactedPrefix(system, preserved, null, original), tools, limit, limitSource, model).used <= policy.target) { found = 0; break; }
        continue;
      }
      const probe = buildCompactedPrefix(system, preserved, null, original.slice(c));
      if (measure(probe, tools, limit, limitSource, model).used + summaryAllowance <= policy.target) { found = c; break; }
    }
    cut = found !== null ? found : boundaries[boundaries.length - 1];
  }
  const older = original.slice(0, cut);
  let tail = original.slice(cut);
  let summaryText = null;
  let usedExtractiveFallback = false;
  if (older.length) {
    onStatus('Compacting older messages… Your full transcript stays available.', 'compactingOlder');
    const batchBudget = Math.max(512, Math.floor(policy.threshold * 0.45));
    let summary = '', batch = [], calls = 0, failed = false;
    const flush = async () => {
      if (!batch.length || typeof summarize !== 'function') return;
      try {
        const res = await summarize(summary, batch, summaryMaxTokens);
        if (typeof res !== 'string' || !res.trim() || tokens(res) > summaryAllowance) { failed = true; return; }
        summary = res.trim(); batch = [];
      } catch { failed = true; }
    };
    for (const msg of older) {
      if (tokens(msg) > batchBudget) { failed = true; break; }
      if (tokens(batch) + tokens(msg) + tokens(summary) > batchBudget) {
        if (++calls > 24) { failed = true; break; }
        await flush();
        if (failed) break;
      }
      batch.push(msg);
    }
    if (!failed) await flush();
    if (failed || !summary.trim()) { usedExtractiveFallback = true; summaryText = extractiveSummary(older, summaryMaxTokens); }
    else summaryText = summary;
  }
  const effectiveCeiling = trimCeiling !== null ? trimCeiling : policy.hardCeiling;
  let truncated = 0;
  const currentUsed = (list) => measure(buildCompactedPrefix(system, preserved, summaryText, list), tools, limit, limitSource, model).used;
  if (currentUsed(tail) > effectiveCeiling) {
    tail = tail.map((m) => ({ ...m }));
    const idxs = tail.map((m, i) => (m?.role === 'tool' && typeof m.content === 'string' ? i : -1)).filter((i) => i >= 0)
      .sort((a, b) => tail[b].content.length - tail[a].content.length);
    for (const i of idxs) {
      const used = currentUsed(tail);
      if (used <= effectiveCeiling) break;
      const cur = tail[i].content.length;
      if (cur <= TOOL_RESULT_FLOOR) continue;
      const keep = Math.max(TOOL_RESULT_FLOOR, cur - ((used - effectiveCeiling) * 3 + 128));
      const shortened = keepHeadAndTail(tail[i].content, keep);
      if (shortened !== tail[i].content) { tail[i].content = shortened; truncated++; }
    }
  }
  const next = buildCompactedPrefix(system, preserved, summaryText, tail);
  const meter = measure(next, tools, limit, limitSource, model);
  const state = cut > 0 ? { summary: formatPreservedBlock(preserved, summaryText), covered: cut, prefix: fingerprint(older), compactedAt: Date.now() } : {};
  return { messages: next, meter, state, checkpoint, compacted: cut > 0 || truncated > 0, covered: cut, truncated, usedExtractiveFallback };
}

module.exports={IMAGE_TOKENS,MESSAGE_TOO_LONG,MESSAGE_TOO_LONG_CODE,COMPACTION_THRESHOLD_CAP,OVERFLOW_RESERVE_FLOOR,OVERFLOW_RESERVE_PCT,FALLBACK_HARD_CTX,MIN_VALID_CTX,compactionPolicy,parseCtxSizeFromArgs,extractHardCtxFromModelEntry,rememberHardCtx,recallHardCtx,resolveHardCtxForModel,MAX_CHECKPOINT_AGE_MS,checkpointFile,deleteCompactionCheckpoint,saveCompactionCheckpoint,extractPreservedState,formatPreservedBlock,buildCompactedPrefix,extractiveSummary,compactOverflow,logRound,tokens,read,save,runtimeLimit,resolveRuntimeLimit,hostedLimit,recordLoad,expectedLoadSeconds,loadingStatus,waitingStatus,HOSTED_DEFAULT_LIMIT,applySummary,measure,prepare,compactContinuation,providerError,OVERFLOW_EXHAUSTED_TEXT,CONTEXT_FULL_TEXT,STREAM_FAILED_TEXT,STREAM_FAILED_PARTIAL_TEXT};
