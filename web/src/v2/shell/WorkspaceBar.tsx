import { type ReactNode, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { ExternalLink, ShieldAlert, Waves } from 'lucide-react';
import { Badge } from '../components/ui/badge';
import { NoeviaMark } from '../components/NoeviaMark';
import { cn } from '../lib/utils';
import { EMBEDDED, WORKSPACES, NO_APPS_UP, probeAll, visibleWorkspaces, workspaceFromHash, type Health, type Workspace, type WorkspaceId } from '../data/workspaces';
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
    if (offeredKey === '') { setHealth((was) => (EMBEDDED.some((w) => was[w.id]) ? NO_APPS_UP : was)); setSettled(true); return undefined; }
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
        setHealth((was) => (EMBEDDED.every((w) => Boolean(was[w.id]) === Boolean(next[w.id])) ? was : next));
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
type SnapshotState = 'ok' | 'stale' | 'missing' | 'invalid';

interface SnapshotMeta {
  state: SnapshotState;
  caption: string | null;
  generatedAt: string | null;
  objectCount: number | null;
  cap: number | null;
  ageSeconds: number | null;
}

function formatAgeShort(ageSeconds: number, t: ReturnType<typeof useT>): string {
  const secs = Math.max(0, Math.floor(ageSeconds));
  if (secs < 60) return t('shell.workspaces.noviesPlace.ageJustNow');
  if (secs < 3600) return t('shell.workspaces.noviesPlace.ageMinutesAgo', { count: Math.floor(secs / 60) });
  if (secs < 86400) return t('shell.workspaces.noviesPlace.ageHoursAgo', { count: Math.floor(secs / 3600) });
  return t('shell.workspaces.noviesPlace.ageDaysAgo', { count: Math.floor(secs / 86400) });
}

function formatAgeWords(ageSeconds: number, t: ReturnType<typeof useT>): string {
  const days = Math.max(1, Math.floor(Math.max(0, ageSeconds) / 86400));
  return days === 1
    ? t('shell.workspaces.noviesPlace.ageDays.one')
    : t('shell.workspaces.noviesPlace.ageDays.other', { count: days });
}

function SandboxedWorkspaceFrame({ workspace }: { workspace: Workspace }) {
  const t = useT();
  const [meta, setMeta] = useState<SnapshotMeta | null>(null);
  const [loading, setLoading] = useState(true);
  const metaPath = `${workspace.path}meta`;

  useEffect(() => {
    let alive = true;
    let timer: number | undefined;
    const load = async () => {
      if (document.visibilityState === 'hidden') {
        timer = window.setTimeout(load, RECHECK_MS);
        return;
      }
      const ctl = new AbortController();
      const timeout = window.setTimeout(() => ctl.abort(), 4000);
      try {
        const res = await fetch(metaPath, {
          credentials: 'same-origin',
          cache: 'no-store',
          headers: { Accept: 'application/json' },
          signal: ctl.signal,
        });
        if (!alive) return;
        if (!res.ok) {
          setMeta({ state: 'invalid', caption: null, generatedAt: null, objectCount: null, cap: null, ageSeconds: null });
          return;
        }
        const data = (await res.json()) as Partial<SnapshotMeta>;
        const state: SnapshotState = data.state === 'ok' || data.state === 'stale' || data.state === 'missing' ? data.state : 'invalid';
        setMeta({
          state,
          caption: typeof data.caption === 'string' ? data.caption : null,
          generatedAt: typeof data.generatedAt === 'string' ? data.generatedAt : null,
          objectCount: typeof data.objectCount === 'number' ? data.objectCount : null,
          cap: typeof data.cap === 'number' ? data.cap : null,
          ageSeconds: typeof data.ageSeconds === 'number' ? data.ageSeconds : null,
        });
      } catch {
        if (!alive) return;
        setMeta({ state: 'invalid', caption: null, generatedAt: null, objectCount: null, cap: null, ageSeconds: null });
      } finally {
        window.clearTimeout(timeout);
        if (alive) {
          setLoading(false);
          window.clearTimeout(timer);
          timer = window.setTimeout(load, RECHECK_MS);
        }
      }
    };
    const onVisible = () => { if (document.visibilityState === 'visible') void load(); };
    void load();
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      alive = false;
      window.clearTimeout(timer);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [metaPath]);

  if (loading && !meta) {
    return (
      <div data-workspace-sandbox={workspace.id} data-snapshot-state="loading" className="flex min-h-0 flex-1 flex-col bg-bg">
        <div className="flex h-10 shrink-0 items-center border-b border-border bg-surface px-4">
          <span className="h-3 w-48 rounded bg-hover" aria-hidden="true" />
        </div>
        <div className="flex flex-1 items-center justify-center p-6 text-sm text-fg-muted">
          {t('shell.workspaces.noviesPlace.loading')}
        </div>
      </div>
    );
  }

  const state = meta?.state ?? 'invalid';
  if (state === 'missing' || state === 'invalid') {
    return (
      <div
        data-workspace-sandbox={workspace.id}
        data-snapshot-state={state}
        className="flex min-h-0 flex-1 items-center justify-center bg-bg p-6"
      >
        <div className="max-w-sm rounded-lg bg-surface p-6 text-center">
          {state === 'missing'
            ? <Waves className="mx-auto mb-2.5 size-5 text-fg-muted" strokeWidth={1.75} aria-hidden="true" />
            : <ShieldAlert className="mx-auto mb-2.5 size-5 text-warning" strokeWidth={1.75} aria-hidden="true" />}
          <p className="text-sm font-medium text-fg">{workspace.name}</p>
          <p className="mt-1.5 text-sm leading-relaxed text-fg-muted">
            {t(state === 'missing' ? 'shell.workspaces.noviesPlace.empty' : 'shell.workspaces.noviesPlace.invalid')}
          </p>
        </div>
      </div>
    );
  }

  const captionText = meta?.caption?.trim() || t('shell.workspaces.noviesPlace.captionFallback');
  const ageShort = meta?.ageSeconds != null ? formatAgeShort(meta.ageSeconds, t) : null;
  const staleLabel = state === 'stale' && meta?.ageSeconds != null
    ? t('shell.workspaces.noviesPlace.stale', { age: formatAgeWords(meta.ageSeconds, t) })
    : null;

  return (
    <div
      data-workspace-sandbox={workspace.id}
      data-snapshot-state={state}
      className="flex min-h-0 flex-1 flex-col bg-bg"
    >
      <header
        data-novies-place-caption=""
        className="flex shrink-0 flex-wrap items-center gap-x-2 gap-y-1 border-b border-border bg-surface px-4 py-2 text-xs text-fg-muted sm:flex-nowrap sm:gap-x-3"
      >
        <span className="order-1 shrink-0 font-medium text-fg">
          {t('shell.workspaces.noviesPlace.captionLabel')}<span className="hidden sm:inline">:</span>
        </span>
        <div className="order-2 ml-auto flex shrink-0 items-center gap-2 sm:order-3">
          {ageShort && <span className="whitespace-nowrap tabular-nums">{ageShort}</span>}
          {staleLabel && (
            <Badge variant="warning" data-novies-place-stale="">
              {staleLabel}
            </Badge>
          )}
        </div>
        <span
          className="order-3 basis-full line-clamp-2 text-fg/90 sm:order-2 sm:min-w-0 sm:flex-1 sm:basis-auto sm:truncate"
          title={captionText}
        >
          {captionText}
        </span>
      </header>
      <iframe
        key={`${workspace.id}:${meta?.generatedAt ?? ''}`}
        data-workspace-frame={workspace.id}
        title={t('shell.workspaces.frameTitle', { name: workspace.name })}
        src={workspace.path}
        sandbox=""
        referrerPolicy="no-referrer"
        className="min-h-0 w-full flex-1 border-0 bg-bg"
      />
    </div>
  );
}

export function WorkspaceFrame({ workspace, onKey }: { workspace: Workspace; onKey?: (e: KeyboardEvent) => void }) {
  const t = useT();
  const frame = useRef<HTMLIFrameElement>(null);
  const keyRef = useRef(onKey);
  keyRef.current = onKey;
  if (workspace.sandboxed) {
    return <SandboxedWorkspaceFrame workspace={workspace} />;
  }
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
