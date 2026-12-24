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
  if (isMobile) {
    return (
      <Drawer open={open} onOpenChange={onOpen}>
        <DrawerTrigger asChild>{trigger}</DrawerTrigger>
        <DrawerContent>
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
      <PopoverContent align={align} aria-label={title} className="w-80">
        <div data-choice-sheet="" className="choice-sheet">{children}</div>
      </PopoverContent>
    </Popover>
  );
}
