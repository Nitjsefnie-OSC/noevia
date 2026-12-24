import { useLayoutEffect, useMemo, useRef, useState, type HTMLAttributes } from 'react';
import { cn } from '../lib/utils';
import { logoDrawing, useLogoStyle, type LogoStyle } from '../lib/logo-style';
import './noevia-mark.css';

/**
 * The Noevia logo, in the style chosen under Appearance and in the page's colours (tokens.css, `--logo-body` and `--logo-ring`). It is drawn for a few sizes; the one for the width it
 * has on the page is taken, before the first paint. `look` shows one certain style, whatever is chosen.
 */
export function NoeviaMark({ look, className, title, ...props }: Omit<HTMLAttributes<HTMLSpanElement>, 'title'> & { look?: LogoStyle; title?: string }) {
  const chosen = useLogoStyle();
  const box = useRef<HTMLSpanElement>(null);
  const [width, setWidth] = useState(24);
  useLayoutEffect(() => {
    const el = box.current!;
    const measure = () => { if (el.clientWidth) setWidth(el.clientWidth); };
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const watch = new ResizeObserver(measure);
    watch.observe(el);
    return () => watch.disconnect();
  }, []);
  const drawing = logoDrawing(look ?? chosen, width);
  const html = useMemo(() => ({ __html: drawing }), [drawing]);
  return (
    <span
      ref={box}
      role={title ? 'img' : undefined}
      aria-label={title}
      aria-hidden={title ? undefined : true}
      data-logo={look ?? chosen}
      className={cn('nv-logo size-6 shrink-0', className)}
      {...props}
      dangerouslySetInnerHTML={html}
    />
  );
}
