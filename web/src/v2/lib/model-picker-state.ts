import { safeLocal } from '../../shared/safe-storage';
import type { InstalledModel, Provider } from '../../shared/types';
import type { ProviderStatusEntry } from '../../shared/providers-api';
import type { CliProvider } from '../../shared/cli-providers-api';
import type { MachineModel } from '../../shared/api';
import { isChatModelRow } from '../../shared/model-kind';
import { isCloudModel, serverSupportsChatSource, type CloudGroup } from './cloud-models';
import { CLAUDE_CLI, CODEX_CLI, SUBSCRIPTION_ROW_IDS, isCliProviderRow, isCliSource, type ModelSource } from './model-pick';

// Pure state helpers for the flat 3-column chat model picker: favourites storage,
// provider rail entries, unavailable model reasons, and contextual thinking-level support.

export const FAVORITE_MODELS_KEY = 'noevia.v2.favoriteModels';
const MAX_FAVORITES = 50;

export type RailFilter = 'all' | 'favorites' | 'local' | string;

export interface RailProviderEntry {
  id: string;
  label: string;
  kind: 'local' | 'subscription' | 'cloud';
  icon: string;
  accentColor?: string | null;
  available: boolean;
  reason?: string;
}

export interface UnavailableModelItem {
  id: string;
  name: string;
  providerId: string;
  providerLabel: string;
  icon: string;
  reason: string;
}

/** Storage key for one account's favourite models (scoped per user id when signed in). */
export function favoriteModelsKey(userId?: string | null): string {
  const id = typeof userId === 'string' ? userId.trim() : '';
  return id ? `${FAVORITE_MODELS_KEY}:${id}` : FAVORITE_MODELS_KEY;
}

function parseFavoriteList(raw: string | null): string[] | null {
  if (!raw) return null;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const seen = new Set<string>();
    const out: string[] = [];
    for (const item of parsed) {
      if (typeof item === 'string' && item.trim() && !seen.has(item)) {
        seen.add(item);
        out.push(item);
        if (out.length >= MAX_FAVORITES) break;
      }
    }
    return out;
  } catch {
    return [];
  }
}

/** Reads the account's favourite model ids from local storage defensively. */
export function readFavoriteModels(userId?: string | null): string[] {
  const key = favoriteModelsKey(userId);
  const scoped = parseFavoriteList(safeLocal.get(key));
  if (scoped !== null) return scoped;
  if (key !== FAVORITE_MODELS_KEY) {
    return parseFavoriteList(safeLocal.get(FAVORITE_MODELS_KEY)) ?? [];
  }
  return [];
}

/** Saves the account's favourite model ids to local storage. */
export function writeFavoriteModels(ids: readonly string[], userId?: string | null): void {
  try {
    safeLocal.set(favoriteModelsKey(userId), JSON.stringify(ids.slice(0, MAX_FAVORITES)));
  } catch {
    // Storage quota or private mode: ignore silently.
  }
}

/** Toggles one model id in the favourite list without mutating the input array. */
export function toggleFavoriteModel(ids: readonly string[], id: string): string[] {
  if (!id.trim()) return [...ids];
  if (ids.includes(id)) return ids.filter((x) => x !== id);
  return [id, ...ids].slice(0, MAX_FAVORITES);
}

/** True when a provider row represents the built-in local inference engine. */
export function isLocalProviderRow(p: Pick<Provider, 'isDefault' | 'managed' | 'driver'>): boolean {
  return p.isDefault === true || p.managed === true || p.driver === 'noevia-engine';
}

/** True when a provider row represents a signed-in subscription account. */
export function isSubscriptionProviderRow(p: Pick<Provider, 'id' | 'kind' | 'chatSource'>): boolean {
  return isCliProviderRow(p) || p.kind === 'chatgpt-oauth';
}

/** Maps a CLI provider name to its canonical rail/provider id so providers + cli-providers deduplicate cleanly. */
export function cliProviderRowId(cli: CliProvider['cli']): string {
  if (cli === 'claude') return CLAUDE_CLI;
  if (cli === 'codex') return CODEX_CLI;
  if (cli === 'agy') return SUBSCRIPTION_ROW_IDS[2];
  return `${cli}-cli`;
}

