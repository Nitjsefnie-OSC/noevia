import * as React from 'react';
import { cn } from '../../lib/utils';

/** A panel in the bottom-right corner (the downloads tray). On a phone it floats above the page, clear of the tab bar. From the md breakpoint up it is
 *  docked instead: a static block at the end of the shell's main column, so the page above ends where the panel starts and nothing on it is ever covered
 *  (#317). Render it as the last child of that column. Overlays live in ui/ (lint-v2). */
function CornerPanel({ className, ...props }: React.ComponentProps<'aside'>) {
  return (
    <aside
      data-slot="corner-panel"
      className={cn('nv-float fixed right-4 bottom-tabbar left-4 z-overlay mb-4 flex max-h-96 flex-col overflow-y-auto rounded-lg bg-popover p-3 text-popover-foreground shadow-overlay sm:left-auto sm:w-88 md:static md:mt-2 md:mr-4 md:shrink-0 md:self-end', className)}
      {...props}
    />
  );
}

export { CornerPanel };
