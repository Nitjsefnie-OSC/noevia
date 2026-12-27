// The first look at a result: its lines as plain words, without the signs of its Markdown. For places that show a line or three; the whole text goes through
// MarkdownPreview. Only signs go, never a word: a name with underscores, "2 * 3" and "#4711" stay as they are. No DOM, so a model file can use it.

const FENCE_OPEN = /^(?:(`{3,})[^`]*|(~{3,}).*)$/;
const LINK_TARGET = /^(?:https?:\/\/|mailto:|ftp:\/\/|tel:|data:|#|\/|\.\.?\/|[^/\s]+\/)/i;
const MAX_LINE = 2000;

/** One line without its signs. A link keeps its words, a picture its description. */
function plain(line: string): string {
  return line.slice(0, MAX_LINE)
    .replace(/^(?:>\s?)+/, '').replace(/^#{1,6}\s+/, '').replace(/^[-*+]\s+(?:\[[ xX]\]\s+)?/, '')
    .split(/(?<!`)(`+)(?!`)(.+?)(?<!`)\1(?!`)/)
    .map((part, i) => (i % 3 === 1 ? '' : i % 3 === 2 ? part : part
      .replace(/(?<![\w)\]])!?\[([^\]]*)\]\(((?:[^()\s]|\([^()\s]*\))+)\)/g, (m, label: string, href: string) => (LINK_TARGET.test(href) ? label : m))
      .replace(/\*\*([^*]+)\*\*/g, '$1')
      .replace(/(^|[^\w*])\*(?!\s)([^*]+?)(?<!\s)\*(?![\w*])/g, '$1$2')))
    .join('').trim();
}

/** The lines of a text that say something: no empty ones, no rules, no fences. What stands between fences is code and stays as written. */
export function plainLines(text: string): string[] {
  const out: string[] = [];
  let fence: { char: '`' | '~'; len: number } | null = null;
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (fence) {
      if (line.length >= fence.len && (fence.char === '`' ? /^`+$/ : /^~+$/).test(line)) { fence = null; continue; }
      if (line) out.push(line);
      continue;
    }
    const open = FENCE_OPEN.exec(line);
    const marks = open?.[1] ?? open?.[2];
    if (marks) { fence = { char: marks[0] === '~' ? '~' : '`', len: marks.length }; continue; }
    if (!line || /^([-*_])(\s*\1){2,}$/.test(line)) continue;
    const words = plain(line);
    if (words) out.push(words);
  }
  return out;
}