/** Returns the canonical subscription row ids that are not yet signed in (and not deliberately turned off in Settings). */
export function unsignedSubscriptionIds(args: {
  providers: readonly Provider[];
  cliProviders?: readonly CliProvider[];
}): string[] {
  const handled = new Set<string>();
  for (const p of args.providers) {
    if (p.kind === 'chatgpt-oauth' && (p.connection === 'connected' || p.enabled === false)) {
      handled.add(CODEX_CLI);
      continue;
    }
    if (isCliProviderRow(p)) {
      // Both active rows and existing rows explicitly turned off (enabled: false) omit the sign-in prompt.
      handled.add(p.id);
      if (p.kind) handled.add(p.kind);
    }
  }
  for (const cli of args.cliProviders ?? []) {
    if (cli.state !== 'signed_in') continue;
    handled.add(cliProviderRowId(cli.cli));
  }
  return SUBSCRIPTION_ROW_IDS.filter((id) => !handled.has(id));
}

/** Maps a canonical subscription id to its distinct neutral icon key. */
export function subscriptionIconKey(idOrKind: string | undefined): string {
  if (!idOrKind) return 'sparkles';
  if (idOrKind === SUBSCRIPTION_ROW_IDS[0]) return 'sub-0';
  if (idOrKind === SUBSCRIPTION_ROW_IDS[1] || idOrKind === 'chatgpt-oauth') return 'sub-1';
  if (idOrKind === SUBSCRIPTION_ROW_IDS[2]) return 'sub-2';
  return 'sparkles';
}

/** Maps a provider row to a neutral icon key matching the icon registry. */
export function providerIconKey(p: Pick<Provider, 'id' | 'driver' | 'kind' | 'isDefault' | 'managed' | 'chatSource'> | undefined): string {
  if (!p || isLocalProviderRow(p)) return 'local';
  if (isSubscriptionProviderRow(p)) {
    const key = subscriptionIconKey(p.kind === 'chatgpt-oauth' ? 'chatgpt-oauth' : p.id);
    return key !== 'sparkles' ? key : subscriptionIconKey(p.kind);
  }
  const d = (p.driver || '').toLowerCase();
  if (d === 'cpu' || d === 'server' || d === 'globe' || d === 'key' || d === 'bot' || d === 'sparkles' || d === 'cloud') return d;
  return 'cloud';
}

/** Neutral 1-2 character monogram derived purely from the provider's display label. */
export function monogramFor(label: string): string {
  const words = label.trim().split(/[\s_-]+/).filter(Boolean);
  if (words.length >= 2) return `${words[0][0]}${words[1][0]}`.toUpperCase();
  const single = words[0] ?? '';
  return single.slice(0, 2).toUpperCase() || '?';
}

/** Builds the provider entries for the icon rail: signed-in subscriptions and API providers first, then Local. */
export function buildRailProviders(args: {
  localModels: readonly InstalledModel[] | null;
  machineModels: readonly MachineModel[];
  providers: readonly Provider[];
  providerStatus: readonly ProviderStatusEntry[];
  cliProviders?: readonly CliProvider[];
  cloud: readonly CloudGroup[];
  includeCloud: boolean;
  includeHosted?: boolean;
  engineHost?: string | null;
  localLabel: string;
}): RailProviderEntry[] {
  const out: RailProviderEntry[] = [];
  const seen = new Set<string>();
  const statusById = new Map(args.providerStatus.map((s) => [s.id, s]));
  const cloudById = new Map(args.cloud.map((g) => [g.providerId, g]));

  if (args.includeCloud) {
    for (const p of args.providers) {
      if (p.enabled === false) {
        seen.add(p.id);
        if (p.kind) seen.add(p.kind);
        continue;
      }
      if (isLocalProviderRow(p)) continue;
      if (seen.has(p.id) || (isSubscriptionProviderRow(p) && p.kind && seen.has(p.kind))) continue;
      const isSub = isSubscriptionProviderRow(p);
      const st = statusById.get(p.id);
      const readyGroup = cloudById.get(p.id);
      const isDown = !!st && st.status !== 'ready';
      seen.add(p.id);
      if (isSub && p.kind) seen.add(p.kind);
      out.push({
        id: p.id,
        label: p.label,
        kind: isSub ? 'subscription' : 'cloud',
        icon: providerIconKey(p),
        accentColor: p.accentColor ?? null,
        available: isSub || !!readyGroup || !!p.chatSource || (!!args.includeHosted && !isDown),
        reason: isDown ? (st.error || undefined) : undefined,
      });
    }

    for (const cli of args.cliProviders ?? []) {
      if (cli.cli === 'freebuff' || cli.state !== 'signed_in') continue;
      const rowId = cliProviderRowId(cli.cli);
      if (seen.has(rowId)) continue;
      seen.add(rowId);
      out.push({
        id: rowId,
        label: cli.title,
        kind: 'subscription',
        icon: subscriptionIconKey(rowId),
        available: false,
      });
    }
  }

  const hasLocal = (args.localModels?.length ?? 0) > 0 || args.machineModels.length > 0 || out.length === 0;
  if (hasLocal) {
    out.push({
      id: 'local',
      label: args.engineHost?.trim() || args.localLabel,
      kind: 'local',
      icon: 'local',
      available: true,
    });
  }
  return out;
}

