import { useCallback, useEffect, useState } from 'react';
import { fetchProviders } from '../../shared/api';
import { safeLocal } from '../../shared/safe-storage';
import type { Project } from '../../shared/types';
import { isCloudModel } from '../lib/cloud-models';
import { modelSource } from '../lib/model-pick';
import { ROLE_ID, choiceOf, clearedFields, metaFields, sameModel, type ChatModelChoice } from '../lib/chat-model-choice';
import { useFeature } from './features';
import { useWorkspace, type ChatRow } from './workspace';

// The role a chat's model was picked through (Fast, Smart…): the server saves a chat's routing and model, not the role, so the role is kept here, per chat, on this
// device. It counts only while the chat still holds that same model.
const ROLE_KEY = 'noevia.v2.chatRoles';
type RoleMap = Record<string, { model: string; role: string }>;
function readRoles(): RoleMap {
  try { const v = JSON.parse(safeLocal.getItem(ROLE_KEY) || '{}'); return v && typeof v === 'object' && !Array.isArray(v) ? v as RoleMap : {}; } catch { return {}; }
}
function writeRole(chatId: string, entry: { model: string; role: string } | null): void {
  try {
    const map = readRoles();
    if (entry) map[chatId] = entry; else delete map[chatId];
    const keys = Object.keys(map);
    for (const k of keys.slice(0, Math.max(0, keys.length - 200))) delete map[k]; // oldest first: the list stays small
    safeLocal.setItem(ROLE_KEY, JSON.stringify(map));
  } catch { /* storage unavailable: the pick still works, without the role */ }
}
/** The saved choice with its role put back, when this device remembers the chat picking that very model through a role. */
export function withStoredRole(chatId: string, saved: ChatModelChoice | null): ChatModelChoice | null {
  if (!saved || saved.routing !== 'manual') return saved;
  const e = readRoles()[chatId];
  return e && e.model === saved.model && ROLE_ID.test(e.role) ? { ...saved, role: e.role } : saved;
}

/** #223 The model choice of the open chat (a free chat, or a project chat: PR B). It holds one only where the server says it honours it (`perChatModel`) and the
 *  caller says the chat may (`ready`); otherwise `choice` is null and `enabled` is false, so the picker stays as it was and no request carries the fields.
 *  A pick on a chat the server already lists is saved on it at once; a pick on a new chat is kept here and saved with its first message (use-chat.ts), so nothing
 *  is written for a chat that is never sent. `clear` takes the chat's own choice away: it follows its project (or the default) again. Neither ever touches
 *  the project's own saved settings. */
export function useChatModelChoice(chatId: string, row: ChatRow | null, ready: boolean): { enabled: boolean; choice: ChatModelChoice | null; choose: (choice: ChatModelChoice) => void; clear: () => void } {
  const { patchChat } = useWorkspace();
  const flag = useFeature('perChatModel').on;
  const enabled = flag && ready;
  const [pick, setPick] = useState<{ chatId: string; choice: ChatModelChoice | null } | null>(null);
  const saved = withStoredRole(chatId, choiceOf(row));
  // The saved copy catches up with the pick (or another device changed it): the saved one is the truth again.
  const savedKey = saved ? `${saved.routing}:${saved.routing === 'manual' ? saved.model : ''}:${saved.routing === 'manual' ? saved.role ?? '' : ''}` : '';
  useEffect(() => { if (pick && (pick.chatId !== chatId || sameModel(saved, pick.choice))) setPick(null); }, [chatId, pick, savedKey]);
  const choice = !enabled ? null : pick && pick.chatId === chatId ? pick.choice : saved;
  const choose = useCallback((next: ChatModelChoice) => {
    writeRole(chatId, next.routing === 'manual' && next.role ? { model: next.model, role: next.role } : null);
    setPick({ chatId, choice: next });
    if (row) void patchChat(row, metaFields(next, row)).catch(() => undefined);
  }, [chatId, patchChat, row]);
  const clear = useCallback(() => {
    writeRole(chatId, null);
    setPick({ chatId, choice: null });
    if (row && choiceOf(row)) void patchChat(row, clearedFields()).catch(() => undefined);
  }, [chatId, patchChat, row]);
  return { enabled, choice, choose, clear };
}

/** #223 Whether the project's models are this server's own. The chat's own list is the local installed models, and the server refuses (409 `chat_model_deferred`) a
 *  choice on a project that runs on a cloud service, a hosted one or another machine, so the "This chat" choice is offered only where the project is local.
 *  No project, or one on the built-in provider, is local at once; any other provider is looked up, and until that is known (or when it fails) the answer is no. */
export function useProjectIsLocal(project: Pick<Project, 'provider'> | null): boolean {
  const plain = !project || !project.provider || project.provider === 'lemonade';
  const providerId = plain ? '' : (project?.provider ?? '');
  const [known, setKnown] = useState<{ id: string; local: boolean } | null>(null);
  useEffect(() => {
    if (!providerId) return;
    let live = true;
    fetchProviders()
      .then((r) => { const p = (r.providers ?? []).find((x) => x.id === providerId); if (live) setKnown({ id: providerId, local: !!p && modelSource(p) === 'local' }); })
      .catch(() => { if (live) setKnown({ id: providerId, local: false }); });
    return () => { live = false; };
  }, [providerId]);
  return plain || (known?.id === providerId && known.local);
}

/** Whether a project's model is served by the env-default local provider that GET /api/health probes.
 *  No project, or one with no provider (or legacy 'lemonade'), uses the default local provider unless its model is a cloud model (`provider:...`).
 *  Any other provider id is looked up via /api/providers and counts only when that row is marked `isDefault` (not external or ChatGPT OAuth). */
export function useProjectUsesDefaultProvider(project: Pick<Project, 'provider' | 'model'> | null): boolean {
  const cloudModel = isCloudModel(project?.model);
  const plain = !cloudModel && (!project || !project.provider || project.provider === 'lemonade');
  const providerId = cloudModel || plain ? '' : (project?.provider ?? '');
  const [known, setKnown] = useState<{ id: string; isDefault: boolean } | null>(null);
  useEffect(() => {
    if (!providerId) return;
    let live = true;
    fetchProviders()
      .then((r) => {
        const p = (r.providers ?? []).find((x) => x.id === providerId);
        const isDefault = !!p && !!p.isDefault && !p.external && p.kind !== 'chatgpt-oauth';
        if (live) setKnown({ id: providerId, isDefault });
      })
      .catch(() => { if (live) setKnown({ id: providerId, isDefault: false }); });
    return () => { live = false; };
  }, [providerId]);
  if (cloudModel) return false;
  return plain || (known?.id === providerId && known.isDefault);
}
