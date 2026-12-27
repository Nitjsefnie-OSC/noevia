import { helperKindOf } from '../../shared/model-kind';
import { readLoopAdapter } from '../../shared/loop-adapter';
import type { InstalledModel } from '../../shared/types';

// The model picker's capability tiers, and the facts each row shows. One file holds every rule, so the picker, the badges and the tests agree.
//
// The client never knows a model by name (owner order, see tests/client/no-old-names.test.cjs), so nothing here is a list of models. Every fact comes
// from what the server's models list says about a row, or from a rule over that data:
//   - Tier: a valid `tier` on the row wins. A row of a helper kind (drafter, embedding, reranker, projector, control, system) is System & Draft.
//     Otherwise the size decides (`placeBySize`): the parameter count the id writes ("35B-A3B", "E4B"), else an estimate from the file size.
//   - Vision: the row's kind or its `vision` label, or `vision` in the row's `capabilities`.
//   - Tools, Reasoning, Multi-Agent: only from the row's `capabilities` list. The server does not send one yet, so today these three badges stay off
//     until the backend adds it; the page does not guess them.
//   - Looped Depth: only from the row's `loopAdapter.available` (the engine's own statement), never from a name.
//   - Inside a tier the smaller file comes first (more capability for its size); rows of equal size keep the server's order.
// A model nothing is known about lands in the middle tier and wears no badge it cannot prove, so a new model never breaks the list.

export type ModelTier = 'frontier' | 'flagship' | 'balanced' | 'swift' | 'system';

/** Display order of the tiers, top to bottom. */
export const MODEL_TIERS: readonly ModelTier[] = ['frontier', 'flagship', 'balanced', 'swift', 'system'];

// ── Parameter count, from the model's id ─────────────────────────────────────────────────────────────────────────────────

/** "35B" total and "3B" active parameters as the id writes them ("35B-A3B"); "E4B" is read as 4B. Null where the id says nothing. */
export function paramsFromId(id: string): { total: number; active: number | null } | null {
  const name = String(id || '').replace(/\.gguf$/i, '');
  const total = /(?:^|[-_ ])e?(\d+(?:\.\d+)?)b(?=$|[-_ .])/i.exec(name);
  if (!total) return null;
  const active = /(?:^|[-_ ])a(\d+(?:\.\d+)?)b(?=$|[-_ .])/i.exec(name);
  return { total: Number(total[1]), active: active ? Number(active[1]) : null };
}

const billions = (n: number) => `${Number.isInteger(n) ? n : n.toFixed(1)}B`;

/** The parts of the parameter hint ("35B", and "3B" when only that many are active at a time), unformatted words left to the caller. */
export function paramsHint(id: string): { total: string; active: string | null } | null {
  const p = paramsFromId(id);
  return p ? { total: billions(p.total), active: p.active !== null && p.active < p.total ? billions(p.active) : null } : null;
}

// ── Placing a chat model by size ─────────────────────────────────────────────────────────────────────────────────────────

/** Billions of parameters the model is worth for placement: the id's own count, else a size-on-disk estimate (a 4-bit file is about 0.55 GB per billion). */
function sizeBillions(row: Pick<InstalledModel, 'name' | 'sizeGB'>): number | null {
  const p = paramsFromId(row.name);
  if (p) return p.total;
  return typeof row.sizeGB === 'number' && row.sizeGB > 0 ? row.sizeGB / 0.55 : null;
}

/** 100B and up is Frontier, 30B and up Flagship, 10B and up Balanced, smaller Swift; a model with no size at all is Balanced. */
export function placeBySize(row: Pick<InstalledModel, 'name' | 'sizeGB'>): ModelTier {
  const b = sizeBillions(row);
  if (b === null) return 'balanced';
  return b >= 100 ? 'frontier' : b >= 30 ? 'flagship' : b >= 10 ? 'balanced' : 'swift';
}

// ── One row's profile ────────────────────────────────────────────────────────────────────────────────────────────────────

export type ModelBadge = 'vision' | 'tools' | 'reasoning' | 'loopedDepth' | 'multiAgent';
/** Badge display order. */
export const MODEL_BADGES: readonly ModelBadge[] = ['vision', 'tools', 'reasoning', 'loopedDepth', 'multiAgent'];

export interface TieredModel {
  model: InstalledModel;
  tier: ModelTier;
  /** Where the tier came from: the server's own tier, the server's own kind or a helper name, or the size rule. */
  source: 'server' | 'kind' | 'size';
  badges: readonly ModelBadge[];
}

/** Speculative-decoding helper files by the words their ids use for them (`dflash2`, `dmtp`, `dspark`): never a chat answer, whatever the row's kind says. */
const HELPER_NAME = /(?:^|[-_/])(?:dflash\d*|dmtp|dspark)(?:$|[-_./])/i;

const isTier = (v: unknown): v is ModelTier => typeof v === 'string' && (MODEL_TIERS as readonly string[]).includes(v);

/** A row's tier and badges, from what the row itself says. */
export function tierModel(model: InstalledModel): TieredModel {
  const rowVision = model.kind === 'vision' || (model.labels ?? []).some((l) => /^vision$/i.test(l));
  const looped = readLoopAdapter(model.loopAdapter)?.available === true;
  const caps = Array.isArray(model.capabilities) ? new Set(model.capabilities.filter((c): c is string => typeof c === 'string')) : null;
  const has = (cap: string) => caps?.has(cap) === true;
  const nonChatKind = typeof model.kind === 'string' && model.kind !== 'chat' && model.kind !== 'vision';
  let tier: ModelTier;
  let source: TieredModel['source'];
  if (model.system === true || nonChatKind || HELPER_NAME.test(model.name) || (model.kind === undefined && helperKindOf(model) !== 'other')) { tier = 'system'; source = 'kind'; }
  else if (isTier(model.tier)) { tier = model.tier; source = 'server'; }
  else { tier = placeBySize(model); source = 'size'; }
  const on = tier !== 'system';
  const badges = MODEL_BADGES.filter((b) => on && (b === 'vision' ? rowVision || has('vision') : b === 'tools' ? has('tools') : b === 'reasoning' ? has('reasoning') : b === 'loopedDepth' ? looped : has('multi-agent')));
  return { model, tier, source, badges };
}

/** Rows of one tier, best first: the smaller file first (more capability for its size); equal sizes, and rows with no size, keep the server's order. */
export function sortTier(rows: readonly TieredModel[]): TieredModel[] {
  return [...rows].sort((a, b) => {
    const x = a.model.sizeGB, y = b.model.sizeGB;
    return typeof x === 'number' && typeof y === 'number' ? x - y : 0;
  });
}

export interface TierGroup { tier: ModelTier; rows: TieredModel[] }

/** The picker's groups: only tiers that have rows, in tier order, each sorted. A model that is no chat model at all lands in System & Draft. */
export function groupModels(models: readonly InstalledModel[]): TierGroup[] {
  const tiered = models.map(tierModel);
  return MODEL_TIERS.map((tier) => ({ tier, rows: sortTier(tiered.filter((r) => r.tier === tier)) })).filter((g) => g.rows.length > 0);
}

/** Every word of the search counts by itself, in any order: "35b think" finds "Think-35B". */
export function everyWord(text: string, query: string): boolean {
  const hay = text.toLowerCase();
  return query.trim().toLowerCase().split(/\s+/).every((word) => hay.includes(word));
}
/** Whether a row matches what was typed in the picker's search box (case-insensitive, over the id and its tidy name). */
export function matchesQuery(model: InstalledModel, tidyName: string, query: string): boolean {
  return everyWord(`${model.name} ${tidyName}`, query);
}
