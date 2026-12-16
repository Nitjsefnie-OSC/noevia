// Subscription sign-in in the AI pane (issue #334, plan 2026-12-04-subscription-signin §C, contract 2026-12-04-cli-runner-contract):
// rows in the provider list for the caller's own sign-ins, a detail with Sign in / Sign out in T3 Code's Providers anatomy, and a
// sign-in sheet with a terminal in which the server has already started the program's own login. Members and administrators see the
// same rows, each for their own account only. Behind the `cliSignIn` switch; a 404 from GET /api/cli-providers also hides the rows.
// What the terminal shows and what is typed into it go only to the terminal and to the input POST: never to logs, storage or telemetry.
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { CircleUserRound, ExternalLink, RefreshCw, SquareTerminal, type LucideIcon } from 'lucide-react';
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
import { useFeature } from '../data/features';
import { useT, type V2Key } from '../i18n';
import '../i18n/common';
import '../i18n/engine';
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

const ICON: Record<CliName, LucideIcon> = { claude: CircleUserRound, agy: CircleUserRound, freebuff: SquareTerminal, codex: CircleUserRound };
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

function StatusDot({ dot }: { dot: 'warning' | 'error' | null }) {
  if (!dot) return null;
  return <span aria-hidden data-status-dot={dot} className={cn('size-2 shrink-0 rounded-full', dot === 'error' ? 'bg-danger' : 'bg-warning')} />;
}

/** The row title and subtitle from the page's own words by `cli`; the server's text only if this build does not know the cli. */
function useCliWords() {
  const t = useT();
  return {
    title: (p: CliProvider) => (CLI_TITLE_KEY[p.cli] ? t(CLI_TITLE_KEY[p.cli]) : p.title),
    via: (p: CliProvider) => (CLI_VIA_KEY[p.cli] ? t(CLI_VIA_KEY[p.cli]) : p.via),
  };
}

export function CliProviderRows({ providers, selected, onSelect }: { providers: CliProvider[]; selected: CliName | null; onSelect: (cli: CliName) => void }) {
  const t = useT();
  const words = useCliWords();
  if (providers.length === 0) return null;
  return (
    <div data-cli-rows="" role="group" aria-labelledby="ai-cli-group" className="divide-y divide-border">
      <h3 id="ai-cli-group" className="px-3 pt-3 pb-1 text-xs font-medium text-fg-subtle">{t('ai.cli.group')}</h3>
      {providers.map((p) => {
        const Icon = ICON[p.cli];
        const line = cliStatusLine(p);
        const title = words.title(p);
        return (
          <button
            key={p.cli}
            type="button"
            data-cli-row={p.cli}
            aria-label={t('ai.providers.selectAria', { provider: title })}
            aria-pressed={selected === p.cli}
            onClick={() => onSelect(p.cli)}
            className={cn(
              'flex w-full cursor-pointer items-start gap-3 px-3 py-3 text-left transition-colors duration-instant outline-none hover:bg-hover focus-visible:bg-hover',
              selected === p.cli && 'bg-selected',
            )}
          >
            <Icon aria-hidden strokeWidth={1.75} className="mt-0.5 size-4 shrink-0 text-fg-muted" />
            <span className="min-w-0 flex-1">
              <span className="flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-0.5">
                <span data-cli-title className="truncate text-sm font-medium text-fg">{title}</span>
                <span data-cli-via className="truncate text-xs text-fg-subtle">{words.via(p)}</span>
                {p.version && <code className="shrink-0 text-xs text-fg-subtle">{p.version}</code>}
              </span>
              <span className="mt-1 flex items-center gap-1.5 text-xs text-fg-muted">
                <StatusDot dot={line.dot} />
                <span data-cli-status className="line-clamp-2">{t(line.key, line.params)}</span>
              </span>
            </span>
          </button>
        );
      })}
    </div>
  );
}

function Row({ title, children }: { title: string; children: ReactNode }) {
  return (
    <>
      <dt className="text-xs font-medium text-fg-subtle sm:pt-2">{title}</dt>
      <dd className="flex min-w-0 flex-col gap-1.5">{children}</dd>
    </>
  );
}


const SUBSCRIPTION_CLIS: readonly CliName[] = ['claude', 'agy', 'codex'];

const PROVIDER_MONOGRAM: Partial<Record<CliName, { text: string; compact?: boolean }>> = {
  claude: { text: 'C' },
  agy: { text: 'G' },
  codex: { text: 'GPT', compact: true },
};

