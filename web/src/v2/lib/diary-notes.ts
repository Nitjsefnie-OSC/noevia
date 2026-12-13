// Pure rules for showing one Diary day as notes (redesign 1G slice D2). No React, no network, and no entry text is logged.
// The day's Markdown file stays the only source: a note is a stretch of the text under a `## HH:MM` heading that is already in
// the file. Nothing else splits the text, so a day written as one piece is one note, and no time or author is ever made up.
// Changing a note replaces only that note's own text; every other character of the file is kept exactly as it was, except that
// line endings are read and written as LF (\n), the same as the existing whole-day save.

/** A `## HH:MM` line (24-hour clock). Any other heading stays part of the note it sits in. */
const TIME_HEADING = /^## ([01]\d|2[0-3]):([0-5]\d)[ \t]*$/;

export interface DayNote {
  /** `HH:MM` from the note's own heading; null for text written before the first timed heading. */
  time: string | null;
  /** The note's text without its heading and without the blank lines around it. */
  text: string;
  /** Where the note's text starts and ends in the body (end is exclusive); trailing blank lines are outside. */
  start: number;
  end: number;
}

/** The body's notes, in file order. An empty body has none. */
export function parseNotes(body: string): DayNote[] {
  const src = body.replace(/\r\n/g, '\n');
  const lines = src.split('\n');
  const notes: DayNote[] = [];
  let offset = 0;
  let current: { time: string | null; from: number } | null = { time: null, from: 0 };
  const close = (to: number) => {
    if (!current) return;
    const raw = src.slice(current.from, to);
    const lead = raw.length - raw.replace(/^\n+/, '').length;
    const text = raw.replace(/^\n+/, '').replace(/\s+$/, '');
    if (text || current.time !== null) notes.push({ time: current.time, text, start: current.from + lead, end: current.from + lead + text.length });
  };
  for (const line of lines) {
    const m = TIME_HEADING.exec(line);
    if (m) {
      close(offset);
      current = { time: `${m[1]}:${m[2]}`, from: Math.min(src.length, offset + line.length + 1) };
    }
    offset += line.length + 1;
  }
  close(src.length);
  return notes;
}

/** The clock time to put on a note written now: local 24-hour `HH:MM`, the same clock the person sees. */
export function noteTime(now = new Date()): string {
  return `${String(now.getHours()).padStart(2, '0')}:${String(now.getMinutes()).padStart(2, '0')}`;
}

/** The body with a new note at the end under its own `## HH:MM` heading. What was there is not touched. */
export function appendNote(body: string, text: string, time: string): string {
  const note = text.replace(/\r\n/g, '\n').replace(/^\s+|\s+$/g, '');
  if (!note) return body;
  const kept = body.replace(/\r\n/g, '\n').replace(/\s+$/, '');
  return `${kept}${kept ? '\n\n' : ''}## ${time}\n\n${note}`;
}

/** The body with note `index` given new text. Only that note's characters change; an empty text leaves its heading in place. */
export function replaceNote(body: string, index: number, text: string): string {
  const src = body.replace(/\r\n/g, '\n');
  const note = parseNotes(src)[index];
  if (!note) return src;
  const next = text.replace(/\r\n/g, '\n').replace(/^\s+|\s+$/g, '');
  if (note.start === note.end) {
    // A heading with nothing under it yet: the new text goes one blank line below it.
    if (!next) return src;
    let before = src.slice(0, note.start);
    if (!before.endsWith('\n')) before += '\n';
    const after = src.slice(note.end).replace(/^\n+/, '');
    return `${before}\n${next}${after ? `\n\n${after}` : ''}`;
  }
  return src.slice(0, note.start) + next + src.slice(note.end);
}
