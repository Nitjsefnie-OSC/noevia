import { withoutRefusedTurns } from '../../shared/applied-writes';
import { latestMeasurement, newerMeter, unmeasuredTokens } from '../../shared/context-meter';
import type { ContextMeter, Message } from '../../shared/types';
import '../i18n/chat';
import { t, type V2Key } from '../i18n';

// C15: how full the model's memory for one chat is. The arithmetic is classic's (ChatContext.tsx): the server's measurement,
// plus what has been written since it measured, against the limit. Pure so the thresholds are tested without a page.

/** Below WARN the chat has plenty of room; from WARN it is getting full; from FULL the next message may start summarising. */
export const WARN_AT = 80;
export const FULL_AT = 95;
/** Classic offers Compact once a chat is long enough that summarising is a real option, even with no measurement yet. */
export const COMPACTABLE_MESSAGES = 6;

export type MeterLevel = 'ok' | 'warn' | 'full';
export const levelFor = (percent: number): MeterLevel => (percent >= FULL_AT ? 'full' : percent >= WARN_AT ? 'warn' : 'ok');

export interface MeterView { meter: ContextMeter; used: number; percent: number; level: MeterLevel; live: boolean }

/** What to show, or null when there is no measurement. `fetched` is the server's latest snapshot. */
export function meterView(messages: readonly Message[], fetched: ContextMeter | null, streaming: boolean): MeterView | null {
  const meter = newerMeter(latestMeasurement(messages)?.meter ?? null, fetched, streaming);
  if (!meter) return null;
  const last = messages.at(-1);
  const live = streaming && last?.role === 'assistant' ? Math.ceil((last.reasoning?.length || 0) / 3) : 0;
  // #3603: a message the server refused as too long was never read, so it takes no memory.
  const used = (meter.used || 0) + live + unmeasuredTokens(withoutRefusedTurns(messages), meter.historyCount);
  const percent = Math.max(0, Math.min(100, Math.round((100 * used) / meter.limit)));
  return { meter, used, percent, level: levelFor(percent), live: live > 0 };
}

/** Plain names for the parts the server lists in English (it also sends where the limit came from). */
const PART_WORDS: Record<string, V2Key> = {
  'Messages & summary': 'chat.memory.part.messages',
  'Instructions, memory & sources': 'chat.memory.part.instructions',
  Tools: 'chat.memory.part.tools',
  'Thinking & answer reserve': 'chat.memory.part.reserve',
  'Estimation safety buffer': 'chat.memory.part.safety',
  'Free space': 'chat.memory.part.free',
};
export const partWord = (name: string): string => (PART_WORDS[name] ? t(PART_WORDS[name]) : name);

/** The one-line state, in words a person would use. A chat with too little in it has nothing to summarise, so it is not told to compact. */
export function meterSentence(level: MeterLevel, compactable = true): string {
  if (level === 'full') return compactable ? t('chat.memory.fullCompact') : t('chat.memory.fullNew');
  if (level === 'warn') return compactable ? t('chat.memory.warnCompact') : t('chat.memory.warn');
  return '';
}

/** The confirm dialog's words, read when shown (getters), in the language in force then. */
export const COMPACT_CONFIRM = {
  get title() { return t('chat.memory.confirmTitle'); },
  get body() { return t('chat.memory.confirmBody'); },
};

/** Owner compaction rule (2026-12-13): T = min(300_000, hardCtx - R) with R = max(32_768, 12% of hardCtx),
 *  clamped proportionally on small windows (<80K) so T stays positive. */
export const COMPACTION_THRESHOLD_CAP = 300_000;
export const OVERFLOW_RESERVE_FLOOR = 32_768;
export const OVERFLOW_RESERVE_PCT = 12;
export const FALLBACK_HARD_CTX = 8_192;

export interface CompactionPolicy {
  hardCtx: number;
  reserve: number;
  threshold: number;
  target: number;
}

export function compactionPolicyFor(hardCtx: number): CompactionPolicy {
  const h = Number.isFinite(hardCtx) && hardCtx >= 2048 ? Math.floor(hardCtx) : FALLBACK_HARD_CTX;
  const pctReserve = Math.ceil((h * OVERFLOW_RESERVE_PCT) / 100);
  const rawReserve = Math.max(OVERFLOW_RESERVE_FLOOR, pctReserve);
  const smallWindowCap = Math.floor(h / 4) + Math.ceil((h * 15) / 100);
  const reserve = Math.min(rawReserve, smallWindowCap);
  const threshold = Math.min(COMPACTION_THRESHOLD_CAP, Math.max(0, h - reserve));
  return { hardCtx: h, reserve, threshold, target: Math.floor(threshold / 2) };
}
