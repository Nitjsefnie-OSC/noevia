import type { InstalledModel, Project, Provider } from '../../shared/types';
import type { MachineModel } from '../../shared/api';
import { machineModelRows } from '../../shared/model-popup-machines';
import '../i18n/chat';
import { t } from '../i18n';

// C13 Choose the model for one chat (a project's): where the model comes from and what can be chosen. Pure, no React. Classic's ModelPopup.tsx decides the same
// things; the sentences here are for a person who has never seen a server. A free chat holds no model of its own in classic either (the routing default
// answers it), so everything here is for a chat inside a project.

export type ModelSource = 'local' | 'chatgpt' | 'hosted' | 'claude' | 'codex' | 'cli';

/** The account's subscription rows (the server adds one for a signed-in account); each row's id is also its kind and the fixed model name a project on it holds. */
export const CLAUDE_CLI = 'claude-cli';
export const CODEX_CLI = 'codex-cli';
export const GEMINI_CLI = 'gemini-cli';
export const SUBSCRIPTION_ROW_IDS = [CLAUDE_CLI, CODEX_CLI, GEMINI_CLI] as const;

/** The provider families the rail groups by: one section each, whatever its API-key, OAuth or CLI rows are. Vendor names live here, beside cliName; picker state and components use the neutral keys. */
export interface ProviderFamily { key: 'chatgpt' | 'claude' | 'gemini'; label: string; match: RegExp; rows: readonly string[] }
export const PROVIDER_FAMILIES: readonly ProviderFamily[] = [
  { key: 'chatgpt', label: 'ChatGPT / OpenAI', match: /chatgpt|openai|codex|\bgpt/i, rows: [CODEX_CLI, 'chatgpt-oauth'] },
  { key: 'claude', label: 'Claude', match: /claude|anthropic/i, rows: [CLAUDE_CLI] },
  { key: 'gemini', label: 'Gemini / Google', match: /gemini|google|\bagy\b/i, rows: [GEMINI_CLI, 'agy-cli'] },
];

const CLI_ID = /^[a-z0-9._-]+-cli$/i;

/** True when a provider id/kind names a CLI subscription row (e.g. `claude-cli`, `codex-cli`, `gemini-cli`). */
export const isCliProviderId = (id: string | null | undefined): boolean => typeof id === 'string' && CLI_ID.test(id);

/** True for the well-known built-in CLI subscription row ids. */
export const isKnownCliRowId = (id: string | null | undefined): boolean =>
  id === CLAUDE_CLI || id === CODEX_CLI || id === GEMINI_CLI;

/** True when a provider row is a signed-in CLI subscription. Never treats a `provider:...` row as a CLI subscription. */
export const isCliProviderRow = (provider: Pick<Provider, 'id' | 'kind' | 'chatSource'> | null | undefined): boolean => {
  if (!provider) return false;
  if (provider.chatSource?.startsWith('provider:')) return false;
  return provider.chatSource?.startsWith('cli:') === true
    || isCliProviderId(provider.kind)
    || provider.id === CLAUDE_CLI
    || provider.id === CODEX_CLI;
};

/** A subscription that runs through its own program: there is no model or effort to choose, and each message starts fresh. */
export const isCliSource = (source: ModelSource): boolean => source === 'claude' || source === 'codex' || source === 'cli';

/** The chip's name for a project or chat on a CLI subscription row, or null for any other provider. */
export function cliName(providerId: string | null | undefined, label?: string | null): string | null {
  if (!providerId) return null;
  if (providerId === CLAUDE_CLI) return 'Claude';
  if (providerId === CODEX_CLI) return 'ChatGPT';
  if (providerId === GEMINI_CLI) return 'Gemini';
  if (!isCliProviderId(providerId)) return null;
  const fromLabel = label?.replace(/\s*\([^)]*\)\s*$/, '').trim();
  if (fromLabel) return fromLabel;
  const stem = providerId.slice(0, -4);
  return stem ? `${stem[0].toUpperCase()}${stem.slice(1)}` : providerId;
}

