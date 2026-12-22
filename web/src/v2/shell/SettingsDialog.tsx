import { useContext, useEffect, type ReactNode } from 'react';
import { ChevronLeft, Cpu } from 'lucide-react';
import { Button } from '../components/ui/button';
import { Dialog, DialogContent, DialogTitle } from '../components/ui/dialog';
import { ScrollArea } from '../components/ui/scroll-area';
import '../i18n/common';
import '../i18n/chat';
import { useT } from '../i18n';
import { useEngineStats } from '../data/engine-status';
import { cn } from '../lib/utils';
import { ShellContext } from './shell-context';
import { useGlass } from './glass';
import { Later, lazyNamed } from './lazy';

const DownloadsTray = lazyNamed(() => import('../components/DownloadsTray'), 'DownloadsTray');

const TYPING = 'input,textarea,select,[contenteditable="true"]';

/** Settings: one large dialog over the page you came from, a sheet from the bottom on a phone. x, Escape, Back and a click on the dimmed page leave it. */
export function SettingsDialog({ onClose, onEscape, onBack, group, children }: {
  onClose: () => void;
  /** Set when the content is one group of the narrow layout: goes back to the list of groups. */
  onBack?: () => void;
  /** The name of that group, shown in the header, which stays while the group scrolls. */
  group?: string;
  /** Called first; preventDefault keeps the dialog open. */
  onEscape: (e: KeyboardEvent) => void;
  children: ReactNode;
}) {
  const t = useT();
  const title = t('common.settings');
  const shell = useContext(ShellContext);
  const stats = useEngineStats();
  useGlass();
  useEffect(() => {
    const before = document.title;
    document.title = `${title} · noevia · v2 preview`;
    return () => { document.title = before; };
  }, [title]);
  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent
        aria-describedby={undefined}
        data-settings-modal=""
        // Its own header and scroller: Close stays in the header corner, and the height is the one set below.
        pinnedClose={false}
        glass
        className="w-settings h-settings max-w-none gap-0 overflow-clip p-0 focus-visible:outline-none [&>[data-slot=dialog-close]]:top-7 [&>[data-slot=dialog-close]]:-translate-y-1/2 [&>[data-slot=dialog-close]]:bg-transparent [&>[data-slot=dialog-close]:hover]:bg-hover"
        // The page's own heading takes focus, not the close button.
        onOpenAutoFocus={(e) => {
          e.preventDefault();
          if (!(e.target instanceof HTMLElement)) return;
          (e.target.querySelector<HTMLElement>('h1[tabindex]') ?? e.target).focus({ preventScroll: true });
        }}
        onEscapeKeyDown={(e) => {
          onEscape(e);
          // A step-by-step page (Add provider) takes Escape itself: back a step, or out of the steps.
          if (e.target instanceof Element && e.target.closest('[data-handles-escape]')) e.preventDefault();
          // Escape in a field would otherwise close the dialog and drop what was typed. The empty search box holds nothing.
          if (!e.defaultPrevented && e.target instanceof HTMLElement && e.target.matches(TYPING) && !e.target.hasAttribute('data-settings-search')) e.preventDefault();
        }}
        // Only the dimmed page closes it: a notice or a menu drawn outside the dialog does not.
        onInteractOutside={(e) => {
          const target = e.detail.originalEvent.target;
          if (e.type.includes('focus') || !(target instanceof Element) || !target.closest('[data-slot="dialog-overlay"]')) e.preventDefault();
        }}
      >
        <div className="flex h-14 shrink-0 items-center gap-2 border-b border-border px-6">
          {onBack && (
            <Button variant="ghost" size="icon-sm" className="-ml-2 min-h-touch min-w-touch" data-settings-back="" aria-label={t('common.back')} onClick={onBack}>
              <ChevronLeft aria-hidden strokeWidth={2} />
            </Button>
          )}
          <DialogTitle className="min-w-0 truncate text-base">{group ? <><span className="sr-only">{title}: </span>{group}</> : title}</DialogTitle>
          {shell && !shell.isMobile && shell.setEngineDrawerOpen && (
            <Button variant="ghost" size="sm" data-settings-engine="" className="ml-auto mr-10 min-h-9 pointer-coarse:min-h-touch" onClick={() => { onClose(); window.setTimeout(() => shell.setEngineDrawerOpen?.(true), 0); }}>
              <Cpu aria-hidden strokeWidth={1.75} /> {t('chat.engine.name')}
              <span aria-hidden className={cn('size-2 rounded-full', !stats ? 'bg-fg-subtle' : stats.up === false ? 'bg-danger' : 'bg-success')} />
            </Button>
          )}
        </div>
        {/* The viewport is the containing block of what is inside it, so nothing hidden far down stretches the dialog itself. */}
        <ScrollArea className="min-h-0 flex-1 [&>[data-slot=scroll-area-viewport]]:relative">{children}</ScrollArea>
        {/* The dialog covers the tray under the page, so a download started here is followed here. */}
        <Later fallback={null}><DownloadsTray inDialog /></Later>
      </DialogContent>
    </Dialog>
  );
}
