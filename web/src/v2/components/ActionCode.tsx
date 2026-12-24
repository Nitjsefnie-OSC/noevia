import type { CodeApproval } from '../../shared/code/api';
import { showDirectionControls } from '../../shared/visible-controls';
import { plainRows } from '../lib/code-diff';
import { actionParts } from '../lib/question-model';
import '../i18n/projects';
import { useT } from '../i18n';
import { CodeHead, CodeLines, LineCount } from './CodeLines';

/** Whether the action has anything to read as code. */
export function hasActionCode(a: CodeApproval): boolean {
  const p = actionParts(a);
  return a.action !== 'approve_plan' && a.action !== 'review_change' && !!(p.command || p.change || p.paths.length || p.rest.length);
}

/** The action itself, whole: the command, the change, the files, and whatever else the call carries. Nothing here is ever cut or folded away. */
export function ActionCode({ approval }: { approval: CodeApproval }) {
  const t = useT();
  const { command, change, paths, rest } = actionParts(approval);
  return (
    <div className="code-parts" data-action-code="">
      {command && <section><CodeHead name={t('projects.approval.command')} /><CodeLines plain label={t('projects.approval.command')} rows={plainRows(command)} /></section>}
      {change && <section><CodeHead name={change.path}>{change.known && <LineCount rows={change.rows} />}</CodeHead><CodeLines plain={!change.known} label={t('projects.approval.changesTo', { path: change.path })} rows={change.rows} /></section>}
      {paths.length > 0 && <section data-approval-files=""><CodeHead name={t('projects.approval.files')} /><ul className="code-files">{paths.map((p, i) => <li key={`${i}:${p}`}>{showDirectionControls(p)}</li>)}</ul></section>}
      {rest.map(([name, text]) => <section key={name} data-action-rest=""><CodeHead name={name} /><CodeLines plain label={name} rows={plainRows(text)} /></section>)}
    </div>
  );
}
