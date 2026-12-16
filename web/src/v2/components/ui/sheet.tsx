import * as React from 'react';
import { Dialog as SheetPrimitive } from 'radix-ui';
import { XIcon } from 'lucide-react';
import { cn } from '../../lib/utils';
import { pinnedHeading } from '../../lib/pinned-heading';
import '../../i18n/common';
import { useT } from '../../i18n';

// Side sheets (left history on mobile, right inspector on tablet). Bottom sheets use Drawer (Vaul).
const Sheet = SheetPrimitive.Root;
const SheetTrigger = SheetPrimitive.Trigger;
const SheetClose = SheetPrimitive.Close;

function SheetContent({ className, children, side = 'left', close = true, ...props }: React.ComponentProps<typeof SheetPrimitive.Content> & { side?: 'left' | 'right'; /** False when the content draws its own Close in its header row. */ close?: boolean }) {
  const t = useT();
  return (
    <SheetPrimitive.Portal>
      <SheetPrimitive.Overlay className="fixed inset-0 z-overlay bg-overlay data-[state=open]:animate-in data-[state=open]:fade-in-0 data-[state=closed]:animate-out data-[state=closed]:fade-out-0" />
      <SheetPrimitive.Content
        data-slot="sheet-content"
        className={cn(
          'fixed inset-y-visible z-overlay flex w-4/5 max-w-sm flex-col overflow-y-auto overscroll-contain bg-surface text-fg shadow-overlay duration-sheet ease-snap pt-safe pb-safe',
          'data-[state=open]:animate-in data-[state=closed]:animate-out',
          side === 'left'
            ? 'left-0 pl-safe data-[state=open]:slide-in-from-left data-[state=closed]:slide-out-to-left'
            : 'right-0 pr-safe data-[state=open]:slide-in-from-right data-[state=closed]:slide-out-to-right',
          className,
        )}
        {...props}
      >
        {children}
        {close && (
          // Last in the tab order, first on screen: Close stays in the corner even when the sheet itself has to scroll.
          <div data-slot="sheet-close-pin" className="sticky top-0 z-overlay order-first h-0 shrink-0">
            <SheetPrimitive.Close data-slot="sheet-close" className="absolute top-3 right-3 rounded-md p-1 text-fg-muted hover:bg-hover hover:text-fg pointer-coarse:flex pointer-coarse:min-h-touch pointer-coarse:min-w-touch pointer-coarse:items-center pointer-coarse:justify-center">
              <XIcon className="size-4" />
              <span className="sr-only">{t('common.close')}</span>
            </SheetPrimitive.Close>
          </div>
        )}
      </SheetPrimitive.Content>
    </SheetPrimitive.Portal>
  );
}

function SheetTitle({ className, ...props }: React.ComponentProps<typeof SheetPrimitive.Title>) {
  return <SheetPrimitive.Title ref={pinnedHeading} className={cn('shrink-0 bg-surface px-4 pt-4 pr-12 pb-2 pointer-coarse:pr-16 text-sm font-medium not-[.sr-only]:sticky not-[.sr-only]:top-0 not-[.sr-only]:z-sticky', className)} {...props} />;
}
function SheetDescription({ className, ...props }: React.ComponentProps<typeof SheetPrimitive.Description>) {
  return <SheetPrimitive.Description className={cn('sr-only', className)} {...props} />;
}

export { Sheet, SheetTrigger, SheetClose, SheetContent, SheetTitle, SheetDescription };