/** The provider a project uses; the legacy 'lemonade' name and no provider at all both mean the built-in local one. */
export function activeProviderId(project: Pick<Project, 'provider'> | null, providers: Provider[]): string {
  const fallback = providers.find((p) => p.isDefault)?.id || 'default';
  return !project || !project.provider || project.provider === 'lemonade' ? fallback : project.provider;
}

/** Where the chosen provider's models come from: this server's own, the person's ChatGPT account, a CLI subscription (nothing to choose), or a hosted service with no list (the model is a name its documentation gives). */
export function modelSource(provider: Provider | undefined): ModelSource {
  if (provider?.kind === 'chatgpt-oauth') return 'chatgpt';
  if (provider?.chatSource?.startsWith('provider:')) return 'hosted';
  if (provider?.kind === CLAUDE_CLI || provider?.id === CLAUDE_CLI) return 'claude';
  if (provider?.kind === CODEX_CLI || provider?.id === CODEX_CLI) return 'codex';
  if (isCliProviderRow(provider)) return 'cli';
  return !provider || provider.managed || provider.isDefault || provider.driver === 'noevia-engine' ? 'local' : 'hosted';
}

/** What choosing a provider saves. A subscription row has no model to choose, so it takes a fixed name; leaving it hands the project back to Auto, so that name never reaches this server's engine. */
export function providerPatch(providers: Provider[], id: string, from: ModelSource): { provider: string; routing?: 'auto' | 'manual'; model?: string | null } {
  if (isCliSource(modelSource(providers.find((p) => p.id === id)))) return { provider: id, routing: 'manual', model: id };
  return isCliSource(from) ? { provider: id, routing: 'auto', model: null } : { provider: id };
}

/** The name of a provider for a person: the built-in engine uses the engine host name when known, else "This server". */
export const providerName = (p: Provider, engineHost?: string | null) => (p.isDefault || /^lemonade$/i.test(p.label) ? (engineHost?.trim() || t('chat.model.thisServer')) : p.label);

/** Models other machines serve, shown after this machine's own (the server decides which names route to a machine, so this shows what it sent). */
export const machineModels = (rows: unknown): MachineModel[] => machineModelRows(rows);

/** Context profile Low or High is offered when the model that will answer has a long-context profile. Local models only. */
export function contextChoiceOffered(args: { source: ModelSource; auto: boolean; project: Pick<Project, 'model'>; roles: (string | undefined)[]; installed: InstalledModel[] }): boolean {
  if (args.source !== 'local') return false;
  const byName = new Map(args.installed.map((m) => [m.name, m]));
  const answering = args.auto ? args.roles : [args.project.model];
  return answering.some((name) => !!name && !!byName.get(name)?.longVariant);
}

/** The model picker's words. Getters: each is read when a screen draws, in the language in force then. */
export const PICK_WORDS = {
  get modelId() { return t('chat.model.modelId'); },
  get modelIdHint() { return t('chat.model.modelIdHint'); },
  get set() { return t('chat.model.set'); },
  get context() { return t('chat.model.contextTitle'); },
  get contextLow() { return t('chat.model.contextLow'); },
  get contextHigh() { return t('chat.model.contextHigh'); },
  get contextHint() { return t('chat.model.contextHint'); },
  get contextHintAuto() { return t('chat.model.contextHintAuto'); },
  get machine() { return t('chat.model.machine'); },
  get failed() { return t('chat.model.saveFailed'); },
  get accountLoadFailed() { return t('chat.model.accountLoadFailed'); },
} as const;

/** The line after "Refresh the list": plain words for what the server did. */
export function refreshWords(outcome: 'wait' | 'empty' | 'updated' | 'failed'): string {
  switch (outcome) {
    case 'updated': return t('chat.model.refreshUpdated');
    case 'wait': return t('chat.model.refreshWait');
    case 'empty': return t('chat.model.refreshEmpty');
    default: return t('chat.model.refreshFailed');
  }
}
