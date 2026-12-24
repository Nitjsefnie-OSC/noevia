import type { Provider } from '../../shared/types';
import type { ProviderStatusEntry } from '../../shared/providers-api';
import type { CliProvider } from '../../shared/cli-providers-api';
import { CLAUDE_CLI, CODEX_CLI, GEMINI_CLI, cliName, isCliProviderRow, isKnownCliRowId, programModelName } from './model-pick';
import { modelChoice, sourceChoice, type ChatModelChoice } from './chat-model-choice';

// Connected cloud and subscription models for the chat model picker:
// - #4074 servers advertise `chatSource` ("cli:<rowId>" | "provider:<rowId>") on providers/status entries and
//   `pickable: true` on status models; picking sends `{ source, model }` (omitting `routing`).
// - Pre-#4074 servers omit `chatSource`; picking sends the legacy combined id `provider:<row-id>/<model>`.

export const CLOUD_PREFIX = 'provider:';
const ROW_ID = /^[A-Za-z0-9._-]{1,64}$/;
const MODEL_ID = /^[A-Za-z0-9._:/-]{1,128}$/;

/** Whether a chat's model string names a legacy combined cloud model (`provider:...`). */
export const isCloudModel = (model: string | null | undefined): boolean => typeof model === 'string' && model.startsWith(CLOUD_PREFIX);

/** The combined id for one provider row's model, or null when either part is not plain text. */
export function cloudModelId(rowId: string, modelId: string): string | null {
  if (!ROW_ID.test(rowId) || !MODEL_ID.test(modelId)) return null;
  if (modelId.includes('//') || modelId.includes('..') || modelId.startsWith('/')) return null;
  return `${CLOUD_PREFIX}${rowId}/${modelId}`;
}

/** The model's own name inside a combined id (what the chip and the row show). */
export function cloudModelName(id: string): string {
  if (!isCloudModel(id)) return id;
  const at = id.indexOf('/');
  return at > 0 ? id.slice(at + 1) : id.slice(CLOUD_PREFIX.length);
}

/** True when the server advertises the #4074 `chatSource` listing contract on any provider or status entry. */
export function serverSupportsChatSource(
  providers: readonly Provider[] | null | undefined,
  status: readonly ProviderStatusEntry[] | null | undefined,
): boolean {
  return (providers?.some((p) => typeof p.chatSource === 'string' && p.chatSource.length > 0) ?? false)
    || (status?.some((s) => typeof s.chatSource === 'string' && s.chatSource.length > 0) ?? false);
}

/** Display name for a cloud or subscription chip: subscription rows show their short account name rather than the wire id. */
export function cloudChipName(id: string, source?: string): string {
  // An account's own model goes by its own name; the row's id stands for the account as a whole.
  if (source?.startsWith('cli:')) return cliName(id) ?? (id ? programModelName(id) : cliName(source.slice('cli:'.length)) ?? id);
  if (source?.startsWith('provider:')) return isCloudModel(id) ? cloudModelName(id) : id;
  if (isCloudModel(id)) {
    const rest = id.slice(CLOUD_PREFIX.length);
    const slash = rest.indexOf('/');
    if (slash > 0) {
      const rowId = rest.slice(0, slash);
      const modelName = rest.slice(slash + 1);
      if (rowId === modelName && isKnownCliRowId(rowId)) {
        return cliName(rowId) ?? modelName;
      }
      return modelName;
    }
    return rest;
  }
  return id;
}

export interface CloudModelEntry {
  /** Stable unique UI key (`provider:<row>/<model>` or `<chatSource>/<model>`). */
  id: string;
  /** Human-readable model or account display label. */
  name: string;
  /** #4074 `chatSource` ("cli:<rowId>" | "provider:<rowId>") when advertised by the server. */
  chatSource?: string;
  /** Model id sent on the wire for this provider (e.g. `claude-cli` or `model-a`). */
  wireModel: string;
}

export interface CloudGroup {
  providerId: string;
  label: string;
  subscription?: 'claude' | 'codex' | 'cli';
  chatSource?: string;
  models: CloudModelEntry[];
}

/** Converts a CloudModelEntry into the ChatModelChoice to send/save for a chat. */
export function cloudChoiceFor(entry: Pick<CloudModelEntry, 'id' | 'chatSource' | 'wireModel'>): ChatModelChoice {
  return entry.chatSource ? sourceChoice(entry.chatSource, entry.wireModel) : modelChoice(entry.id);
}

/** True when a chat choice matches a CloudModelEntry (handling both #4074 `{source, model}` and legacy combined ids). */
export function choiceMatchesCloudEntry(choice: ChatModelChoice | null, entry: Pick<CloudModelEntry, 'id' | 'chatSource' | 'wireModel'>): boolean {
  if (!choice || choice.routing !== 'manual') return false;
  if (entry.chatSource && choice.source) {
    return choice.source === entry.chatSource && choice.model === entry.wireModel;
  }
  return !choice.source && choice.model === entry.id;
}

