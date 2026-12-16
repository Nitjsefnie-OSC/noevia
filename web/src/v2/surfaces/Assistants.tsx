import { memo, useCallback, useEffect, useMemo, useState } from 'react';
import { FileText, MessageCircle, Plus, Settings as SettingsIcon } from 'lucide-react';
import { Button } from '../components/ui/button';
import { Card } from '../components/ui/card';
import { Composer } from '../components/Composer';
import { ThinkingPanel, ToolCalls } from './Chat';
import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { go, goPath, useHashParts } from '../shell/routes';
import { useSpaceList } from '../data/spaces-data';
import { queueProjectChat } from '../data/new-chat';
import { uid } from '../data/use-chat';
import { useFeature } from '../data/features';
import { useSpecialistRun } from '../data/use-specialist-run';
import { fetchChatHistoryRevision } from '../../shared/api';
import { isHiddenBackingProject, listSpecialists, readSpecialist, type Specialist, type SpecialistList } from '../../shared/specialists-api';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { statusOf, validId } from '../lib/spaces-model';
import { assistantLoadFailed, statusLine } from '../lib/assistants-model';
import { useT } from '../i18n';
import '../i18n/spaces';
import '../i18n/common';
import '../i18n/chat';
import { BackLink, Notice } from './space-parts';
import { AssistantForm, type AssistantRecord } from './AssistantForm';
import { AssistantMark } from './AssistantMark';

// Assistants (H2): named assistants with their own instructions, tools and default Space, each with a conversation. Routes: #/assistants (the list) and
// #/assistants/<id> (one assistant: its settings, a box to message it, its ongoing conversation and the Spaces it may write to). The server keeps the
// assistant's own conversation (`chatId`) in a hidden backing project (`projectId`, sbstndalton/noevia#2446) that no `/api/projects/...` route may name,
// so this page never lists or saves chats in it: a message goes to the assistant's runs (POST /api/specialists/<id>/runs), which continue `chatId`.

export function AssistantsSurface() {
  const t = useT();
  const [id] = useHashParts();
  return (
    <SurfaceLayout title={t('spaces.asst.title')}>
      <Column width="page" className="flex min-w-0 flex-col gap-6 py-10">
        {id ? (validId(id) ? <AssistantPage key={id} id={id} /> : <Missing />) : <AssistantList />}
      </Column>
    </SurfaceLayout>
  );
}

function Missing() {
  const t = useT();
  return <><BackLink label={t('spaces.asst.all')} onClick={() => goPath('assistants')} /><Notice title={t('spaces.asst.missingTitle')} action={<Button variant="brand" onClick={() => goPath('assistants')}>{t('spaces.asst.all')}</Button>}>{t('spaces.missingBody')}</Notice></>;
}

// ── The list ──────────────────────────────────────────────────────────────────────────────────

function AssistantList() {
  const t = useT();
  const [list, setList] = useState<SpecialistList | null>(null);
  const [state, setState] = useState<'loading' | 'failed' | 'ready'>('loading');
  const [attempt, setAttempt] = useState(0);
  const [creating, setCreating] = useState(false);
  const spaces = useSpaceList();
  useEffect(() => {
    const c = new AbortController();
    listSpecialists(c.signal).then((l) => { setList(l); setState('ready'); }).catch(() => { if (!c.signal.aborted) setState((s) => (s === 'ready' ? s : 'failed')); });
    return () => c.abort();
  }, [attempt]);
  const items = list?.specialists ?? [];
  const open = useCallback((id: string) => goPath('assistants', id), []);
  // L31: on a phone the page's create button is ink, as New project is; desktop keeps the brand fill.
  const newButton = <Button variant="brand" className="max-md:bg-primary max-md:text-primary-foreground" onClick={() => setCreating(true)}><Plus /> {t('spaces.asst.new')}</Button>;
  return (
    <>
      <div className="flex flex-col gap-1">
        <h1 className="font-display text-display">{t('spaces.asst.title')}</h1>
        <p className="text-base text-fg-muted">{t('spaces.asst.intro')}</p>
      </div>
      {state === 'ready' && items.length > 0 && <div className="flex">{newButton}</div>}
      {state === 'loading' && <p role="status" className="text-sm text-fg-subtle">{t('spaces.asst.loading')}</p>}
      {state === 'failed' && <Notice alert title={assistantLoadFailed()} action={<Button variant="outline" onClick={() => { setState('loading'); setAttempt((n) => n + 1); }}>{t('common.tryAgain')}</Button>}>{t('spaces.asst.loadFailedBody')}</Notice>}
      {state === 'ready' && items.length === 0 && <Notice title={t('spaces.asst.noneTitle')} action={newButton}>{t('spaces.asst.noneBody')}</Notice>}
      {state === 'ready' && items.length > 0 && (
        <ul aria-label={t('spaces.asst.listAria')} className="grid min-w-0 gap-3 sm:grid-cols-2 lg:grid-cols-3">
          {items.map((c) => <AssistantCard key={c.id} assistant={c} spaces={spaces.list?.spaces ?? null} onOpen={open} />)}
        </ul>
      )}
      {creating && <AssistantForm mode={{ kind: 'create' }} spaces={spaces.list?.spaces ?? null} onClose={() => setCreating(false)} onSaved={(r) => { setAttempt((n) => n + 1); open(r.specialist.id); }} />}
    </>
  );
}

