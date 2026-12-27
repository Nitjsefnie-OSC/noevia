import { useEffect, useState } from 'react';
import type { CodeApproval, CodeChanges, CodeTask } from '../../shared/code/api';
import { fetchChanges } from '../../shared/code/api';
import { Button } from '../components/ui/button';
import { CodeHead, CodeLines, LineCount } from '../components/CodeLines';
import { AcceptSummary, AcceptWhat, ReviewVerdict } from '../components/PipelineCards';
import { AnswerScope, PlanApproval } from '../components/TaskApproval';
import { patchRows } from '../lib/code-diff';
import { changesMissing } from '../lib/code-tab-model';
import { isPipelineCard } from '../lib/pipeline-model';
import { questionWords, isToolName } from '../lib/question-model';
import { titleIsPath } from '../lib/question-path';
import { hasStandingAnswer, isNoChange } from '../lib/task-model';
import { showDirectionControls } from '../../shared/visible-controls';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';

/** The server's title is the command, or a word before the path that the code and the question name anyway. */
function saysNothingNew(approval: CodeApproval): boolean {
  const { title, command, diff } = approval;
  if (isToolName(approval) || titleIsPath(approval)) return true;
  const said = title.trim();
  return !said || said === command.trim() || (!!diff && said.split(' ').length === 2 && said.endsWith(` ${diff.path}`));
}

/** What each answer does, for whoever may answer. */
export function AnswersMean({ approval }: { approval: CodeApproval }) {
  const asks = approval.action !== 'review_change' && approval.action !== 'approve_plan' && questionWords(approval).whole;
  return asks ? <AnswerScope standing={hasStandingAnswer(approval)} /> : null;
}

/** What the question below is about, in words: the reason, a plan, a reviewer's verdict. */
export function ActionWords({ approval, empty = false }: { approval: CodeApproval; /** The task did nothing at all. */ empty?: boolean }) {
  const t = useT();
  const review = approval.action === 'review_change';
  const plan = approval.action === 'approve_plan';
  if (review && isNoChange(approval)) return empty ? null : <p>{t('projects.approval.noChange')}</p>;
  const title = !review && !plan && !saysNothingNew(approval) ? showDirectionControls(approval.title) : '';
  if (!title && !approval.reason && !review && !plan) return null;
  return (
    <div className="code-about">
      {title && <p dir="auto">{title}</p>}
      {approval.reason && <p>{approval.reason}</p>}
      {review && approval.review && <ReviewVerdict review={approval.review} />}
      {review && !approval.review && !isPipelineCard(approval) && <p>{t('projects.pipe.notReviewed')}</p>}
      {review && <AcceptWhat approval={approval} />}
      {review && <AcceptSummary approval={approval} />}
      {plan && <PlanApproval approval={approval} />}
    </div>
  );
}

const refusal = (status: number | undefined): 'denied' | 'absent' | 'failed' => (status === 403 ? 'denied' : status === 404 || status === 405 ? 'absent' : 'failed');
export type ChangesRead = { state: 'loading' | 'absent' | 'denied' | 'failed'; changes: null } | { state: 'ready'; changes: CodeChanges };
/** What a task changed, once it has stopped or waits to be accepted. A server from before this read answers 404: `absent`, and nothing is said. It is an
 *  administrator's to read: a member is told so and nothing is asked. */
export function useChanges(projectId: string, task: CodeTask | undefined, wanted: boolean, mayRead: boolean): { read: ChangesRead; again: () => void } {
  const [read, setRead] = useState<ChangesRead>({ state: 'loading', changes: null });
  const [n, setN] = useState(0);
  const id = task?.id; const at = task?.updatedAt;
  useEffect(() => {
    setRead({ state: wanted && id && !mayRead ? 'denied' : 'loading', changes: null });
    if (!wanted || !id || !mayRead) return undefined;
    let live = true;
    fetchChanges(projectId, id).then(
      (changes) => { if (live) setRead({ state: 'ready', changes }); },
      (e) => { if (live) setRead({ state: refusal((e as { status?: number }).status), changes: null }); },
    );
    return () => { live = false; };
  }, [projectId, id, at, wanted, mayRead, n]);
  return { read, again: () => setN((x) => x + 1) };
}

/** Whether the lines a finished change is accepted for are on the page: all of them, not yet, some missing because there are too many, or none (a failed read, a server
 *  without it, nothing left to compare, or the lines of another commit than the one he is asked about). Only `all` can be accepted. */
export type LinesHere = 'all' | 'reading' | 'cut' | 'none';
export function linesHere(read: ChangesRead, asked?: unknown): LinesHere {
  if (read.state === 'loading') return 'reading';
  if (read.state !== 'ready' || !read.changes.available) return 'none';
  const head = asked && typeof asked === 'object' ? (asked as { headSha?: unknown }).headSha : undefined;
  if (typeof head === 'string' && head && read.changes.headSha !== head) return 'none';
  return read.changes.truncated === false && read.changes.files.length > 0 && read.changes.files.every((f) => f.truncated === false) ? 'all' : read.changes.files.length > 0 ? 'cut' : 'none';
}

/** Why there is no code to show, or that it could not be read. Nothing while it loads, and nothing on an older server. */
export function ChangesNote({ read, again }: { read: ChangesRead; again: () => void }) {
  const t = useT();
  if (read.state === 'failed') return <p role="alert" className="code-quiet">{t('projects.code.changesFailed')} <Button size="sm" variant="ghost" className="pointer-coarse:min-h-touch" onClick={again}>{t('common.tryAgain')}</Button></p>;
  if (read.state === 'denied') return <p className="code-quiet" data-changes="denied">{t('projects.code.changesAdmin')}</p>;
  return read.state === 'ready' && !read.changes.available ? <p className="code-quiet" data-changes={read.changes.code}>{changesMissing(read.changes.code)}</p> : null;
}

/** With more than this many lines in all, the files start closed. */
const OPEN_LINES = 400;
/** `waiting`: he is asked to accept them. Then every file stands open and cannot be folded away. */
export function ChangedCode({ changes, waiting = false }: { changes: Extract<CodeChanges, { available: true }>; waiting?: boolean }) {
  const t = useT();
  const files = changes.files.map((f) => ({ ...f, rows: patchRows(f.patch) }));
  const open = files.length === 1 || files.reduce((n, f) => n + f.rows.length, 0) <= OPEN_LINES;
  return (
    <section aria-label={t('projects.code.changes')} className="code-parts" data-changes="">
      {files.map((f) => <ChangedFile key={f.path} path={f.path} rows={f.rows} cut={f.truncated} open={open} waiting={waiting} />)}
      {changes.truncated && <p>{t('projects.code.filesCut')}</p>}
    </section>
  );
}

function ChangedFile({ path, rows, cut, open, waiting }: { path: string; rows: ReturnType<typeof patchRows>; cut: boolean; open: boolean; waiting: boolean }) {
  const t = useT();
  const [unfolded, setShown] = useState(open);
  const shown = waiting || unfolded;
  const head = <CodeHead name={path}><LineCount rows={rows} /></CodeHead>;
  return (
    <section>
      {waiting ? head : <button type="button" className="code-file" aria-expanded={shown} onClick={() => setShown(!shown)}>{head}</button>}
      {shown && rows.length > 0 && <CodeLines label={t('projects.approval.changesTo', { path })} rows={rows} />}
      {shown && rows.length === 0 && !cut && <p className="code-quiet">{t('projects.code.noLines')}</p>}
      {shown && cut && <p>{t('projects.code.diffCut')}</p>}
    </section>
  );
}
