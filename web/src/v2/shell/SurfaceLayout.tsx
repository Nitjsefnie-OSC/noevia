import { AiBusyPill } from '../components/AiBusyPill';
import { useEffect, type ReactNode } from 'react';
import { Menu, PanelRight } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { ScrollArea } from '../components/ui/scroll-area';
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from '../components/ui/resizable';
import { Sheet, SheetContent, SheetDescription, SheetTitle } from '../components/ui/sheet';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle } from '../components/ui/drawer';
import { QuickToggles } from '../components/QuickToggles';
import { PreviewNote } from '../components/PreviewNote';
import { useShell } from './shell-context';
import '../i18n/shell';
import { useT } from '../i18n';

interface Props {
  title: ReactNode;
  /** Controls on the right of the topbar (never inside the page title, rule #413). */
  actions?: ReactNode;
  /** Centred in the topbar (the Chat / Agent segment, G1). */
  center?: ReactNode;
  inspectorTitle?: string;
  inspector?: ReactNode;
  /** Set when the page shows sample data: a note under the top bar says so. */
  preview?: ReactNode;
  /** Set when the surface manages its own scrolling panes (vault, chat). */
  bare?: boolean;
  children: ReactNode;
}

/**
 * One layout for every surface: topbar + canvas + optional inspector.
 * Desktop: the inspector is a resizable panel in the same flex row (no overlay, no z-index).
 * Tablet: a right Sheet. Mobile: a Vaul bottom Drawer.
 */
export function SurfaceLayout({ title, actions, center, inspectorTitle, inspector, preview, bare, children }: Props) {
  const t = useT();
  const { isMobile, isTablet, inspectorOpen, setInspectorOpen, openHistory, layout } = useShell();
  const desktopInspector = inspector && !isMobile && !isTablet && inspectorOpen;
  // The tab and history entry name the page; a page whose title is not plain text falls back to the base title.
  useEffect(() => {
    const base = 'noevia · v2 preview';
    document.title = typeof title === 'string' && title ? `${title} · ${base}` : base;
  }, [title]);

  const topbar = (
    <header className="proto-topbar flex h-topbar shrink-0 print:hidden items-center gap-2 border-b border-border px-3">
      {isMobile && (
        <Button variant="ghost" size="icon-sm" aria-label={t('shell.openHistory')} onClick={openHistory}>
          <Menu strokeWidth={1.75} />
        </Button>
      )}
      <div className="min-w-0 flex-1 truncate text-sm font-medium">{title}</div>
      {center && !isMobile && <div className="flex flex-1 justify-center">{center}</div>}
      <div className="flex shrink-0 items-center justify-end gap-1">
        <AiBusyPill />
        {actions}
        {layout.quickPills === 'show' && <QuickToggles />}
        {inspector && (
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label={t(inspectorOpen ? 'shell.hidePanel' : 'shell.showPanel', { name: inspectorTitle ?? t('shell.panel') })}
            aria-expanded={inspectorOpen}
            onClick={() => setInspectorOpen(!inspectorOpen)}
          >
            <PanelRight strokeWidth={1.75} />
          </Button>
        )}
      </div>
    </header>
  );

  const canvas = bare ? (
    <div className="flex min-h-0 flex-1 flex-col">{children}</div>
  ) : (
    <ScrollArea className="flex-1">{children}</ScrollArea>
  );

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col">
      {topbar}
      {preview && <PreviewNote>{preview}</PreviewNote>}
      {desktopInspector ? (
        <ResizablePanelGroup orientation="horizontal" id="noevia-inspector">
          <ResizablePanel id="canvas" minSize="40%">
            <div className="flex size-full min-h-0 flex-col">{canvas}</div>
          </ResizablePanel>
          <ResizableHandle />
          <ResizablePanel id="inspector" defaultSize="360px" minSize="320px" maxSize="520px">
            <aside aria-label={inspectorTitle} className="flex size-full print:hidden min-h-0 flex-col bg-surface">
              <div className="flex h-10 shrink-0 items-center px-4 text-sm font-medium">{inspectorTitle}</div>
              <ScrollArea className="flex-1"><div className="px-4 pb-6">{inspector}</div></ScrollArea>
            </aside>
          </ResizablePanel>
        </ResizablePanelGroup>
      ) : (
        <div className={cn('flex min-h-0 flex-1 flex-col')}>{canvas}</div>
      )}

      {inspector && isTablet && (
        <Sheet open={inspectorOpen} onOpenChange={setInspectorOpen}>
          <SheetContent side="right">
            <SheetTitle>{inspectorTitle}</SheetTitle>
            <SheetDescription>{inspectorTitle}</SheetDescription>
            <ScrollArea className="flex-1"><div className="px-4 pb-6">{inspector}</div></ScrollArea>
          </SheetContent>
        </Sheet>
      )}
      {inspector && isMobile && (
        <Drawer open={inspectorOpen} onOpenChange={setInspectorOpen}>
          <DrawerContent>
            <DrawerTitle>{inspectorTitle}</DrawerTitle>
            <DrawerDescription>{inspectorTitle}</DrawerDescription>
            <div className="min-h-0 overflow-y-auto px-4 pb-6">{inspector}</div>
          </DrawerContent>
        </Drawer>
      )}
    </div>
  );
}

/** Centred column with a max width taken from the tokens. */
export function Column({ width = 'prose', className, children }: { width?: 'prose' | 'diary' | 'page' | 'composer'; className?: string; children: ReactNode }) {
  const max = { prose: 'max-w-chat', diary: 'max-w-diary', page: 'max-w-page', composer: 'max-w-composer' }[width];
  return <div className={cn('mx-auto w-full px-4 md:px-6', max, className)}>{children}</div>;
}
