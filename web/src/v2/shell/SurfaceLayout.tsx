import { AiBusyPill } from '../components/AiBusyPill';
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode, type UIEvent } from 'react';
import { ChevronLeft, PanelRight, SquarePen } from 'lucide-react';
import { pageTitle } from '../lib/page-title';
import { cn } from '../lib/utils';
import { ScrollArea } from '../components/ui/scroll-area';
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from '../components/ui/resizable';
import { Sheet, SheetContent, SheetDescription, SheetTitle } from '../components/ui/sheet';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle } from '../components/ui/drawer';
import { QuickToggles } from '../components/QuickToggles';
import { PreviewNote } from '../components/PreviewNote';
import { MenuButton } from './MenuButton';
import { HeldHash } from './routes';
import { useShell } from './shell-context';
import '../i18n/common';
import '../i18n/shell';
import { useT } from '../i18n';

/** Something the shell puts at the top of a page it does not draw itself (the phone's Settings list: account, models, apps). */
export const PageLead = createContext<ReactNode>(null);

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
  /** A bare page whose own scroller (`.run-scroll`) runs on beneath the bars, as every other page does. Without it a bare page ends at them. */
  runs?: boolean;
  /** Phone: a page one level down shows "‹ label" at the start of the bar (Settings → a page). */
  back?: { label: string; onClick: () => void; testId?: string };
  /** Phone: a New chat button at the right end of the bar (an open conversation). */
  compose?: () => void;
  /** Computer: the page opens with its own large heading and has no controls of its own, so the head would only say its name twice and is not drawn. */
  ownHeading?: boolean;
  /** Phone: nothing in the bar but the page's name and its own action (a code task, whose bar holds Stop). The engine is under Settings there. */
  calm?: boolean;
  /** Computer: the column the head lines up with. The reading column (720 px) unless the page is a wide one. */
  headWidth?: 'prose' | 'page';
  children: ReactNode;
}

/**
 * Phone bar state (L31). The bar names the page, as an iOS navigation bar does: while the page's own large heading (its first h1) is on
 * screen the bar stays empty so the name is not said twice, and the name fades in once that heading has scrolled away. A page with no
 * visible heading (an open chat) shows its name at once. The hairline under the bar appears only once something has scrolled under it.
 */
function usePhoneBar(enabled: boolean) {
  const canvas = useRef<HTMLDivElement>(null);
  // Starts as "heading on screen": a page opens at its top, so the bar starts empty instead of flashing the name it is about to hide.
  const [headingVisible, setHeadingVisible] = useState(true);
  const [scrolled, setScrolled] = useState(false);
  useLayoutEffect(() => {
    if (!enabled || typeof IntersectionObserver === 'undefined') { setHeadingVisible(false); return; }
    const root = canvas.current;
    if (!root) return;
    let watched: Element | null = null;
    // Only the heading watched now counts: an entry queued for a heading that has since gone (a page swapped for the list) is stale.
    // Under the bar it is as good as scrolled away: the page runs on beneath it.
    const bar = root.querySelector<HTMLElement>('.top')?.offsetHeight ?? 0;
    const io = new IntersectionObserver((entries) => { for (const e of entries) if (e.target === watched && e.target.isConnected) setHeadingVisible(e.isIntersecting); }, { rootMargin: `-${bar}px 0px 0px 0px` });
    // The first heading that is drawn (sr-only headings name a page for screen readers only and do not count).
    const find = () => [...root.querySelectorAll('h1')].find((h) => !h.classList.contains('sr-only') && h.getClientRects().length > 0) ?? null;
    const bind = () => {
      const next = find();
      // No heading now and none before: still say so (the state starts as "heading on screen").
      if (next === watched) { if (!next) setHeadingVisible(false); return; }
      if (watched) io.unobserve(watched);
      watched = next;
      if (next) io.observe(next); else setHeadingVisible(false);
    };
    bind();
    // Pages load their parts lazily: look again when the page changes, at most once a frame.
    let frame = 0;
    const mo = new MutationObserver(() => { if (!frame) frame = requestAnimationFrame(() => { frame = 0; bind(); }); });
    mo.observe(root, { childList: true, subtree: true });
    return () => { io.disconnect(); mo.disconnect(); if (frame) cancelAnimationFrame(frame); };
  }, [enabled]);
  const onScrollCapture = useCallback((e: UIEvent<HTMLDivElement>) => {
    if (!enabled) return;
    const el = e.target as HTMLElement;
    // A sideways strip (tabs, chips) scrolling says nothing about what is under the bar.
    if (typeof el.scrollTop !== 'number' || el.scrollHeight <= el.clientHeight || el.tagName === 'TEXTAREA') return;
    setScrolled(el.scrollTop > 2);
  }, [enabled]);
  return { canvas, headingVisible, scrolled, onScrollCapture };
}

