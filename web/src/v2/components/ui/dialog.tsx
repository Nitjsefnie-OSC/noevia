import * as React from 'react';
import { Dialog as DialogPrimitive } from 'radix-ui';
import { XIcon } from 'lucide-react';
import { cn } from '../../lib/utils';
import { useFocusReturn } from '../../lib/focus-return';
import { pinnedHeading } from '../../lib/pinned-heading';
import '../../i18n/common';
import { useT } from '../../i18n';

const Dialog = DialogPrimitive.Root;
const DialogTrigger = DialogPrimitive.Trigger;
const DialogClose = DialogPrimitive.Close;

function DialogOverlay({ className, ...props }: React.ComponentProps<typeof DialogPrimitive.Overlay>) {
  return (
    <DialogPrimitive.Overlay
      data-slot="dialog-overlay"
      className={cn('nv-overlay fixed inset-0 z-overlay', className)}
      {...props}
    />
  );
}

// Dialogs fade and scale .98 -> 1 over --dur-base (C8).
// A dialog is never taller than the visible screen: it scrolls inside, and its header and Close stay put (a phone held sideways is 320px tall).
// `glass` is for a dialog over the page you came from (Settings): the page stays in view, blurred, under it.
// `pinnedClose={false}` is for a dialog that does not scroll itself and places Close in its own header row (the command palette).
function DialogContent({ className, children, onOpenAutoFocus, onCloseAutoFocus, pinnedClose = true, glass = false, origin, style, ...props }: React.ComponentProps<typeof DialogPrimitive.Content> & { pinnedClose?: boolean; glass?: boolean; origin?: string }) {
  // Dialogs opened from code (no DialogTrigger) would drop focus on <body> when they close: hand it back to the opener.
  const focus = useFocusReturn(onOpenAutoFocus, onCloseAutoFocus);
  const t = useT();
  const close = (
    <DialogPrimitive.Close data-slot="dialog-close" className={cn('absolute flex size-8 items-center justify-center rounded-md bg-popover text-fg-muted hover:bg-hover hover:text-fg pointer-coarse:min-h-touch pointer-coarse:min-w-touch', pinnedClose ? '-top-2.5 -right-2.5' : 'top-3.5 right-3.5')}>
      <XIcon className="size-4" />
      <span className="sr-only">{t('common.close')}</span>
    </DialogPrimitive.Close>
  );
  return (
    <DialogPrimitive.Portal>
      <DialogOverlay className={glass ? 'nv-glass-scrim' : 'bg-overlay'} />
      <DialogPrimitive.Content
        data-slot="dialog-content"
        className={cn(
          'nv-dialog fixed top-overlay left-1/2 z-overlay flex max-h-overlay w-overlay max-w-lg -translate-x-1/2 -translate-y-1/2 flex-col gap-4 overflow-y-auto overscroll-contain rounded-xl p-6 text-fg *:shrink-0',
          glass ? 'nv-glass' : 'nv-float bg-popover shadow-overlay',
          className,
        )}
        style={origin ? { ...style, '--nv-origin': origin } as React.CSSProperties : style}
        {...focus}
        {...props}
      >
        {children}
        {/* Last in the tab order, first on screen: a zero-height sticky row holds Close in the corner while the body scrolls under it. */}
        {pinnedClose ? <div data-slot="dialog-close-pin" className="sticky top-0 z-overlay order-first -mb-4 h-0">{close}</div> : close}
      </DialogPrimitive.Content>
    </DialogPrimitive.Portal>
  );
}

function DialogHeader({ className, ...props }: React.ComponentProps<'div'>) {
  return <div ref={pinnedHeading} data-slot="dialog-header" className={cn('sticky -top-6 z-sticky -mx-6 -mt-6 -mb-2 flex flex-col gap-1 bg-inherit pt-6 pr-12 pb-2 pl-6 pointer-coarse:pr-16', className)} {...props} />;
}
function DialogFooter({ className, ...props }: React.ComponentProps<'div'>) {
  return <div className={cn('flex justify-end gap-2', className)} {...props} />;
}
function DialogTitle({ className, ...props }: React.ComponentProps<typeof DialogPrimitive.Title>) {
  return <DialogPrimitive.Title className={cn('text-xl font-heading', className)} {...props} />;
}
function DialogDescription({ className, ...props }: React.ComponentProps<typeof DialogPrimitive.Description>) {
  return <DialogPrimitive.Description className={cn('text-sm text-fg-muted', className)} {...props} />;
}

export { Dialog, DialogTrigger, DialogClose, DialogContent, DialogHeader, DialogFooter, DialogTitle, DialogDescription };