const AssistantCard = memo(function AssistantCard({ assistant: c, spaces, onOpen }: { assistant: Specialist; spaces: { id: string; name: string }[] | null; onOpen: (id: string) => void }) {
  const t = useT();
  return (
    <li className="min-w-0">
      <Card className="h-full gap-2">
        <div className="flex min-w-0 items-center gap-3">
          <AssistantMark assistant={c} />
          <button type="button" aria-label={t('spaces.open', { name: c.name })} onClick={() => onOpen(c.id)} className="min-w-0 flex-1 truncate text-left text-base font-medium text-fg outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring">{c.name}</button>
        </div>
        <p className="text-xs text-fg-subtle">{statusLine(c, spaces)}</p>
      </Card>
    </li>
  );
});

// ── One assistant ──────────────────────────────────────────────────────────────────────────────

function runErrorText(t: ReturnType<typeof useT>, code: string | null, message: string | null): string {
  if (code === 'interrupted') return t('spaces.asst.run.errorInterrupted');
  if (code === 'rate_limited') return t('spaces.asst.run.errorRateLimited');
  if (code === 'connection_lost') return t('spaces.asst.run.errorConnection');
  return message || t('spaces.asst.run.errorFailed');
}

function SpecialistRunView({ run }: { run: ReturnType<typeof useSpecialistRun> }) {
  const t = useT();
  if (run.status === 'idle') return null;
  return (
    <div data-testid="specialist-run" className="flex min-w-0 flex-col gap-3 rounded-xl bg-surface/60 p-4">
      {run.userMessage && (
        <div className="self-end rounded-lg bg-elevated px-3 py-2 text-sm text-fg">
          {run.userMessage}
        </div>
      )}
      <div className="flex min-w-0 flex-col gap-2" data-role="assistant">
        {run.thinking && (
          <ThinkingPanel
            m={{ content: run.text, reasoning: run.thinking, reasoningMs: run.thinkingMs }}
            live={run.isActive}
          />
        )}
        {run.toolCalls.length > 0 && <ToolCalls calls={run.toolCalls} />}
        {run.pendingInterrupts.map((p) => (
          <div
            key={p.interruptId}
            role="status"
            data-testid="specialist-run-interrupt"
            className="flex flex-col gap-2 rounded-md bg-warning/10 px-3 py-2 text-sm text-fg"
          >
            <span className="font-medium text-warning">{t('spaces.asst.run.approvalPendingTitle')}</span>
            <span className="text-fg-muted">{p.message || t('spaces.asst.run.approvalPendingBody', { tool: p.toolCallName })}</span>
            {run.interruptSupported && (
              p.conflict ? (
                <p data-testid="specialist-run-interrupt-conflict" className="text-xs text-fg-muted">
                  {t('spaces.asst.run.approvalConflict')}
                </p>
              ) : p.decision ? (
                <p data-testid="specialist-run-interrupt-decision" className="text-xs font-medium text-fg">
                  {p.decision === 'approved' ? t('spaces.asst.run.approvalApproved') : t('spaces.asst.run.approvalDeclined')}
                </p>
              ) : (
                <>
                  {p.error !== undefined && p.error !== null && (
                    <p role="alert" data-testid="specialist-run-interrupt-error" className="text-xs text-danger">
                      {p.error || t('spaces.asst.run.approvalError')}
                    </p>
                  )}
                  <div className="flex flex-wrap items-center gap-2 pt-1">
                    <Button
                      type="button"
                      size="sm"
                      variant="brand"
                      disabled={Boolean(p.submitting)}
                      aria-label={t('spaces.asst.run.approveAria', { tool: p.toolCallName })}
                      onClick={() => { void run.respondInterrupt(p.interruptId, true); }}
                    >
                      {t('spaces.asst.run.approve')}
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      disabled={Boolean(p.submitting)}
                      aria-label={t('spaces.asst.run.declineAria', { tool: p.toolCallName })}
                      onClick={() => { void run.respondInterrupt(p.interruptId, false); }}
                    >
                      {t('spaces.asst.run.decline')}
                    </Button>
                  </div>
                </>
              )
            )}
          </div>
        ))}
        {run.savedPages.length > 0 && (
          <ul className="flex flex-wrap gap-2">
            {run.savedPages.map((p, idx) => {
              const hasRoute =
                typeof p.spaceId === 'string' && p.spaceId.length > 0 &&
                typeof p.pageId === 'string' && p.pageId.length > 0;
              const label = `${t('spaces.asst.run.savedPage')}: ${p.title || p.pageId || ''}`;
              if (!hasRoute) {
                return (
                  <li
                    key={`${p.pageId || 'page'}-${idx}`}
                    className="inline-flex items-center gap-1.5 rounded-md bg-elevated px-2.5 py-1.5 text-sm text-fg"
                  >
                    <FileText className="size-3.5 shrink-0 text-fg-muted" />
                    <span>{label}</span>
                  </li>
                );
              }
              const href = `#/spaces/${encodeURIComponent(p.spaceId)}/${encodeURIComponent(p.pageId)}`;
              return (
                <li key={p.pageId}>
                  <a
                    href={href}
                    onClick={(e) => { e.preventDefault(); goPath('spaces', p.spaceId, p.pageId); }}
                    className="inline-flex items-center gap-1.5 rounded-md bg-elevated px-2.5 py-1.5 text-sm text-fg hover:bg-hover"
                  >
                    <FileText className="size-3.5 shrink-0 text-fg-muted" />
                    <span>{label}</span>
                  </a>
                </li>
              );
            })}
          </ul>
        )}
        {run.isActive && !run.text && !run.thinking && run.toolCalls.length === 0 && (
          <p className="text-sm text-fg-subtle animate-pulse">{t('chat.waitingModel')}</p>
        )}
        {run.reconnecting && (
          <p role="status" className="text-xs text-fg-subtle">{t('spaces.asst.run.reconnecting')}</p>
        )}
        {run.text && (
          <div dir="auto" className="break-words text-prose text-fg">
            <MarkdownPreview text={run.text} autolink />
          </div>
        )}
        {run.status === 'paused' && run.pausedNote && (
          <p role="status" data-testid="specialist-run-paused" className="text-sm text-fg-muted">
            {run.pausedNote}
          </p>
        )}
        {run.status === 'stopped' && (
          <p role="status" data-testid="specialist-run-stopped" className="text-sm text-fg-muted">
            {t('chat.stoppedByYou')}
          </p>
        )}
        {run.status === 'error' && (
          <div role="alert" data-testid="specialist-run-error" className="rounded-md bg-danger/10 px-3 py-2 text-sm text-danger">
            {runErrorText(t, run.errorCode, run.errorMessage)}
          </div>
        )}
      </div>
    </div>
  );
}

