import { Fragment, useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { readFrontmatter } from './diary-markdown';
import { useT } from './i18n';
import { MathSpan } from './MathSpan';
import { Icon } from './icons/Icon';
import { classifyImageSrc, imageHost } from './markdown-image';

// The Markdown renderer shared by every surface (chat replies, the Diary, Space pages, research reports).
// It was part of components/DiaryModal.tsx; the modal itself is classic-only.
// Only these schemes may become a clickable href. Model output is untrusted
// text: a `javascript:` (or `data:`) URL in a generated link would execute in
// the app's own origin if handed straight to an anchor, so anything else
// renders as plain text and keeps its URL visible.
const SAFE_LINK = /^(https?:|mailto:)/i;

/** A fenced block, rendered whole rather than one <pre> per line, with its
 *  language and a copy button. */
function CodeBlock({ code, lang, tools }: { code: string; lang: string; tools?: ReactNode }) {
  const t = useT();
  const [copied, setCopied] = useState(false);
  return (
    <div className="md-code">
      <div className="md-code-bar">
        <span>{lang || t('diary.markdown.plainText')}</span>
        {tools}
        <button
          type="button"
          onClick={() => {
            void navigator.clipboard?.writeText(code).then(
              () => { setCopied(true); setTimeout(() => setCopied(false), 1200); },
              () => undefined,
            );
          }}
        >
          {copied ? t('diary.markdown.copied') : t('diary.markdown.copy')}
        </button>
      </div>
      <pre><code>{code}</code></pre>
    </div>
  );
}

/** `![alt](src)`, rendered as a real `<img>` only for a source that cannot leave the server
 *  unasked (see `markdown-image.ts`). A remote source cannot be a click-to-load `<img>` either:
 *  the server's own CSP is `img-src 'self' data:` (server/index.cjs), so a remote `<img>` src is
 *  blocked by the browser even after the reader asks for it — loosening that policy would defeat
 *  the reason it exists. So a remote source instead opens as a real link, in a new tab, only on
 *  request; anything this renderer has no sanitiser for falls back to plain text, exactly like the
 *  link branch above it. */
function MarkdownImage({ alt, src }: { alt: string; src: string }) {
  const t = useT();
  const kind = classifyImageSrc(src);
  if (kind === 'unsafe') return <span>{alt || src} ({src})</span>;
  if (kind === 'inline') return <img className="md-image" src={src} alt={alt} loading="lazy" />;
  const host = imageHost(src);
  const label = alt || t('diary.markdown.image.alt');
  return (
    <a
      href={src}
      target="_blank"
      rel="noopener noreferrer nofollow"
      className="md-image-chip"
      aria-label={t('diary.markdown.image.ariaLabel', { alt: label, host })}
    >
      <Icon name="external-link" size={14} strokeWidth={1.75} />
      <span className="md-image-chip-text">
        <span className="md-image-chip-alt">{label}</span>
        <span className="md-image-chip-host">{host} · {t('diary.markdown.image.load')}</span>
      </span>
    </a>
  );
}

function splitRow(line: string): string[] {
  // Drop the leading and trailing pipe, then split. A trailing empty cell from
  // "| a | b |" is an artefact of the delimiter, not a column.
  return line.replace(/^\s*\|/, '').replace(/\|\s*$/, '').split('|').map((c) => c.trim());
}

/** #1598: inside a table cell, a `<br>` in a plain-text piece is a line break. Called on text that `inline` has
 *  already tokenised, so a code span is never split and bold, italic or a link label keeps its markers. */
function inCellBreaks(text: string, key: number, inCell: boolean): ReactNode {
  if (!inCell || !/<br\s*\/?>/i.test(text)) return text;
  return text.split(/<br\s*\/?>/i).map((piece, k) => <Fragment key={`${key}.${k}`}>{k > 0 && <br />}{piece}</Fragment>);
}

const TABLE_DIVIDER = /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/;

/** #431: one parsed list-item line — bulleted, ordered, or a GFM task ("- [ ]"/"- [x]"), keeping
 *  its own indent depth (raw leading-whitespace length) so a contiguous run of these can be
 *  rebuilt into a properly nested tree instead of one flat, indent-styled paragraph per line. */
type ListLine = { ordered: boolean; num?: string; task?: 'x' | ' '; indent: number; content: string };

function parseListLine(line: string): ListLine | null {
  // Ordered lists keep the model's own starting number (as an <ol start>) rather than restarting
  // at 1, which is what a real <ol> would otherwise do to a streamed, line-at-a-time render.
  const ordered = /^(\s*)(\d+)\. (.*)$/.exec(line);
  if (ordered) return { ordered: true, num: ordered[2], indent: ordered[1].length, content: ordered[3] };
  const bullet = /^(\s*)[-*+] (.*)$/.exec(line);
  if (bullet) {
    const task = /^\[( |x|X)\] (.*)$/.exec(bullet[2]);
    if (task) return { ordered: false, task: task[1].toLowerCase() === 'x' ? 'x' : ' ', indent: bullet[1].length, content: task[2] };
    return { ordered: false, indent: bullet[1].length, content: bullet[2] };
  }
  return null;
}

/** #431: rebuild a contiguous run of `ListLine`s (from `parseListLine`) into real, nested
 *  `<ul>`/`<ol>`/`<li>` — so a screen reader gets "list, N items" and per-item context instead of
 *  N unrelated paragraphs, while the visible result stays the same family of look (see the
 *  `.md-list`/`::marker`/`.md-task-box` rules in diary-tab.css). Deeper indentation nests a new
 *  list inside the previous item, exactly one level per call; a change of marker type (bullet vs.
 *  ordered) at the *same* indent ends the current list rather than mixing markers inside one — the
 *  same "start a new list" rule CommonMark uses. Streaming-safe: this is a pure function of the
 *  full current text on every render, same as the rest of this renderer, so a list that is still
 *  growing mid-stream just grows its last `<li>` — nothing here holds state across renders. */
function buildList(items: ListLine[], pos: number, indent: number, inline: (line: string) => ReactNode): [ReactNode, number] {
  const ordered = items[pos].ordered;
  const start = ordered ? Number(items[pos].num) : undefined;
  const lis: ReactNode[] = [];
  let i = pos;
  while (i < items.length && items[i].indent === indent && items[i].ordered === ordered) {
    const item = items[i];
    const key = i;
    i += 1;
    let nested: ReactNode = null;
    if (i < items.length && items[i].indent > indent) {
      const [node, next] = buildList(items, i, items[i].indent, inline);
      nested = node;
      i = next;
    }
    if (item.task !== undefined) {
      lis.push(
        <li key={key} className={`md-task${item.task === 'x' ? ' md-task-done' : ''}`}>
          <label className="md-task-label">
            {/* A real, disabled checkbox: assistive tech announces "checkbox, checked/not checked"
                for each item, not just a coloured span with a checkmark character (#431). */}
            <input type="checkbox" className="md-task-box" checked={item.task === 'x'} disabled readOnly />
            {inline(item.content)}
          </label>
          {nested}
        </li>,
      );
    } else {
      lis.push(<li key={key}>{inline(item.content)}{nested}</li>);
    }
  }
  const node = ordered
    ? <ol className="md-list" start={start}>{lis}</ol>
    : <ul className="md-list">{lis}</ul>;
  return [node, i];
}

const ESCAPED_HEADING_LINE = /^\\#{1,6}(?:[ \t]|\r?$)/;
// `<\!--` is how the sidecar escapes an xid opener; inside a bold/italic span it must still read as `<!--`.
const unescapeOpener = (text: string) => text.replace(/<\\!--/g, '<!--');

/** A bare http(s) URL in running text, as GitHub-flavoured Markdown autolinks it (#1474). The scheme is the
 *  only one allowed, so the href it becomes is never a javascript: or data: URL. */
const BARE_URL = 'https?:\\/\\/[^\\s<>\\[\\]"\'`]+';

/** The URL in a bare match, without the sentence punctuation or an unmatched closing bracket that followed
 *  it ("see https://example.net." links the address, and the full stop stays text). */
export function splitUrlTail(raw: string): { url: string; tail: string } {
  let end = raw.length;
  for (;;) {
    const ch = raw[end - 1];
    if (ch && /[.,;:!?]/.test(ch)) { end -= 1; continue; }
    if (ch === ')') {
      const head = raw.slice(0, end);
      const opens = head.split('(').length - 1, closes = head.split(')').length - 1;
      if (closes > opens) { end -= 1; continue; }
    }
    break;
  }
  return { url: raw.slice(0, end), tail: raw.slice(end) };
}

/** #1599: which edges of a wide table still have columns to scroll to, as a `data-more` value (space-separated,
 *  empty when the table fits). Half a pixel of slack keeps a sub-pixel rounding gap from counting as overflow. */
export function tableEdges(scrollLeft: number, clientWidth: number, scrollWidth: number): string {
  const more: string[] = [];
  if (scrollLeft > 0.5) more.push('start');
  if (scrollLeft + clientWidth < scrollWidth - 0.5) more.push('end');
  return more.join(' ');
}

/** #1599: a table in a box that scrolls sideways. The box takes keyboard focus, and its edge fades while
 *  there are columns beyond it, so a cut column reads as "more this way", not as a rendering error. */
function ScrollTable({ children }: { children: ReactNode }) {
  const t = useT();
  const box = useRef<HTMLDivElement>(null);
  const [more, setMore] = useState('');
  useEffect(() => {
    const el = box.current;
    if (!el) return undefined;
    const measure = () => setMore(tableEdges(el.scrollLeft, el.clientWidth, el.scrollWidth));
    measure();
    // The table grows while a reply streams in, and the box resizes with the column: watch both.
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure);
    observer?.observe(el);
    if (el.firstElementChild) observer?.observe(el.firstElementChild);
    el.addEventListener('scroll', measure, { passive: true });
    return () => { observer?.disconnect(); el.removeEventListener('scroll', measure); };
  }, []);
  // The frame carries the focus ring (the box itself is masked at its edges, which would clip a ring drawn on it).
  // The box is a keyboard stop and a named region only while there is something to scroll to.
  return <div className="md-table-frame"><div ref={box} className="md-table-wrap" tabIndex={more ? 0 : undefined} role={more ? 'region' : undefined}
    aria-label={more ? t('diary.markdown.tableScroll') : undefined} data-more={more || undefined}>{children}</div></div>;
}

