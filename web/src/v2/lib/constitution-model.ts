// Pure validation and diff helpers for Settings > Constitution. Zero React dependencies.

export const CONSTITUTION_MAX_BYTES = 128 * 1024;
export const CONSTITUTION_SUMMARY_MAX_CHARS = 200;
const MAX_LCS_CELLS = 160_000;

export type DraftValidation =
  | { ok: true; bytes: number; trimmedSummary: string }
  | { ok: false; reason: 'empty' | 'tooLarge' | 'summaryTooLong'; bytes: number };

const encoder = typeof TextEncoder !== 'undefined' ? new TextEncoder() : null;

export function utf8ByteLength(text: string): number {
  if (encoder) return encoder.encode(text).byteLength;
  let bytes = 0;
  for (const ch of text) {
    const code = ch.codePointAt(0) ?? 0;
    bytes += code <= 0x7f ? 1 : code <= 0x7ff ? 2 : code <= 0xffff ? 3 : 4;
  }
  return bytes;
}

export function shortHash(sha256: string | null | undefined, length = 12): string {
  if (!sha256) return '';
  return sha256.slice(0, length);
}

export function validateConstitutionDraft(content: string, summary: string): DraftValidation {
  const bytes = utf8ByteLength(content);
  if (!content.trim()) return { ok: false, reason: 'empty', bytes };
  if (bytes > CONSTITUTION_MAX_BYTES) return { ok: false, reason: 'tooLarge', bytes };
  const trimmedSummary = summary.trim();
  if ([...trimmedSummary].length > CONSTITUTION_SUMMARY_MAX_CHARS) {
    return { ok: false, reason: 'summaryTooLong', bytes };
  }
  return { ok: true, bytes, trimmedSummary };
}

export function isConstitutionDirty(activeContent: string | null, draftContent: string): boolean {
  return (activeContent ?? '') !== draftContent;
}

export function nextVersionSeq(activeSeq: number | null, versions: readonly { seq: number }[]): number {
  let max = activeSeq ?? 0;
  for (const v of versions) {
    if (v.seq > max) max = v.seq;
  }
  return max + 1;
}

export function formatBytesCompact(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  return kb >= 100 ? `${Math.round(kb)} KiB` : `${kb.toFixed(1)} KiB`;
}

export interface DiffLine {
  kind: 'same' | 'add' | 'del';
  text: string;
}

export interface LineDiffResult {
  lines: DiffLine[];
  added: number;
  removed: number;
  truncated: boolean;
}

function splitLines(text: string): string[] {
  if (!text) return [];
  return text.replace(/\r\n/g, '\n').split('\n');
}

/**
 * Computes a clean line-level diff between `before` and `after`.
 * Falls back gracefully to a bounded prefix/suffix diff when documents exceed the LCS cell cap.
 */
export function computeLineDiff(before: string, after: string): LineDiffResult {
  const a = splitLines(before);
  const b = splitLines(after);
  if (a.length === 0 && b.length === 0) {
    return { lines: [], added: 0, removed: 0, truncated: false };
  }

  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start += 1;

  let endA = a.length - 1;
  let endB = b.length - 1;
  while (endA >= start && endB >= start && a[endA] === b[endB]) {
    endA -= 1;
    endB -= 1;
  }

  const midA = a.slice(start, endA + 1);
  const midB = b.slice(start, endB + 1);
  const lines: DiffLine[] = [];
  let added = 0;
  let removed = 0;
  let truncated = false;

  for (let i = 0; i < start; i += 1) lines.push({ kind: 'same', text: a[i] });

  if (midA.length * midB.length > MAX_LCS_CELLS) {
    truncated = true;
    for (const text of midA) { lines.push({ kind: 'del', text }); removed += 1; }
    for (const text of midB) { lines.push({ kind: 'add', text }); added += 1; }
  } else {
    const m = midA.length;
    const n = midB.length;
    const dp: Int32Array[] = Array.from({ length: m + 1 }, () => new Int32Array(n + 1));
    for (let i = m - 1; i >= 0; i -= 1) {
      for (let j = n - 1; j >= 0; j -= 1) {
        dp[i][j] = midA[i] === midB[j]
          ? dp[i + 1][j + 1] + 1
          : Math.max(dp[i + 1][j], dp[i][j + 1]);
      }
    }
    let i = 0;
    let j = 0;
    while (i < m && j < n) {
      if (midA[i] === midB[j]) {
        lines.push({ kind: 'same', text: midA[i] });
        i += 1;
        j += 1;
      } else if (dp[i + 1][j] >= dp[i][j + 1]) {
        lines.push({ kind: 'del', text: midA[i] });
        removed += 1;
        i += 1;
      } else {
        lines.push({ kind: 'add', text: midB[j] });
        added += 1;
        j += 1;
      }
    }
    while (i < m) { lines.push({ kind: 'del', text: midA[i++] }); removed += 1; }
    while (j < n) { lines.push({ kind: 'add', text: midB[j++] }); added += 1; }
  }

  for (let i = endA + 1; i < a.length; i += 1) lines.push({ kind: 'same', text: a[i] });
  return { lines, added, removed, truncated };
}
