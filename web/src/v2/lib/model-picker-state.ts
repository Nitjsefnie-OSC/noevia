export {
  FAVORITE_MODELS_KEY,
  FAVORITE_MODELS_OWNER_KEY,
  favoriteModelsKey,
  readFavoriteModels,
  writeFavoriteModels,
  toggleFavoriteModel,
} from '../../shared/favorite-models';
import type { InstalledModel, Provider } from '../../shared/types';
import type { ProviderStatusEntry } from '../../shared/providers-api';
import type { CliProvider } from '../../shared/cli-providers-api';
import type { MachineModel } from '../../shared/api';
import { isChatModelRow } from '../../shared/model-kind';
import { isCloudModel, serverSupportsChatSource, type CloudGroup } from './cloud-models';
import { CLAUDE_CLI, CODEX_CLI, PROVIDER_FAMILIES, SUBSCRIPTION_ROW_IDS, isCliProviderRow, isCliSource, type ModelSource, type ProviderFamily } from './model-pick';

// Pure state helpers for the flat 3-column chat model picker: favourites storage,
// provider rail entries, unavailable model reasons, and contextual thinking-level support.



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

/** The built-in provider family a row belongs to (API key, OAuth subscription or CLI row), or null for a custom endpoint. */
export type ProviderFamilyKey = ProviderFamily['key'];

export function providerFamilyKey(p: { id: string; label?: string | null; kind?: string | null }): ProviderFamilyKey | null {
  const byRow = PROVIDER_FAMILIES.find((f) => f.rows.includes(p.id) || (!!p.kind && f.rows.includes(p.kind)));
  if (byRow) return byRow.key;
  const text = `${p.id} ${p.label ?? ''}`;
  return PROVIDER_FAMILIES.find((f) => f.match.test(text))?.key ?? null;
}

const familyOfSection = (sectionId: string): ProviderFamily | undefined => PROVIDER_FAMILIES.find((f) => f.key === sectionId);

/** The rail section a provider row sits in: 'local' for the engine, a family key for a built-in family, else the row's own id. */
export function railSectionId(p: { id: string; label?: string | null; kind?: string | null; isDefault?: boolean; managed?: boolean; driver?: string | null }): string {
  if (isLocalProviderRow(p as Pick<Provider, 'isDefault' | 'managed' | 'driver'>)) return 'local';
  return providerFamilyKey(p) ?? p.id;
}

/** A section's heading: the family's name, else the provider's own label. */
export function railSectionLabel(sectionId: string, fallback: string): string {
  return familyOfSection(sectionId)?.label ?? fallback;
}

/** A section's icon: a brand mark for a family, the engine mark for Local, else the driver's icon or a generic plug. Never a text badge. */
export function railSectionIcon(sectionId: string, driver?: string | null): string {
  if (sectionId === 'local') return 'local';
  if (familyOfSection(sectionId)) return sectionId;
  const d = (driver || '').toLowerCase();
  return ['cpu', 'server', 'globe', 'key', 'bot', 'sparkles', 'cloud'].includes(d) ? d : 'custom';
}

/** Maps a canonical subscription id (or kind) to its family's icon, or 'custom' when it names no family. */
export function subscriptionIconKey(idOrKind: string | undefined): string {
  if (!idOrKind) return 'custom';
  return providerFamilyKey({ id: idOrKind }) ?? 'custom';
}

/** Maps a provider row to its icon key: the engine mark for Local, else its section's icon. */
export function providerIconKey(p: Pick<Provider, 'id' | 'driver' | 'kind' | 'isDefault' | 'managed' | 'chatSource' | 'label'> | undefined): string {
  if (!p || isLocalProviderRow(p)) return 'local';
  return railSectionIcon(railSectionId(p), p.driver);
}

