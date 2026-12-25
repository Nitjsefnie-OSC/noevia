import type { ReactNode } from 'react';
import { useShell } from '../shell/shell-context';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle, DrawerTrigger } from './ui/drawer';
import { Popover, PopoverContent, PopoverTrigger } from './ui/popover';
import './choice-sheet.css';

/** One small choice behind one word: a sheet from below on a phone, a menu at the word on a computer. `trigger` is the button itself. */
export function ChoiceSheet({ title, trigger, open, onOpen, align = 'start', children }: {
  title: string; trigger: ReactNode; open: boolean; onOpen: (open: boolean) => void; align?: 'start' | 'center' | 'end'; children: ReactNode;
}) {
  const { isMobile } = useShell();
  // A sheet that has closed gives the focus back to its word, a moment later. If he has gone on by then, to the next word say, it must not: that one would close again.
  const giveBack = (e: Event) => { const at = document.activeElement; if (at && at !== document.body && !(e.target instanceof Node && e.target.contains(at))) e.preventDefault(); };
  if (isMobile) {
    return (
      <Drawer open={open} onOpenChange={onOpen}>
        <DrawerTrigger asChild>{trigger}</DrawerTrigger>
        <DrawerContent onCloseAutoFocus={giveBack}>
          <DrawerTitle>{title}</DrawerTitle>
          <DrawerDescription>{title}</DrawerDescription>
          <div data-choice-sheet="" className="choice-sheet">{children}</div>
        </DrawerContent>
      </Drawer>
    );
  }
  return (
    <Popover open={open} onOpenChange={onOpen}>
      <PopoverTrigger asChild>{trigger}</PopoverTrigger>
      <PopoverContent align={align} aria-label={title} className="w-80" onCloseAutoFocus={giveBack}>
        <div data-choice-sheet="" className="choice-sheet">{children}</div>
      </PopoverContent>
    </Popover>
  );
}
