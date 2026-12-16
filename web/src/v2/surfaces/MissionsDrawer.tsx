import { useCallback, useEffect, useRef, useState } from 'react';
import { RotateCcw } from 'lucide-react';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import { Sheet, SheetContent, SheetDescription, SheetTitle } from '../components/ui/sheet';
import { cn } from '../lib/utils';
import { plainError } from '../lib/errors';
import {
  fetchCommitFiles, fetchHistory, MissionsApiError, revertCommit, shortSha,
  type CommitFile, type ToolCommit, type ToolHistory,
} from '../data/missions-api';
import { useT } from '../i18n';
import { formatDateTime } from '../i18n/format';
import '../i18n/agents';
import '../i18n/common';

/** A commit linked from an old letter may be several pages back; this many pages are read looking for it. */
const MAX_PAGES_TO_FIND = 10;

/** The exact lines a commit changed. Plain text nodes only: a patch is whatever an agent wrote. */
function FileDiff({ file }: { file: CommitFile }) {
  const t = useT();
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
          {file.patch.split('\n').map((line, i) => (
            <span key={i} className={line.startsWith('+') && !line.startsWith('+++') ? 'a' : line.startsWith('-') && !line.startsWith('---') ? 'd' : undefined}>{line}{'\n'}</span>
          ))}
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
  const [note, setNote] = useState<{ tone: 'ok' | 'err'; text: string } | null>(null);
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
      setLoadError(null);
    } catch (e) {
      if (mine === epoch.current) setLoadError({ cause: e });
    }
  }, [tool]);

  // The address's commit is looked for when the drawer opens on a tool; opening another row later is already in the list.
  const wanted = useRef(sha);
  wanted.current = sha;
  useEffect(() => {
    setHistory(null);
    setNote(null);
    setBusy(null);
    void load(wanted.current);
    return () => { epoch.current++; };
  }, [load]);

  const older = async () => {
    if (!history?.next || loadingOlder) return;
    const mine = epoch.current;
    setLoadingOlder(true);
    try {
      const page = await fetchHistory(tool, history.next);
      if (mine === epoch.current) setHistory((h) => (h ? { ...h, commits: [...h.commits, ...page.commits.filter((c) => !h.commits.some((x) => x.sha === c.sha))], next: page.next } : h));
    } catch (e) {
      if (mine === epoch.current) setNote({ tone: 'err', text: plainError(e, t('agents.missions.loadFailed')) });
    } finally {
      setLoadingOlder(false);
    }
  };

  const undo = async (commit: ToolCommit) => {
    if (!history || busy) return;
    setBusy(commit.sha);
    setNote(null);
    try {
      const done = await revertCommit(tool, commit.sha, history.head);
      setNote({ tone: 'ok', text: t('agents.missions.undone', { sha: shortSha(done.revertSha) }) });
      onReverted();
      await load(commit.sha);
    } catch (e) {
      const code = e instanceof MissionsApiError ? e.code : '';
      setNote({ tone: 'err', text: code === 'head_moved' ? t('agents.missions.headMoved') : code === 'revert_conflict' ? t('agents.missions.conflict') : t('agents.missions.undoFailed') });
      if (code === 'head_moved') { onReverted(); await load(null); }
    } finally {
      setBusy(null);
    }
  };

  return (
    <Sheet open onOpenChange={(open) => { if (!open) onClose(); }}>
      <SheetContent side="right" className="w-full max-w-xl" data-tool-drawer={tool}>
        <SheetTitle className="truncate pr-12">{t('agents.missions.historyFor', { tool })}</SheetTitle>
        <SheetDescription>{t('agents.missions.drawerHint')}</SheetDescription>
        <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-4 pb-4">
          {note && <p role={note.tone === 'err' ? 'alert' : 'status'} data-revert-note={note.tone} className={cn('text-sm', note.tone === 'err' ? 'text-danger' : 'text-success')}>{note.text}</p>}
          {loadError && (
            <div role="alert" className="flex flex-col items-start gap-2 text-sm text-danger">
              <p>{plainError(loadError.cause, t('agents.missions.loadFailed'))}</p>
              <Button type="button" size="sm" variant="secondary" onClick={() => void load(sha)}>{t('common.tryAgain')}</Button>
            </div>
          )}
          {!history && !loadError && <p role="status" className="text-sm text-fg-muted">{t('common.loading')}</p>}
          <ol className="flex flex-col gap-2">
            {history?.commits.map((c) => {
              const open = sha === c.sha;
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
                  {c.revertable && (
                    <Button type="button" size="sm" variant="outline" className="self-start" data-revert={c.sha} disabled={busy !== null} onClick={() => void undo(c)}>
                      <RotateCcw className="size-3.5" aria-hidden /> {busy === c.sha ? t('agents.missions.undoing') : t('agents.missions.undo')}
                    </Button>
                  )}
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
