import { useState } from 'react';
import { showDirectionControls } from '../../shared/visible-controls';
import { countRows, type DiffRow } from '../lib/code-diff';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';
import { Button } from './ui/button';
import './diff-view.css';

/** As many as an approval shows of a long text before it says that there is more (ApprovalCard.tsx). */
const FIRST = 80;
const MARK = { same: ' ', add: '+', del: '−', gap: '⋯', note: ' ' } as const;
/** A line as it is, with what could mislead made visible: direction marks, and a carriage return, which is otherwise a change nobody can see. */
const shown = (text: string) => showDirectionControls(text).replace(/\r/g, '␍');

/** Removed and added lines. What is not drawn is always announced in the warning colour, with a way to see it. */
export function DiffView({ label, rows, cut = false }: { label: string; rows: readonly DiffRow[]; /** The server left out the end of this text. */ cut?: boolean }) {
  const t = useT();
  const [all, setAll] = useState(false);
  const part = !all && rows.length > FIRST;
  return (
    <div className="diff-view" data-diff={part || cut ? 'part' : 'whole'}>
      <div role="group" aria-label={label} tabIndex={0} className="diff-lines">
        {(part ? rows.slice(0, FIRST) : rows).map((r, i) => (
          <div key={i} data-line={r.kind}>
            <span className="diff-no" aria-hidden="true">{r.after ?? r.before ?? ''}</span>
            <span className="diff-mark" aria-hidden="true">{MARK[r.kind]}</span>
            {(r.kind === 'add' || r.kind === 'del') && <span className="sr-only">{t(r.kind === 'add' ? 'projects.code.lineAdded' : 'projects.code.lineRemoved')}: </span>}
            <span className="diff-text">{r.kind === 'note' ? t('projects.code.binaryFile') : shown(r.text)}</span>
          </div>
        ))}
      </div>
      {part && (
        <p className="diff-rest"><span>{t('common.restNotShown')}</span>
          <Button type="button" size="sm" variant="secondary" className="pointer-coarse:min-h-touch" data-diff-show-all="" onClick={() => setAll(true)}>{t('common.showAll')}</Button></p>
      )}
      {cut && !part && <p className="diff-rest">{t('projects.code.diffCut')}</p>}
    </div>
  );
}

/** "+6 −1", said in words to a screen reader. */
export function DiffCount({ rows }: { rows: readonly DiffRow[] }) {
  const t = useT();
  const { added, removed } = countRows(rows);
  return (
    <span className="diff-count">
      <span aria-hidden="true" data-line="add">+{added}</span><span aria-hidden="true" data-line="del">−{removed}</span>
      <span className="sr-only">{t('projects.code.lineCount', { added, removed })}</span>
    </span>
  );
}
