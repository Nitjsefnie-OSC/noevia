import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import {
  WORKSPACE_KEY, deleteChat as deleteProjectChat, deleteFreeChat, fetchWorkspace, moveChatToProject, saveFreeChats, saveProjectChats,
} from '../../shared/api';
import { invalidateCached } from '../../shared/request-cache';
import { enqueueKeyed, upsertChatMeta } from '../../shared/chat-save';
import { skippedChatIds, withoutSkipped } from '../../shared/list-save';
import type { ChatFrame, ChatMeta, Project } from '../../shared/types';
import { cancelChatStream } from './chat-streams';
import '../i18n/shell';
import { t } from '../i18n';
import { formatMonthDay, formatWeekday } from '../i18n/format';

// Phase 2: the person's real chat lists and projects from GET /api/workspace. Every list write is
// the legacy whole-list save (POST /api/freechats, POST /api/projects/:id/chats), queued per list
// so two writes to one list never race (the same rule App.tsx follows).

export type ChatRow = ChatMeta & { projectId: string | null };

interface WorkspaceState {
  loaded: boolean;
  error: string | null;
  projects: Project[];
  /** Every chat the person can open: free chats and each project's chats, newest first. */
  chats: ChatRow[];
  /** Look up the latest row for a chat directly from the live workspace refs (safe across switches and unmounts). */
  findChat: (chatId: string) => ChatRow | null;
  refresh: () => Promise<void>;
  patchChat: (chat: ChatRow, patch: Partial<ChatMeta>) => Promise<void>;
  /** Insert or update a chat's meta in its list (the send path). */
  upsertChat: (projectId: string | null, chatId: string, make: (existing: ChatMeta | undefined) => ChatMeta) => Promise<void>;
  deleteChat: (chat: ChatRow) => Promise<void>;
  moveChat: (chat: ChatRow, projectId: string | null) => Promise<void>;
  /** C17: save an accepted chat frame (and move the chat into the framed project when it names another). Queued after the chat's own list saves; rejects when the save fails. */
  acceptFrame: (chat: { id: string; projectId: string | null }, frame: ChatFrame, targetProjectId: string | null) => Promise<void>;
}

const WorkspaceContext = createContext<WorkspaceState | null>(null);

export function useOptionalWorkspace(): WorkspaceState | null {
  return useContext(WorkspaceContext);
}

export function useWorkspace(): WorkspaceState {
  const ctx = useContext(WorkspaceContext);
  if (!ctx) throw new Error('useWorkspace must be used inside <WorkspaceProvider>');
  return ctx;
}

const listKey = (projectId: string | null) => (projectId === null ? 'free' : `project:${projectId}`);

const changeFailed = (e: unknown) => (e instanceof Error ? `${t('shell.workspace.changeFailed')} ${e.message}` : t('shell.workspace.changeFailed'));
/** 413 (noevia-rs#941): the chat's transcript is over the size cap, so the server will not move it. Trying again will not help. */
const moveFailed = (e: unknown) => ((e as { status?: unknown } | null)?.status === 413 ? t('shell.workspace.moveTooLong') : changeFailed(e));

