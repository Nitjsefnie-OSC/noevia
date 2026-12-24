import type { CliProvider } from '../../shared/cli-providers-api';
import type { Harness } from '../../shared/harnesses-api';
import type { Provider } from '../../shared/types';
import type { V2Key, Translate } from '../i18n';
import '../i18n/engine';
import { cliProviderRowId, cloudGroups } from './cloud-models';

// What a signed-in account gives, and where. The cards, the lists in Settings and the model picker all say it from here, so they cannot
// disagree. "In chats" is not guessed from the sign-in: it is asked of cloudGroups(), the function that fills the picker itself. "In Code" is
// the registry's own row (the assistant this server runs, signed in). What no answer says stays unsaid: no number, no reason, nothing about Novie.

/** An answer as the page has it: still on its way, not to be had, or read. */
export type Read<T> = 'loading' | 'failed' | T;

export interface SignInGives {
  verdict: 'checking' | 'failed' | 'gives' | 'none';
  chat: 'any' | 'project' | 'no' | null;
  /** null: not known, or this server has no Code. */
  code: 'yes' | 'no' | null;
  /** Only when a server answer says so. */
  novie: boolean | null;
  models: { id: string; name: string }[] | null;
  /** The server's reason codes. */
  chatReason: string | null;
  codeReason: string | null;
}

/** The coding assistant that signs in with an account's own login (the registry's `cli`). */
const HARNESS_OF: Partial<Record<CliProvider['cli'], string>> = { claude: 'claude-code', codex: 'codex' };

/** `chatsOn`: whether chats here offer accounts at all, null until that is known. The result is null when there is nothing to say: not signed in, switched off, or a program that answers nowhere here. */
export function signInGives(p: CliProvider, rows: Read<Provider[]>, harnesses: Read<Harness[] | null>, chatsOn: boolean | null = true): SignInGives | null {
  if (p.state !== 'signed_in' || !p.enabled || p.cli === 'freebuff') return null;
  const rowId = cliProviderRowId(p.cli);
  const listed = (projectDefault: boolean) => Array.isArray(rows) && cloudGroups(rows, null, { projectDefault }).some((g) => g.providerId === rowId);
  const waiting = chatsOn === null && listed(false);
  const chat = !Array.isArray(rows) || waiting ? null : chatsOn && listed(false) ? 'any' : listed(true) ? 'project' : 'no';
  const harness = Array.isArray(harnesses) ? harnesses.find((h) => h.id === HARNESS_OF[p.cli]) : undefined;
  const code = harness ? (harness.available && harness.signedIn ? 'yes' : 'no') : Array.isArray(harnesses) && p.uses?.code?.ok === false ? 'no' : null;
  const verdict = chat === 'any' || chat === 'project' || code === 'yes' ? 'gives'
    : rows === 'loading' || waiting ? 'checking' : rows === 'failed' ? 'failed' : 'none';
  return {
    verdict, chat, code,
    novie: p.uses?.novie ? p.uses.novie.ok : null,
    models: p.models?.length ? p.models : null,
    chatReason: chat === 'no' ? p.uses?.chat?.reason ?? null : null,
    codeReason: code === 'no' ? p.uses?.code?.reason ?? harness?.reason ?? null : null,
  };
}

const REASON: Record<string, V2Key> = {
  turns_off: 'ai.cli.gives.reason.turnsOff',
  switched_off: 'ai.cli.gives.reason.switchedOff',
  runner_old: 'ai.cli.gives.reason.runnerOld',
  runner_down: 'ai.cli.gives.reason.runnerDown',
  not_installed: 'ai.cli.gives.reason.notInstalled',
  cannot_pin: 'ai.cli.gives.reason.cannotPin',
};

/** The server's reason in words. A code this page does not know says nothing rather than something made up. */
export function reasonWords(t: Translate, code: string | null | undefined): string {
  return code && Object.hasOwn(REASON, code) ? t(REASON[code]!) : '';
}

/** "Signed in, no models in chats yet." and, when the server gave it, why. */
export function noneWords(t: Translate, reason: string | null | undefined): string {
  return [t('ai.cli.gives.none'), reasonWords(t, reason)].filter(Boolean).join(' ');
}

/** The one line: "4 models: in Chat, in Code". While the server does not list them there is one thing it certainly gives: a turn names no model,
 *  so the account's program answers with its standard one. */
export function givesLine(t: Translate, g: SignInGives): string {
  if (g.verdict === 'checking') return t('ai.cli.gives.checking');
  if (g.verdict === 'failed') return t('ai.cli.gives.failed');
  if (g.verdict === 'none') return noneWords(t, g.chatReason);
  const where = [
    g.chat === 'any' ? t('ai.cli.gives.inChat') : g.chat === 'project' ? t('ai.cli.gives.inProject') : '',
    g.code === 'yes' ? t('ai.cli.gives.inCode') : '',
  ].filter(Boolean).join(', ');
  return g.models ? t.plural('ai.cli.gives.models', g.models.length, { where }) : t('ai.cli.gives.standard', { where });
}