/**
 * #4079: whether the assistant's own conversation holds anything, so the page never offers to open an empty one. Read again when a run changes.
 * A read that fails counts as 'some': the chat screen says what it finds, and a real conversation is never hidden by a passing error.
 */
function useConversation(chatId: string | null, runStatus: string): 'unknown' | 'none' | 'some' {
  const [held, setHeld] = useState<'unknown' | 'none' | 'some'>('unknown');
  useEffect(() => {
    if (!chatId) return;
    let live = true;
    fetchChatHistoryRevision(chatId)
      .then((r) => { if (live) setHeld(r.history.length ? 'some' : 'none'); })
      .catch(() => { if (live) setHeld('some'); });
    return () => { live = false; };
  }, [chatId, runStatus]);
  return held;
}

function AssistantPage({ id }: { id: string }) {
  const t = useT();
  const { on: specialistRuns } = useFeature('specialistRuns');
  const run = useSpecialistRun(id);
  const [record, setRecord] = useState<AssistantRecord | null>(null);
  const [problem, setProblem] = useState<'missing' | 'failed' | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [editing, setEditing] = useState(false);
  const spaces = useSpaceList();
  useEffect(() => {
    const c = new AbortController();
    setProblem(null);
    readSpecialist(id, c.signal).then(setRecord).catch((e: unknown) => { if (!c.signal.aborted) setProblem(statusOf(e) === 404 ? 'missing' : 'failed'); });
    return () => c.abort();
  }, [id, attempt]);

  const c = record?.specialist ?? null;
  const projectId = c?.projectId ?? null;
  const conversation = useConversation(c?.chatId ?? null, run.status);
  // noevia-rs#896: a new chat cannot be filed in a hidden backing project (its list save would 404), so a message to such an assistant always goes to
  // its runs, which continue its ongoing conversation. The old path (a new chat in the project) is kept only for a project that is not hidden.
  const live = specialistRuns || isHiddenBackingProject(projectId);
  const grants = useMemo(() => (c ? c.spaces.map((sid) => ({ id: sid, name: spaces.list?.spaces.find((s) => s.id === sid)?.name })) : []), [c, spaces.list]);

  if (problem === 'missing') return <Missing />;
  if (problem === 'failed') return <><BackLink label={t('spaces.asst.all')} onClick={() => goPath('assistants')} /><Notice alert title={assistantLoadFailed()} action={<Button variant="outline" onClick={() => setAttempt((n) => n + 1)}>{t('common.tryAgain')}</Button>}>{t('spaces.asst.pageFailedBody')}</Notice></>;
  if (!c || !record) return <p role="status" className="py-6 text-sm text-fg-subtle">{t('spaces.asst.loadingOne')}</p>;

  return (
    <>
      <BackLink label={t('spaces.asst.all')} onClick={() => goPath('assistants')} />
      <header className="flex min-w-0 flex-wrap items-center gap-3">
        <AssistantMark assistant={c} large />
        <div className="min-w-0 flex-1">
          <h1 className="break-words font-display text-display">{c.name}</h1>
          <p className="text-sm text-fg-muted">{statusLine(c, spaces.list?.spaces ?? null)}</p>
        </div>
        <Button variant="outline" aria-label={t('spaces.asst.settingsFor', { name: c.name })} onClick={() => setEditing(true)}><SettingsIcon /> {t('common.settings')}</Button>
      </header>
      <p className="line-clamp-4 break-words text-sm text-fg-muted">{c.brief || t('spaces.asst.noBrief')}</p>

      <section aria-label={t('spaces.asst.message', { name: c.name })} className="flex min-w-0 flex-col gap-2">
        <h2 className="text-sm font-medium text-fg">{t('spaces.asst.message', { name: c.name })}</h2>
        {projectId ? (
          <>
            <Composer
              placeholder={t('spaces.asst.ask', { name: c.name })}
              streaming={live ? run.isActive : false}
              onStop={live ? () => { void run.stop(); } : undefined}
              onSend={(text) => {
                if (live) {
                  void run.start(text, { chatId: c.chatId });
                } else {
                  const chatId = uid();
                  queueProjectChat({ chatId, projectId, text });
                  go('chat', chatId);
                }
              }}
            />
            {live && <SpecialistRunView run={run} />}
            {c.chatId && conversation === 'some' && <div><Button variant="outline" size="sm" onClick={() => go('chat', c.chatId!)}><MessageCircle /> {t('spaces.asst.openOngoing')}</Button></div>}
            {c.chatId && conversation === 'none' && <p className="text-xs text-fg-subtle">{t('spaces.asst.noConversation')}</p>}
          </>
        ) : <Notice title={t('spaces.asst.notReadyTitle')}>{t('spaces.asst.notReadyBody')}</Notice>}
      </section>

      {grants.length > 0 && (
        <section aria-label={t('spaces.asst.mayWrite')} className="flex min-w-0 flex-col gap-2">
          <h2 className="text-sm font-medium text-fg">{t('spaces.asst.mayWrite')}</h2>
          <ul className="flex min-w-0 flex-wrap gap-2">
            {grants.map((g) => (
              <li key={g.id} className="min-w-0 max-w-full">
                {g.name ? <Button variant="outline" size="sm" className="max-w-full" onClick={() => goPath('spaces', g.id)}><span className="truncate">{g.name}</span></Button> : <span className="text-sm text-fg-subtle">{t('spaces.asst.spaceGone')}</span>}
              </li>
            ))}
          </ul>
        </section>
      )}

      {editing && <AssistantForm mode={{ kind: 'edit', record }} spaces={spaces.list?.spaces ?? null} onClose={() => setEditing(false)} onSaved={setRecord} onDeleted={() => goPath('assistants')} />}
    </>
  );
}
