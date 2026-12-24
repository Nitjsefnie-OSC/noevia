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

/** Whether the account's cloud choice for every chat (Settings > Privacy) is the old connection. */
export const isCloudDefault = (old: OldRow, routing: RoutingModeSettings): boolean => names(old, routing.cloud?.providerId);

export interface NewModel { id: string; name: string }

/** What a project can move to: the new account's models, or its standard one while the server does not list them. */
export const newModels = (listed: readonly NewModel[] | null, standard: string): NewModel[] => (listed?.length ? [...listed] : [{ id: CODEX_CLI, name: standard }]);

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
