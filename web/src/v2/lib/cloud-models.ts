import type { Provider } from '../../shared/types';
import type { ProviderStatusEntry } from '../../shared/providers-api';
import { CLAUDE_CLI, CODEX_CLI, cliName } from './model-pick';

// A connected cloud model as a chat's own choice (L2's contract): ONE combined id in the chat's `model` field,
// `provider:<row-id>/<model>`. The row id is [A-Za-z0-9._-]{1,64}, the model plain text [A-Za-z0-9._:/-] up to 128 with no `//`, `..` or leading `/` (no address
// can hide in it). Such a turn runs without Diary or brain context.

export const CLOUD_PREFIX = 'provider:';
const ROW_ID = /^[A-Za-z0-9._-]{1,64}$/;
const MODEL_ID = /^[A-Za-z0-9._:/-]{1,128}$/;

/** Whether a chat's model string names a cloud model (the server's own test: it starts with `provider:`). */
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

/** Display name for a cloud model chip: subscription rows show their short account name rather than the wire id. */
export function cloudChipName(id: string): string {
  const name = cloudModelName(id);
  return cliName(name) ?? name;
}

export interface CloudGroup {
  providerId: string;
  label: string;
  subscription?: 'claude' | 'codex';
  models: { id: string; name: string }[];
}

/** The cloud models a person may pick for one chat: rows that are enabled, are not the engine, answered "ready", and their chat models that did not fail
 *  (and are not marked plainChat: false). Subscription rows and custom endpoints carrying plainChat: true are also included with `provider:<id>/<model>`. */
export function cloudGroups(providers: Provider[] | null | undefined, status: ProviderStatusEntry[] | null | undefined): CloudGroup[] {
  if (!providers) return [];
  const out: CloudGroup[] = [];
  for (const p of providers) {
    if (p.enabled === false || p.driver === 'noevia-engine' || p.isDefault || p.managed) continue;
    if (p.kind === CLAUDE_CLI || p.kind === CODEX_CLI) {
      if (p.plainChat === true) {
        const id = cloudModelId(p.id, p.id);
        if (id) {
          out.push({
            providerId: p.id,
            label: p.label,
            subscription: p.kind === CODEX_CLI ? 'codex' : 'claude',
            models: [{ id, name: cliName(p.id) ?? p.label }],
          });
        }
      }
      continue;
    }
    const s = status?.find((x) => x.id === p.id);
    if (s && s.status !== 'ready') continue;
    const statusModels = s
      ? (s.models ?? [])
          .filter((m) => m.kind === 'chat' && !m.failed && m.plainChat !== false)
          .flatMap((m) => { const id = cloudModelId(p.id, m.id); return id ? [{ id, name: m.id }] : []; })
      : [];
    if (statusModels.length) {
      out.push({ providerId: p.id, label: p.label, models: statusModels });
      continue;
    }
    // Custom-endpoint or account provider with no listed models: flipping plainChat:true enables its configured defaultModel (or row id for OAuth accounts).
    if (p.plainChat === true) {
      const fallback = (p.defaultModel && p.defaultModel.trim()) || (p.kind === 'chatgpt-oauth' ? p.id : '');
      const id = fallback ? cloudModelId(p.id, fallback) : null;
      if (id) out.push({ providerId: p.id, label: p.label, models: [{ id, name: p.defaultModel?.trim() || p.label }] });
    }
  }
  return out;
}
