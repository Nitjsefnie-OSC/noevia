// Subscription sign-in in Settings > Accounts & AI (issue #334, plan 2026-12-04-subscription-signin §C, contract 2026-12-04-cli-runner-contract):
// one card per provider for the caller's own sign-ins, with Sign in / Sign out on the card, and a
// sign-in sheet with a terminal in which the server has already started the program's own login. Members and administrators see the
// same rows, each for their own account only. Behind the `cliSignIn` switch; a 404 from GET /api/cli-providers also hides the rows.
// What the terminal shows and what is typed into it go only to the terminal and to the input POST: never to logs, storage or telemetry.
import { useCallback, useEffect, useRef, useState } from 'react';
import { ExternalLink, RefreshCw, SquareTerminal } from 'lucide-react';
import {
  cancelCliLogin,
  fetchCliProviders,
  logoutCli,
  refreshCliProvider,
  resizeCliLogin,
  sendCliInput,
  signInHref,
  startCliLogin,
  streamCliLoginEvents,
  type CliApiError,
  type CliExitReason,
  type CliName,
  type CliProvider,
} from '../../shared/cli-providers-api';
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { Button, buttonVariants } from '../components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { fetchProviders } from '../../shared/api';
import { serverSupportsChatSource } from '../lib/cloud-models';
import { useFeature } from '../data/features';
import { useT, type V2Key } from '../i18n';
import '../i18n/chat';
import '../i18n/common';
import '../i18n/engine';
import '../i18n/settings';
import {
  CLI_ACCOUNT_KEY,
  CLI_TITLE_KEY,
  CLI_VIA_KEY,
  CliInputPump,
  canSignOut,
  canStartSignIn,
  cliStatusLine,
  formatTimeLeft,
} from '../lib/cli-provider-status';
import { cn } from '../lib/utils';
import { Later, lazyNamed } from '../shell/lazy';
import type { CliTerminalHandle } from './CliSignInTerminal';

const CliSignInTerminal = lazyNamed(() => import('./CliSignInTerminal'), 'CliSignInTerminal');

/** How long to wait before reopening a dropped event stream, and how many times in a row. */
const RECONNECT_MS = 1000;
const RECONNECTS = 5;
/** A cancel that the stream does not confirm within this time is shown as cancelled anyway. */
const CANCEL_CONFIRM_MS = 3000;
const BUSY_RETRIES = 3;
/** A sign-in lasts at most 10 minutes (§4); a server clock ahead of this one never shows more. */
const LOGIN_MS = 10 * 60 * 1000;

const status = (err: unknown) => (err as CliApiError | null)?.status;

/** The caller's sign-in rows: null while unread, [] when hidden (switch off, 404, or nothing to show). */
export function useCliProviders(paneOn: boolean) {
  const flag = useFeature('cliSignIn');
  const enabled = paneOn && flag.on;
  const [providers, setProviders] = useState<CliProvider[] | null>(null);
  const [hidden, setHidden] = useState(false);
  const [error, setError] = useState(false);

  const reload = useCallback(async (): Promise<CliProvider[] | null> => {
    try {
      const list = await fetchCliProviders();
      setProviders(list);
      setHidden(false);
      setError(false);
      return list;
    } catch (err: unknown) {
      if (status(err) === 404) setHidden(true);
      else setError(true);
      return null;
    }
  }, []);

  useEffect(() => {
    if (!enabled) return;
    void reload();
  }, [enabled, reload]);

  const update = useCallback((next: CliProvider) => {
    setProviders((cur) => (cur ? cur.map((p) => (p.cli === next.cli ? next : p)) : cur));
  }, []);

  const visible = enabled && !hidden;
  const loading = paneOn && (!flag.known || (visible && providers === null && !error));
  return { providers: visible ? providers ?? [] : [], visible, loading, error: visible && error, reload, update, hide: () => setHidden(true) };
}

/** The row title and subtitle from the page's own words by `cli`; the server's text only if this build does not know the cli. */
export function useCliWords() {
  const t = useT();
  return {
    title: (p: CliProvider) => (CLI_TITLE_KEY[p.cli] ? t(CLI_TITLE_KEY[p.cli]) : p.title),
    via: (p: CliProvider) => (CLI_VIA_KEY[p.cli] ? t(CLI_VIA_KEY[p.cli]) : p.via),
  };
}

