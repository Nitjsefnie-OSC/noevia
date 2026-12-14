import { markdownTags } from '../../shared/diary-file-search';

/** One tag the server suggested for a saved Diary file, with the weight that ranked it (POST /api/diary/tag-suggestions). */
export type TagSuggestion = { tag: string; score: number };

/** A tag the Diary's own filter accepts (the same rule as searching by tag), or null. */
export function cleanTag(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  const tag = raw.trim().replace(/^#/, '').toLocaleLowerCase();
  return /^[\p{L}\p{N}_][\p{L}\p{N}_/-]{0,79}$/u.test(tag) ? tag : null;
}

/** Reads the server's answer. Anything that is not a list of tags is null, never an empty list: an unreadable answer is an error, not "nothing to suggest". */
export function readSuggestions(value: unknown): TagSuggestion[] | null {
  if (!value || typeof value !== 'object') return null;
  const list = (value as { suggestions?: unknown }).suggestions;
  if (!Array.isArray(list)) return null;
  const seen = new Set<string>();
  const out: TagSuggestion[] = [];
  for (const item of list) {
    const tag = cleanTag((item as { tag?: unknown } | null)?.tag);
    const score = (item as { score?: unknown } | null)?.score;
    if (!tag || seen.has(tag)) continue;
    seen.add(tag);
    out.push({ tag, score: typeof score === 'number' && Number.isFinite(score) ? score : 0 });
  }
  return out;
}

/**
 * The file's text with `#tag` added, as an ordinary hashtag the Diary's filter reads. A file that already has the tag is returned as it is.
 * The tag goes on a line of its own at the end (joined to a closing line of hashtags, if the file already ends with one), so the writing
 * above it is never touched. The text is only changed in the editor; saving it is the person's own, versioned save.
 */
export function addTagToText(text: string, tag: string): string {
  const clean = cleanTag(tag);
  if (!clean || markdownTags(text).includes(clean)) return text;
  const body = text.replace(/\s+$/, '');
  if (!body) return `#${clean}\n`;
  const last = body.slice(body.lastIndexOf('\n') + 1);
  const onlyTags = last.trim() !== '' && last.trim().split(/\s+/).every((word) => /^#[\p{L}\p{N}_][\p{L}\p{N}_/-]*$/u.test(word));
  return onlyTags ? `${body} #${clean}\n` : `${body}\n\n#${clean}\n`;
}