function ProviderMark({ cli, signedIn }: { cli: CliName; signedIn: boolean }) {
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
}: {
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
  const [sheetCli, setSheetCli] = useState<CliName | null>(null);
  const [confirmOutCli, setConfirmOutCli] = useState<CliName | null>(null);
  const [signingOut, setSigningOut] = useState(false);

  const byCli = new Map(providers.map((p) => [p.cli, p]));
  const primaryProviders = SUBSCRIPTION_CLIS.map((cli) => byCli.get(cli) ?? fallbackProvider(cli));
  const otherProviders = providers.filter((p) => !SUBSCRIPTION_CLIS.includes(p.cli));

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
    try {
      onProvider(await logoutCli(p.cli));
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
    if (p.state === 'unknown') {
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
          // Nothing to sign in or out of yet, so "Check again" is the one labelled action.
          const needsCheck = isReal && (p.state === 'unknown' || p.state === 'not_installed') && !p.loginId;
          const isSignedIn = p.state === 'signed_in' && !p.loginId;
          const showSignOut = Boolean(accountKey && p.installed && isSignedIn && canSignOut(p));
          const showSignIn = Boolean(canSignInNow && !isSignedIn);

          return (
            <div
              key={p.cli}
              role="listitem"
              data-cli-card={p.cli}
              data-cli-row={p.cli}
              data-cli-detail={p.cli}
              className="flex flex-col gap-3 rounded-xl bg-surface p-4 sm:flex-row sm:items-center sm:justify-between"
            >
              <div className="flex min-w-0 items-start gap-3.5">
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
                  {p.state === 'signed_in' && accountKey && (
                    <p data-cli-use-next="" className="max-w-prose text-xs text-fg-muted">
                      {t('ai.cli.useNext', { account: t(accountKey) })}
                    </p>
                  )}
                  {rowError && (
                    <p role="alert" data-cli-error="" className="text-xs text-danger">
                      {t(rowError)}
                    </p>
                  )}
                </div>
              </div>

              <div className="flex shrink-0 flex-wrap items-center gap-2 sm:justify-end">
                {needsCheck ? (
                  <>
                    <Button
                      type="button"
                      size="sm"
                      variant="brand"
                      data-cli-refresh=""
                      aria-label={t('ai.cli.refreshNamed', { provider: title })}
                      className="max-md:min-h-touch"
                      disabled={isRefreshing || !isReal}
                      onClick={() => void refresh(p)}
                    >
                      <RefreshCw aria-hidden strokeWidth={1.75} className={cn('size-3.5', isRefreshing && 'animate-spin')} />
                      <span>{t('ai.cli.refresh')}</span>
                    </Button>
                    {showSignIn && (
                      <Button
                        type="button"
                        size="sm"
                        variant="secondary"
                        data-cli-signin=""
                        aria-label={t('ai.cli.signInNamed', { provider: title })}
                        className="max-md:min-h-touch"
                        onClick={() => setSheetCli(p.cli)}
                      >
                        {t('ai.cli.signIn')}
                      </Button>
                    )}
                  </>
                ) : (
                  <>
                    {showSignIn && (
                      <Button
                        type="button"
                        size="sm"
                        variant="brand"
                        data-cli-signin=""
                        aria-label={t(p.loginId ? 'ai.cli.resumeNamed' : 'ai.cli.signInNamed', { provider: title })}
                        className="max-md:min-h-touch"
                        onClick={() => setSheetCli(p.cli)}
                      >
                        {t(p.loginId ? 'ai.cli.resume' : 'ai.cli.signIn')}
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
                    {isReal && (
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        data-cli-refresh=""
                        className="max-md:min-h-touch"
                        disabled={isRefreshing}
                        aria-label={t('ai.cli.refreshNamed', { provider: title })}
                        onClick={() => void refresh(p)}
                      >
                        <RefreshCw aria-hidden strokeWidth={1.75} className={cn('size-3.5', isRefreshing && 'animate-spin')} />
                        <span className="sm:sr-only">{t('ai.cli.refresh')}</span>
                      </Button>
                    )}
                  </>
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
                    onClick={() => void refresh(p)}
                  >
                    <RefreshCw aria-hidden strokeWidth={1.75} className={cn('size-3.5', isRefreshing && 'animate-spin')} />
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

export function CliProviderDetail({ provider, onProvider, reload, onGone }: {
  provider: CliProvider;
  onProvider: (p: CliProvider) => void;
  reload: () => Promise<CliProvider[] | null>;
  onGone: () => void;
}) {
  const t = useT();
  const words = useCliWords();
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState<V2Key | null>(null);
  const [sheetOpen, setSheetOpen] = useState(false);
  const [confirmOut, setConfirmOut] = useState(false);
  const [signingOut, setSigningOut] = useState(false);
  const Icon = ICON[provider.cli];
  const line = cliStatusLine(provider);
  const title = words.title(provider);

  useEffect(() => { setError(null); setSheetOpen(false); setConfirmOut(false); }, [provider.cli]);

  const fail = (err: unknown, key: V2Key) => {
    if (status(err) === 404) onGone();
    else setError(status(err) === 429 || status(err) === 504 ? 'ai.cli.sheet.busy' : status(err) === 503 ? 'ai.cli.status.unavailable' : key);
  };

  const refresh = async () => {
    setRefreshing(true);
    setError(null);
    try { onProvider(await refreshCliProvider(provider.cli)); } catch (err: unknown) { fail(err, 'ai.cli.refreshFailed'); } finally { setRefreshing(false); }
  };

  const signOut = async () => {
    setSigningOut(true);
    setError(null);
    try {
      onProvider(await logoutCli(provider.cli));
      setConfirmOut(false);
    } catch (err: unknown) {
      fail(err, 'ai.cli.signOutFailed');
      setConfirmOut(false);
    } finally {
      setSigningOut(false);
    }
  };

  const accountKey = CLI_ACCOUNT_KEY[provider.cli];
  return (
    <div data-cli-detail={provider.cli} className="flex flex-col gap-5 p-4 sm:p-6">
      <header className="flex flex-wrap items-center justify-between gap-2 border-b border-border pb-4">
        <div className="flex min-w-0 items-center gap-2.5">
          <Icon aria-hidden strokeWidth={1.75} className="size-5 shrink-0 text-fg-muted" />
          <div className="min-w-0">
            <h3 className="flex min-w-0 items-baseline gap-2 text-base font-medium text-fg">
              <span className="truncate" data-provider-title>{title}</span>
              {provider.version && <code className="shrink-0 text-xs font-normal text-fg-subtle">{provider.version}</code>}
            </h3>
            <p className="text-xs text-fg-subtle">{words.via(provider)}</p>
          </div>
        </div>
        <Button type="button" size="sm" variant="ghost" data-cli-refresh disabled={refreshing} aria-busy={refreshing} onClick={() => void refresh()}>
          <RefreshCw aria-hidden className={cn('size-3.5', refreshing && 'animate-spin')} />
          <span>{t('ai.cli.refresh')}</span>
        </Button>
      </header>

      {error && <p role="alert" data-cli-error className="text-sm text-danger">{t(error)}</p>}

      <dl className="grid grid-cols-1 gap-3 text-sm sm:grid-cols-label-value sm:gap-x-6 sm:gap-y-4">
        <Row title={t('ai.providers.statusLabel')}>
          <span className="flex items-center gap-2 font-medium text-fg" aria-live="polite">
            <StatusDot dot={line.dot} />
            <span data-cli-detail-status>{t(line.key, line.params)}</span>
          </span>
        </Row>
        {provider.email && (
          <Row title={t('ai.cli.account')}>
            <span data-cli-email className="text-sm text-fg sm:pt-1.5">{provider.email}</span>
          </Row>
        )}
      </dl>
      {provider.state === 'signed_in' && accountKey && (
        // Plain words instead of a dead button: chats with this account are the next slice (owner 2026-12-15).
        <p data-cli-use-next className="max-w-prose text-xs text-fg-muted">{t('ai.cli.useNext', { account: t(accountKey) })}</p>
      )}

      {accountKey && provider.installed && (
        <section aria-labelledby="ai-cli-setup" className="flex flex-col gap-3 border-t border-border pt-4">
          <h4 id="ai-cli-setup" className="text-xs font-medium text-fg-subtle">{t('ai.cli.setup')}</h4>
          <p className="max-w-prose text-xs text-fg-muted">{t('ai.cli.sheet.member', { account: t(accountKey) })}</p>
          <div className="flex flex-wrap items-center gap-2">
            {(provider.loginId || canStartSignIn(provider)) && (
              <Button type="button" size="sm" data-cli-signin onClick={() => setSheetOpen(true)}>
                {t(provider.loginId ? 'ai.cli.resume' : 'ai.cli.signIn')}
              </Button>
            )}
            {canSignOut(provider) && !provider.loginId && (
              <Button type="button" size="sm" variant="secondary" data-cli-signout onClick={() => setConfirmOut(true)}>
                {t('ai.cli.signOut')}
              </Button>
            )}
          </div>
        </section>
      )}

      {sheetOpen && accountKey && (
        <CliSignInSheet
          provider={provider}
          title={title}
          account={t(accountKey)}
          onClose={() => { setSheetOpen(false); void reload(); }}
          onProvider={onProvider}
          reload={reload}
          onGone={onGone}
        />
      )}

      <AlertDialog open={confirmOut} onOpenChange={(o) => { if (!signingOut) setConfirmOut(o); }}>
        <AlertDialogContent data-cli-signout-dialog>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('ai.cli.signOutTitle', { provider: title })}</AlertDialogTitle>
            <AlertDialogDescription>{t('ai.cli.signOutBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={signingOut}>{t('ai.providers.wizard.cancel')}</AlertDialogCancel>
            <AlertDialogAction data-cli-signout-confirm disabled={signingOut} onClick={(e) => { e.preventDefault(); void signOut(); }}>
              {t('ai.cli.signOut')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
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
      <DialogContent data-cli-sheet={cli} className="max-h-sheet max-w-2xl overflow-y-auto">
        <DialogHeader>
          <DialogTitle className="pr-8">{t('ai.cli.sheet.title', { provider: title })}</DialogTitle>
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