const SUBSCRIPTION_CLIS: readonly CliName[] = ['claude', 'agy', 'codex'];

const PROVIDER_MONOGRAM: Partial<Record<CliName, { text: string; compact?: boolean }>> = {
  claude: { text: 'C' },
  agy: { text: 'G' },
  codex: { text: 'GPT', compact: true },
};

export function ProviderMark({ cli, signedIn }: { cli: CliName; signedIn: boolean }) {
  const mono = PROVIDER_MONOGRAM[cli];
  return (
    <span
      aria-hidden
      data-cli-mark={cli}
      className={cn(
        'flex size-10 shrink-0 items-center justify-center rounded-lg select-none',
        signedIn ? 'bg-selected text-fg' : 'bg-field text-fg-muted',
      )}
    >
      {mono ? (
        <span className={cn(mono.compact ? 'font-mono text-xs font-semibold tracking-tight' : 'font-display text-base font-semibold')}>
          {mono.text}
        </span>
      ) : (
        <SquareTerminal strokeWidth={1.75} className="size-4" />
      )}
    </span>
  );
}

function CardStatusDot({ state, dot }: { state: CliProvider['state']; dot: 'warning' | 'error' | null }) {
  const cls =
    state === 'signed_in'
      ? 'bg-success'
      : dot === 'error'
        ? 'bg-danger'
        : dot === 'warning'
          ? 'bg-warning'
          : 'bg-fg-subtle';
  return <span aria-hidden data-status-dot={state === 'signed_in' ? 'ok' : (dot ?? 'idle')} className={cn('size-2 shrink-0 rounded-full', cls)} />;
}

function fallbackProvider(cli: CliName): CliProvider {
  return {
    cli,
    title: '',
    via: '',
    installed: false,
    version: null,
    state: 'not_installed',
    plan: null,
    email: null,
    checkedAt: null,
    canSignIn: false,
    enabled: true,
    loginId: null,
  };
}

/** Big, unmistakable subscription sign-in cards for Accounts & AI:
 *  - Always shows all three subscription providers (Claude, Gemini, ChatGPT) with distinct neutral monogram marks.
 *  - One primary action per state (never Sign in + Sign out together) and plain status wording.
 *  - Moves non-subscription / terminal-only tools (e.g. Freebuff) below into a quiet "Other tools" row. */
