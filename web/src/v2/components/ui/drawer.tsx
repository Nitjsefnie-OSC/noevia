import * as React from 'react';
import { Drawer as DrawerPrimitive } from 'vaul';
import { cn } from '../../lib/utils';
import { useGlass } from '../../shell/glass';

// Mobile bottom sheets (model picker, inspector, approval mode), shadcn's Vaul Drawer.
function Drawer(props: React.ComponentProps<typeof DrawerPrimitive.Root>) {
  return <DrawerPrimitive.Root data-slot="drawer" {...props} />;
}
const DrawerTrigger = DrawerPrimitive.Trigger;
const DrawerClose = DrawerPrimitive.Close;

/** Looks at the frames while a sheet is on screen. It sits inside the sheet, because DrawerContent itself is there with the page, sheet closed. */
function WatchGlass() {
  useGlass();
  return null;
}

function DrawerContent({ className, children, ...props }: React.ComponentProps<typeof DrawerPrimitive.Content>) {
  return (
    <DrawerPrimitive.Portal>
      <DrawerPrimitive.Overlay data-slot="drawer-overlay" className="nv-overlay nv-glass-scrim fixed inset-0 z-overlay" />
      <DrawerPrimitive.Content
        data-slot="drawer-content"
        className={cn('nv-drawer nv-glass fixed inset-x-0 bottom-0 z-overlay flex max-h-sheet flex-col rounded-t-xl text-fg pb-safe', className)}
        {...props}
      >
        <WatchGlass />
        <div aria-hidden className="mx-auto mt-3 mb-1 h-1 w-10 shrink-0 rounded-full bg-border-strong" />
        {children}
      </DrawerPrimitive.Content>
    </DrawerPrimitive.Portal>
  );
}

function DrawerTitle({ className, ...props }: React.ComponentProps<typeof DrawerPrimitive.Title>) {
  return <DrawerPrimitive.Title className={cn('px-4 pt-2 pb-1 text-sm font-medium', className)} {...props} />;
}
function DrawerDescription({ className, ...props }: React.ComponentProps<typeof DrawerPrimitive.Description>) {
  return <DrawerPrimitive.Description className={cn('sr-only', className)} {...props} />;
}

export { Drawer, DrawerTrigger, DrawerClose, DrawerContent, DrawerTitle, DrawerDescription };
