// Lines of a change, removed and added. Pure (no React), loaded directly by tests/client/v2-code-diff.test.cjs.
import type { CodeApproval } from '../../shared/code/api';

/** `same` is an unchanged line, `gap` the place where lines were left out between two parts of a file, `note` a word of git's own: `binary` for a file that is no text, `break` where the line above has no line break after it. */
export type DiffKind = 'same' | 'add' | 'del' | 'gap' | 'note';
export interface DiffRow { kind: DiffKind; text: string; before: number | null; after: number | null }

/** The server keeps at most this many characters of either text (code-harness session.rs `MAX_TEXT`) and does not say that it cut one. */
export const SERVER_TEXT = 4000;
const MAX_CELLS = 1_000_000;

/** Every line of `before` and `after`, in order. Nothing is left out: unchanged lines are rows too. */
export function lineDiff(before: string, after: string): DiffRow[] {
  const a = before === '' ? [] : before.split('\n');
  const b = after === '' ? [] : after.split('\n');
  // Both texts end with a line break: that is the end of the last line, not one more line. An empty line before it is one.
  const ends = (t: string) => t === '' || t.endsWith('\n');
  if (ends(before) && ends(after)) { a.pop(); b.pop(); }
  const rows: DiffRow[] = [];
  let i = 0; let j = 0;
  const same = () => { rows.push({ kind: 'same', text: b[j], before: i + 1, after: j + 1 }); i++; j++; };
  const del = () => { rows.push({ kind: 'del', text: a[i], before: i + 1, after: null }); i++; };
  const add = () => { rows.push({ kind: 'add', text: b[j], before: null, after: j + 1 }); j++; };
  while (i < a.length && j < b.length && a[i] === b[j]) same();
  let endA = a.length; let endB = b.length;
  while (endA > i && endB > j && a[endA - 1] === b[endB - 1]) { endA--; endB--; }
  const n = endA - i; const m = endB - j;
  if (n > 0 && m > 0 && n * m <= MAX_CELLS) {
    // Longest common run of lines, from the end, so the walk below goes forwards.
    const [i0, j0, w] = [i, j, m + 1];
    const len = new Uint32Array((n + 1) * w);
    for (let x = n - 1; x >= 0; x--) for (let y = m - 1; y >= 0; y--) len[x * w + y] = a[i0 + x] === b[j0 + y] ? len[(x + 1) * w + y + 1] + 1 : Math.max(len[(x + 1) * w + y], len[x * w + y + 1]);
    while (i < endA && j < endB) {
      if (a[i] === b[j]) same();
      else if (len[(i - i0 + 1) * w + j - j0] >= len[(i - i0) * w + j - j0 + 1]) del();
      else add();
    }
  }
  while (i < endA) del();
  while (j < endB) add();
  while (i < a.length && j < b.length) same();
  return rows;
}

/** An edit that waits for an answer, as removed and added lines. Null when the old or the new text is missing or may have been cut by the server:
 *  a comparison with half a file would show removals nobody asked for, so the card then shows what it always did. */
export function approvalRows(diff: CodeApproval['diff']): DiffRow[] | null {
  if (!diff || typeof diff.oldText !== 'string' || typeof diff.newText !== 'string') return null;
  if (diff.oldText.length >= SERVER_TEXT || diff.newText.length >= SERVER_TEXT) return null;
  return lineDiff(diff.oldText, diff.newText);
}

/** A change the server says is all there. No old text is a new file. */
export const wholeRows = (oldText: string | null, newText: string): DiffRow[] => lineDiff(oldText ?? '', newText);

/** A text with nothing to compare it with, line by line. */
export const plainRows = (text: string): DiffRow[] => text.split('\n').map((line, i) => ({ kind: 'same', text: line, before: null, after: i + 1 }));

const HUNK = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/;
/** One file's part of `git diff`. The counts of each `@@` line say where it ends, so a removed line that reads `-- x` stays a line. */
export function patchRows(patch: string): DiffRow[] {
  const note = (text: 'binary' | 'break'): DiffRow => ({ kind: 'note', text, before: null, after: null });
  const rows: DiffRow[] = [];
  let before = 0; let after = 0; let leftA = 0; let leftB = 0; let first = true;
  for (const line of patch.split('\n')) {
    // Said only after a changed line: under one that stays, both sides are alike.
    if (line[0] === '\\') { if (['add', 'del'].includes(rows.at(-1)?.kind ?? '')) rows.push(note('break')); continue; }
    if (leftA > 0 || leftB > 0) {
      const text = line.slice(1);
      if (line[0] === '-') { rows.push({ kind: 'del', text, before: before++, after: null }); leftA--; continue; }
      if (line[0] === '+') { rows.push({ kind: 'add', text, before: null, after: after++ }); leftB--; continue; }
      if (line[0] === ' ' || line === '') { rows.push({ kind: 'same', text, before: before++, after: after++ }); leftA--; leftB--; continue; }
    }
    const at = HUNK.exec(line);
    if (at) {
      before = Number(at[1]); after = Number(at[3]); leftA = at[2] === undefined ? 1 : Number(at[2]); leftB = at[4] === undefined ? 1 : Number(at[4]);
      if (!first) rows.push({ kind: 'gap', text: '', before: null, after: null });
      first = false;
    } else if (/^(Binary files |GIT binary patch)/.test(line)) rows.push(note('binary'));
  }
  return rows;
}

export const countRows = (rows: readonly DiffRow[]): { added: number; removed: number } => ({
  added: rows.filter((r) => r.kind === 'add').length, removed: rows.filter((r) => r.kind === 'del').length,
});