export function CliProviderCards({
  providers,
  onProvider,
  reload,
  onGone,
  triggerSignIn = null,
  onTriggerHandled,
  only,
}: {
  /** The Providers page's detail pane shows one account at a time. */
  only?: CliName;
  providers: CliProvider[];
  onProvider: (p: CliProvider) => void;
  reload: () => Promise<CliProvider[] | null>;
  onGone: () => void;
  triggerSignIn?: CliName | null;
  onTriggerHandled?: () => void;
}) {
  const t = useT();
  const words = useCliWords();
  const [refreshingCli, setRefreshingCli] = useState<CliName | null>(null);
  const [errorByCli, setErrorByCli] = useState<Partial<Record<CliName, V2Key>>>({});
  const [revokeWarningByCli, setRevokeWarningByCli] = useState<Partial<Record<CliName, V2Key>>>({});

  const revokeWarningKey = (cli: CliName): V2Key => {
    switch (cli) {
      case 'claude': return 'ai.cli.revokeUnconfirmed.claude';
      case 'codex': return 'ai.cli.revokeUnconfirmed.codex';
      case 'agy': return 'ai.cli.revokeUnconfirmed.agy';
      default: return 'ai.cli.revokeUnconfirmed.generic';
    }
  };
  const [sheetCli, setSheetCli] = useState<CliName | null>(null);
  const [confirmOutCli, setConfirmOutCli] = useState<CliName | null>(null);
  const [signingOut, setSigningOut] = useState(false);

  // Which signed-in accounts the model picker already offers (a `<cli>-cli` provider row, listed only while chat turns are on).
  const signedIn = providers.filter((p) => p.state === 'signed_in').map((p) => p.cli).join(',');
  const [chatKinds, setChatKinds] = useState<ReadonlySet<string>>(new Set());
  const [plainChatSupported, setPlainChatSupported] = useState(false);
  useEffect(() => {
    if (!signedIn) return;
    let alive = true;
    fetchProviders()
      .then((res) => {
        if (!alive) return;
        const rows = res?.providers ?? [];
        setChatKinds(new Set(rows.map((row) => String(row.kind ?? ''))));
        setPlainChatSupported(serverSupportsChatSource(rows, null));
      })
      .catch(() => {
        if (!alive) return;
        setChatKinds(new Set());
        setPlainChatSupported(false);
      });
    return () => { alive = false; };
  }, [signedIn]);

  const byCli = new Map(providers.map((p) => [p.cli, p]));
  const primaryProviders = SUBSCRIPTION_CLIS.filter((cli) => !only || cli === only).map((cli) => byCli.get(cli) ?? fallbackProvider(cli));
  const otherProviders = providers.filter((p) => !SUBSCRIPTION_CLIS.includes(p.cli) && (!only || p.cli === only));

  useEffect(() => {
    if (!triggerSignIn) return;
    const match = byCli.get(triggerSignIn);
    if (match && CLI_ACCOUNT_KEY[match.cli] && match.installed && (match.loginId || canStartSignIn(match))) {
      setSheetCli(match.cli);
    }
    onTriggerHandled?.();
  }, [triggerSignIn, providers, onTriggerHandled]); // eslint-disable-line react-hooks/exhaustive-deps

  const fail = (cli: CliName, err: unknown, key: V2Key) => {
    if (status(err) === 404) onGone();
    else {
      const mapped: V2Key =
        status(err) === 429 || status(err) === 504
          ? 'ai.cli.sheet.busy'
          : status(err) === 503
            ? 'ai.cli.status.unavailable'
            : key;
      setErrorByCli((prev) => ({ ...prev, [cli]: mapped }));
    }
  };

  const refresh = async (p: CliProvider) => {
    setRefreshingCli(p.cli);
    setErrorByCli((prev) => ({ ...prev, [p.cli]: undefined }));
    setRevokeWarningByCli((prev) => ({ ...prev, [p.cli]: undefined }));
    try {
      onProvider(await refreshCliProvider(p.cli));
    } catch (err: unknown) {
      fail(p.cli, err, 'ai.cli.refreshFailed');
    } finally {
      setRefreshingCli(null);
    }
  };

  const signOut = async (p: CliProvider) => {
    setSigningOut(true);
    setErrorByCli((prev) => ({ ...prev, [p.cli]: undefined }));
    setRevokeWarningByCli((prev) => ({ ...prev, [p.cli]: undefined }));
    try {
      const updated = await logoutCli(p.cli);
      onProvider(updated);
      if (updated.revokeConfirmed === false) {
        setRevokeWarningByCli((prev) => ({ ...prev, [p.cli]: revokeWarningKey(p.cli) }));
      }
      setConfirmOutCli(null);
    } catch (err: unknown) {
      setConfirmOutCli(null);
      fail(p.cli, err, 'ai.cli.signOutFailed');
    } finally {
      setSigningOut(false);
    }
  };

  const statusText = (p: CliProvider) => {
    if (p.state === 'signed_in' && p.email) {
      return t('ai.cli.status.signedInAs', { email: p.email });
    }
    if (p.state === 'unknown' && p.checkedAt == null) {
      return t('ai.cli.status.notChecked');
    }
    const line = cliStatusLine(p);
    return t(line.key, line.params);
  };

  const sheetProvider = sheetCli ? byCli.get(sheetCli) ?? null : null;
  const sheetAccountKey = sheetProvider ? CLI_ACCOUNT_KEY[sheetProvider.cli] : undefined;
  const confirmProvider = confirmOutCli ? byCli.get(confirmOutCli) ?? null : null;

  return (
    <div className="flex flex-col gap-4">
      <div data-cli-cards="" role="list" aria-label={t('ai.cli.group')} className="flex flex-col gap-3">
        {primaryProviders.map((p) => {
          const line = cliStatusLine(p);
          const title = words.title(p);
          const accountKey = CLI_ACCOUNT_KEY[p.cli];
          const rowError = errorByCli[p.cli];
          const isRefreshing = refreshingCli === p.cli;
          const isReal = byCli.has(p.cli);
          const canSignInNow = Boolean(accountKey && p.installed && (p.loginId || canStartSignIn(p)));
          const isSignedIn = p.state === 'signed_in' && !p.loginId;
          const showSignIn = Boolean(canSignInNow && !isSignedIn);
          // Follow the real stored state from the status API: Sign out is offered when signed in, needing attention, or checked-but-unreadable (unknown with checkedAt != null).
          const showSignOut = Boolean(accountKey && canSignOut(p) && !p.loginId);
          // Spell out "Check again" only when there is no Sign in action to offer; otherwise keep the refresh control compact and consistent across cards.
          const labelledCheck = !showSignIn && (p.state === 'unknown' || p.state === 'not_installed') && !p.loginId;
          const check = isReal && (
            <Button
              type="button"
              size="sm"
              variant={!labelledCheck ? 'ghost' : showSignIn ? 'secondary' : 'brand'}
              data-cli-refresh=""
              className={labelledCheck ? "max-md:min-h-touch" : "max-md:min-h-touch sm:w-8 sm:px-0"}
              disabled={isRefreshing}
              aria-label={t('ai.cli.refreshNamed', { provider: title })}
              title={t('ai.cli.refreshNamed', { provider: title })}
              onClick={() => void refresh(p)}
            >
              <RefreshCw aria-hidden strokeWidth={1.75} className={cn('size-3.5', isRefreshing && 'motion-safe:animate-spin')} />
              <span className={labelledCheck ? undefined : 'sm:sr-only'}>{t('ai.cli.refresh')}</span>
            </Button>
          );

          return (
            <div
              key={p.cli}
              role="listitem"
              data-cli-card={p.cli}
              data-cli-row={p.cli}
              data-cli-detail={p.cli}
              className={cn('flex flex-col gap-3 rounded-xl bg-surface p-4', only ? 'sm:flex-col sm:items-stretch' : 'sm:flex-row sm:flex-wrap sm:items-center sm:justify-between')}
            >
              <div className={cn('flex min-w-0 items-start gap-3.5', only ? undefined : 'sm:flex-1 sm:basis-64')}>
                <ProviderMark cli={p.cli} signedIn={p.state === 'signed_in'} />
                <div className="flex min-w-0 flex-1 flex-col gap-1">
                  <div className="flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-0.5">
                    <span data-cli-title="" className="truncate text-base font-medium text-fg">{title}</span>
                    <span data-cli-via="" className="truncate text-xs text-fg-subtle">{words.via(p)}</span>
                    {p.version && <code className="shrink-0 text-xs text-fg-subtle">{p.version}</code>}
                  </div>
                  <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1 text-sm">
                    <span className="inline-flex items-center gap-1.5 font-medium text-fg-muted" aria-live="polite">
                      <CardStatusDot state={p.state} dot={line.dot} />
                      <span data-cli-status="" data-cli-detail-status="">{statusText(p)}</span>
                    </span>
                    {p.state === 'signed_in' && p.plan && p.cli !== 'agy' && (
                      <span data-cli-plan="" className="text-xs text-fg-subtle">{p.plan}</span>
                    )}
                    {p.email && (
                      // The signed-in status line already names the address, so keep this copy out of sight and out of the reader.
                      <span data-cli-email="" hidden={p.state === 'signed_in'} className="truncate text-xs text-fg-subtle">{p.email}</span>
                    )}
                  </div>
                  {p.state === 'signed_in' && p.enabled && accountKey && (
                    <p data-cli-use-next="" className="max-w-prose text-xs text-fg-muted">
                      {chatKinds.has(p.cli === 'agy' ? 'gemini-cli' : `${p.cli}-cli`)
                        ? t(plainChatSupported ? 'ai.cli.useInAnyChat' : 'ai.cli.useInProject', { account: t(accountKey) })
                        : t('ai.cli.useNext', { account: t(accountKey) })}
                    </p>
                  )}
                  {!isReal && (
                    <p id={`cli-unreported-${p.cli}`} data-cli-unreported="" className="max-w-prose text-xs text-fg-muted">
                      {t('ai.cli.unreported')}
                    </p>
                  )}
                  {p.state !== 'signed_in' && revokeWarningByCli[p.cli] && (
                    <p role="alert" data-cli-revoke-warning="" className="max-w-prose text-xs text-warning">
                      {t(revokeWarningByCli[p.cli]!)}
                    </p>
                  )}
                  {rowError && (
                    <p role="alert" data-cli-error="" className="text-xs text-danger">
                      {t(rowError)}
                    </p>
                  )}
                </div>
              </div>

              <div className={cn('flex shrink-0 flex-wrap items-center gap-2', only ? 'sm:ml-14' : 'sm:ml-auto sm:justify-end')}>
                {showSignIn && (
                  <Button
                    type="button"
                    size="sm"
                    variant="brand"
                    data-cli-signin=""
                    aria-label={t(p.loginId ? 'ai.cli.resumeNamed' : 'ai.cli.signInNamed', { provider: title })}
                    className="max-md:min-h-touch focus-visible:ring-offset-2 focus-visible:ring-offset-surface"
                    onClick={() => setSheetCli(p.cli)}
                  >
                    {t(p.loginId ? 'ai.cli.resume' : 'ai.cli.signIn')}
                  </Button>
                )}
                {labelledCheck && check}
                {only && isSignedIn && Boolean(accountKey) && p.installed && p.canSignIn && (
                  <Button
                    type="button"
                    size="sm"
                    variant="secondary"
                    data-cli-change=""
                    aria-label={t('settings.pm.changeAccountNamed', { provider: title })}
                    className="max-md:min-h-touch"
                    onClick={() => setSheetCli(p.cli)}
                  >
                    {t('settings.pm.changeAccount')}
                  </Button>
                )}
                {showSignOut && (
                  <Button
                    type="button"
                    size="sm"
                    variant="secondary"
                    data-cli-signout=""
                    aria-label={t('ai.cli.signOutNamed', { provider: title })}
                    className="max-md:min-h-touch"
                    onClick={() => setConfirmOutCli(p.cli)}
                  >
                    {t('ai.cli.signOut')}
                  </Button>
                )}
                {!labelledCheck && check}
                {!isReal && (
                  <Button
                    type="button"
                    size="sm"
                    variant="secondary"
                    disabled
                    aria-label={t('ai.cli.signInNamed', { provider: title })}
                    aria-describedby={`cli-unreported-${p.cli}`}
                    className="max-md:min-h-touch"
                  >
                    {t('ai.cli.signIn')}
                  </Button>
                )}
              </div>
            </div>
          );
        })}
      </div>

      {otherProviders.length > 0 && (
        <div data-cli-other-tools="" className="flex flex-col gap-2 pt-1">
          <h3 className="text-xs font-medium text-fg-subtle">{t('ai.accounts.otherTools')}</h3>
          <div className="divide-y divide-border overflow-hidden rounded-xl bg-surface">
            {otherProviders.map((p) => {
              const line = cliStatusLine(p);
              const title = words.title(p);
              const isRefreshing = refreshingCli === p.cli;
              return (
                <div
                  key={p.cli}
                  data-cli-row={p.cli}
                  data-cli-detail={p.cli}
                  className="flex items-center justify-between gap-3 px-4 py-2.5 text-sm"
                >
                  <div className="flex min-w-0 items-center gap-3">
                    <SquareTerminal aria-hidden strokeWidth={1.75} className="size-4 shrink-0 text-fg-subtle" />
                    <div className="flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-0.5">
                      <span data-cli-title="" className="truncate font-medium text-fg">{title}</span>
                      <span data-cli-via="" className="truncate text-xs text-fg-subtle">{words.via(p)}</span>
                      {p.version && <code className="shrink-0 text-xs text-fg-subtle">{p.version}</code>}
                      <span className="inline-flex items-center gap-1.5 text-xs text-fg-muted">
                        <CardStatusDot state={p.state} dot={line.dot} />
                        <span data-cli-status="" data-cli-detail-status="">{t(line.key, line.params)}</span>
                      </span>
                    </div>
                  </div>
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    data-cli-refresh=""
                    disabled={isRefreshing}
                    aria-label={t('ai.cli.refreshNamed', { provider: title })}
                    title={t('ai.cli.refreshNamed', { provider: title })}
                    onClick={() => void refresh(p)}
                  >
                    <RefreshCw aria-hidden strokeWidth={1.75} className={cn('size-3.5', isRefreshing && 'motion-safe:animate-spin')} />
                  </Button>
                </div>
              );
            })}
          </div>
        </div>
      )}

      {sheetProvider && sheetAccountKey && (
        <CliSignInSheet
          provider={sheetProvider}
          title={words.title(sheetProvider)}
          account={t(sheetAccountKey)}
          onClose={() => { setSheetCli(null); void reload(); }}
          onProvider={onProvider}
          reload={reload}
          onGone={() => { setSheetCli(null); onGone(); }}
        />
      )}

      <AlertDialog open={Boolean(confirmProvider)} onOpenChange={(o) => { if (!o && !signingOut) setConfirmOutCli(null); }}>
        {confirmProvider && (
          <AlertDialogContent data-cli-signout-dialog="">
            <AlertDialogHeader>
              <AlertDialogTitle>{t('ai.cli.signOutTitle', { provider: words.title(confirmProvider) })}</AlertDialogTitle>
              <AlertDialogDescription>{t('ai.cli.signOutBody')}</AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel disabled={signingOut}>{t('ai.providers.wizard.cancel')}</AlertDialogCancel>
              <AlertDialogAction
                data-cli-signout-confirm=""
                disabled={signingOut}
                onClick={(e) => { e.preventDefault(); void signOut(confirmProvider); }}
              >
                {t('ai.cli.signOut')}
              </AlertDialogAction>
            </AlertDialogFooter>
          </AlertDialogContent>
        )}
      </AlertDialog>
    </div>
  );
}