/** A CLI provider's row id in `/api/providers`, so the two lists name one account the same way. */
export function cliProviderRowId(cli: CliProvider['cli']): string {
  return cli === 'agy' ? GEMINI_CLI : `${cli}-cli`;
}

/** The models the server lists for a signed-in account, by name. They stand after the account's own row, which is the program's standard model. */
function accountModels(rowId: string, chatSource: string | undefined, accounts: readonly CliProvider[] | undefined): CloudModelEntry[] {
  const listed = accounts?.find((a) => cliProviderRowId(a.cli) === rowId)?.models ?? [];
  return listed.flatMap((m) => {
    const id = m.id === rowId ? null : chatSource ? `${chatSource}/${m.id}` : cloudModelId(rowId, m.id);
    return id ? [{ id, name: m.name, ...(chatSource ? { chatSource } : {}), wireModel: m.id }] : [];
  });
}

/** The pickable cloud and subscription groups for the flat picker.
 *  Pass `projectDefault: true` when building the list for setting a project's default provider/model (where any
 *  configured CLI subscription or ready provider can be picked directly). */
export function cloudGroups(
  providers: Provider[] | null | undefined,
  status: ProviderStatusEntry[] | null | undefined,
  opts?: { projectDefault?: boolean; accounts?: readonly CliProvider[] },
): CloudGroup[] {
  if (!providers) return [];
  const projectDefault = !!opts?.projectDefault;
  const hasChatSourceApi = serverSupportsChatSource(providers, status);
  const out: CloudGroup[] = [];
  for (const p of providers) {
    if (p.enabled === false || p.driver === 'noevia-engine' || p.isDefault || p.managed) continue;
    const s = status?.find((x) => x.id === p.id);
    const chatSource = p.chatSource || s?.chatSource;

    if (isCliProviderRow(p)) {
      const canPick = projectDefault || !!chatSource || (!hasChatSourceApi && p.plainChat === true);
      if (canPick) {
        const id = chatSource ? `${chatSource}/${p.id}` : cloudModelId(p.id, p.id);
        if (id) {
          const subKind: 'claude' | 'codex' | 'cli' = p.kind === CLAUDE_CLI || p.id === CLAUDE_CLI
            ? 'claude'
            : p.kind === CODEX_CLI || p.id === CODEX_CLI
              ? 'codex'
              : 'cli';
          out.push({
            providerId: p.id,
            label: p.label,
            subscription: subKind,
            ...(chatSource ? { chatSource } : {}),
            models: [
              { id, name: cliName(p.id, p.label) ?? p.label, ...(chatSource ? { chatSource } : {}), wireModel: p.id },
              ...accountModels(p.id, chatSource, opts?.accounts),
            ],
          });
        }
      }
      continue;
    }

    if (s && s.status !== 'ready') continue;
    // On a #4074 server, rows without `chatSource` are unpickable in plain/chat scope — never fall back to legacy ids.
    if (!projectDefault && hasChatSourceApi && !chatSource) continue;

    const statusModels: CloudModelEntry[] = s
      ? (s.models ?? [])
          .filter((m) => {
            if (m.kind !== 'chat' || m.failed) return false;
            if (!projectDefault) {
              if (chatSource) {
                if (m.pickable !== true) return false;
              } else {
                if (m.pickable === false) return false;
              }
              if (m.plainChat === false) return false;
            }
            return true;
          })
          .flatMap((m) => {
            const legacyId = cloudModelId(p.id, m.id);
            if (!legacyId) return [];
            const useSource = !projectDefault && chatSource ? chatSource : undefined;
            const id = useSource ? `${useSource}/${m.id}` : legacyId;
            return [{ id, name: m.id, ...(useSource ? { chatSource: useSource } : {}), wireModel: m.id }];
          })
      : [];
    const hasListedChatModels = (s?.models ?? []).some((m) => m.kind === 'chat');
    if (statusModels.length) {
      out.push({ providerId: p.id, label: p.label, ...(chatSource ? { chatSource } : {}), models: statusModels });
      continue;
    }
    if (hasListedChatModels) continue;

    // Custom-endpoint provider with a configured defaultModel and no listed status models (never synthesize wireModel for chatgpt-oauth).
    if (p.kind !== 'chatgpt-oauth' && (projectDefault || !!chatSource || (!hasChatSourceApi && p.plainChat === true))) {
      const fallback = (p.defaultModel && p.defaultModel.trim()) || '';
      const legacyId = fallback ? cloudModelId(p.id, fallback) : null;
      if (legacyId) {
        const id = !projectDefault && chatSource ? `${chatSource}/${fallback}` : legacyId;
        out.push({
          providerId: p.id,
          label: p.label,
          ...(chatSource ? { chatSource } : {}),
          models: [{
            id,
            name: fallback,
            ...(!projectDefault && chatSource ? { chatSource } : {}),
            wireModel: fallback,
          }],
        });
      }
    }
  }
  return out;
}
