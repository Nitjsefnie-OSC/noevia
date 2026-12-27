import { useCallback, useEffect, useRef, useState, type DragEvent } from 'react';
import { heldChat, holdChat, letGoOfChat, lookForLetGo, onLetGoElsewhere } from '../../shared/new-chat-files';
import { apiFetch, deleteProjectFile, uploadProjectFile } from '../../shared/api';
import { fileToBase64 } from '../../shared/sources';
import { uploadTakenNames, uploadUnderFreeName } from '../../shared/project-files';
import { dragHasFiles } from '../../shared/folder-import';
import { plainError } from '../lib/errors';
import { stageText, uploadFailureMessage, uploadOutcome } from '../lib/upload-words';
import { attachIssue, createImageThumbnailDataUrl, looksLikeImage, turnOf, withAttached, withoutAttached, type Attached } from '../lib/chat-attach';
import type { UploadRow } from './project-uploads';
import type { Project } from '../../shared/types';
import '../i18n/chat';
import { t } from '../i18n';

// Files and pictures on a chat message (parity matrix C10), the way classic's composer does it (ComposerActions.tsx):
// the file is uploaded with uploadProjectFile into the chat's project (the open project, or for a free chat its own
// "attachments" project, made on first use), and the message then carries the names to show and the picture ids to
// look at (`turnImageIds`). The send itself is unchanged: the server reads the chat's files and describes only the
// pictures named.

export interface ChatAttachApi {
  upload: typeof uploadProjectFile;
  /** A free chat's attachments project, created when it does not exist yet. */
  ensureContext: (chatId: string) => Promise<Project | null>;
  /** Takes a saved file out of the chat's own storage. */
  deleteFile: (projectId: string, path: string) => Promise<void>;
  /** The paths in a free chat's own storage (its list names a file by its path); null when that could not be read. */
  filesOf?: (chatId: string) => Promise<string[] | null>;
}

export const realChatAttachApi: ChatAttachApi = {
  upload: uploadProjectFile,
  ensureContext: async (chatId) => {
    const response = await apiFetch(`/api/chats/${encodeURIComponent(chatId)}/context`, { method: 'POST' });
    if (!response.ok) throw new Error(response.status === 410 ? t('chat.attach.deleted') : t('chat.attach.cannotAttach'));
    return ((await response.json()) as { project?: Project | null }).project ?? null;
  },
  deleteFile: deleteProjectFile,
  filesOf: async (chatId) => {
    const response = await apiFetch(`/api/chats/${encodeURIComponent(chatId)}/context`);
    if (!response.ok) { await response.body?.cancel?.().catch(() => undefined); return null; }
    return (((await response.json()) as { project?: Project | null }).project?.files ?? []).map((f) => f.name);
  },
};

export interface Slot { items: Attached[]; rows: UploadRow[]; error: string | null }
const EMPTY: Slot = { items: [], rows: [], error: null };
const storage = (id: string | undefined): { id: string } | null => (id ? { id } : null);
function slotHeld(chatId: string, keep: KeepFiles | undefined): Record<string, Slot> {
  const held = keep?.unsent ? heldChat(keep.userId, chatId) : null;
  return held ? { [chatId]: { ...EMPTY, items: held.items } } : {};
}

/** Whose files, and whether the open chat is a new one that was never sent: its files are remembered in this browser (shared/new-chat-files.ts). */
export interface KeepFiles { userId: string; unsent: boolean }

export type ChatAttachments = ReturnType<typeof useChatAttachments>;

/** The next message's attachments for `chatId`. Held per chat, so an upload that finishes after the person has opened
 *  another chat lands on the chat it was started in. `project` is the open chat's project (null for a free chat). */
