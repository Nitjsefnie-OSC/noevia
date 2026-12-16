import type { Provider } from '../../shared/types';
import type { ProviderStatusEntry } from '../../shared/providers-api';
import { CLAUDE_CLI, CODEX_CLI, cliName } from './model-pick';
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

/** Display name for a cloud or subscription chip: subscription rows show their short account name rather than the wire id. */
export function cloudChipName(id: string, source?: string): string {
  if (source?.startsWith('cli:')) return cliName(id) ?? id;
  const name = isCloudModel(id) ? cloudModelName(id) : id;
  return cliName(name) ?? name;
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
  subscription?: 'claude' | 'codex';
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

/** The pickable cloud and subscription groups for the flat picker.
 *  Pass `projectDefault: true` when building the list for setting a project's default provider/model (where any
 *  configured CLI subscription or ready provider can be picked directly). */
export function cloudGroups(
  providers: Provider[] | null | undefined,
  status: ProviderStatusEntry[] | null | undefined,
  opts?: { projectDefault?: boolean },
): CloudGroup[] {
  if (!providers) return [];
  const projectDefault = !!opts?.projectDefault;
  const out: CloudGroup[] = [];
  for (const p of providers) {
    if (p.enabled === false || p.driver === 'noevia-engine' || p.isDefault || p.managed) continue;
    const s = status?.find((x) => x.id === p.id);
    const chatSource = p.chatSource || s?.chatSource;

    if (p.kind === CLAUDE_CLI || p.kind === CODEX_CLI) {
      const canPick = projectDefault || !!chatSource || p.plainChat === true;
      if (canPick) {
        const id = chatSource ? `${chatSource}/${p.id}` : cloudModelId(p.id, p.id);
        if (id) {
          out.push({
            providerId: p.id,
            label: p.label,
            subscription: p.kind === CODEX_CLI ? 'codex' : 'claude',
            ...(chatSource ? { chatSource } : {}),
            models: [{ id, name: cliName(p.id) ?? p.label, ...(chatSource ? { chatSource } : {}), wireModel: p.id }],
          });
        }
      }
      continue;
    }

    if (s && s.status !== 'ready') continue;
    const statusModels: CloudModelEntry[] = s
      ? (s.models ?? [])
          .filter((m) => {
            if (m.kind !== 'chat' || m.failed) return false;
            if (!projectDefault && m.pickable === false) return false;
            if (!projectDefault && m.plainChat === false) return false;
            return true;
          })
          .flatMap((m) => {
            const legacyId = cloudModelId(p.id, m.id);
            if (!legacyId) return [];
            const useSource = !projectDefault && chatSource && (m.pickable === true || m.pickable === undefined) ? chatSource : undefined;
            const id = useSource ? `${useSource}/${m.id}` : legacyId;
            return [{ id, name: m.id, ...(useSource ? { chatSource: useSource } : {}), wireModel: m.id }];
          })
      : [];
    if (statusModels.length) {
      out.push({ providerId: p.id, label: p.label, ...(chatSource ? { chatSource } : {}), models: statusModels });
      continue;
    }

    // Custom-endpoint or account provider with no listed models: pickable when #4074 chatSource / plainChat or project-default scope.
    if (projectDefault || !!chatSource || p.plainChat === true) {
      const fallback = (p.defaultModel && p.defaultModel.trim()) || (p.kind === 'chatgpt-oauth' ? p.id : '');
      const legacyId = fallback ? cloudModelId(p.id, fallback) : null;
      if (legacyId) {
        const id = !projectDefault && chatSource ? `${chatSource}/${fallback}` : legacyId;
        out.push({
          providerId: p.id,
          label: p.label,
          ...(chatSource ? { chatSource } : {}),
          models: [{
            id,
            name: p.defaultModel?.trim() || p.label,
            ...(!projectDefault && chatSource ? { chatSource } : {}),
            wireModel: fallback,
          }],
        });
      }
    }
  }
  return out;
}
