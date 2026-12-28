// Pure helpers for the server-backed "Will it fit?" memory estimate (GET /api/models/estimate).
// No fetches or React imports, so client tests load this module alone.

export interface EstimateRow { ctx: number; kvQ8Gib: number }
export interface EstimateInputs {
  model: string;
  budgetGib: number | null;
  chat: boolean;
  sizeable: boolean;
  arch: string;
  nativeCtx: number | null;
  modelGib: number;
  pinnedGib: number;
  reserveGib: number;
  safety: number;
  moe: boolean;
  rows: EstimateRow[];
  current: { ctx: number | null; kv: string | null };
  cacheRamGib: number | null;
}

export type EstimateVerdict = 'fits' | 'tight' | 'no';

export interface EstimateCalc {
  ctx: number;
  kv: string;
  kvGib: number;
  overheadGib: number;
  totalGib: number;
}

export type EstimateRecommendation =
  | { kind: 'use'; ctx: number; kv: string; totalGib: number; verdict: 'fits' | 'tight' }
  | { kind: 'smaller'; floorGib: number; moe: boolean }
  | { kind: 'unavailable'; reason: 'not-chat' | 'no-layout'; arch: string };

// Bytes per cache element from llama.cpp block layouts; server rows are sized at q8_0.
export const KV_BYTES: Record<string, number> = {
  bf16: 2,
  f16: 2,
  q8_0: 1.0625,
  q5_1: 0.75,
  q5_0: 0.6875,
  q4_1: 0.625,
  q4_0: 0.5625,
};

export const KV_CHOICES = ['bf16', 'f16', 'q8_0', 'q5_1', 'q5_0'] as const;

const round2 = (n: number) => Math.round(n * 100) / 100;
const finiteNum = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null);
const cacheOf = (inputs: EstimateInputs) => (inputs.cacheRamGib != null && inputs.cacheRamGib > 0 ? inputs.cacheRamGib : 0);

/** Headroom under which a fit is only "tight": 10% of the budget, at least 1 GiB. */
export function tightMargin(budgetGib: number): number {
  return Math.max(1, budgetGib * 0.1);
}

/** Parse and validate GET /api/models/estimate response. Returns null when malformed. */
export function parseModelEstimate(raw: unknown): EstimateInputs | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  const model = typeof o.model === 'string' ? o.model : '';
  if (!model) return null;
  const rowsRaw = Array.isArray(o.rows) ? o.rows : [];
  const rows: EstimateRow[] = [];
  for (const r of rowsRaw) {
    if (!r || typeof r !== 'object') continue;
    const ctx = finiteNum((r as Record<string, unknown>).ctx);
    const kvQ8Gib = finiteNum((r as Record<string, unknown>).kvQ8Gib);
    if (ctx != null && ctx > 0 && kvQ8Gib != null && kvQ8Gib >= 0) rows.push({ ctx, kvQ8Gib });
  }
  rows.sort((a, b) => a.ctx - b.ctx);
  const cur = o.current && typeof o.current === 'object' ? (o.current as Record<string, unknown>) : {};
  const budgetGib = finiteNum(o.budgetGib);
  return {
    model,
    budgetGib: budgetGib != null && budgetGib > 0 ? budgetGib : null,
    chat: o.chat !== false,
    sizeable: o.sizeable === true,
    arch: typeof o.arch === 'string' ? o.arch : '',
    nativeCtx: finiteNum(o.nativeCtx),
    modelGib: finiteNum(o.modelGib) ?? 0,
    pinnedGib: finiteNum(o.pinnedGib) ?? 0,
    reserveGib: finiteNum(o.reserveGib) ?? 0,
    safety: finiteNum(o.safety) ?? 1.05,
    moe: o.moe === true,
    rows,
    current: {
      ctx: finiteNum(cur.ctx),
      kv: typeof cur.kv === 'string' && cur.kv ? cur.kv : null,
    },
    cacheRamGib: finiteNum(o.cacheRamGib),
  };
}

/** Nearest estimated row at or above `ctx` (or the largest row when `ctx` exceeds all). */
export function rowFor(inputs: EstimateInputs, ctx: number): EstimateRow | null {
  return inputs.rows.find((r) => r.ctx >= ctx) ?? inputs.rows[inputs.rows.length - 1] ?? null;
}

/** Estimated GiB for one context and KV cache type, including server reserve, safety margin, and prompt cache. */
export function estimateGib(inputs: EstimateInputs, ctx: number, kv: string): EstimateCalc | null {
  const row = rowFor(inputs, ctx);
  const per = KV_BYTES[kv];
  if (!row || !per) return null;
  const kvGib = row.kvQ8Gib * (per / KV_BYTES.q8_0);
  const base = inputs.modelGib + kvGib + inputs.pinnedGib + inputs.reserveGib;
  const totalGib = round2(base * inputs.safety + cacheOf(inputs));
  const overheadGib = round2(Math.max(0, totalGib - inputs.modelGib - kvGib));
  return { ctx: row.ctx, kv, kvGib: round2(kvGib), overheadGib, totalGib };
}

export function verdictFor(totalGib: number, budgetGib: number): EstimateVerdict {
  if (totalGib > budgetGib) return 'no';
  return budgetGib - totalGib < tightMargin(budgetGib) ? 'tight' : 'fits';
}

/** Highest estimated context that fits `budgetGib` (preferring q8_0 before q5_1/q5_0). */
export function recommendEstimate(inputs: EstimateInputs, budgetGib: number): EstimateRecommendation {
  if (!inputs.chat) return { kind: 'unavailable', reason: 'not-chat', arch: inputs.arch };
  if (!inputs.sizeable || inputs.rows.length === 0) return { kind: 'unavailable', reason: 'no-layout', arch: inputs.arch };
  const desc = [...inputs.rows].sort((a, b) => b.ctx - a.ctx);
  for (const kv of ['q8_0', 'q5_1', 'q5_0']) {
    for (const row of desc) {
      const est = estimateGib(inputs, row.ctx, kv);
      if (!est) continue;
      const verdict = verdictFor(est.totalGib, budgetGib);
      if (verdict !== 'no') return { kind: 'use', ctx: est.ctx, kv, totalGib: est.totalGib, verdict };
    }
  }
  const floorGib = round2((inputs.modelGib + inputs.pinnedGib + inputs.reserveGib) * inputs.safety + cacheOf(inputs));
  return { kind: 'smaller', floorGib, moe: inputs.moe };
}