/** Collects disabled/unavailable local and cloud models together with plain-language reasons. */
export function collectUnavailableModels(args: {
  allInstalled: readonly InstalledModel[] | null;
  providers: readonly Provider[];
  providerStatus: readonly ProviderStatusEntry[];
  cliProviders?: readonly CliProvider[];
  includeCloud: boolean;
  projectDefault?: boolean;
  localLabel: string;
  labels: {
    failed: string;
    missing: string;
    notServable: string;
    providerUnavailable: string;
    projectOnly?: string;
  };
}): UnavailableModelItem[] {
  const out: UnavailableModelItem[] = [];

  for (const m of args.allInstalled ?? []) {
    if (m.system || m.chatCapable === false || !isChatModelRow(m)) continue;
    if (!m.failed && !m.missingFile) continue;
    const reason = (m.loadProblemReason && m.loadProblemReason.trim())
      || (m.failedReason && m.failedReason.trim())
      || (m.error && m.error.trim())
      || (m.missingFile ? args.labels.missing : args.labels.failed);
    out.push({
      id: m.name,
      name: m.name,
      providerId: 'local',
      providerLabel: args.localLabel,
      icon: 'local',
      reason,
    });
  }

  if (args.includeCloud) {
    const statusById = new Map(args.providerStatus.map((s) => [s.id, s]));
    const hasChatSourceApi = serverSupportsChatSource(args.providers, args.providerStatus);
    const seenSub = new Set<string>();
    for (const p of args.providers) {
      if (p.enabled === false) {
        seenSub.add(p.id);
        if (p.kind) seenSub.add(p.kind);
        continue;
      }
      if (isLocalProviderRow(p)) continue;
      const icon = providerIconKey(p);
      const st = statusById.get(p.id);
      const chatSource = p.chatSource || st?.chatSource;

      if (isSubscriptionProviderRow(p)) {
        seenSub.add(p.id);
        if (p.kind) seenSub.add(p.kind);
        const canPlainSub = !!chatSource || (!hasChatSourceApi && p.plainChat === true);
        if (!args.projectDefault && !canPlainSub && args.labels.projectOnly) {
          out.push({
            id: `provider-project-only:${p.id}`,
            name: p.label,
            providerId: p.id,
            providerLabel: p.label,
            icon,
            reason: args.labels.projectOnly,
          });
        }
        continue;
      }

      if (st && st.status !== 'ready') {
        out.push({
          id: `provider-down:${p.id}`,
          name: p.label,
          providerId: p.id,
          providerLabel: p.label,
          icon,
          reason: (st.error && st.error.trim()) || args.labels.providerUnavailable,
        });
        continue;
      }

      const chatModels = (st?.models ?? []).filter((m) => m.kind === 'chat');
      for (const m of chatModels) {
        if (m.failed) {
          out.push({
            id: `provider-failed:${p.id}/${m.id}`,
            name: m.id,
            providerId: p.id,
            providerLabel: p.label,
            icon,
            reason: (m.failedReason && m.failedReason.trim()) || args.labels.failed,
          });
        } else if (!args.projectDefault && args.labels.projectOnly) {
          const unpickable = hasChatSourceApi
            ? (!chatSource || m.pickable !== true || m.plainChat === false)
            : (m.pickable === false || m.plainChat === false);
          if (unpickable) {
            out.push({
              id: `provider-plain-off:${p.id}/${m.id}`,
              name: m.id,
              providerId: p.id,
              providerLabel: p.label,
              icon,
              reason: args.labels.projectOnly,
            });
          }
        }
      }
      if (!args.projectDefault && chatModels.length === 0 && !chatSource && (hasChatSourceApi || p.plainChat !== true) && args.labels.projectOnly) {
        out.push({
          id: `provider-project-only:${p.id}`,
          name: (p.defaultModel && p.defaultModel.trim()) || p.label,
          providerId: p.id,
          providerLabel: p.label,
          icon,
          reason: args.labels.projectOnly,
        });
      }
    }

    if (!args.projectDefault) {
      for (const cli of args.cliProviders ?? []) {
        if (cli.cli === 'freebuff' || cli.state !== 'signed_in') continue;
        const rowId = cliProviderRowId(cli.cli);
        if (seenSub.has(rowId) || !args.labels.projectOnly) continue;
        seenSub.add(rowId);
        out.push({
          id: `provider-project-only:${rowId}`,
          name: cli.title,
          providerId: rowId,
          providerLabel: cli.title,
          icon: subscriptionIconKey(rowId),
          reason: args.labels.projectOnly,
        });
      }
    }
  }

  return out;
}

