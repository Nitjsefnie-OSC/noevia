import type { HTMLAttributes } from 'react';
import { cn } from '../lib/utils';
import type { LogoStyle } from '../lib/logo-style';
import './noevia-mark.css';

/**
 * The Noevia logo, in the style chosen under Appearance. The drawing is a file (src/v2/assets/logo), picked in noevia-mark.css by style, by light or
 * dark, and by the size it is shown at. `look` shows one certain style, whatever is chosen.
 */
export function NoeviaMark({ look, className, title, ...props }: Omit<HTMLAttributes<HTMLSpanElement>, 'title'> & { look?: LogoStyle; title?: string }) {
  return (
    <span
      role={title ? 'img' : undefined}
      aria-label={title}
      aria-hidden={title ? undefined : true}
      data-logo={look}
      className={cn('nv-logo size-6 shrink-0', className)}
      {...props}
    />
  );
}
