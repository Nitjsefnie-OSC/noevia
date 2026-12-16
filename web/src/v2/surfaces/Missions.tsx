import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react';
import { ArrowLeft, CornerDownRight, History, SendHorizontal } from 'lucide-react';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { cn } from '../lib/utils';
import { plainError } from '../lib/errors';
import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { go, goPath } from '../shell/routes';
import { MAX_STEER_CHARS } from '../lib/run-detail-model';
import {
  fetchLetters, fetchTools, isSha, isToolName, MissionsApiError, newKey, replyToLetter, shortSha,
  type MissionLetter, type MissionReply, type MissionTool,
} from '../data/missions-api';
import { useT } from '../i18n';
import { formatDateTime } from '../i18n/format';
import { ToolDrawer } from './MissionsDrawer';
import '../i18n/agents';
import '../i18n/common';

const REFRESH_MS = 20_000;

/** The owner's answer to a letter. The server delivers it: into the run while it works, else as a follow-up task. */
function LetterReply({ id, agent, canReply }: { id: string; agent: string; canReply: boolean }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const [text, setText] = useState('');
  const [busy, setBusy] = useState(false);
  const [sent, setSent] = useState<MissionReply | null>(null);
  const [error, setError] = useState<string | null>(null);
  // The same words sent again after a lost answer keep their key, so they arrive once.
  const attempt = useRef<{ text: string; key: string } | null>(null);

  const send = async (e: FormEvent) => {
    e.preventDefault();
    const clean = text.trim();
    if (!clean || busy) return;
    if (attempt.current?.text !== clean) attempt.current = { text: clean, key: newKey() };
    setBusy(true);
    setError(null);
    setSent(null);
    try {
      setSent(await replyToLetter(id, clean, attempt.current.key));
      attempt.current = null;
      setText('');
    } catch (err) {
      const code = err instanceof MissionsApiError ? err.code : '';
      // The key stays unless the server says it belongs to something else: a pending reply must not be sent twice.
      if (code === 'key_reused') attempt.current = null;
      setError(code === 'not_repliable' ? t('agents.missions.replyClosed') : code === 'busy' ? t('agents.missions.replyBusy') : code === 'paused' ? t('agents.missions.replyPaused')
        : code === 'cap' ? t('agents.missions.replyCap') : code === 'reply_pending' ? t('agents.missions.replyPending')
        : code === 'unavailable' ? t('agents.missions.tryLater') : t('agents.run.steerError'));
    } finally {
      setBusy(false);
    }
  };

  // A refresh may close the letter to replies; typed words, an error or a sent note are never taken away by that.
  if (!canReply && !open && !text && !error && !sent) return null;

  return (
    <div className="flex flex-col gap-2">
      {!open && (canReply || !!text) && (
        <Button type="button" size="sm" variant="ghost" className="self-start" data-letter-reply="" onClick={() => setOpen(true)}>
          <CornerDownRight className="size-3.5" aria-hidden /> {t('agents.missions.reply')}
        </Button>
      )}
      {open && (
        <form className="flex flex-wrap items-center gap-2" data-letter-reply-form="" onSubmit={(e) => void send(e)}>
          <Input autoFocus value={text} maxLength={MAX_STEER_CHARS} disabled={busy} onChange={(e) => setText(e.target.value)} className="min-w-0 basis-full md:basis-0 md:flex-1" aria-label={t('agents.missions.replyTo', { agent })} placeholder={t('agents.missions.replyTo', { agent })} />
          <Button type="submit" size="sm" data-letter-send="" disabled={busy || !text.trim()}>
            <SendHorizontal className="size-3.5" aria-hidden /> {t('agents.run.steerSend')}
          </Button>
          <Button type="button" size="sm" variant="ghost" data-letter-reply-close="" disabled={busy} onClick={() => setOpen(false)}>{t('common.cancel')}</Button>
        </form>
      )}
      {error && <p role="alert" data-reply-note="err" className="text-xs text-danger">{error}</p>}
      {sent && (
        <p role="status" data-reply-note={sent.delivered} className="text-xs text-fg-muted">
          {sent.delivered === 'steered' ? t('agents.run.steerQueued') : t('agents.missions.followUp')}{' '}
          <a href={`#/agents/tasks/${encodeURIComponent(sent.runId)}`} className="inline-flex items-center font-medium text-brand underline underline-offset-2 hover:text-fg phone:min-h-touch">
            {t('agents.draft.openTask')}
          </a>
        </p>
      )}
    </div>
  );
}

