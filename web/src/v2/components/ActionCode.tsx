import type { CodeApproval } from '../../shared/code/api';
import { showDirectionControls } from '../../shared/visible-controls';
import { plainRows } from '../lib/code-diff';
import { actionParts } from '../lib/question-model';
import { pathsIn, shownPath } from '../lib/question-path';
import '../i18n/projects';
import { useT } from '../i18n';
import { CodeHead, CodeLines, LineCount } from './CodeLines';

/** Whether the action has anything to read as code. */
export function hasActionCode(a: CodeApproval): boolean {
  const p = actionParts(a);
  return a.action !== 'approve_plan' && a.action !== 'review_change' && !!(p.command || p.notes.length || p.changes.length || p.unlisted || p.paths.length || p.rest.length);
}

/** The action itself, whole: the command, every change, the files, and whatever else the call carries. Nothing here is ever cut or folded away; what the server cut is said
 *  where it is missing. A file in the task's folder is named by its place in it; the whole path stands at the end, folded, for it says nothing more. */
export function ActionCode({ approval, explain = false }: { approval: CodeApproval; /** Nothing beside it says that what was there before isn't known (the Code tab's question does, for one change). */ explain?: boolean }) {
  const t = useT();
  const { command, notes, changes, unlisted, paths, rest } = actionParts(approval);
  const named = (path: string) => shownPath(approval, path);
  const mark = (path: string) => named(path).unplaced && <span className="code-unplaced" data-unplaced="">{t('projects.code.q.unplaced')}</span>;
  const shortened = pathsIn(approval).filter((p) => named(p).short);
  return (
    <div className="code-parts" data-action-code="">
      {command && <section><CodeHead name={t('projects.approval.command')} /><CodeLines plain label={t('projects.approval.command')} rows={plainRows(command)} /></section>}
      {notes.map((n, i) => (
        <section key={`note ${i}`} data-action-note="">
          <CodeHead name={t('projects.code.q.note')} />
          <p dir="auto" className="code-words">{showDirectionControls(n.text)}</p>
          {n.cut && <p className="code-missing" data-action-cut="">{t('projects.code.q.noteCut')}</p>}
        </section>
      ))}
      {changes.map((c, i) => (
        <section key={`change ${i}`} data-action-change="">
          {c.path !== null && <CodeHead name={named(c.path).text}>{mark(c.path)}{c.known && <LineCount rows={c.rows} />}</CodeHead>}
          {c.rows.length > 0 && <CodeLines plain={!c.known} label={t('projects.approval.changesTo', { path: c.path === null ? '' : named(c.path).text })} rows={c.rows} />}
          {!c.known && !c.cut && (explain || changes.length > 1 || c.empty) && <p data-action-before="">{t(c.empty ? 'projects.code.q.empty' : 'projects.code.q.newText')}</p>}
          {c.cut && <p className="code-missing" data-action-cut="">{t(c.path === null ? 'projects.code.q.changeUnshown' : 'projects.code.q.changeCut')}</p>}
        </section>
      ))}
      {unlisted > 0 && <p className="code-missing" data-action-cut="">{t.plural('projects.code.q.unlisted', unlisted)}</p>}
      {paths.length > 0 && <section data-approval-files=""><CodeHead name={t('projects.approval.files')} /><ul className="code-files">{paths.map((p, i) => <li key={`${i}:${p}`}>{showDirectionControls(named(p).text)}{named(p).unplaced && ' '}{mark(p)}</li>)}</ul></section>}
      {rest.map(([name, text]) => <section key={name} data-action-rest=""><CodeHead name={name} /><CodeLines plain label={name} rows={plainRows(text)} /></section>)}
      {shortened.length > 0 && <details className="code-full" data-full-paths=""><summary>{t('projects.code.q.fullPath')}</summary>{shortened.map((p) => <p key={p}>{showDirectionControls(p)}</p>)}</details>}
    </div>
  );
}