export function useChatAttachments(chatId: string, project: Project | null, onProjectChanged: () => void | Promise<void> = () => undefined, api: ChatAttachApi = realChatAttachApi, keep?: KeepFiles) {
  const [slots, setSlots] = useState<Record<string, Slot>>(() => slotHeld(chatId, keep));
  const [busyChats, setBusyChats] = useState<ReadonlySet<string>>(() => new Set());
  const working = useRef(new Set<string>());
  const contexts = useRef(new Map<string, Project>());
  /** The storage of a chat taken up again after a reload: known by its id alone, also once the chat was sent. */
  const homes = useRef(new Map<string, string>());
  const extraTaken = useRef(new Map<string, { name: string }[]>());
  const next = useRef(1);
  const latest = useRef({ project, onProjectChanged, api, unsent: false, user: keep?.userId });
  latest.current = { project, onProjectChanged, api, unsent: keep?.unsent === true && !project, user: keep?.userId };
  const slotsRef = useRef(slots);
  slotsRef.current = slots;
  const slot = slots[chatId] ?? EMPTY;

  // An unsent new chat taken up again: its files are on it as before. One that is no longer at the server is not shown.
  const user = keep?.userId; const unsent = keep?.unsent === true && !project;
  const kept = useRef(new Set<string>());
  useEffect(() => {
    const held = user && unsent ? heldChat(user, chatId) : null;
    if (!held) return undefined;
    kept.current.add(chatId);
    homes.current.set(chatId, held.contextId);
    setSlots((all) => (all[chatId] ? all : { ...all, ...slotHeld(chatId, { userId: user!, unsent }) }));
    let live = true;
    void Promise.resolve(latest.current.api.filesOf?.(chatId)).then((paths) => {
      if (!live || !paths) return;
      const gone = new Set(held.items.filter((h) => !paths.includes(h.path)).map((h) => h.path));
      setSlots((all) => (all[chatId]?.items.some((a) => gone.has(a.path)) ? { ...all, [chatId]: { ...all[chatId], items: all[chatId].items.filter((a) => !gone.has(a.path)) } } : all));
    }).catch(() => undefined);
    return () => { live = false; };
  }, [chatId, user, unsent]);
  // What an unsent new chat holds is written down as it changes, also when an upload ends after another chat was opened.
  const written = useRef(new Map<string, Attached[]>());
  useEffect(() => {
    if (!user) return;
    for (const id of kept.current) {
      const items = slots[id]?.items;
      if (!items || written.current.get(id) === items) continue;
      written.current.set(id, items);
      const contextId = contexts.current.get(id)?.id ?? homes.current.get(id);
      if (contextId) holdChat(user, { chatId: id, contextId, items });
    }
  }, [slots, user]);

  // Another tab sent it: the files belong to that message now. This one shows them no longer, holds nothing, and has no way left to delete them.
  useEffect(() => onLetGoElsewhere((ids) => {
    for (const id of ids) { kept.current.delete(id); homes.current.delete(id); contexts.current.delete(id); written.current.delete(id); }
    setSlots((all) => (ids.some((id) => all[id]?.items.length) ? { ...all, ...Object.fromEntries(ids.filter((id) => all[id]).map((id) => [id, { ...all[id], items: [] }])) } : all));
  }), []);

  const patchSlot = useCallback((id: string, fn: (s: Slot) => Slot) => setSlots((all) => ({ ...all, [id]: fn(all[id] ?? EMPTY) })), []);
  const setBusy = (id: string, on: boolean) => setBusyChats((cur) => { const n = new Set(cur); if (on) n.add(id); else n.delete(id); return n; });

  /** Adds the chosen files one after another. A file that cannot go says why in plain words and the rest carry on. */
  const addFiles = useCallback(async (files: File[]): Promise<void> => {
    const forChat = chatId;
    if (!files.length || working.current.has(forChat)) return;
    working.current.add(forChat); setBusy(forChat, true);
    if (latest.current.unsent) kept.current.add(forChat);
    patchSlot(forChat, (s) => ({ ...s, error: null }));
    const rowIds = files.map(() => next.current++);
    patchSlot(forChat, (s) => ({ ...s, rows: files.map((f, i) => ({ id: rowIds[i], name: f.name, stage: 'Waiting', done: false, failed: false })) }));
    const patchRow = (id: number, value: Partial<UploadRow>) => patchSlot(forChat, (s) => ({ ...s, rows: s.rows.map((r) => (r.id === id ? { ...r, ...value } : r)) }));
    try {
      const { project: open, onProjectChanged: changed, api: used } = latest.current;
      let target: Project | null = open;
      if (!target) {
        target = contexts.current.get(forChat) ?? null;
        if (!target) {
          try { target = await used.ensureContext(forChat); if (target) contexts.current.set(forChat, target); }
          catch (err) { patchSlot(forChat, (s) => ({ ...s, rows: [], error: plainError(err, t('chat.attach.cannotAttach')) })); return; }
        }
      }
      if (!target) { patchSlot(forChat, (s) => ({ ...s, rows: [], error: t('chat.attach.cannotAttach') })); return; }
      const dest = target;
      // The names already taken, plus the ones this batch is given, so two files in one go cannot collide.
      const taken = [...uploadTakenNames(dest), ...(extraTaken.current.get(dest.id) ?? [])];
      for (let i = 0; i < files.length; i++) {
        const file = files[i];
        const id = rowIds[i];
        const problem = attachIssue(file);
        if (problem) { patchRow(id, { stage: problem, done: true, failed: true }); continue; }
        try {
          patchRow(id, { stage: t('chat.attach.readingFile') });
          const dataBase64 = await fileToBase64(file);
          const { name, result } = await uploadUnderFreeName(file.name, taken, (candidate) =>
            used.upload(dest.id, { name: candidate, dataBase64 }, (value) => patchRow(id, { stage: stageText(value), percent: value.percent })));
          taken.push({ name });
          extraTaken.current.set(dest.id, [...(extraTaken.current.get(dest.id) ?? []), { name }]);
          const outcome = uploadOutcome(result, name, file.name);
          if (outcome.failed) { patchRow(id, { stage: outcome.text, percent: undefined, done: true, failed: true }); continue; }
          const assetId = result.attachment?.assetId;
          patchRow(id, { stage: outcome.text, percent: 100, done: true, failed: false });
          const isImage = !!assetId || looksLikeImage(file);
          const previewUrl = isImage ? await createImageThumbnailDataUrl(file, dataBase64) : undefined;
          patchSlot(forChat, (s) => ({ ...s, items: withAttached(s.items, { name, path: result.path || name, image: isImage, ...(assetId ? { assetId } : {}), ...(previewUrl ? { previewUrl } : {}) }) }));
        } catch (err) {
          patchRow(id, { stage: uploadFailureMessage(err, t('chat.attach.fileFailed')), percent: undefined, done: true, failed: true });
        }
      }
      // The project's own file list is refreshed so the project page shows what was added; a failure here is not the file's.
      if (open) await Promise.resolve(changed()).catch(() => undefined);
    } finally {
      // What worked is now a chip; only the lines that failed stay, until dismissed.
      patchSlot(forChat, (s) => ({ ...s, rows: s.rows.filter((r) => r.failed) }));
      working.current.delete(forChat); setBusy(forChat, false);
    }
  }, [chatId, patchSlot]);

  /** Take one file off the next message. In a free chat its own storage is cleared too; a project's file stays in the project. */
  const remove = useCallback(async (name: string): Promise<void> => {
    const forChat = chatId;
    lookForLetGo();
    const item = slotsRef.current[forChat]?.items.find((a) => a.name === name);
    if (!item) return;
    const ctx = latest.current.project ? null : contexts.current.get(forChat) ?? storage(homes.current.get(forChat));
    if (ctx) {
      try { await latest.current.api.deleteFile(ctx.id, item.path); }
      catch (err) {
        const code = (err as { code?: unknown } | null)?.code;
        // The server knows a sent message with it: this chat is no new one, and the file is not on the next message.
        if (code === 'fileInMessage') { letGoOfChat(forChat); patchSlot(forChat, (s) => ({ ...s, items: withoutAttached(s.items, name), error: t('chat.attach.inMessage') })); return; }
        if (code === 'messagesUnreadable') { patchSlot(forChat, (s) => ({ ...s, error: t('chat.attach.unreadable') })); return; }
        patchSlot(forChat, (s) => ({ ...s, error: plainError(err, `${name} could not be removed. Try again.`) })); return;
      }
      extraTaken.current.set(ctx.id, (extraTaken.current.get(ctx.id) ?? []).filter((n) => n.name !== name));
    }
    patchSlot(forChat, (s) => ({ ...s, items: withoutAttached(s.items, name), error: null }));
  }, [chatId, patchSlot]);

  /** What the message being sent carries; the composer's chips clear because the message now shows them. */
  const take = useCallback((): { files: string[]; turnImageIds: string[] } | undefined => {
    const items = slotsRef.current[chatId]?.items ?? [];
    if (!items.length) return undefined;
    patchSlot(chatId, (s) => ({ ...s, items: [] }));
    return turnOf(items);
  }, [chatId, patchSlot]);

  const clearRows = useCallback(() => patchSlot(chatId, (s) => ({ ...s, rows: [], error: null })), [chatId, patchSlot]);

  return { items: slot.items, rows: slot.rows, error: slot.error, busy: busyChats.has(chatId), addFiles, remove, take, clearRows, inProject: project?.name ?? null };
}

/** A whole area as a drop target for files (the chat pane, like classic's). Counts enters and leaves so crossing a child's
 *  edge does not flicker, and leaves a dragged link or piece of text to the browser. */
export function useFileDrop(onFiles: (files: File[]) => void, disabled: boolean) {
  const [over, setOver] = useState(false);
  const depth = useRef(0);
  const enter = (e: DragEvent) => { if (!dragHasFiles(e)) return; e.preventDefault(); if (disabled) return; depth.current += 1; setOver(true); };
  const hover = (e: DragEvent) => { if (!dragHasFiles(e)) return; e.preventDefault(); e.dataTransfer.dropEffect = disabled ? 'none' : 'copy'; };
  const leave = (e: DragEvent) => { if (!dragHasFiles(e)) return; depth.current = Math.max(0, depth.current - 1); if (depth.current === 0) setOver(false); };
  const drop = (e: DragEvent) => {
    if (!dragHasFiles(e)) return;
    e.preventDefault(); depth.current = 0; setOver(false);
    if (disabled) return;
    const files = Array.from(e.dataTransfer.files ?? []);
    if (files.length) onFiles(files);
  };
  return { over, dropProps: { onDragEnter: enter, onDragOver: hover, onDragLeave: leave, onDrop: drop } };
}
