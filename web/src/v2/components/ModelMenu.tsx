import { useMemo, useRef, useState, type ReactNode } from 'react';
import { ChevronDown } from 'lucide-react';
import { cn } from '../lib/utils';
import { useIsMobile } from '../lib/use-mobile';
import { Popover, PopoverAnchor, PopoverContent, PopoverTrigger } from './ui/popover';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle, DrawerTrigger } from './ui/drawer';

// The model menu's outside: the button in the message box (model and level), a sheet from below on a phone, a menu on a computer. What is in it, the caller
// says (ModelPicker.tsx).

/** Computes the bottom edge (px) of all visible top chrome bars so the desktop popover never overlaps them. */
function topChromeBottom(): number {
  if (typeof document === 'undefined') return 0;
  let maxBottom = 0;
  for (const el of document.querySelectorAll('.mode-header, header.top, [data-top-nav]')) {
    const b = el.getBoundingClientRect();
    if (b.height > 0 && b.width > 0 && b.top < 200 && b.bottom > maxBottom) maxBottom = b.bottom;
  }
  return Math.ceil(maxBottom);
}

/** `children` gets whether this is a phone, and how to close the menu. */
export function ModelMenu({ label, name, tag, level, title, hint, className, children }: {
  label: string; name: string; tag?: string; level?: string; title: string; hint: string;
  className?: string; children: (isMobile: boolean, done: () => void) => ReactNode;
}) {
  const isMobile = useIsMobile();
  const [open, setOpen] = useState(false);
  const [preferredSide, setPreferredSide] = useState<'top' | 'bottom'>('top');
  const [topClearance, setTopClearance] = useState(64);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const anchorRef = useMemo(() => ({
    current: {
      getBoundingClientRect() {
        const btn = triggerRef.current;
        if (!btn) return { x: 0, y: 0, width: 0, height: 0, top: 0, right: 0, bottom: 0, left: 0, toJSON() { return this; } };
        const br = btn.getBoundingClientRect();
        const comp = btn.closest('.composer, [data-composer], form');
        if (!comp) return br;
        const cr = comp.getBoundingClientRect();
        return { x: br.left, y: cr.top, width: br.width, height: cr.height, top: cr.top, right: br.right, bottom: cr.bottom, left: br.left, toJSON() { return this; } };
      },
    },
  }), []);
  const trigger = (
    <button
      ref={triggerRef}
      type="button"
      aria-label={label}
      onMouseDown={(e) => e.preventDefault()}
      className={cn('chip-btn min-w-0 max-w-36 @lg:max-w-48', className)}
    >
      <span className="truncate">{name}</span>
      {tag && <span className="shrink-0 rounded-sm bg-hover px-1 text-xs text-fg-muted">{tag}</span>}
      {level && <span className="text-fg-subtle">{level}</span>}
      <ChevronDown className="i s" />
    </button>
  );
  const list = open && children(isMobile, () => setOpen(false));
  if (isMobile) {
    return (
      <Drawer open={open} onOpenChange={setOpen} repositionInputs={false}>
        <DrawerTrigger asChild>{trigger}</DrawerTrigger>
        <DrawerContent data-model-picker="mobile" className="model-picker-sheet">
          <DrawerTitle className="sr-only">{title}</DrawerTitle>
          <DrawerDescription>{hint}</DrawerDescription>
          {list}
        </DrawerContent>
      </Drawer>
    );
  }
  const handleOpenChange = (next: boolean) => {
    if (next && triggerRef.current && typeof window !== 'undefined') {
      const comp = triggerRef.current.closest('.composer, [data-composer], form') ?? triggerRef.current;
      const r = comp.getBoundingClientRect();
      const topPad = Math.max(56, topChromeBottom() + 8);
      setTopClearance(topPad);
      const above = r.top - topPad - 8;
      const below = window.innerHeight - r.bottom - 16;
      setPreferredSide(above < 260 && below > above ? 'bottom' : 'top');
    }
    setOpen(next);
  };
  return (
    <Popover open={open} onOpenChange={handleOpenChange}>
      <PopoverAnchor virtualRef={anchorRef} />
      <PopoverTrigger asChild>{trigger}</PopoverTrigger>
      <PopoverContent side={preferredSide} align="end" sideOffset={8} collisionPadding={{ top: topClearance, bottom: 12, left: 12, right: 12 }} data-model-picker="desktop" className="model-picker-pop">
        {list}
      </PopoverContent>
    </Popover>
  );
}