function Letter({ letter }: { letter: MissionLetter }) {
  const t = useT();
  const { tool, sha } = letter;
  return (
    <article data-letter={letter.id} data-letter-verb={letter.verb} className="flex min-w-0 flex-col gap-2 rounded-2xl bg-surface px-4 py-3">
      <p className="flex flex-wrap items-baseline gap-x-2 text-xs text-fg-subtle">
        <span className="font-medium text-fg-muted">{letter.agent}</span>
        <span className="tabular-nums">{formatDateTime(letter.at)}</span>
      </p>
      <h3 className={cn('text-sm font-medium break-words', letter.verb === 'failed' ? 'text-warning' : 'text-fg')}>{t(`agents.missions.verb.${letter.verb}`, { tool })}</h3>
      {letter.summary && <p className="text-sm text-fg-muted break-words">{letter.summary}</p>}
      <div className="flex flex-wrap items-center gap-2">
        <Button type="button" size="sm" variant="outline" data-letter-change="" onClick={() => goPath('agents', 'missions', tool, ...(sha ? [sha] : []))}
          aria-label={sha ? t('agents.missions.showChange', { sha: shortSha(sha), tool }) : t('agents.missions.historyFor', { tool })}>
          <History className="size-3.5" aria-hidden /> {sha ? <span className="font-mono">{shortSha(sha)}</span> : t('agents.missions.history')}
        </Button>
      </div>
      <LetterReply id={letter.id} agent={letter.agent} canReply={letter.canReply} />
    </article>
  );
}

interface Feed { letters: MissionLetter[]; next: string | null; tools: MissionTool[] }

/** Refresh the newest page without dropping the older pages already read. A page that no longer overlaps starts over, so no gap is hidden. */
export function mergeLetters(old: Feed | null, letters: MissionLetter[], next: string | null): { letters: MissionLetter[]; next: string | null } {
  if (!old || (next !== null && !letters.some((l) => old.letters.some((o) => o.id === l.id)))) return { letters, next };
  const fresh = new Set(letters.map((l) => l.id));
  return { letters: [...letters, ...old.letters.filter((o) => !fresh.has(o.id))].sort((a, b) => b.at - a.at), next: old.next };
}

