import { isDisplayableRoutingDecision } from '../../shared/current-routing';
import type { RoutingDecision } from '../../shared/types';
import '../i18n/chat';
import { t, type V2Key } from '../i18n';
import { fallbackNotes } from './route-fallback-note';

// C8 Why Auto picked this model. Classic's RoutingDetails (ChatView.tsx) shows the same facts in the engine's words ("local logit", "decision service",
// "uncalibrated preferences"); this says them for a person who has never heard of a router. The decision comes from the server on the reply
// (`routingDecision`); the same guard classic uses (isDisplayableRoutingDecision) decides whether there is anything to show, so a record saved by
// an older build, hand-edited, or merged from another device never crashes the chat: it just shows nothing. Pure, no React.

const ROLES = ['fast', 'smart', 'code'] as const;
const isRole = (id: unknown): id is (typeof ROLES)[number] => (ROLES as readonly unknown[]).includes(id);
const WHY: Record<string, V2Key> = {
  disabled: 'chat.why.reason.disabled',
  'no-backend': 'chat.why.reason.noBackend',
  'missing-roles': 'chat.why.reason.missingRoles',
  deadline: 'chat.why.reason.deadline',
  'no-backend-answered': 'chat.why.reason.noBackendAnswered',
  'low-confidence': 'chat.why.reason.lowConfidence',
  rejected: 'chat.why.reason.rejected',
};
const CAUSE: Record<string, V2Key> = {
  'http-503': 'chat.why.cause.http503',
  deadline: 'chat.why.cause.deadline',
  network: 'chat.why.cause.network',
  benched: 'chat.why.cause.benched',
  'http-422': 'chat.why.cause.http422',
};

export interface RouteFacts {
  /** The collapsed line: "Why Smart?". */
  label: string;
  /** What happened, in a sentence. */
  summary: string;
  /** Set when Noevia first leaned one way and used another. */
  lean: string | null;
  /** #3505: one sentence for each role that answered with another model because its own is gone; [] for a reply with none (or a field that is not shaped right). */
  fallbacks: string[];
  options: { id: string; name: string; for: string; score: string; chosen: boolean }[];
  /** How long the check took, when the server said. */
  took: string | null;
  /** What the numbers mean; null when no number is shown. */
  note: string | null;
}

const NO_SCORE = '—';
const roleName = (id: string): string => (isRole(id) ? t(`chat.route.name.${id}` as V2Key) : id);

/** The facts of one reply's routing, or null when there is nothing to show. */
export function routeFacts(decision: unknown): RouteFacts | null {
  if (!isDisplayableRoutingDecision(decision)) return null;
  const d: RoutingDecision = decision;
  const used = roleName(d.effectiveRole);
  let summary: string;
  if (d.status === 'accepted') {
    summary = t('chat.why.accepted', { role: used });
  } else {
    const why = t(WHY[d.fallbackReason ?? ''] ?? 'chat.why.reason.unknown');
    const cause = d.fallbackCause && d.fallbackCause !== d.fallbackReason ? CAUSE[d.fallbackCause] : undefined;
    summary = cause ? t('chat.why.fallbackCause', { why, cause: t(cause), role: used }) : t('chat.why.fallback', { why, role: used });
  }
  const leaned = typeof d.selectedRole === 'string' && isRole(d.selectedRole) && d.selectedRole !== d.effectiveRole ? d.selectedRole : null;
  const scores = d.scores && typeof d.scores === 'object' ? d.scores : {};
  const options = d.offered.slice(0, 3).filter((o) => o && isRole(o.id)).map((o) => ({
    id: o.id,
    name: roleName(o.id),
    for: t(`chat.why.for.${o.id as (typeof ROLES)[number]}` as V2Key),
    score: Object.hasOwn(scores, o.id) && Number.isFinite(scores[o.id]) ? (Math.round(scores[o.id] * 100) / 100).toString() : NO_SCORE,
    chosen: o.id === d.effectiveRole,
  }));
  return {
    label: t('chat.why.label'),
    summary,
    lean: leaned ? t('chat.why.leaned', { first: roleName(leaned), role: used }) : null,
    fallbacks: fallbackNotes({ routingDecision: d }),
    options,
    took: Number.isFinite(d.latencyMs) && d.latencyMs !== null ? `${Math.max(1, Math.round(d.latencyMs))} ms` : null,
    note: options.some((o) => o.score !== NO_SCORE) ? t('chat.why.note') : null,
  };
}
