import type { RoutingModeSettings } from '../../shared/api';
import type { ChatMeta, Project, Provider } from '../../shared/types';
import { CODEX_CLI } from './model-pick';

// The old ChatGPT connection (`chatgpt-oauth`) beside the new one (`codex-cli`): what still points at it, and where each project would go.

export type OldRow = Pick<Provider, 'id' | 'label'>;

/** The account's own old connection, or null when there is none. */
export function oldChatGptRow(rows: readonly Provider[]): OldRow | null {
  return rows.find((p) => p.kind === 'chatgpt-oauth' && (p.connection === 'connected' || p.connection === 'reconnect')) ?? null;
}

const names = (old: OldRow, id: string | null | undefined) => id === old.id || id === 'chatgpt-oauth';

export const projectsOn = (old: OldRow, projects: readonly Project[]): Project[] => projects.filter((p) => names(old, p.provider));

/** Chats that chose it for themselves. They stay readable whatever happens to the connection. */
export const chatsOn = (old: OldRow, chats: readonly Pick<ChatMeta, 'source' | 'model'>[]): number =>
  chats.filter((c) => c.source === `provider:${old.id}` || c.model?.startsWith(`provider:${old.id}/`)).length;

/** Whether the account's stored cloud choice, which Auto uses, is the old connection. It stays stored while Auto answers at home. */
export const isCloudDefault = (old: OldRow, routing: RoutingModeSettings): boolean => names(old, routing.cloud?.providerId);

/** The mode Auto really runs in with this choice: only then does clearing it change an answer. */
export const autoUsesCloud = (routing: RoutingModeSettings): boolean => ['cloud', 'hybrid'].includes(routing.mode ?? '');

/** Projects set to answer through the cloud alone and with nothing chosen of their own: they use the account's cloud choice. */
export const cloudOnlyProjects = (projects: readonly Project[]): Project[] => projects.filter((p) => p.routingMode?.mode === 'cloud' && p.routing !== 'manual');

/** Projects with their own Hybrid mode and no model chosen of their own: they use the account's cloud choice even while the account itself is on Local. */
export const hybridProjects = (projects: readonly Project[]): Project[] => projects.filter((p) => p.routingMode?.mode === 'hybrid' && p.routing !== 'manual');

/** What is saved to clear it. The mode goes home with it, as cloud needs a choice; where home is not allowed there is no mode at all. */
export function clearedRouting(routing: RoutingModeSettings): { mode: RoutingModeSettings['mode']; whenSensitive: 'ask' | 'local'; cloud: { providerId: string; fast: string; smart: string; code: string } } {
  return { mode: (routing.allowed ?? ['local']).includes('local') ? 'local' : null, whenSensitive: routing.whenSensitive ?? 'ask', cloud: { providerId: '', fast: '', smart: '', code: '' } };
}

export interface NewModel { id: string; name: string }

/** What a project can move to: the new account's standard model, and the ones the server lists by name. */
export const newModels = (listed: readonly NewModel[] | null, standard: string): NewModel[] => [{ id: CODEX_CLI, name: standard }, ...(listed ?? [])];

/** The picker's providers: once the new sign-in is listed the old one is left out, except where this project or chat is still set to it. */
export function withoutOldChatGpt(rows: Provider[], keep: { provider?: string | null; source?: string | null; model?: string | null }): Provider[] {
  if (!rows.some((p) => p.id === CODEX_CLI && p.enabled !== false)) return rows;
  return rows.filter((p) => p.kind !== 'chatgpt-oauth' || keep.provider === p.id || keep.source === `provider:${p.id}` || !!keep.model?.startsWith(`provider:${p.id}/`));
}

/** The same model on the new connection, the only one there is, or '' when the person has to choose. */
export function targetFor(project: Pick<Project, 'model'>, models: readonly NewModel[]): string {
  if (project.model && models.some((m) => m.id === project.model)) return project.model;
  return models.length === 1 ? models[0]!.id : '';
}
