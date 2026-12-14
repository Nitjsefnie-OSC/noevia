import type { Message } from '../../shared/types';
import '../i18n/chat';
import { t } from '../i18n';
import { formatCount, formatFixed, formatPct } from '../i18n/format';

// C16 The speed line under a reply. Classic's live stats bar (StatsBar.tsx) shows tokens per second, time to the first word, the GPU and the speed-up
// ("MTP") acceptance. v2 shows the reply's own figures in one quiet line, in plain words; the engine and GPU figures stay in the Engine page's strip. A figure
// the stream did not report is left out, never shown as zero. Pure, no React.

type Usage = {
  timeToFirstToken?: unknown;
  drafted?: unknown;
  accepted?: unknown;
  contextUsed?: unknown;
  contextSize?: unknown;
  totalTokens?: unknown;
  promptTokens?: unknown;
  completionTokens?: unknown;
};
const finite = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v);
const count = (v: unknown): v is number => finite(v) && Number.isSafeInteger(v) && v >= 0;

/** What the stream's usage event adds to a reply: seconds to the first word, draft acceptance rate, and context used/size (only when reported by the engine). */
export function replyExtrasFromUsage(ev: Usage): Message['replyExtras'] | null {
  const first = finite(ev.timeToFirstToken) && ev.timeToFirstToken >= 0 ? ev.timeToFirstToken : null;
  const rate = count(ev.drafted) && ev.drafted > 0 && count(ev.accepted) && ev.accepted <= ev.drafted ? ev.accepted / ev.drafted : null;
  const contextUsed = count(ev.contextUsed)
    ? ev.contextUsed
    : count(ev.totalTokens)
      ? ev.totalTokens
      : count(ev.promptTokens) && count(ev.completionTokens)
        ? ev.promptTokens + ev.completionTokens
        : null;
  const contextSize = count(ev.contextSize) && ev.contextSize > 0 ? ev.contextSize : null;
  if (first === null && rate === null && contextUsed === null && contextSize === null) return null;
  return {
    firstTokenSeconds: first,
    mtpRate: rate,
    ...(contextUsed !== null ? { contextUsed } : {}),
    ...(contextSize !== null ? { contextSize } : {}),
  };
}

/** The line: speed, size, total time, then the extras. */
export function statsLine(m: Pick<Message, 'stats' | 'replyExtras'>): string {
  const s = m.stats;
  const x = m.replyExtras;
  return [
    s?.tokensPerSecond ? t('chat.stats.tokensPerSecond', { value: formatFixed(s.tokensPerSecond, 1) }) : null,
    s?.completionTokens ? t('chat.stats.tokens', { count: formatCount(s.completionTokens, undefined, 0) }) : null,
    s?.elapsedMs ? t('chat.stats.seconds', { value: formatFixed(s.elapsedMs / 1000, 1) }) : null,
    x?.firstTokenSeconds != null ? t('chat.stats.firstWord', { value: formatFixed(x.firstTokenSeconds, x.firstTokenSeconds < 10 ? 2 : 1) }) : null,
    x?.mtpRate != null ? t('chat.stats.speedUp', { percent: formatPct(Math.round(x.mtpRate * 100)) }) : null,
  ].filter(Boolean).join(' · ');
}

/** Engine metrics for a completed assistant reply: context used / context size and draft acceptance rate, with honest "not reported" when absent. */
export function engineMetricsLine(m: Pick<Message, 'stats' | 'replyExtras'>): string {
  const s = m.stats;
  const x = m.replyExtras;
  const used = x?.contextUsed != null
    ? x.contextUsed
    : s?.totalTokens != null
      ? s.totalTokens
      : s?.promptTokens != null && s?.completionTokens != null
        ? s.promptTokens + s.completionTokens
        : null;
  const size = x?.contextSize != null && x.contextSize > 0 ? x.contextSize : null;
  const ctxPart = used != null && size != null
    ? t('chat.stats.contextUsedSize', { used: formatCount(used, undefined, 0), size: formatCount(size, undefined, 0) })
    : used != null
      ? t('chat.stats.contextUsedOnly', { used: formatCount(used, undefined, 0) })
      : t('chat.stats.contextNotReported');
  const draftPart = x?.mtpRate != null
    ? t('chat.stats.draftAcceptance', { percent: formatPct(Math.round(x.mtpRate * 100)) })
    : t('chat.stats.draftNotReported');
  return `${ctxPart} · ${draftPart}`;
}
