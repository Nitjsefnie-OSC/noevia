'use strict';
const LIVE_FRESH_MS = 5000;
const finiteNonNeg = v => typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : null;
function parseMetrics(text) {
  const values = {};
  for (const line of String(text || '').split('\n')) {
    const match = /^llamacpp:([a-z_]+)\s+([^\s]+)$/.exec(line);
    if (!match) continue;
    const n=Number(match[2]);
    if (Number.isFinite(n) && n>=0) values[match[1]]=n;
  }
  return values;
}
function summarizeLive(values, prev = null, atMs = Date.now()) {
  const v = values || {};
  const reqProcessing = finiteNonNeg(v.requests_processing);
  const reqPrompt = finiteNonNeg(v.requests_prompt);
  const reqGenerating = finiteNonNeg(v.requests_generating);
  const liveTokens = finiteNonNeg(v.tokens_predicted_live_total);
  const liveTpsRaw = finiteNonNeg(v.predicted_tokens_seconds_live);
  let state, phase = null;
  if (reqGenerating !== null && reqGenerating > 0) {
    state = 'busy';
    phase = 'generating';
  } else if (reqPrompt !== null && reqPrompt > 0) {
    state = 'busy';
    phase = 'prompt';
  } else if (reqProcessing !== null && reqProcessing > 0) {
    state = 'busy';
  } else if (reqProcessing !== null || reqPrompt !== null || reqGenerating !== null) {
    state = 'idle';
  } else {
    return null;
  }
  let liveDeltaTps = null;
  if (prev && liveTokens !== null && Number.isFinite(prev.tokens) && Number.isFinite(prev.atMs) && Number.isFinite(atMs)) {
    const dtMs = atMs - prev.atMs;
    const deltaTokens = liveTokens - prev.tokens;
    if (dtMs > 0 && dtMs < LIVE_FRESH_MS && deltaTokens > 0) {
      liveDeltaTps = Math.round((deltaTokens / (dtMs / 1000)) * 10) / 10;
    }
  }
  const tokensPerSecond = state === 'idle'
    ? null
    : (liveTpsRaw !== null && liveTpsRaw > 0
      ? liveTpsRaw
      : (phase === 'generating' ? liveDeltaTps : null));
  return {
    state,
    phase,
    tokens_per_second: tokensPerSecond,
    requests_prompt: reqPrompt,
    requests_generating: reqGenerating,
    tokens_predicted_live_total: liveTokens,
  };
}
function summarize(rows) {
  const sum = key => rows.length && rows.every(r=>Number.isFinite(r.values[key])) ? rows.reduce((n,r)=>n+r.values[key],0) : null;
  const nonNegSum = key => rows.length && rows.every(r=>finiteNonNeg(r.values[key])!==null) ? rows.reduce((n,r)=>n+r.values[key],0) : null;
  const out = {
    // Native totals are for currently loaded processes, and reset on eviction.
    scope:'loaded model processes; counters reset on unload',
    tokens_per_second:sum('predicted_tokens_seconds'),
    input_tokens_total:sum('prompt_tokens_total'), output_tokens_total:sum('tokens_predicted_total'),
    mtp:rows.flatMap(({model,values:v})=>{
      const drafted=v.spec_decode_num_draft_tokens_total,accepted=v.spec_decode_num_accepted_tokens_total;
      return drafted>0 && Number.isFinite(accepted) && accepted<=drafted ? [{model,drafted,accepted,rate:accepted/drafted,source:'backend total'}] : [];
    }),
  };
  const requests_prompt = nonNegSum('requests_prompt');
  const requests_generating = nonNegSum('requests_generating');
  const tokens_predicted_live_total = nonNegSum('tokens_predicted_live_total');
  const predicted_tokens_seconds_live = nonNegSum('predicted_tokens_seconds_live');
  if (requests_prompt !== null || requests_generating !== null || tokens_predicted_live_total !== null || predicted_tokens_seconds_live !== null) {
    out.requests_prompt = requests_prompt;
    out.requests_generating = requests_generating;
    out.tokens_predicted_live_total = tokens_predicted_live_total;
    out.predicted_tokens_seconds_live = predicted_tokens_seconds_live;
    out.phase = requests_generating !== null && requests_generating > 0
      ? 'generating'
      : (requests_prompt !== null && requests_prompt > 0 ? 'prompt' : null);
  }
  return out;
}
module.exports={parseMetrics,summarize,summarizeLive};