/** #/agents/missions[/<tool>[/<sha>]]: short letters from the agents, their tools, and one tool's history in a drawer. */
export function MissionsPage({ tool, sha }: { tool?: string; sha?: string }) {
  const t = useT();
  const [feed, setFeed] = useState<Feed | null>(null);
  const [error, setError] = useState<{ unavailable: boolean; cause: unknown } | null>(null);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const epoch = useRef(0);

  const load = useCallback(async () => {
    const mine = ++epoch.current;
    try {
      const [page, tools] = await Promise.all([fetchLetters(), fetchTools()]);
      if (mine !== epoch.current) return;
      setFeed((old) => ({ ...mergeLetters(old, page.letters, page.next), tools }));
      setError(null);
    } catch (e) {
      if (mine === epoch.current) setError({ unavailable: e instanceof MissionsApiError && e.status === 404, cause: e });
    }
  }, []);

  useEffect(() => {
    const refresh = () => { if (document.visibilityState === 'visible') void load(); };
    void load();
    const timer = window.setInterval(refresh, REFRESH_MS);
    document.addEventListener('visibilitychange', refresh);
    return () => { epoch.current++; window.clearInterval(timer); document.removeEventListener('visibilitychange', refresh); };
  }, [load]);

  const older = async () => {
    const cursor = feed?.next;
    if (!cursor || loadingOlder) return;
    setLoadingOlder(true);
    try {
      const page = await fetchLetters(cursor);
      // A refresh that started the list over meanwhile has another cursor: this page would hide a gap.
      setFeed((f) => (f && f.next === cursor ? { ...f, letters: [...f.letters, ...page.letters.filter((l) => !f.letters.some((o) => o.id === l.id))], next: page.next } : f));
    } catch (e) {
      setError({ unavailable: false, cause: e });
    } finally {
      setLoadingOlder(false);
    }
  };

  const openTool = isToolName(tool) ? tool : null;

  return (
    <SurfaceLayout title={t('agents.missions.title')}>
      <Column width="composer" className="py-8">
        <div data-missions-page="" className="flex flex-col gap-6">
          <Button variant="ghost" size="sm" className="self-start" onClick={() => go('agents')}>
            <ArrowLeft /> {t('agents.home.backHome')}
          </Button>
          <div className="flex flex-col gap-1">
            <h2 className="font-display text-xl">{t('agents.missions.title')}</h2>
            <p className="text-sm text-fg-muted">{t('agents.missions.intro')}</p>
          </div>
          {error?.unavailable && <p role="status" data-missions-unavailable="" className="text-sm text-fg-muted">{t('agents.missions.unavailable')}</p>}
          {error && !error.unavailable && (
            <div role="alert" data-missions-error="" className="flex flex-col items-start gap-2 text-sm text-danger">
              <p>{plainError(error.cause, t('agents.missions.loadFailed'))}</p>
              <Button type="button" size="sm" variant="secondary" onClick={() => void load()}>{t('common.tryAgain')}</Button>
            </div>
          )}
          {!feed && !error && <p role="status" className="text-sm text-fg-muted">{t('common.loading')}</p>}
          {feed && !error?.unavailable && (
            <>
              <section aria-label={t('agents.missions.updates')} className="flex flex-col gap-3">
                <h2 className="text-xs font-medium text-fg-muted">{t('agents.missions.updates')}</h2>
                {feed.letters.length === 0 && <p data-missions-empty="" className="text-sm text-fg-muted">{t('agents.missions.empty')}</p>}
                {feed.letters.map((l) => <Letter key={l.id} letter={l} />)}
                {feed.next !== null && <Button type="button" size="sm" variant="ghost" className="self-center" data-letters-older="" disabled={loadingOlder} onClick={() => void older()}>{t('agents.missions.older')}</Button>}
              </section>
              <section aria-label={t('agents.missions.tools')} className="flex flex-col gap-2">
                <h2 className="text-xs font-medium text-fg-muted">{t('agents.missions.tools')}</h2>
                {feed.tools.length === 0 && <p className="text-sm text-fg-muted">{t('agents.missions.noTools')}</p>}
                <ul className="flex flex-col gap-2">
                  {feed.tools.map((x) => (
                    <li key={x.name} data-mission-tool={x.name} className="flex items-center gap-3 rounded-lg bg-surface px-3 py-2.5">
                      <div className="flex min-w-0 flex-1 flex-col">
                        <span className="truncate font-mono text-sm text-fg">{x.name}</span>
                        <span className="truncate text-xs text-fg-subtle">{x.agent} · {formatDateTime(x.updatedAt)}</span>
                      </div>
                      <Button type="button" size="sm" variant="outline" aria-label={t('agents.missions.historyFor', { tool: x.name })} onClick={() => goPath('agents', 'missions', x.name)}>
                        <History className="size-3.5" aria-hidden /> {t('agents.missions.history')}
                      </Button>
                    </li>
                  ))}
                </ul>
              </section>
            </>
          )}
        </div>
      </Column>
      {openTool && (
        <ToolDrawer
          key={openTool}
          tool={openTool}
          sha={isSha(sha) ? sha : null}
          onOpenCommit={(next) => goPath('agents', 'missions', openTool, ...(next ? [next] : []))}
          onClose={() => go('agents', 'missions')}
          onReverted={() => void load()}
        />
      )}
    </SurfaceLayout>
  );
}