export function MarkdownPreview({ text, internalLink, wikiLink, properties = false, autolink = false, codeTools }: {
  text: string;
  /** What a surface offers for a whole block of code, beside Copy (Novie's page: a walled preview). The code itself stays plain text here. */
  codeTools?: (code: string, lang: string) => ReactNode;
  /** #1474: chat replies link a bare http(s) URL; the Diary renders its text exactly as before. */
  autolink?: boolean;
  internalLink?: (href: string) => (() => void) | undefined;
  /** Obsidian-style `[[links]]`. Parsed only where a surface knows how to open one, so text
   *  that merely contains double brackets keeps rendering exactly as it did. */
  wikiLink?: (link: { target: string; heading: string | null; alias: string | null }) => (() => void) | undefined;
  /** Show a leading YAML block as properties instead of as body text. Off by default: a chat
   *  message that opens with three dashes is not a note with properties. */
  properties?: boolean;
}) {
  const t = useT();
  // React escapes all source text. Raw HTML is deliberately never interpreted.
  // Order matters in this alternation: ** before *, so bold is not consumed by
  // the italic branch. The link branch allows one level of nested parentheses
  // so that URLs like .../Foo_(bar) survive — [^)\s]+ stopped at the first
  // ")" and truncated the href mid-URL.
  // The inline tokens, as one capture group so split() keeps each match. A bare URL is one more
  // alternative, added only where autolinking is on (chat replies).
  const INLINE_TOKENS = wikiLink
    ? /(\$\$[^$\n]+\$\$|\\\([^\n]{1,500}?\\\)|\$(?!\s)(?:\\.|[^$\\\n])+?(?<!\s)\$(?!\d)|\\\*\\\*(?:(?:Me|Assistant|Claude):\*\*)?|<\\!--|\*\*[^*]+\*\*|\*[^*\n]+\*|`[^`]+`|\[\[[^\[\]\n]*\]\]|!\[[^\]]*\]\((?:[^()\s]|\([^()\s]*\))+\)|\[[^\]]+\]\((?:[^()\s]|\([^()\s]*\))+\))/g
    : /(\$\$[^$\n]+\$\$|\\\([^\n]{1,500}?\\\)|\$(?!\s)(?:\\.|[^$\\\n])+?(?<!\s)\$(?!\d)|\\\*\\\*(?:(?:Me|Assistant|Claude):\*\*)?|<\\!--|\*\*[^*]+\*\*|\*[^*\n]+\*|`[^`]+`|!\[[^\]]*\]\((?:[^()\s]|\([^()\s]*\))+\)|\[[^\]]+\]\((?:[^()\s]|\([^()\s]*\))+\))/g;
  const splitter = autolink ? new RegExp(INLINE_TOKENS.source.replace(/\)$/, () => `|${BARE_URL})`), 'g') : INLINE_TOKENS;
  // Code inside bold: the model writes **`name()`**. Only the backticks are read there; everything else in bold stays the text it is.
  const bold = (body: string, inCell: boolean) => body.split(/(`[^`]+`)/).map((part, i) =>
    (i % 2 ? <code key={i}>{part.slice(1, -1)}</code> : <Fragment key={i}>{inCellBreaks(part, i, inCell)}</Fragment>));
  const inline = (line: string, inCell = false) =>
    line.split(splitter).map((part, i) => {
      // Unmatched plain-text segments occupy even indices (splitter has one capture group);
      // they must never enter markdown token branches (e.g. plain `[INFO]` or `![tag]` text, #4046).
      if (i % 2 === 0) return inCellBreaks(part, i, inCell);
      // Escapes the Diary sidecar writes inside saved prose so it cannot become entry structure
      // (#803): `\*\*` and `<\!--` show as the literal characters. Plain text only, never HTML (#835).
      // The sidecar also escapes a role label's `**` on the first line, so `\*\*Assistant:**` can follow
      // the real `**Me:** ` label; the label's closing `**` is literal text too and must not pair.
      if (part.length > 2 && part.startsWith('$$') && part.endsWith('$$')) return <MathSpan key={i} tex={part.slice(2, -2)} display />;
      if (part.length > 4 && part.startsWith('\\(') && part.endsWith('\\)')) return <MathSpan key={i} tex={part.slice(2, -2)} />;
      if (part.length > 2 && part.startsWith('$') && part.endsWith('$')) return <MathSpan key={i} tex={part.slice(1, -1)} />;
      if (part.startsWith('\\*\\*')) return '**' + part.slice(4);
      if (part === '<\\!--') return '<!--';
      if (part.startsWith('**')) return <strong key={i}>{bold(unescapeOpener(part.slice(2, -2)), inCell)}</strong>;
      // Checked before the plain-link branch below: `![alt](src)` contains `[alt](src)` as a
      // substring, so without its own branch the leading "!" leaked as stray text while the rest
      // was treated as a link (#390).
      if (part.startsWith('![')) {
        const split = part.indexOf('](');
        if (split !== -1 && part.endsWith(')')) {
          return <MarkdownImage key={i} alt={part.slice(2, split)} src={part.slice(split + 2, -1)} />;
        }
      }
      if (wikiLink && part.startsWith('[[') && part.endsWith(']]')) {
        const body = part.slice(2, -2);
        const bar = body.indexOf('|');
        const raw = bar === -1 ? body : body.slice(0, bar);
        const alias = bar === -1 ? null : body.slice(bar + 1).trim();
        const hash = raw.indexOf('#');
        const target = (hash === -1 ? raw : raw.slice(0, hash)).trim();
        const heading = hash === -1 ? null : raw.slice(hash + 1).trim() || null;
        const label = alias || (heading && !target ? heading : target) || part;
        const open = wikiLink({ target, heading, alias });
        return open
          ? <button key={i} className="diary-markdown-link" onClick={open}>{label}</button>
          : <span key={i} className="diary-markdown-link-missing" title={t('diary.markdown.noFileOfThatName')}>{label}</span>;
      }
      if (part.startsWith('`')) return <code key={i}>{part.slice(1, -1)}</code>;
      if (part.startsWith('[')) {
        const split = part.indexOf('](');
        if (split !== -1 && part.endsWith(')')) {
          const label = part.slice(1, split);
          const href = part.slice(split + 2, -1);
          if (!SAFE_LINK.test(href)) {
            const open=internalLink?.(href);
            return open ? <button key={i} className="diary-markdown-link" onClick={open}>{label}</button> : <span key={i}>{label} ({href})</span>;
          }
          return <a key={i} href={href} target="_blank" rel="noopener noreferrer nofollow">{inCellBreaks(label, i, inCell)}</a>;
        }
      }
      if (autolink && /^https?:\/\//i.test(part)) {
        const { url, tail } = splitUrlTail(part);
        return <Fragment key={i}><a href={url} target="_blank" rel="noopener noreferrer nofollow">{url}</a>{tail}</Fragment>;
      }
      if (part.startsWith('*') && part.length > 2) return <em key={i}>{inCellBreaks(unescapeOpener(part.slice(1, -1)), i, inCell)}</em>;
      return inCellBreaks(part, i, inCell);
    });
  // #1598: in a table cell `inline` runs with the cell flag, so a `<br>` in plain text, bold, italic or a link label
  // becomes a line break after tokenising. Code spans are not split.
  const cell = (text: string) => inline(text, true);

  // The note's properties, shown as what they are. The body is rendered from after the block,
  // so nothing is rewritten and nothing is shown twice.
  const front = properties ? readFrontmatter(text) : null;
  const source = front ? text.slice(front.bodyStart) : text;
  const lines = source.replace(/<!--[^]*?-->/g, '').split('\n');
  const out: ReactNode[] = [];
  if (front && (front.fields.length || front.unparsed.length)) {
    out.push(<dl className="markdown-properties" key="properties" aria-label={t('diary.markdown.properties')}>
      {front.fields.map((field, i) => <Fragment key={`${field.key}-${i}`}>
        <dt>{field.key}</dt>
        <dd>{field.values.length ? field.values.join(', ') : <span className="markdown-property-empty">{t('diary.markdown.empty')}</span>}</dd>
      </Fragment>)}
      {/* Lines this reader does not understand are shown as written rather than dropped: the
          file says something, and hiding it would be the one unforgivable thing here. */}
      {front.unparsed.map((line, i) => <Fragment key={`raw-${i}`}><dt/><dd><code>{line}</code></dd></Fragment>)}
    </dl>);
  }

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];

    // Fenced code, collected to the closing fence (or the end, so a block
    // still streaming renders as it arrives rather than vanishing).
    if (line.startsWith('```')) {
      const lang = line.slice(3).trim();
      const body: string[] = [];
      i += 1;
      while (i < lines.length && !lines[i].startsWith('```')) { body.push(lines[i]); i += 1; }
      out.push(<CodeBlock key={i} code={body.join('\n')} lang={lang} tools={codeTools?.(body.join('\n'), lang)} />);
      continue;
    }

    // #1184: display math on its own lines, `$$ ... $$` or `\\[ ... \\]`, collected to the closer.
    const mathOpen = /^\s*(\$\$|\\\[)\s*$/.exec(line);
    if (mathOpen) {
      const closer = mathOpen[1] === '$$' ? '$$' : '\\]';
      let j = i + 1;
      const body: string[] = [];
      // A block ends at its closer; a blank line or a fence first means it was never closed, so
      // the opener stays ordinary text and nothing after it is swallowed.
      while (j < lines.length && lines[j].trim() !== closer && lines[j].trim() !== '' && !lines[j].startsWith('```')) { body.push(lines[j]); j += 1; }
      if (j < lines.length && lines[j].trim() === closer) { out.push(<MathSpan key={i} tex={body.join('\n')} display />); i = j; continue; }
    }

    // A GFM table: a pipe row followed by a divider row. Anything less is just
    // a line that happens to contain a pipe.
    if (line.includes('|') && i + 1 < lines.length && TABLE_DIVIDER.test(lines[i + 1]) && lines[i + 1].includes('-')) {
      const head = splitRow(line);
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length && lines[i].includes('|') && lines[i].trim()) { rows.push(splitRow(lines[i])); i += 1; }
      i -= 1;
      out.push(
        <ScrollTable key={`t${i}`}>
          <table className="md-table">
            <thead><tr>{head.map((c, n) => <th key={n}>{cell(c)}</th>)}</tr></thead>
            <tbody>{rows.map((r, n) => (
              <tr key={n}>{head.map((_, c) => <td key={c}>{cell(r[c] ?? '')}</td>)}</tr>
            ))}</tbody>
          </table>
        </ScrollTable>,
      );
      continue;
    }

    // Six CommonMark levels map to five real heading tags (h1 is reserved for the page's own
    // title, never a chat reply) plus a modifier class for the deepest one, so every level stays
    // visually distinct instead of two levels colliding on one tag and the deepest two not
    // rendering as headings at all (#388). Longest prefix checked first since e.g. `/^### /`
    // would also be true of a `#### ` line's first four characters.
    if (/^###### /.test(line)) { out.push(<h6 className="md-h6-2" key={i}>{inline(line.slice(7))}</h6>); continue; }
    if (/^##### /.test(line)) { out.push(<h6 key={i}>{inline(line.slice(6))}</h6>); continue; }
    if (/^#### /.test(line)) { out.push(<h5 key={i}>{inline(line.slice(5))}</h5>); continue; }
    if (/^### /.test(line)) { out.push(<h4 key={i}>{inline(line.slice(4))}</h4>); continue; }
    if (/^## /.test(line)) { out.push(<h3 key={i}>{inline(line.slice(3))}</h3>); continue; }
    if (/^# /.test(line)) { out.push(<h2 key={i}>{inline(line.slice(2))}</h2>); continue; }
    // #431: bulleted, ordered and task lists render as real, nested <ul>/<ol>/<li> — collect the
    // whole contiguous run of list-item lines (any indent, any of the three kinds) up front, the
    // same way the fenced-code and blockquote branches collect their own runs, then hand it to
    // `buildList` once so nesting comes from the run as a whole rather than from one line alone.
    const firstListLine = parseListLine(line);
    if (firstListLine) {
      const items: ListLine[] = [firstListLine];
      let j = i + 1;
      for (; j < lines.length; j += 1) {
        const next = parseListLine(lines[j]);
        if (!next) break;
        items.push(next);
      }
      // A run can contain more than one list: a marker-type change at the top indent (bullet then
      // ordered, or back again) ends the current list rather than mixing markers inside one, the
      // same rule CommonMark uses — so keep calling `buildList` for whatever indent/marker run is
      // left until the whole collected run of lines is accounted for.
      let pos = 0;
      while (pos < items.length) {
        const [node, next] = buildList(items, pos, items[pos].indent, inline);
        out.push(<Fragment key={i + pos}>{node}</Fragment>);
        pos = next;
      }
      i = j - 1;
      continue;
    }
    // Consecutive `>`-prefixed lines are one quoted passage, not one box per line (#389): collect
    // the whole run before emitting a single <blockquote>, the same way the fenced-code branch
    // above collects to its closing fence. A bare ">" (no trailing text) is a blank line inside
    // the quote, kept as its own line break rather than ending the block early.
    if (/^> /.test(line) || line === '>') {
      const quoted: string[] = [line === '>' ? '' : line.slice(2)];
      while (i + 1 < lines.length && (/^> /.test(lines[i + 1]) || lines[i + 1] === '>')) {
        i += 1;
        quoted.push(lines[i] === '>' ? '' : lines[i].slice(2));
      }
      out.push(
        <blockquote key={i}>
          {quoted.map((q, n) => <Fragment key={n}>{n > 0 && <br />}{inline(q)}</Fragment>)}
        </blockquote>,
      );
      continue;
    }
    if (/^(\s*[-*_]){3,}\s*$/.test(line)) { out.push(<hr key={i} />); continue; }
    // #835: a heading the Diary sidecar escaped: `\###` is a literal marker, not a heading
    // (escaped role labels and xid openers are handled inline).
    if (ESCAPED_HEADING_LINE.test(line)) { out.push(<p key={i}>{inline(line.slice(1))}</p>); continue; }
    out.push(line.trim() ? <p key={i}>{inline(line)}</p> : <div className="md-space" key={i} />);
  }

  return <div className="markdown-preview">{out}</div>;
}
