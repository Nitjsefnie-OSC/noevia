import { useRef } from 'react';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { useFreshInk } from '../lib/fresh-ink';

/** The answer itself. Its newest words cool from the theme's light tone while it is being written. */
export function ReplyProse({ text, live }: { text: string; live: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  useFreshInk(ref, text.length, live);
  return <div ref={ref} dir="auto" className={live ? 'break-words text-prose text-fg nv-streaming-prose' : 'break-words text-prose text-fg'}><MarkdownPreview text={text} autolink /></div>;
}
