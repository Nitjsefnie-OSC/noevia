import { useCallback, useEffect, useRef, useState } from 'react';
import { RotateCcw } from 'lucide-react';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import { Sheet, SheetContent, SheetDescription, SheetTitle } from '../components/ui/sheet';
import { cn } from '../lib/utils';
import { plainError } from '../lib/errors';
import {
  fetchCommitFiles, fetchHistory, MissionsApiError, newKey, revertCommit, shortSha,
  type CommitFile, type ToolCommit, type ToolHistory,
} from '../data/missions-api';
import { useT } from '../i18n';
import { formatDateTime } from '../i18n/format';
import '../i18n/agents';
import '../i18n/common';

/** A commit linked from an old letter may be several pages back; this many pages are read looking for it. */
const MAX_PAGES_TO_FIND = 10;

/** File headers only come before the first hunk, so a changed line that itself starts `++` or `--` keeps its colour. */
function diffClasses(lines: string[]): (string | undefined)[] {
  const hunk = lines.findIndex((l) => l.startsWith('@@'));
  return lines.map((l, i) => {
    if (i < hunk || (hunk < 0 && (l.startsWith('+++') || l.startsWith('---')))) return undefined;
    return l.startsWith('+') ? 'a' : l.startsWith('-') ? 'd' : undefined;
  });
}

/** The exact lines a commit changed. Plain text nodes only: a patch is whatever an agent wrote. */
function FileDiff({ file }: { file: CommitFile }) {
  const t = useT();
  const lines = file.patch?.split('\n') ?? [];
  const classes = diffClasses(lines);
  return (
    <div data-commit-file={file.path} className="flex min-w-0 flex-col gap-1">
      <p className="flex min-w-0 items-baseline gap-2 text-xs">
        <span className="min-w-0 truncate font-mono text-fg">{file.path}</span>
        <span className="shrink-0 text-fg-subtle">{t(`agents.missions.file.${file.status}`)}</span>
        <span className="shrink-0 tabular-nums text-success">+{file.additions}</span>
        <span className="shrink-0 tabular-nums text-danger">−{file.deletions}</span>
      </p>
      {file.patch === null ? <p className="text-xs text-fg-muted">{t('agents.missions.binary')}</p> : (
        <pre className="diff" aria-label={file.path} tabIndex={0}>
          {lines.map((line, i) => <span key={i} className={classes[i]}>{line}{'\n'}</span>)}
        </pre>
      )}
      {file.truncated && <p className="text-xs text-fg-muted">{t('agents.missions.truncated')}</p>}
    </div>
  );
}

function CommitFiles({ tool, sha }: { tool: string; sha: string }) {
  const t = useT();
  const [files, setFiles] = useState<CommitFile[] | null>(null);
  const [error, setError] = useState<{ cause: unknown } | null>(null);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    const abort = new AbortController();
    setError(null);
    fetchCommitFiles(tool, sha, abort.signal)
      .then((f) => { if (!abort.signal.aborted) setFiles(f); })
      .catch((e) => { if (!abort.signal.aborted) setError({ cause: e }); });
    return () => abort.abort();
  }, [tool, sha, attempt]);
  if (error) {
    return (
      <div role="alert" className="flex flex-col items-start gap-2 text-xs text-danger">
        <p>{plainError(error.cause, t('agents.missions.loadFailed'))}</p>
        <Button type="button" size="sm" variant="secondary" onClick={() => setAttempt((n) => n + 1)}>{t('common.tryAgain')}</Button>
      </div>
    );
  }
  if (!files) return <p role="status" className="text-xs text-fg-muted">{t('common.loading')}</p>;
  return <div className="flex flex-col gap-3">{files.map((f) => <FileDiff key={f.path} file={f} />)}</div>;
}