/** Builds the icon rail: one section per family (Local last), with API-key, OAuth and CLI rows of a family merged into it. */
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
  const sections = new Map<string, RailProviderEntry>();
  const statusById = new Map(args.providerStatus.map((s) => [s.id, s]));
  const cloudById = new Map(args.cloud.map((g) => [g.providerId, g]));
  const seenRows = new Set<string>();

  const put = (id: string, entry: Omit<RailProviderEntry, 'id'>) => {
    const cur = sections.get(id);
    if (!cur) { sections.set(id, { id, ...entry }); return; }
    cur.available = cur.available || entry.available;
    if (entry.kind === 'cloud') cur.kind = 'cloud';
    cur.reason = cur.available ? undefined : (cur.reason ?? entry.reason);
  };
  const markRow = (p: Provider) => {
    seenRows.add(p.id);
    if (isCliProviderRow(p) && p.kind) seenRows.add(p.kind);
  };

  if (args.includeCloud) {
    for (const p of args.providers) {
      if (p.enabled === false) { markRow(p); continue; }
      if (isLocalProviderRow(p) || seenRows.has(p.id)) continue;
      markRow(p);
      if (p.kind === 'chatgpt-oauth' && p.connection === 'connected') seenRows.add(CODEX_CLI);
      const isSub = isSubscriptionProviderRow(p);
      const st = statusById.get(p.id);
      const readyGroup = cloudById.get(p.id);
      const isDown = !!st && st.status !== 'ready';
      const id = railSectionId(p);
      put(id, {
        label: railSectionLabel(id, p.label),
        kind: isSub ? 'subscription' : 'cloud',
        icon: railSectionIcon(id, p.driver),
        accentColor: p.accentColor ?? null,
        available: isSub || !!readyGroup || !!p.chatSource || (!!args.includeHosted && !isDown),
        reason: isDown ? (st.error || undefined) : undefined,
      });
    }

    for (const cli of args.cliProviders ?? []) {
      if (cli.cli === 'freebuff' || cli.state !== 'signed_in') continue;
      const rowId = cliProviderRowId(cli.cli);
      if (seenRows.has(rowId)) continue;
      seenRows.add(rowId);
      const id = railSectionId({ id: rowId, label: cli.title });
      put(id, { label: railSectionLabel(id, cli.title), kind: 'subscription', icon: railSectionIcon(id), available: false });
    }
  }

  const hasLocal = (args.localModels?.length ?? 0) > 0 || args.machineModels.length > 0 || sections.size === 0;
  if (hasLocal) {
    put('local', { label: args.engineHost?.trim() || args.localLabel, kind: 'local', icon: 'local', available: true });
  }

  const rank = (id: string) => (id === 'local' ? 99 : PROVIDER_FAMILIES.findIndex((f) => f.key === id) + 1 || 50);
  return [...sections.values()].sort((x, y) => rank(x.id) - rank(y.id));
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
    const seenIds = new Set<string>();
    const seenCliKinds = new Set<string>();
    for (const p of args.providers) {
      if (p.enabled === false) {
        seenIds.add(p.id);
        if (isCliProviderRow(p)) {
          seenCliKinds.add(p.id);
          if (p.kind) seenCliKinds.add(p.kind);
        }
        continue;
      }
      if (isLocalProviderRow(p)) continue;
      if (seenIds.has(p.id)) continue;
      seenIds.add(p.id);
      const icon = providerIconKey(p);
      const st = statusById.get(p.id);
      const chatSource = p.chatSource || st?.chatSource;

      if (isSubscriptionProviderRow(p)) {
        if (isCliProviderRow(p)) {
          seenCliKinds.add(p.id);
          if (p.kind) seenCliKinds.add(p.kind);
        } else if (p.kind === 'chatgpt-oauth' && p.connection === 'connected') {
          seenCliKinds.add(CODEX_CLI);
        }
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
        if (seenIds.has(rowId) || seenCliKinds.has(rowId) || !args.labels.projectOnly) continue;
        seenCliKinds.add(rowId);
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
  // CLI subscriptions take the thinking level too: the server forwards `effort` on CLI turns.
  if (isCliSource(args.source)) return true;
  if (args.chatSource?.startsWith('cli:')) return true;

  const sel = args.selectedModelId;
  if (args.chatSource?.startsWith('provider:')) {
    const rowId = args.chatSource.slice('provider:'.length);
    const provider = args.providers.find((p) => p.id === rowId);
    if (provider && isSubscriptionProviderRow(provider)) return true;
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
    if (provider && isSubscriptionProviderRow(provider)) return true;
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

/** Whether a rail section's models take a thinking level. The column follows the section being browsed, so every family section (and Local) shows it when its models can think. */
export function sectionSupportsEffort(args: {
  sectionId: string;
  groups: readonly CloudGroup[];
  providers: readonly Provider[];
  models: readonly InstalledModel[] | null;
  reasoningMode?: string | null;
}): boolean {
  if (args.sectionId === 'local') {
    return modelSupportsEffort({ source: 'local', selectedModelId: null, models: args.models, providers: args.providers, reasoningMode: args.reasoningMode });
  }
  return args.groups.some((g) => railSectionId({ id: g.providerId, label: g.label }) === args.sectionId
    && modelSupportsEffort({
      source: g.subscription ? 'cli' : 'hosted',
      selectedModelId: null,
      chatSource: g.chatSource ?? (g.subscription ? `cli:${g.providerId}` : `provider:${g.providerId}`),
      models: args.models,
      providers: args.providers,
      reasoningMode: args.reasoningMode,
    }));
}