export function WorkspaceProvider({ children }: { children: ReactNode }) {
  const [projects, setProjects] = useState<Project[]>([]);
  const [freeChats, setFreeChats] = useState<ChatMeta[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const projectsRef = useRef(projects);
  const freeRef = useRef(freeChats);
  projectsRef.current = projects;
  freeRef.current = freeChats;
  const queue = useRef(new Map<string, Promise<void>>());
  const request = useRef(0);
  // A list write rebuilds the whole list from local state, so it may only run once a GET has
  // succeeded; before that the local list is empty and would overwrite the server's.
  const listsReady = useRef(false);
  // Writers waiting for the first successful read: resolved true when a read succeeds, false when a read fails.
  const readyWaiters = useRef<Array<(ok: boolean) => void>>([]);
  const settleReady = (ok: boolean) => {
    const waiting = readyWaiters.current;
    readyWaiters.current = [];
    for (const wake of waiting) wake(ok);
  };

  const refresh = useCallback(async () => {
    const mine = ++request.current;
    invalidateCached(WORKSPACE_KEY);
    try {
      const ws = await fetchWorkspace();
      if (mine !== request.current) return;
      projectsRef.current = ws.projects ?? [];
      freeRef.current = ws.freeChats ?? [];
      setProjects(projectsRef.current);
      setFreeChats(freeRef.current);
      setError(null);
      listsReady.current = true;
      settleReady(true);
    } catch (e) {
      if (mine === request.current) { setError(e instanceof Error ? e.message : t('shell.workspace.loadFailed')); settleReady(false); }
    } finally {
      if (mine === request.current) setLoaded(true);
    }
  }, []);

  useEffect(() => {
    void refresh();
    const changed = () => void refresh();
    window.addEventListener('noevia:workspace-changed', changed);
    return () => window.removeEventListener('noevia:workspace-changed', changed);
  }, [refresh]);

  const listOf = (projectId: string | null): ChatMeta[] | undefined =>
    projectId === null ? freeRef.current : projectsRef.current.find((p) => p.id === projectId)?.chats;

  const writeList = async (projectId: string | null, next: ChatMeta[]) => {
    const result = projectId === null ? await saveFreeChats(next) : await saveProjectChats(projectId, next);
    request.current += 1; // a GET begun before this write may carry the old list
    const saved = withoutSkipped(next, skippedChatIds(result));
    if (projectId === null) { freeRef.current = saved; setFreeChats(saved); }
    else {
      projectsRef.current = projectsRef.current.map((p) => (p.id === projectId ? { ...p, chats: saved } : p));
      setProjects(projectsRef.current);
    }
    if (saved.length !== next.length) await refresh();
  };

  const run = (projectId: string | null, task: () => Promise<void>, describe: (e: unknown) => string = changeFailed) =>
    enqueueKeyed(queue.current, listKey(projectId), async () => {
      try { await task(); } catch (e) { setError(describe(e)); throw e; }
    });

  // Waits for the first read that succeeds (ours or a newer one that supersedes it); a failed read refuses the write.
  const readyLists = async () => {
    if (listsReady.current) return;
    const settled = new Promise<boolean>((resolve) => readyWaiters.current.push(resolve));
    void refresh();
    await settled;
    if (!listsReady.current) throw new Error(t('shell.workspace.listsNotLoaded'));
  };

  const patchChat = useCallback((chat: ChatRow, patch: Partial<ChatMeta>) => run(chat.projectId, async () => {
    await readyLists();
    const list = listOf(chat.projectId);
    if (!list?.some((c) => c.id === chat.id)) return;
    const saved = typeof patch.title === 'string' ? { ...patch, title: patch.title.slice(0, 120) } : patch;
    await writeList(chat.projectId, list.map((c) => (c.id === chat.id ? { ...c, ...saved } : c)));
  }), []);

  const upsertChat = useCallback((projectId: string | null, chatId: string, make: (existing: ChatMeta | undefined) => ChatMeta) => run(projectId, async () => {
    await readyLists();
    const list = listOf(projectId);
    if (!list) return;
    await writeList(projectId, upsertChatMeta(list, chatId, make));
  }), []);

  const deleteChat = useCallback((chat: ChatRow) => {
    cancelChatStream(chat.id);
    return run(chat.projectId, async () => {
      await (chat.projectId ? deleteProjectChat(chat.projectId, chat.id) : deleteFreeChat(chat.id));
      // Before the first successful read, bumping would drop the read that waiting writers depend on (a pre-load read may still show the chat until the next read).
      if (listsReady.current) request.current += 1;
      if (chat.projectId === null) { freeRef.current = freeRef.current.filter((c) => c.id !== chat.id); setFreeChats(freeRef.current); }
      else {
        projectsRef.current = projectsRef.current.map((p) => (p.id === chat.projectId ? { ...p, chats: (p.chats || []).filter((c) => c.id !== chat.id) } : p));
        setProjects(projectsRef.current);
      }
    });
  }, []);

  // Nothing moves on screen until the server agrees, so a refused move leaves the chat where it was.
  const moveChat = useCallback((chat: ChatRow, projectId: string | null) => run(chat.projectId, async () => {
    await moveChatToProject(chat.id, projectId);
    await refresh();
  }, moveFailed), [refresh]);

  const acceptFrame = useCallback((chat: { id: string; projectId: string | null }, frame: ChatFrame, targetProjectId: string | null) => enqueueKeyed(queue.current, listKey(chat.projectId), async () => {
    await moveChatToProject(chat.id, targetProjectId, frame);
    await refresh();
  }), [refresh]);

  const chats = useMemo<ChatRow[]>(() => {
    const rows: ChatRow[] = [
      ...freeChats.map((c) => ({ ...c, projectId: null })),
      ...projects.filter((p) => !p.archived).flatMap((p) => (p.chats || []).map((c) => ({ ...c, projectId: p.id }))),
    ];
    return rows.sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0));
  }, [freeChats, projects]);

  const findChat = useCallback((chatId: string): ChatRow | null => {
    const free = freeRef.current.find((c) => c.id === chatId);
    if (free) return { ...free, projectId: null };
    for (const p of projectsRef.current) {
      const found = p.chats?.find((c) => c.id === chatId);
      if (found) return { ...found, projectId: p.id };
    }
    return null;
  }, []);

  const value = useMemo(() => ({ loaded, error, projects, chats, findChat, refresh, patchChat, upsertChat, deleteChat, moveChat, acceptFrame }),
    [loaded, error, projects, chats, findChat, refresh, patchChat, upsertChat, deleteChat, moveChat, acceptFrame]);
  return <WorkspaceContext.Provider value={value}>{children}</WorkspaceContext.Provider>;
}

/** "12 min", "2 h", "Yesterday", "Tue", "Nov 20": the rail's short age of a chat, in the interface language (words and date format). */
export function shortAge(ms: number, now = Date.now()): string {
  if (!ms) return '';
  const min = Math.max(0, Math.round((now - ms) / 60000));
  if (min < 1) return t('age.now');
  if (min < 60) return t('age.minutes', { count: min });
  const h = Math.round(min / 60);
  if (h < 24) return t('age.hours', { count: h });
  const days = Math.floor((new Date(now).setHours(0, 0, 0, 0) - new Date(ms).setHours(0, 0, 0, 0)) / 86400000);
  if (days <= 1) return t('age.yesterday');
  if (days < 7) return formatWeekday(ms);
  return formatMonthDay(ms);
}