/** The commit history of one tool: newest first, each with its diff and an undo. */
export function ToolDrawer({ tool, sha, onOpenCommit, onClose, onReverted }: {
  tool: string;
  /** The commit whose diff is open, from the address. */
  sha: string | null;
  onOpenCommit: (sha: string | null) => void;
  onClose: () => void;
  /** The tool changed: the feed and the tool list are out of date. */
  onReverted: () => void;
}) {
  const t = useT();
  const [history, setHistory] = useState<ToolHistory | null>(null);
  const [loadError, setLoadError] = useState<{ cause: unknown } | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  /** The result of an undo, shown on the commit it was asked for. */
  // `unsure`: the undo may have happened all the same, so the error gives way once the list shows it undone.
  const [note, setNote] = useState<{ sha: string; tone: 'ok' | 'err'; text: string; unsure?: boolean } | null>(null);
  /** Undone from this drawer, kept in case reading the history again fails. */
  const [undoneHere, setUndoneHere] = useState<Record<string, string>>({});
  const [listNote, setListNote] = useState<string | null>(null);
  const keys = useRef<Record<string, string>>({});
  const list = useRef<HTMLOListElement>(null);
  const scrolledTo = useRef<string | null>(null);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const epoch = useRef(0);

  const load = useCallback(async (find: string | null) => {
    const mine = ++epoch.current;
    try {
      let next = await fetchHistory(tool);
      for (let page = 1; find && page < MAX_PAGES_TO_FIND && next.next && !next.commits.some((c) => c.sha === find); page++) {
        const older = await fetchHistory(tool, next.next);
        next = { ...next, commits: [...next.commits, ...older.commits], next: older.next };
      }
      if (mine !== epoch.current) return;
      setHistory(next);
      // The server's answer replaces what was remembered: a change whose undo was itself undone is live again.
      setUndoneHere({});
      // An undo the list confirms is over; undoing the same change later is a new request.
      for (const c of next.commits) if (c.revertedBy) delete keys.current[c.sha];
      setLoadError(null);
      setListNote(find && next.next && !next.commits.some((c) => c.sha === find) ? t('agents.missions.furtherBack') : null);
    } catch (e) {
      if (mine === epoch.current) setLoadError({ cause: e });
    }
  }, [tool, t]);

  // The address's commit is looked for when the drawer opens on a tool; opening another row later is already in the list.
  const wanted = useRef(sha);
  wanted.current = sha;
  useEffect(() => {
    setHistory(null);
    setNote(null);
    setBusy(null);
    setConfirming(null);
    void load(wanted.current);
    return () => { epoch.current++; };
  }, [load]);

  // A commit linked from a letter is brought on screen once, when it first appears in the list.
  useEffect(() => {
    if (!sha || !history || scrolledTo.current === sha) return;
    const row = list.current?.querySelector(`[data-commit="${sha}"]`);
    if (!row) return;
    scrolledTo.current = sha;
    row.scrollIntoView?.({ block: 'nearest' });
  }, [sha, history]);

  const older = async () => {
    if (!history?.next || loadingOlder) return;
    const mine = epoch.current;
    setLoadingOlder(true);
    try {
      const page = await fetchHistory(tool, history.next);
      if (mine === epoch.current) setHistory((h) => (h ? { ...h, commits: [...h.commits, ...page.commits.filter((c) => !h.commits.some((x) => x.sha === c.sha))], next: page.next } : h));
    } catch (e) {
      if (mine === epoch.current) setListNote(plainError(e, t('agents.missions.loadFailed')));
    } finally {
      setLoadingOlder(false);
    }
  };

  const undo = async (commit: ToolCommit) => {
    if (!history || busy) return;
    setConfirming(null);
    setBusy(commit.sha);
    setNote(null);
    const key = (keys.current[commit.sha] ??= newKey());
    try {
      const done = await revertCommit(tool, commit.sha, history.head, key);
      delete keys.current[commit.sha];
      setUndoneHere((u) => ({ ...u, [commit.sha]: done.revertSha }));
      setNote({ sha: commit.sha, tone: 'ok', text: t('agents.missions.undone', { sha: shortSha(done.revertSha) }) });
      onReverted();
    } catch (e) {
      const code = e instanceof MissionsApiError ? e.code : '';
      // The key stays for a retry after a lost answer, unless the server says it belongs to something else.
      if (code === 'key_reused') delete keys.current[commit.sha];
      const known = code === 'head_moved' ? t('agents.missions.headMoved') : code === 'revert_conflict' ? t('agents.missions.conflict')
        : code === 'already_reverted' ? t('agents.missions.alreadyUndone') : code === 'tool_busy' ? t('agents.missions.toolBusy')
        : code === 'not_revertable' ? t('agents.missions.notRevertable') : null;
      const words = known ?? (code === 'unavailable' ? t('agents.missions.tryLater') : t('agents.missions.undoFailed'));
      setNote({ sha: commit.sha, tone: 'err', text: words, unsure: known === null });
      onReverted();
    } finally {
      // Whatever happened, even a lost answer, the list is read again before another undo.
      await load(commit.sha);
      setBusy(null);
    }
  };

  const cancelUndo = (commitSha: string) => {
    setConfirming(null);
    window.setTimeout(() => list.current?.querySelector<HTMLElement>(`[data-revert="${commitSha}"]`)?.focus(), 0);
  };

  return (
    <Sheet open onOpenChange={(open) => { if (!open) onClose(); }}>
      <SheetContent side="right" className="w-full max-w-xl" data-tool-drawer={tool}>
        <SheetTitle className="truncate pr-12">{t('agents.missions.historyFor', { tool })}</SheetTitle>
        <SheetDescription>{t('agents.missions.drawerHint')}</SheetDescription>
        <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-4 pb-4">
          {listNote && <p role="status" data-history-note="" className="text-sm text-fg-muted">{listNote}</p>}
          {loadError && (
            <div role="alert" className="flex flex-col items-start gap-2 text-sm text-danger">
              <p>{plainError(loadError.cause, t('agents.missions.loadFailed'))}</p>
              <Button type="button" size="sm" variant="secondary" onClick={() => void load(sha)}>{t('common.tryAgain')}</Button>
            </div>
          )}
          {!history && !loadError && <p role="status" className="text-sm text-fg-muted">{t('common.loading')}</p>}
          <ol ref={list} className="flex flex-col gap-2">
            {history?.commits.map((c) => {
              const open = sha === c.sha;
              const undoneBy = c.revertedBy ?? undoneHere[c.sha] ?? null;
              const named = t('agents.missions.undoNamed', { message: c.message, sha: shortSha(c.sha) });
              const mine = note?.sha === c.sha && !(note.unsure && c.revertedBy) ? note : null;
              return (
                <li key={c.sha} data-commit={c.sha} className="flex min-w-0 flex-col gap-2 rounded-lg bg-elevated px-3 py-2.5">
                  <button type="button" aria-expanded={open} onClick={() => onOpenCommit(open ? null : c.sha)} className="flex min-h-8 phone:min-h-touch min-w-0 flex-col items-start gap-1 rounded-md text-left">
                    <span className="text-sm text-fg break-words">{c.message}</span>
                    <span className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-fg-subtle">
                      <span className="font-mono">{shortSha(c.sha)}</span>
                      <span className="tabular-nums">{formatDateTime(c.at)}</span>
                      <span>{c.author}</span>
                      {c.sha === history.head && <Badge variant="outline" data-commit-current="">{t('agents.missions.current')}</Badge>}
                      {c.sha === history.lastGood && <Badge variant="outline" data-commit-last-good="">{t('agents.missions.lastGood')}</Badge>}
                      {c.test !== 'none' && <Badge variant={c.test === 'fail' ? 'warning' : 'outline'} data-commit-test={c.test}>{t(c.test === 'pass' ? 'agents.missions.testPass' : 'agents.missions.testFail')}</Badge>}
                    </span>
                  </button>
                  {open && <CommitFiles tool={tool} sha={c.sha} />}
                  {undoneBy && mine?.tone !== 'ok' && <p data-commit-undone="" className="text-xs text-fg-muted">{t('agents.missions.undone', { sha: shortSha(undoneBy) })}</p>}
                  {c.revertable && !undoneBy && confirming !== c.sha && (
                    <Button type="button" size="sm" variant="outline" className="self-start" data-revert={c.sha} aria-label={named} disabled={busy !== null} onClick={() => { setNote(null); setConfirming(c.sha); }}>
                      <RotateCcw className="size-3.5" aria-hidden /> {busy === c.sha ? t('agents.missions.undoing') : t('agents.missions.undo')}
                    </Button>
                  )}
                  {confirming === c.sha && !undoneBy && (
                    <div role="group" aria-label={named} data-revert-confirm={c.sha} className="flex flex-wrap items-center gap-2">
                      <p className="w-full text-xs text-fg-muted">{t('agents.missions.undoConfirm')}</p>
                      <Button type="button" size="sm" autoFocus data-revert-yes="" disabled={busy !== null} onClick={() => void undo(c)}>{t('agents.missions.undoYes')}</Button>
                      <Button type="button" size="sm" variant="ghost" data-revert-no="" onClick={() => cancelUndo(c.sha)}>{t('common.cancel')}</Button>
                    </div>
                  )}
                  {mine && <p role={mine.tone === 'err' ? 'alert' : 'status'} data-revert-note={mine.tone} className={cn('text-sm', mine.tone === 'err' ? 'text-danger' : 'text-success')}>{mine.text}</p>}
                </li>
              );
            })}
          </ol>
          {history?.next && <Button type="button" size="sm" variant="ghost" className="self-center" data-commits-older="" disabled={loadingOlder} onClick={() => void older()}>{t('agents.missions.older')}</Button>}
        </div>
      </SheetContent>
    </Sheet>
  );
}