/** Whether the active model/source supports the thinking-level control, using existing web capability fields. */
export function modelSupportsEffort(args: {
  source: ModelSource;
  selectedModelId: string | null;
  chatSource?: string | null;
  models: readonly InstalledModel[] | null;
  providers: readonly Provider[];
  activeProviderId?: string | null;
  reasoningMode?: string | null;
}): boolean {
  if (isCliSource(args.source)) return false;
  if (args.chatSource?.startsWith('cli:')) return false;

  const sel = args.selectedModelId;
  if (args.chatSource?.startsWith('provider:')) {
    const rowId = args.chatSource.slice('provider:'.length);
    const provider = args.providers.find((p) => p.id === rowId);
    if (provider && isSubscriptionProviderRow(provider)) return false;
    const caps = provider?.capabilities;
    if (!caps?.reasoningEffortParam) return false;
    if (sel && Array.isArray(caps.reasoningEffortModels) && caps.reasoningEffortModels.length > 0) {
      return caps.reasoningEffortModels.includes(sel);
    }
    return true;
  }

  if (sel && isCloudModel(sel)) {
    const rest = sel.slice('provider:'.length);
    const slash = rest.indexOf('/');
    const rowId = slash > 0 ? rest.slice(0, slash) : rest;
    const modelId = slash > 0 ? rest.slice(slash + 1) : '';
    const provider = args.providers.find((p) => p.id === rowId);
    if (provider && isSubscriptionProviderRow(provider)) return false;
    const caps = provider?.capabilities;
    if (!caps?.reasoningEffortParam) return false;
    if (Array.isArray(caps.reasoningEffortModels) && caps.reasoningEffortModels.length > 0) {
      return caps.reasoningEffortModels.includes(modelId);
    }
    return true;
  }

  if (sel && args.source === 'local') {
    const row = args.models?.find((m) => m.name === sel);
    if (row && Array.isArray(row.capabilities)) {
      return row.capabilities.includes('reasoning');
    }
    return args.reasoningMode !== 'off';
  }

  if (args.source !== 'local') {
    const provider = args.providers.find((p) => p.id === args.activeProviderId);
    if (provider?.capabilities) {
      if (provider.capabilities.reasoningEffortParam === false) return false;
      if (provider.capabilities.reasoningEffortParam === true) {
        if (sel && Array.isArray(provider.capabilities.reasoningEffortModels) && provider.capabilities.reasoningEffortModels.length > 0) {
          return provider.capabilities.reasoningEffortModels.includes(sel);
        }
        return true;
      }
    }
    return args.reasoningMode !== 'off';
  }

  if (args.models && args.models.length > 0 && args.models.every((m) => Array.isArray(m.capabilities))) {
    return args.models.some((m) => m.capabilities!.includes('reasoning'));
  }
  return args.reasoningMode !== 'off';
}
