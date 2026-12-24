// Chat chrome the app itself writes into a reply (#626): the sender label of an Auto-routed or
// stopped reply. The stored label stays the compact English token (reply telemetry and saved chats
// read it), and this puts the interface language on it when it is drawn. Pure and free of React.
import type { MessageKey } from './i18n/core';
import { toolboxCopy } from './toolbox-copy';
import { toolLabel } from './tool-copy';
import { LEGACY_CODE_TASK_SENDER } from './legacy-wire-names';

type Translator = (key: MessageKey, params?: Record<string, string | number>) => string;

const ROUTES = ['fast', 'smart', 'code', 'creative'] as const;

/** The compact English label of a not-yet-routed Auto reply (also the composer's model label). */
export const AUTO_PENDING_LABEL = 'Auto (Fast/Smart)';
/** The stored sender of a reply that starts a code task, drawn as the mode's name ("Task"). Chats saved by older builds hold
 *  LEGACY_CODE_TASK_SENDER instead; both are drawn the same. */
export const CODE_TASK_SENDER = 'Task';
export const CODE_TASK_SENDERS: readonly string[] = [CODE_TASK_SENDER, LEGACY_CODE_TASK_SENDER];

/** "Auto (fast)" -> "Auto (Schnell)"; "Auto (Fast/Smart)" -> "Auto (Schnell/Smart)"; "Stopped" -> "Gestoppt";
 *  any other label (a model name) as it is. */
export function senderLabelText(t: Translator, label: string): string {
  const bare = label.replace(/^Assistant · /, '');
  if (bare === AUTO_PENDING_LABEL) return t('composer.autoFastSmart');
  const auto = /^Auto \((\w+)\)$/.exec(bare);
  if (auto) {
    const route = (ROUTES as readonly string[]).includes(auto[1]) ? t(`chat.route.name.${auto[1]}` as MessageKey) : auto[1];
    return t('chat.route.auto', { route });
  }
  if (bare === 'Stopped') return t('chat.stopped.sender');
  if (CODE_TASK_SENDERS.includes(bare)) return t('projects.modeCodeTask');
  return bare;
}

/** A route role in the interface language ("fast" -> "Schnell"); an id this build does not know stays as it is (#624). */
export function routeRoleName(t: Translator, role: string): string {
  return (ROUTES as readonly string[]).includes(role) ? t(`chat.route.name.${role}` as MessageKey) : role;
}

/** The catalogue's text for a key, or the fallback when the key is not in the catalogue. */
function byKey(t: Translator, key: string, fallback: string): string {
  const text = t(key as MessageKey);
  return text === key ? fallback : text;
}

/** The "Effort: high · provider parameter" line of a reply, in the interface language (#624). #1476: a
 *  Standard reply (mode "off") is named too, as "Effort: standard · model default", not left unlabelled. */
export function effortLineText(t: Translator, effort: string | undefined, mode: string): string {
  return t('chat.effort.line', {
    effort: byKey(t, `chat.effort.value.${effort ?? ''}`, effort ?? ''),
    basis: mode === 'real' ? t('chat.effort.real') : mode === 'off' ? t('chat.effort.off') : t('chat.effort.hint'),
  });
}

/** #1449: what a `loadingModel` status says about the load: the model, the routed role (fast/smart/code)
 *  and the expected wait, which the server sends only once it has measured a load of that model.
 *  noevia#2115: a `waitingForModel` status adds the turn's place in the local model's queue and how long it
 *  has waited, while another chat's model is in use. */
export type StatusDetail = { model?: string; role?: string; expectedSeconds?: number; position?: number; waitedSeconds?: number };

/** The status detail the server sent, checked field by field; anything else is no detail. */
export function statusDetail(value: unknown): StatusDetail | undefined {
  if (!value || typeof value !== 'object') return undefined;
  const v = value as Record<string, unknown>;
  const out: StatusDetail = {};
  if (typeof v.model === 'string' && v.model.trim()) out.model = v.model.trim().slice(0, 200);
  if (typeof v.role === 'string' && v.role.trim()) out.role = v.role.trim().slice(0, 40);
  if (typeof v.expectedSeconds === 'number' && Number.isFinite(v.expectedSeconds) && v.expectedSeconds >= 1) out.expectedSeconds = Math.round(v.expectedSeconds);
  if (typeof v.position === 'number' && Number.isInteger(v.position) && v.position >= 1 && v.position <= 10000) out.position = v.position;
  if (typeof v.waitedSeconds === 'number' && Number.isFinite(v.waitedSeconds) && v.waitedSeconds >= 0 && v.waitedSeconds <= 604800) out.waitedSeconds = Math.round(v.waitedSeconds);
  return out.model || out.role || out.expectedSeconds || out.position ? out : undefined;
}

/** The in-progress line of a reply. The server sends a stable id with its English text; the id is
 *  worded from the catalogue and the English stays as the fallback for an id this build lacks (#624).
 *  #1449: a `loadingModel` line with a model in its detail names the model, its role and the wait.
 *  noevia#2115: a `waitingForModel` line names the model, its role, the place in the queue and the wait so far. */
