import type { ChatMeta } from '../../shared/types';

// #223 + #4074 The model chosen for one chat. Pure, no React. A chat holds at most one choice: a named model
// (`manual`, local or external `source` such as `cli:<rowId>` / `provider:<rowId>`) or true Auto. No choice at all
// means the chat follows its project or the account's routing default.

export type ChatEffort = 'default' | 'low' | 'high';

export type ChatModelChoice =
  | { routing: 'auto'; effort?: ChatEffort }
  | {
    routing: 'manual';
    model: string;
    /** Set when the pick was a role row (Fast, Smart…) of the picker: the request then names the role too. */
    role?: string;
    /** #4074: non-local source (`cli:<rowId>` or `provider:<rowId>`), omitted or `'local'` for the built-in engine. */
    source?: string;
    /** #4074: per-chat thinking effort override. */
    effort?: ChatEffort;
  };

/** The Auto choice, a named local model, or a named external-source model (#4074). */
export const AUTO_CHOICE: ChatModelChoice = { routing: 'auto' };
export const modelChoice = (model: string): ChatModelChoice => ({ routing: 'manual', model });
export const sourceChoice = (source: string, model: string, effort?: ChatEffort): ChatModelChoice =>
  source && source !== 'local'
    ? { routing: 'manual', source, model, ...(effort ? { effort } : {}) }
    : { routing: 'manual', model, ...(effort ? { effort } : {}) };

/** Another model, and the thinking level he set for this chat stays his. A model without levels of its own keeps it for the next one. */
export const withLevelOf = (next: ChatModelChoice, before: ChatModelChoice | null | undefined): ChatModelChoice =>
  !next.effort && before && isEffort(before.effort) ? { ...next, effort: before.effort } : next;

/** Whether a source string names a non-local chat source (`cli:...` or `provider:...`). */
export const isExternalSource = (source: string | null | undefined): boolean =>
  typeof source === 'string' && source.trim().length > 0 && source !== 'local';

const isEffort = (v: unknown): v is ChatEffort => v === 'default' || v === 'low' || v === 'high';

/** The role ids the server reads in a chat request: lowercase letters, digits, `_` and `-`, at most 32. Anything else is never sent. */
export const ROLE_ID = /^[a-z0-9_-]{1,32}$/;
/** A pick of a role row: the model that role holds now, and the role itself. */
export const roleChoice = (role: string, model: string): ChatModelChoice => ROLE_ID.test(role) ? { routing: 'manual', model, role } : modelChoice(model);

/** What a chat's saved meta holds. A manual choice with no model, or any other value, is no choice (read defensively: the server decides what it stores). */
export function choiceOf(meta: Pick<ChatMeta, 'routing' | 'model' | 'source' | 'effort'> | null | undefined): ChatModelChoice | null {
  if (!meta) return null;
  const effort = isEffort(meta.effort) ? meta.effort : undefined;
  if (isExternalSource(meta.source) && typeof meta.model === 'string' && meta.model.trim()) {
    return { routing: 'manual', source: meta.source!, model: meta.model, ...(effort ? { effort } : {}) };
  }
  if (meta.routing === 'auto') return effort ? { routing: 'auto', effort } : AUTO_CHOICE;
  if (meta.routing === 'manual' && typeof meta.model === 'string' && meta.model.trim()) {
    return effort ? { routing: 'manual', model: meta.model, effort } : modelChoice(meta.model);
  }
  return null;
}

/** The fields a message sends in its request body:
 *  - nothing without a choice,
 *  - `{ routing: 'auto' }` for Auto (with optional `effort`),
 *  - `{ source, model }` for a non-local #4074 source (omitting `routing`, with optional `effort`),
 *  - `{ routing: 'manual', model }` for a local/legacy model, with `role` only for a role-row pick. */
export function requestFields(choice: ChatModelChoice | null): { routing?: 'auto' | 'manual'; source?: string; model?: string; role?: string; effort?: ChatEffort } {
  if (!choice) return {};
  const effort = isEffort(choice.effort) ? { effort: choice.effort } : {};
  if (choice.routing === 'auto') return { routing: 'auto', ...effort };
  if (isExternalSource(choice.source)) return { source: choice.source, model: choice.model, ...effort };
  return choice.role && ROLE_ID.test(choice.role)
    ? { routing: 'manual', model: choice.model, role: choice.role, ...effort }
    : { routing: 'manual', model: choice.model, ...effort };
}

/** The fields saved on the chat. Auto drops stored `model`/`source`; a non-local source sends `routing: 'manual'`
 *  alongside `source` + `model` so chats previously saved as `routing: 'auto'` keep the pick on reload; switching back
 *  to local clears any prior `source` with `source: null`. */
export function metaFields(
  choice: ChatModelChoice,
  before: Pick<ChatMeta, 'model' | 'source' | 'effort'> | null | undefined,
): Pick<ChatMeta, 'routing' | 'model' | 'source' | 'effort'> {
  const effortPart = isEffort(choice.effort)
    ? { effort: choice.effort }
    : before?.effort ? { effort: null } : {};
  if (choice.routing === 'manual') {
    if (isExternalSource(choice.source)) {
      return { routing: 'manual', source: choice.source, model: choice.model, ...effortPart };
    }
    return {
      routing: 'manual',
      model: choice.model,
      ...(before?.source ? { source: null } : {}),
      ...effortPart,
    };
  }
  return {
    routing: 'auto',
    ...(before?.model ? { model: null } : {}),
    ...(before?.source ? { source: null } : {}),
    ...effortPart,
  };
}

/** Taking the chat's choice away: saved fields sent as null so the chat follows its project again. */
export const clearedFields = (before?: Pick<ChatMeta, 'source' | 'effort'> | null): Pick<ChatMeta, 'routing' | 'model' | 'source' | 'effort'> => ({
  routing: null,
  model: null,
  ...(before?.source ? { source: null } : {}),
  ...(before?.effort ? { effort: null } : {}),
});

export const sameChoice = (a: ChatModelChoice | null, b: ChatModelChoice | null): boolean =>
  !a || !b
    ? a === b
    : a.routing === b.routing
      && (a.effort ?? '') === (b.effort ?? '')
      && (a.routing === 'auto' || (b.routing === 'manual' && a.model === b.model && (a.source ?? '') === (b.source ?? '') && (a.role ?? '') === (b.role ?? '')));

/** Same model and source, whatever role it was picked through: what the saved chat can tell (the server keeps the model, not the role). */
export const sameModel = (a: ChatModelChoice | null, b: ChatModelChoice | null): boolean =>
  !a || !b
    ? a === b
    : a.routing === b.routing
      && (a.effort ?? '') === (b.effort ?? '')
      && (a.routing === 'auto' || (b.routing === 'manual' && a.model === b.model && (a.source ?? '') === (b.source ?? '')));

/** The chip's words: the chosen model through `display` (the picker's own name helper), else Auto. A chat with no choice reads as Auto, as it answers. */
export const chipName = (choice: ChatModelChoice | null, autoWord: string, display: (model: string, source?: string) => string): string =>
  choice?.routing === 'manual' ? display(choice.model, choice.source) : autoWord;
