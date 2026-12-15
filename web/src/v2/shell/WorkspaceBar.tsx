import { type ReactNode, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { ExternalLink } from 'lucide-react';
import { NoeviaMark } from '../components/NoeviaMark';
import { cn } from '../lib/utils';
import { WORKSPACES, NO_APPS_UP, probeAll, visibleWorkspaces, workspaceFromHash, type Health, type Workspace, type WorkspaceId } from '../data/workspaces';
import { useT } from '../i18n';
import '../i18n/shell';

/** How often the apps are asked again whether they are up. A hidden tab asks nothing; coming back to the tab asks straight away. */
const RECHECK_MS = 60_000;

/** Which apps answer through the person's session right now. Starts with none (nothing is shown that has not answered), then asks once, again every minute
 *  while the tab is in view, and whenever the tab comes back. An answer that arrives after the shell is gone is dropped. */
export function useWorkspaceHealth(
  probe: (offered: readonly WorkspaceId[] | undefined) => Promise<Health> = (offered) => probeAll(undefined, undefined, offered),
  offered?: readonly WorkspaceId[] | null,
): { health: Health; settled: boolean } {
  const [health, setHealth] = useState<Health>(NO_APPS_UP);
  const [settled, setSettled] = useState(false);
  const probeRef = useRef(probe);
  probeRef.current = probe;
  // `undefined`: ask about every app (callers that know no better); `null`: the server has not said yet, so nothing is asked; a list: only those.
  const offeredRef = useRef(offered);
  offeredRef.current = offered;
  const offeredKey = offered === undefined ? '*' : offered === null ? '?' : offered.join(',');
  useEffect(() => {
    if (offeredKey === '?') return undefined;
    if (offeredKey === '') { setHealth((was) => (was.hermes || was.n8n ? NO_APPS_UP : was)); setSettled(true); return undefined; }
    let alive = true;
    let running = false;
    let timer: number | undefined;
    // One check at a time and one timer: coming back to the tab during a check does not start a second, so a slow older answer can never land after a newer one.
    const look = async () => {
      if (running) return;
      window.clearTimeout(timer);
      if (document.visibilityState === 'hidden') { timer = window.setTimeout(look, RECHECK_MS); return; }
      running = true;
      try {
        const next = await probeRef.current(offeredRef.current ?? undefined);
        if (!alive) return;
        setHealth((was) => (was.hermes === next.hermes && was.n8n === next.n8n ? was : next));
        setSettled(true);
      } finally {
        running = false;
        if (alive) { window.clearTimeout(timer); timer = window.setTimeout(look, RECHECK_MS); }
      }
    };
    const onVisible = () => { if (document.visibilityState === 'visible') void look(); };
    void look();
    document.addEventListener('visibilitychange', onVisible);
    return () => { alive = false; window.clearTimeout(timer); document.removeEventListener('visibilitychange', onVisible); };
  }, [offeredKey]);
  return { health, settled };
}

/** The app the address names (`#/workspace/hermes`), or null on every ordinary Noevia address. */
export function useActiveWorkspace(): Exclude<WorkspaceId, 'noevia'> | null {
  return useSyncExternalStore(
    (onChange) => { window.addEventListener('hashchange', onChange); return () => window.removeEventListener('hashchange', onChange); },
    () => workspaceFromHash(window.location.hash),
    () => null,
  );
}

/**
 * The mode switch stands alone unless at least one embedded workspace answers its health check. `active` is the open workspace; `onPick` opens one (Noevia means "back to where I was").
 * Alt + 1/2/3 does the same from the keyboard (AppShell). The link on the right opens the app on its own page, for when it needs the whole window.
 */
export function WorkspaceBar({ health, active, onPick, isMobile, modeSwitch, right, homeHref = '#/agents' }: { modeSwitch?: ReactNode; right?: ReactNode; health: Health; active: WorkspaceId; onPick: (id: WorkspaceId) => void; isMobile: boolean; homeHref?: string }) {
  const t = useT();
  const tabs = visibleWorkspaces(health);
  if (!tabs.length && !modeSwitch) return null;
  const current = WORKSPACES.find((w) => w.id === active) ?? WORKSPACES[0];
  return (
    <div data-workspace-bar={tabs.length ? '' : undefined} className={modeSwitch ? 'mode-header' : 'flex shrink-0 items-center gap-2 border-b border-border bg-surface px-2'}>
      {!!tabs.length && <nav aria-label={t('shell.workspaces.label')} className={cn('flex items-center gap-0.5 py-1', isMobile ? 'min-h-touch' : 'h-10')}>
        {tabs.map((w) => {
          const cls = cn(
            'inline-flex h-8 items-center rounded-md px-3 text-sm font-medium transition-colors duration-150 outline-none focus-visible:ring-2 focus-visible:ring-ring',
            isMobile && 'min-h-touch min-w-touch justify-center',
            active === w.id ? 'bg-hover text-fg' : 'text-fg-muted hover:bg-hover hover:text-fg',
          );
          if (w.id === 'noevia') {
            return (
              <a
                key={w.id}
                href={homeHref}
                data-workspace={w.id}
                data-brand-home=""
                aria-label={t('shell.nav.homeLink')}
                aria-current={active === w.id ? 'page' : undefined}
                title={`${w.name} (Alt+${w.key})`}
                onClick={(e) => {
                  // Middle-click / modifier-click always opens home in a new tab; plain click returns from an embedded app, or navigates home when already in Noevia.
                  if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return;
                  if (active !== 'noevia') { e.preventDefault(); onPick(w.id); }
                }}
                className={cn(cls, 'no-underline')}
              >
                {modeSwitch ? (
                  <><NoeviaMark className="workspace-mark" /><span className="workspace-name">noevia</span></>
                ) : w.name}
              </a>
            );
          }
          return (
            <button
              key={w.id}
              type="button"
              data-workspace={w.id}
              aria-current={active === w.id ? 'page' : undefined}
              title={`${w.name} (Alt+${w.key})`}
              onClick={() => onPick(w.id)}
              className={cls}
            >
              {w.name}
            </button>
          );
        })}
      </nav>}
      {modeSwitch}
      {((!!tabs.length && current.id !== 'noevia') || right) && (
        <div data-workspace-right="" className="ml-auto flex items-center justify-end gap-2">
          {!!tabs.length && current.id !== 'noevia' && (
            <a
              data-workspace-new-tab
              href={current.path}
              target="_blank"
              rel="noopener"
              title={t('shell.workspaces.newTab')}
              aria-label={t('shell.workspaces.newTab')}
              className="inline-flex h-8 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-md px-2 text-xs text-fg-muted hover:bg-hover hover:text-fg"
            >
              <ExternalLink className="size-3.5 shrink-0" strokeWidth={1.75} />
              <span className={cn('workspace-new-tab-label', isMobile && 'sr-only')}>{t('shell.workspaces.newTab')}</span>
            </a>
          )}
          {right}
        </div>
      )}
    </div>
  );
}

/** An app inside the shell, on its own same-origin subpath (the gateway allows framing by Noevia only). It fills the page.
 *  The frame is deliberately NOT sandboxed: the apps need their own scripts, storage and cookies, and a sandbox that allows them is no sandbox. They run with
 *  Noevia's origin, so the gateway must serve only apps the owner trusts, with their own cookie path and a strict CSP (deployment contract, rs#1040 R1-R3).
 *  A key pressed inside the app never reaches the shell's window, so the shell's shortcut handler is attached to the frame's window as well (same origin). */
export function WorkspaceFrame({ workspace, onKey }: { workspace: Workspace; onKey?: (e: KeyboardEvent) => void }) {
  const t = useT();
  const frame = useRef<HTMLIFrameElement>(null);
  const keyRef = useRef(onKey);
  keyRef.current = onKey;
  return (
    <iframe
      key={workspace.id}
      data-workspace-frame={workspace.id}
      title={t('shell.workspaces.frameTitle', { name: workspace.name })}
      src={workspace.path}
      referrerPolicy="same-origin"
      ref={frame}
      onLoad={() => {
        // Each page the app loads is a new window; the handler reads the current shell state through a ref.
        try { frame.current?.contentWindow?.addEventListener('keydown', (e) => keyRef.current?.(e)); } catch { /* not ours to read */ }
      }}
      className="min-h-0 w-full flex-1 border-0 bg-bg"
    />
  );
}