type Phase = 'starting' | 'running' | 'reconnecting' | 'ended' | 'busy' | 'failed';
type Exit = { code: number; reason: CliExitReason } | 'gone';

function exitKey(exit: Exit): V2Key {
  if (exit === 'gone') return 'ai.cli.sheet.ended';
  if (exit.reason === 'done') return exit.code === 0 ? 'ai.cli.sheet.done' : 'ai.cli.sheet.failedCode';
  if (exit.reason === 'cancelled') return 'ai.cli.sheet.cancelled';
  if (exit.reason === 'timeout') return 'ai.cli.sheet.timeout';
  return 'ai.cli.sheet.error';
}

/** The sign-in sheet. Closing it only detaches: the sign-in keeps running on the server until Cancel, its end, or the 10-minute timeout,
 *  and reopening it (or reloading the page, while the row carries `loginId`) attaches again. */
function CliSignInSheet({ provider, title, account, onClose, onProvider, reload, onGone }: {
  provider: CliProvider;
  title: string;
  account: string;
  onClose: () => void;
  onProvider: (p: CliProvider) => void;
  reload: () => Promise<CliProvider[] | null>;
  onGone: () => void;
}) {
  const t = useT();
  const cli = provider.cli;
  const [phase, setPhase] = useState<Phase>('starting');
  const [failKey, setFailKey] = useState<V2Key>('ai.cli.sheet.failed');
  const [exit, setExit] = useState<Exit | null>(null);
  const [link, setLink] = useState<string | null>(null);
  const [expiresAt, setExpiresAt] = useState<number | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const [inputFailed, setInputFailed] = useState(false);
  const [cancelling, setCancelling] = useState(false);

  const live = useRef(true);
  const loginRef = useRef<string | null>(null);
  /** The highest event sequence number seen; a resume asks for the events after it. */
  const lastSeq = useRef<number | null>(null);
  const exited = useRef(false);
  const statusSeen = useRef(false);
  const abort = useRef<AbortController | null>(null);
  const term = useRef<CliTerminalHandle | null>(null);
  /** Output that arrived before the terminal's chunk did; memory only, written to the terminal when it is ready. */
  const early = useRef<string[]>([]);
  const pump = useRef<CliInputPump | null>(null);
  const size = useRef<{ cols: number; rows: number } | null>(null);
  const timers = useRef<ReturnType<typeof setTimeout>[]>([]);
  const later = (fn: () => void, ms: number) => { timers.current.push(setTimeout(() => { if (live.current) fn(); }, ms)); };

  const write = (d: string, replay: boolean) => {
    if (replay) { early.current = []; term.current?.reset(); }
    if (term.current) term.current.write(d);
    else early.current.push(d);
  };

  const finish = (next: Exit) => {
    exited.current = true;
    pump.current?.stop();
    setExit(next);
    setPhase('ended');
    setCancelling(false);
  };

  const attach = (loginId: string, after: number | null, attempt = 0) => {
    abort.current?.abort();
    const ctrl = new AbortController();
    abort.current = ctrl;
    if (loginRef.current !== loginId) {
      loginRef.current = loginId;
      pump.current?.stop();
      pump.current = new CliInputPump((d) => sendCliInput(cli, loginId, d), () => { if (live.current) setInputFailed(true); });
      if (size.current) void resizeCliLogin(cli, loginId, size.current.cols, size.current.rows).catch(() => undefined);
    }
    setPhase(attempt > 0 ? 'reconnecting' : 'running');
    let gotData = false;
    streamCliLoginEvents(cli, loginId, after, (event, seq) => {
      if (!live.current || ctrl.signal.aborted) return;
      gotData = true;
      // Every event has its own number (§14.2): keep the highest, so a resume gets exactly the events after the last one seen.
      if (seq !== null && (lastSeq.current === null || seq > lastSeq.current)) lastSeq.current = seq;
      setPhase((p) => (p === 'reconnecting' ? 'running' : p));
      if (event.t === 'out') write(event.d, event.replay);
      else if (event.t === 'url') { const href = signInHref(event.href); if (href) setLink(href); }
      else if (event.t === 'exit') finish({ code: event.code, reason: event.reason });
      else if (event.t === 'status') { statusSeen.current = true; onProvider(event.provider); }
    }, ctrl.signal)
      .then(() => afterStream(ctrl, loginId, gotData ? 0 : attempt + 1))
      .catch((err: unknown) => afterStream(ctrl, loginId, attempt + 1, err));
  };

  /** The stream ended. After an exit, read the row if no status came. Otherwise the connection dropped: re-read the rows (§13: a
   *  sign-in survives a release, so the row says whether this login is still running), then attach again from the last event. */
  const afterStream = async (ctrl: AbortController, loginId: string, attempt: number, err?: unknown) => {
    if (!live.current || ctrl.signal.aborted) return;
    if (exited.current) {
      if (!statusSeen.current) await reload();
      return;
    }
    const list = await reload();
    if (!live.current || ctrl.signal.aborted || exited.current) return;
    const row = list?.find((p) => p.cli === cli);
    if (list && !row) { onGone(); return; }
    if (status(err) === 404 || (row && row.loginId !== loginId) || attempt > RECONNECTS) { finish('gone'); return; }
    setPhase('reconnecting');
    later(() => attach(loginId, lastSeq.current, attempt), RECONNECT_MS);
  };

  const start = async (tries = 0) => {
    setPhase('starting');
    setExit(null);
    setLink(null);
    setInputFailed(false);
    exited.current = false;
    statusSeen.current = false;
    lastSeq.current = null;
    try {
      const login = await startCliLogin(cli);
      if (!live.current) return;
      setNow(Date.now());
      setExpiresAt(login.expiresAt);
      write('', true);
      attach(login.loginId, null);
    } catch (err: unknown) {
      if (!live.current) return;
      const e = err as CliApiError;
      if (e.status === 409 && e.code === 'login_in_progress' && e.loginId) { attach(e.loginId, null); return; }
      if (e.status === 404) { onGone(); return; }
      if (e.status === 429 || e.status === 504) {
        // Wait as long as the server asks, then try again on its own a few times; after that the person decides.
        setPhase('busy');
        later(() => {
          if (tries < BUSY_RETRIES) void start(tries + 1);
          else { setFailKey('ai.cli.sheet.busy'); setPhase('failed'); }
        }, (e.retryAfter ?? 5) * 1000);
        return;
      }
      if (e.status === 409 && e.code === 'not_installed') { void reload(); setFailKey('ai.cli.status.notInstalled'); }
      else setFailKey(e.status === 503 ? 'ai.cli.status.unavailable' : 'ai.cli.sheet.failed');
      setPhase('failed');
    }
  };

  useEffect(() => {
    live.current = true;
    if (provider.loginId) attach(provider.loginId, null);
    else void start();
    return () => {
      live.current = false;
      abort.current?.abort();
      pump.current?.stop();
      for (const id of timers.current) clearTimeout(id);
      early.current = [];
    };
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  const running = phase === 'running' || phase === 'reconnecting';
  useEffect(() => {
    if (!running || expiresAt === null) return undefined;
    const id = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, [running, expiresAt]);

  const cancel = async () => {
    const loginId = loginRef.current;
    if (!loginId) return;
    setCancelling(true);
    try { await cancelCliLogin(cli, loginId); } catch { /* the stream or the row says what happened */ }
    later(() => { if (!exited.current) { abort.current?.abort(); finish({ code: -1, reason: 'cancelled' }); void reload(); } }, CANCEL_CONFIRM_MS);
  };

  const onReady = useCallback((handle: CliTerminalHandle | null) => {
    term.current = handle;
    if (handle) { for (const d of early.current) handle.write(d); early.current = []; }
  }, []);
  // codex's device-code sign-in reads nothing (the runner refuses input): typing there sends nothing and shows no error.
  const onData = useCallback((d: string) => { if (cli !== 'codex') pump.current?.push(d); }, [cli]);
  const onResize = useCallback((cols: number, rows: number) => {
    size.current = { cols, rows };
    const loginId = loginRef.current;
    if (loginId && !exited.current) void resizeCliLogin(cli, loginId, cols, rows).catch(() => undefined);
  }, [cli]);

  const ended = phase === 'ended' || phase === 'failed';
  return (
    <Dialog open onOpenChange={(o) => { if (!o) onClose(); }}>
      <DialogContent data-cli-sheet={cli} className="max-w-2xl">
        <DialogHeader>
          <DialogTitle>{t('ai.cli.sheet.title', { provider: title })}</DialogTitle>
          <DialogDescription data-cli-member>{t('ai.cli.sheet.member', { account })}</DialogDescription>
        </DialogHeader>
        <ul className="flex flex-col gap-1 text-xs text-fg-muted">
          <li>{t('ai.cli.sheet.onePerPerson')}</li>
          <li>{t('ai.cli.sheet.stored')}</li>
        </ul>
        <p className="text-sm text-fg">{t('ai.cli.sheet.hint')}</p>

        <Later>
          <CliSignInTerminal label={t('ai.cli.sheet.terminal')} onReady={onReady} onData={onData} onResize={onResize} />
        </Later>

        <div className="flex min-h-8 flex-wrap items-center gap-x-3 gap-y-2 text-sm" aria-live="polite">
          {link && !ended && (
            <a data-cli-open-page href={link} target="_blank" rel="noopener noreferrer" className={buttonVariants({ size: 'sm' })}>
              <ExternalLink aria-hidden className="size-3.5" />
              <span>{t('ai.cli.sheet.openPage')}</span>
            </a>
          )}
          {phase === 'starting' && <span data-cli-phase="starting" className="text-fg-muted">{t('ai.cli.sheet.starting')}</span>}
          {phase === 'reconnecting' && <span data-cli-phase="reconnecting" className="text-fg-muted">{t('ai.cli.sheet.reconnecting')}</span>}
          {phase === 'busy' && <span role="status" data-cli-busy className="text-fg-muted">{t('ai.cli.sheet.busy')}</span>}
          {running && expiresAt !== null && (
            <span data-cli-time-left className="tabular-nums text-fg-muted">{t('ai.cli.sheet.timeLeft', { time: formatTimeLeft(Math.min(expiresAt - now, LOGIN_MS)) })}</span>
          )}
          {phase === 'failed' && <span role="alert" data-cli-failed className="text-danger">{t(failKey)}</span>}
          {exit && (
            <span role="status" data-cli-exit={exit === 'gone' ? 'gone' : exit.reason}
              className={cn(exit !== 'gone' && exit.reason === 'done' && exit.code === 0 ? 'text-fg' : 'text-fg-muted')}>
              {t(exitKey(exit), exit !== 'gone' ? { code: String(exit.code) } : undefined)}
            </span>
          )}
          {inputFailed && !ended && <span role="alert" data-cli-input-failed className="text-danger">{t('ai.cli.sheet.inputFailed')}</span>}
        </div>

        <DialogFooter className="flex-wrap">
          {running && (
            <Button type="button" variant="secondary" data-cli-cancel disabled={cancelling} aria-busy={cancelling} onClick={() => void cancel()}>
              {t('ai.cli.sheet.cancel')}
            </Button>
          )}
          {(phase === 'failed' || phase === 'busy' || (exit && !(exit !== 'gone' && exit.reason === 'done' && exit.code === 0))) && (
            <Button type="button" variant="secondary" data-cli-retry disabled={phase === 'busy'} onClick={() => void start(BUSY_RETRIES)}>
              {t('ai.cli.sheet.retry')}
            </Button>
          )}
          <Button type="button" variant={ended ? 'default' : 'ghost'} data-cli-close onClick={onClose}>{t('common.close')}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
