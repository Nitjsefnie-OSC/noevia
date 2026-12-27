import type { CSSProperties, ReactNode } from 'react';
import { showDirectionControls } from '../../shared/visible-controls';
import { countRows, type DiffRow } from '../lib/code-diff';
import '../i18n/projects';
import { useT } from '../i18n';
import './code-lines.css';

const MARK = { same: '', add: '+', del: '−', gap: '', note: '' } as const;
/** A line as it is, with what could mislead made visible: direction marks, and a carriage return, which is otherwise a change nobody can see. */
const shown = (text: string) => showDirectionControls(text).replace(/\r/g, '␍');

/** Code on the page itself, always as plain text: a model wrote it, so nothing in it is ever read as Markdown or HTML, every line whole: removed ones struck through, added ones in full strength. Long lines wrap, nothing scrolls sideways. */
export function CodeLines({ label, rows, plain = false }: { label: string; rows: readonly DiffRow[]; /** No comparison: every line in full strength. */ plain?: boolean }) {
  const t = useT();
  // Room for the longest number and one sign between it and the mark.
  const digits = rows.reduce((n, r) => Math.max(n, r.after ?? 0, r.before ?? 0), 0).toString().length;
  return (
    <div role="group" aria-label={label} style={{ '--code-no': `${Math.max(3, digits + 1)}ch` } as CSSProperties} className="code-lines" data-plain={plain ? '' : undefined} data-single={plain && rows.length === 1 ? '' : undefined}>
      {rows.map((r, i) => (
        <div key={i} data-line={r.kind}>
          <span className="code-no" aria-hidden="true">{r.after ?? r.before ?? ''}</span>
          <span className="code-mark" aria-hidden="true">{MARK[r.kind]}</span>
          {(r.kind === 'add' || r.kind === 'del') && <span className="sr-only">{t(r.kind === 'add' ? 'projects.code.lineAdded' : 'projects.code.lineRemoved')}: </span>}
          <span className="code-text">{r.kind === 'note' ? t(r.text === 'break' ? 'projects.code.noLastBreak' : 'projects.code.binaryFile') : r.kind === 'gap' ? '⋯' : shown(r.text)}</span>
        </div>
      ))}
    </div>
  );
}

/** The name over a piece of code, and what stands at the end of its line. */
export function CodeHead({ name, children }: { name: string; children?: ReactNode }) {
  return <div className="code-head"><span>{showDirectionControls(name)}</span>{children}</div>;
}

/** "+6 −1", said in words to a screen reader. */
export function LineCount({ rows }: { rows: readonly DiffRow[] }) {
  const t = useT();
  const { added, removed } = countRows(rows);
  return <span className="code-count"><span aria-hidden="true">+{added} −{removed}</span><span className="sr-only">{t.plural('projects.code.lineCount', added, { removed })}</span></span>;
}