/**
 * One layout for every surface: topbar + canvas + optional inspector.
 * Desktop: the head sits on the page's own column, and the inspector is a resizable panel beside both (no overlay, no z-index).
 * Tablet: a right Sheet. Mobile: a Vaul bottom Drawer.
 */
export function SurfaceLayout({ title, actions, center, inspectorTitle, inspector, preview, bare, runs, back, compose, ownHeading, headWidth = 'prose', calm, children }: Props) {
  const t = useT();
  const { isMobile, isTablet, inspectorOpen, setInspectorOpen } = useShell();
  const bar = usePhoneBar(isMobile);
  // Null for the page you see; the address it is held at for one kept under Settings.
  const under = useContext(HeldHash) !== null;
  const pageLead = useContext(PageLead);
  const lead = under ? null : pageLead;
  const desktopInspector = inspector && !isMobile && !isTablet && inspectorOpen;
  // The tab and history entry name the page; a page whose title is not plain text falls back to the base title. A page kept under Settings waits until it is back.
  useEffect(() => {
    if (under) return;
    document.title = pageTitle(title);
  }, [title, under]);

  // Opening or closing the panel moves the page into another layout, which draws the head again: the button that was pressed keeps the focus.
  const panelButton = useRef<HTMLButtonElement>(null);
  const refocusPanelButton = useRef(false);
  useLayoutEffect(() => {
    if (!refocusPanelButton.current) return;
    refocusPanelButton.current = false;
    if (!isMobile && !isTablet) panelButton.current?.focus();
  }, [inspectorOpen, isMobile, isTablet]);

  const topbar = !isMobile && ownHeading ? null : (
    <header
      className="top print:hidden"
      data-head-width={isMobile ? undefined : headWidth}
      data-mobile={isMobile ? '' : undefined}
      data-title-shown={isMobile && !bar.headingVisible ? '' : undefined}
      data-scrolled={isMobile && (bar.scrolled || !bar.headingVisible) ? '' : undefined}
    >
      {isMobile && !back && <MenuButton />}
      {back && (
        <button type="button" className="back-btn" data-settings-back={back.testId === 'settings' ? '' : undefined} aria-label={`${t('common.back')}: ${back.label}`} onClick={back.onClick}>
          <ChevronLeft className="i" strokeWidth={2} aria-hidden />
          <span>{back.label}</span>
        </button>
      )}
      <div className="title" title={!isMobile && typeof title === 'string' ? title : undefined}>{title}</div>
      <span className="sp" />
      {center && !isMobile && <div className="row">{center}</div>}
      {isMobile && !calm && <AiBusyPill />}
      {actions}
      {inspector && (
        <button
          type="button"
          ref={panelButton}
          className="icon-btn"
          aria-label={t(inspectorOpen ? 'shell.hidePanel' : 'shell.showPanel', { name: inspectorTitle ?? t('shell.panel') })}
          aria-expanded={inspectorOpen}
          onClick={() => { refocusPanelButton.current = true; setInspectorOpen(!inspectorOpen); }}
        >
          <PanelRight className="i" strokeWidth={1.6} />
        </button>
      )}
      {isMobile && compose && (
        <button type="button" className="icon-btn" data-compose="" aria-label={t('rail.newChat')} onClick={compose}>
          <SquarePen className="i" strokeWidth={1.75} />
        </button>
      )}
      {/* Always the last thing in the bar: page buttons come and go before it, so Engine never moves. On a computer its light is on Settings in the slim menu. */}
      {isMobile && !calm && <QuickToggles />}
    </header>
  );

  const canvas = bare ? (
    <div className="run" data-bare={runs ? 'runs' : ''}>{children}</div>
  ) : (
    <div className="run"><ScrollArea className="flex-1">{lead}{children}</ScrollArea></div>
  );

  return (
    <div ref={bar.canvas} onScrollCapture={bar.onScrollCapture} className="flex min-h-0 min-w-0 flex-1 flex-col">
      {!desktopInspector && topbar}
      {preview && <PreviewNote>{preview}</PreviewNote>}
      {desktopInspector ? (
        <ResizablePanelGroup orientation="horizontal" id="noevia-inspector">
          <ResizablePanel id="canvas" minSize="40%">
            <div className="flex size-full min-h-0 flex-col">{topbar}{canvas}</div>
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
        canvas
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
  // Phone: the page starts one step under the bar (16 px), not 40: the bar already names the page once its heading scrolls away (L31).
  return <div data-column={width} className={cn('mx-auto w-full px-4 md:px-6', max, className, 'max-md:pt-4')}>{children}</div>;
}