export function statusLineText(t: Translator, id: string | undefined, text: string | undefined, detail?: StatusDetail): string {
  if (!id) return text ?? '';
  if (id === 'loadingModel' && detail?.model) {
    const role = detail.role ? routeRoleName(t, detail.role) : '';
    const line = role ? t('chat.statusId.loadingModelFor', { model: detail.model, role }) : t('chat.statusId.loadingModelNamed', { model: detail.model });
    return detail.expectedSeconds ? `${line} ${t('chat.statusId.expectedWait', { seconds: detail.expectedSeconds })}` : line;
  }
  // noevia#2115: the turn waits in the local model's queue while another chat uses it.
  if (id === 'waitingForModel' && detail?.model) {
    const role = detail.role ? routeRoleName(t, detail.role) : '';
    // No place in the queue is worded without one; a place is never made up.
    const position = detail.position;
    const line = position === undefined
      ? (role ? t('chat.statusId.waitingForModelForNoPlace', { model: detail.model, role }) : t('chat.statusId.waitingForModelNamedNoPlace', { model: detail.model }))
      : (role ? t('chat.statusId.waitingForModelFor', { model: detail.model, role, position }) : t('chat.statusId.waitingForModelNamed', { model: detail.model, position }));
    return detail.waitedSeconds ? `${line} ${t('chat.statusId.waitedSoFar', { seconds: detail.waitedSeconds })}` : line;
  }
  return byKey(t, `chat.statusId.${id}`, text ?? '');
}

/** The Stopped placeholder (#634). A reply the user stopped before any text arrived is saved with
 *  the language-neutral sender token `Stopped` and NO body; the body is worded here, when drawn, in
 *  the interface language. Before #634 the translated sentence itself was saved as the body, in
 *  whichever language was active at Stop, so those stored rows are recognised (by their exact text,
 *  in any locale) and worded the same way. Editing a catalogue string means keeping the old one here. */
export const STOPPED_SENDER = 'Stopped';
export const LEGACY_STOPPED_BODIES: readonly string[] = [
  'Stopped before a reply was written.',
  'Gestoppt, bevor eine Antwort geschrieben wurde.',
  'Detenido antes de escribir una respuesta.',
  'Arrêté avant l’écriture d’une réponse.',
  'Interrotto prima che venisse scritta una risposta.',
  'Stoppet før et svar ble skrevet.',
  'Gestopt voordat er een antwoord was geschreven.',
  'Interrompido antes de escrever uma resposta.',
  'Stoppad innan något svar skrevs.',
];

type BodyMessage = { role?: string; senderLabel?: string; content: string; error?: boolean; reasoning?: string };

/** True for an assistant reply that is only the Stopped placeholder (the new empty form, or a stored sentence).
 *  #1447: a reply stopped during its thinking has reasoning and no answer, and is a placeholder too. */
export function isStoppedPlaceholder(m: BodyMessage): boolean {
  if (m.role !== 'assistant' || m.error || m.senderLabel?.replace(/^Assistant · /, '') !== STOPPED_SENDER) return false;
  return !m.content || LEGACY_STOPPED_BODIES.includes(m.content.trim());
}

/** The text a message body shows: the placeholder in the interface language, or the message's own text. */
export function messageBodyText(t: Translator, m: BodyMessage): string {
  return isStoppedPlaceholder(m) ? t('chat.stopped.content') : m.content;
}

/** #658: the note on a reply that ended after tool steps had run, saying what was saved. Step
 *  supervision pausing is not a failure, and a reply that failed after saving a change still
 *  saved it; the note says so in the interface language. */
export function pausedNoteText(t: Translator & { plural: (key: string, count: number, params?: Record<string, string | number>) => string },
  pause: { reason: 'supervision' | 'stopped' | 'declined' | 'unanswered' | 'withdrawn' | 'approved' | 'sensitive'; applied: number; declined?: string[] }, formatCount: (n: number) => string = String): string {
  const count = formatCount(pause.applied);
  if (pause.reason === 'declined' || pause.reason === 'unanswered' || pause.reason === 'withdrawn') {
    // #666: the person declined a write, so the reply ended with no model text. Tool names are
    // shown as the card showed them (#326: the tool's label, never its raw id).
    const tools = (pause.declined || []).map((name) => toolLabel(t, name)).join(', ');
    // No tool name to show (a malformed event or saved entry): the same facts in general words.
    if (!tools) return pause.applied > 0 ? t.plural('chat.paused.stoppedApplied', pause.applied, { count }) : t('chat.paused.declinedNone');
    if (pause.reason === 'withdrawn') return pause.applied > 0 ? t.plural('chat.paused.stoppedApplied', pause.applied, { count }) : t('chat.paused.withdrawn', { tools });
    if (pause.reason === 'unanswered') return pause.applied > 0 ? t.plural('chat.paused.stoppedApplied', pause.applied, { count }) : t('chat.paused.unanswered', { tools });
    return pause.applied > 0 ? t.plural('chat.paused.declinedApplied', pause.applied, { count, tools }) : t('chat.paused.declined', { tools });
  }
  // #2968: approved after the page had gone: the step ran, and no answer in words follows.
  if (pause.reason === 'approved') return pause.applied > 0 ? t.plural('chat.paused.approvedApplied', pause.applied, { count }) : t('chat.paused.approved');
  // #779 F2: a tool result looked sensitive on a cloud route and was not sent on.
  if (pause.reason === 'sensitive') return t('chat.paused.sensitive');
  if (pause.reason === 'supervision') {
    return pause.applied > 0 ? t.plural('chat.paused.supervisionApplied', pause.applied, { count }) : t('chat.paused.supervision');
  }
  return t.plural('chat.paused.stoppedApplied', pause.applied, { count });
}

/** The "Using:" list of a reply (#624): each toolbox named by its stable id in the interface
 *  language, joined the way the server joined the English labels. */
export function toolScopeText(t: Translator, boxes: { id: string; label: string; inApp?: boolean }[]): string {
  return boxes.map((b) => toolboxCopy(t, { id: b.id, label: b.label, description: '', source: 'mcp', inApp: b.inApp }).label).join(', ');
}
