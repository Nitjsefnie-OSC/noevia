import { useCallback, useEffect, useRef, useState } from 'react';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import {
  clearDiaryTaint,
  fetchDiaryBridgeStatus,
  type ClearTaintErrorCode,
  type DiaryBridgeStatus,
  type TaintedTokenStatus,
} from '../data/diary-bridge-api';
import { Confirm } from './DevicesPane';
import { Section } from './settings-ui';
import '../i18n/common';
import '../i18n/account';
import { useT } from '../i18n';
import { formatDateTime } from '../i18n/format';

// Owner-only Diary read lock panel rendered at the top of Settings > Service tokens.
// Shows the active lock mode (whole-account vs per-token), any locked service-token consumers,
// remaining cooldown time, and explicit owner-confirmed Clear actions after the cooldown floor.
// Never renders token secrets, raw session IDs, or Diary content.

const MINUTE_MS = 60 * 1000;

export function formatRemaining(ms: number): string {
  const safe = Math.max(0, Math.ceil(ms / MINUTE_MS));
  const hours = Math.floor(safe / 60);
  const mins = safe % 60;
  if (hours > 0 && mins > 0) return `${hours}h ${mins}m`;
  if (hours > 0) return `${hours}h`;
  return `${Math.max(1, mins)}m`;
}

function shortTokenId(tokenId: string): string {
  return `${tokenId.slice(0, 8)}…`;
}

type ConfirmTarget =
  | { kind: 'token'; token: TaintedTokenStatus }
  | { kind: 'account' };

export function DiaryTaintStatus({
  onLockedTokensChange,
  onStatusLoaded,
}: {
  onLockedTokensChange?: (ids: Set<string>) => void;
  onStatusLoaded?: (status: DiaryBridgeStatus | null) => void;
}) {
  const t = useT();
  const [status, setStatus] = useState<DiaryBridgeStatus | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const [loadError, setLoadError] = useState(false);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<{ ok: boolean; text: string } | null>(null);
  const [confirmTarget, setConfirmTarget] = useState<ConfirmTarget | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const asked = useRef(0);

  const load = useCallback(async () => {
    const mine = ++asked.current;
    try {
      const next = await fetchDiaryBridgeStatus();
      if (mine !== asked.current) return;
      if (next === null) {
        setStatus(null);
        setUnavailable(true);
        setLoadError(false);
        onLockedTokensChange?.(new Set());
        onStatusLoaded?.(null);
        return;
      }
      setStatus(next);
      setUnavailable(false);
      setLoadError(false);
      setNowMs(Date.now());
      const ids = new Set(next.taintedTokens.filter((x) => x.tainted).map((x) => x.tokenId));
      onLockedTokensChange?.(ids);
      onStatusLoaded?.(next);
    } catch {
      if (mine !== asked.current) return;
      setLoadError(true);
      onLockedTokensChange?.(new Set());
      onStatusLoaded?.(null);
    }
  }, [onLockedTokensChange, onStatusLoaded]);

  useEffect(() => {
    void load();
    return () => {
      asked.current += 1;
    };
  }, [load]);

  // Update countdown label at most once per minute (avoids per-second aria-live spam).
  useEffect(() => {
    if (!status?.diaryTainted) return;
    const id = window.setInterval(() => setNowMs(Date.now()), MINUTE_MS);
    return () => window.clearInterval(id);
  }, [status?.diaryTainted]);

  const errorMessage = (code: ClearTaintErrorCode | undefined, minClearAtMs?: number) => {
    switch (code) {
      case 'taint_clear_too_early':
        return minClearAtMs
          ? t('account.diaryLock.errTooEarly', { when: formatDateTime(minClearAtMs) })
          : t('account.diaryLock.errTooEarlyGeneric');
      case 'active_grants_present':
        return t('account.diaryLock.errActiveGrants');
      case 'account_taint_active':
        return t('account.diaryLock.errAccountActive');
      case 'taint_store_corrupt':
        return t('account.diaryLock.corruptBody');
      default:
        return t('account.diaryLock.errGeneric');
    }
  };

  const runClear = async (target: ConfirmTarget) => {
    setConfirmTarget(null);
    if (busy) return;
    setBusy(true);
    setNotice(null);
    try {
      const result = await clearDiaryTaint(target.kind === 'token' ? target.token.tokenId : undefined);
      if (result.ok) {
        setNotice({
          ok: true,
          text:
            target.kind === 'token'
              ? t('account.diaryLock.clearedToken', { label: target.token.label })
              : t('account.diaryLock.clearedAccount'),
        });
        await load();
      } else {
        setNotice({
          ok: false,
          text: errorMessage(result.errorCode, result.minClearAtMs),
        });
        await load();
      }
    } catch {
      setNotice({ ok: false, text: t('account.diaryLock.errGeneric') });
    } finally {
      setBusy(false);
    }
  };

  if (unavailable) return null;

  if (loadError) {
    return (
      <Section title={t('account.diaryLock.title')}>
        <div
          role="alert"
          data-diary-lock-state="load-error"
          className="flex flex-wrap items-center justify-between gap-3 rounded-lg bg-surface p-3"
        >
          <p className="min-w-0 flex-1 text-xs text-fg-muted">{t('account.diaryLock.loadFailed')}</p>
          <Button type="button" size="sm" variant="outline" onClick={() => void load()}>
            {t('account.diaryLock.retry')}
          </Button>
        </div>
      </Section>
    );
  }

  if (!status) return null;
  // With both deployment switches off the page looks as it did before this panel existed.
  if (status.taintScopeMode === 'account' && !status.persistentGrantEnabled) return null;

  const modeLabel =
    status.taintScopeMode === 'token'
      ? t('account.diaryLock.modePerToken')
      : t('account.diaryLock.modeWholeAccount');

  // State 5: Corrupt taint file (fail-closed, NO Clear button).
  if (status.taintStoreCorrupt) {
    return (
      <Section title={t('account.diaryLock.title')}>
        <div
          role="alert"
          data-diary-lock-state="corrupt"
          className="flex flex-col gap-1.5 rounded-lg bg-danger/10 p-3.5"
        >
          <div className="flex flex-wrap items-center gap-2">
            <Badge variant="destructive">{t('account.diaryLock.badgeCorrupt')}</Badge>
            <span className="text-sm font-medium text-fg">{t('account.diaryLock.corruptTitle')}</span>
          </div>
          <p className="text-xs leading-relaxed text-fg-muted">{t('account.diaryLock.corruptBody')}</p>
        </div>
      </Section>
    );
  }

  // State 1: Clean / unlocked.
  if (!status.diaryTainted) {
    return (
      <Section title={t('account.diaryLock.title')}>
        <div
          role="status"
          aria-live="polite"
          data-diary-lock-state="clean"
          className="flex flex-col gap-1.5 rounded-lg bg-surface p-3.5"
        >
          <div className="flex flex-wrap items-center gap-2">
            <Badge variant="outline">{t('account.diaryLock.badgeNone')}</Badge>
            <span className="text-sm font-medium text-fg">{t('account.diaryLock.cleanSummary')}</span>
          </div>
          <p className="text-xs text-fg-subtle">
            {t('account.diaryLock.modeLine', { mode: modeLabel, hours: String(status.taintMinClearHours) })}
          </p>
          {notice && (
            <p
              role="status"
              aria-live="polite"
              className={notice.ok ? 'text-xs text-fg-muted' : 'text-xs text-danger'}
            >
              {notice.text}
            </p>
          )}
        </div>
      </Section>
    );
  }

  // State 4: Whole-account locked (default mode, migrated v3, or active accountTaint).
  if (status.accountTainted || status.taintScopeMode === 'account') {
    const floorMs = status.taintMinClearAtMs ?? 0;
    const remainingMs = Math.max(0, floorMs - nowMs);
    const waiting = floorMs > 0 && remainingMs > 0;
    // In per-token mode an old whole-account lock can be cleared while a grant is active: the
    // token with the grant keeps its own lock.
    const blockedByGrants = status.taintScopeMode === 'account' && status.activeGrantCount > 0;
    const canClear = !waiting && !blockedByGrants && !busy;
    return (
      <Section title={t('account.diaryLock.title')}>
        <div
          role="status"
          aria-live="polite"
          data-diary-lock-state="account-locked"
          className="flex flex-col gap-3 rounded-lg bg-warning/10 p-3.5"
        >
          <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
            <div className="flex min-w-0 flex-1 flex-col gap-1">
              <div className="flex flex-wrap items-center gap-2">
                <Badge variant="warning">{t('account.diaryLock.badgeWholeAccount')}</Badge>
                <span className="text-sm font-medium text-fg">{t('account.diaryLock.accountLockedTitle')}</span>
              </div>
              <p className="text-xs leading-relaxed text-fg-muted">
                {t('account.diaryLock.accountLockedBody', { hours: String(status.taintMinClearHours) })}
              </p>
              {status.taintLastReadAtMs !== null && (
                <p className="tabular-nums text-xs text-fg-subtle">
                  {t('account.diaryLock.lastReadLine', { when: formatDateTime(status.taintLastReadAtMs) })}
                </p>
              )}
              {floorMs > 0 && (
                <p id="diary-lock-account-helper" className="tabular-nums text-xs text-fg-subtle">
                  {waiting
                    ? t('account.diaryLock.cooldownActive', {
                        when: formatDateTime(floorMs),
                        remaining: formatRemaining(remainingMs),
                      })
                    : t('account.diaryLock.readyToClear', { hours: String(status.taintMinClearHours) })}
                </p>
              )}
              {blockedByGrants && (
                <p className="text-xs text-fg-subtle">{t('account.diaryLock.activeGrantHelper')}</p>
              )}
            </div>
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={!canClear}
              aria-describedby={floorMs > 0 ? 'diary-lock-account-helper' : undefined}
              data-diary-lock-clear-account=""
              className="w-full shrink-0 sm:w-auto"
              onClick={() => setConfirmTarget({ kind: 'account' })}
            >
              {t('account.diaryLock.clearAccountButton')}
            </Button>
          </div>
          {notice && (
            <p role="alert" className={notice.ok ? 'text-xs text-fg-muted' : 'text-xs text-danger'}>
              {notice.text}
            </p>
          )}
        </div>
        <Confirm
          open={confirmTarget?.kind === 'account'}
          title={t('account.diaryLock.confirmAccountTitle')}
          body={t('account.diaryLock.confirmAccountBody')}
          action={t('account.diaryLock.clearAccountButton')}
          onConfirm={() => {
            if (confirmTarget) void runClear(confirmTarget);
          }}
          onClose={() => setConfirmTarget(null)}
        />
      </Section>
    );
  }

  // States 2, 3, 6: Per-token locked consumers (active cooldown, ready to clear, revoked tombstone).
  const locked = status.taintedTokens.filter((x) => x.tainted);
  const heading =
    locked.length === 1
      ? t('account.diaryLock.perTokenHeading.one', { count: '1' })
      : t('account.diaryLock.perTokenHeading.other', { count: String(locked.length) });

  return (
    <Section
      title={t('account.diaryLock.title')}
      hint={t('account.diaryLock.modeLine', { mode: modeLabel, hours: String(status.taintMinClearHours) })}
    >
      <div
        role="status"
        aria-live="polite"
        data-diary-lock-state="per-token-locked"
        className="flex flex-col gap-3 rounded-lg bg-warning/10 p-3.5"
      >
        <div className="flex flex-wrap items-center gap-2">
          <Badge variant="warning">{t('account.diaryLock.badgePerToken')}</Badge>
          <span className="text-sm font-medium text-fg">{heading}</span>
        </div>
        <p className="text-xs leading-relaxed text-fg-muted">{t('account.diaryLock.perTokenExplanation')}</p>
        <ul aria-label={heading} className="flex flex-col gap-2">
          {locked.map((tok) => {
            const remainingMs = Math.max(0, tok.minClearAtMs - nowMs);
            const waiting = remainingMs > 0;
            const canClear = tok.canClearNow && !waiting && !tok.hasActiveGrant && !busy;
            return (
              <li
                key={tok.tokenId}
                data-diary-lock-token={tok.tokenId}
                data-diary-lock-revoked={tok.tokenPresent ? undefined : 'true'}
                className="flex flex-col gap-2 rounded-md bg-surface p-3"
              >
                <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
                  <div className="flex min-w-0 flex-1 flex-col gap-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="break-all text-sm font-medium text-fg">{tok.label}</span>
                      <span className="font-mono text-xs text-fg-subtle">{shortTokenId(tok.tokenId)}</span>
                      {!tok.tokenPresent && (
                        <Badge variant="outline">{t('account.diaryLock.badgeRevoked')}</Badge>
                      )}
                    </div>
                    <p className="tabular-nums text-xs text-fg-subtle">
                      {t('account.diaryLock.lastReadLine', { when: formatDateTime(tok.lastReadAtMs) })}
                    </p>
                    <p id={`diary-lock-helper-${tok.tokenId}`} className="tabular-nums text-xs text-fg-subtle">
                      {!tok.tokenPresent
                        ? t('account.diaryLock.revokedBody', { when: formatDateTime(tok.minClearAtMs) })
                        : waiting
                          ? t('account.diaryLock.cooldownActive', {
                              when: formatDateTime(tok.minClearAtMs),
                              remaining: formatRemaining(remainingMs),
                            })
                          : t('account.diaryLock.readyToClear', { hours: String(status.taintMinClearHours) })}
                    </p>
                    {tok.hasActiveGrant && (
                      <p className="text-xs text-fg-subtle">{t('account.diaryLock.activeGrantHelper')}</p>
                    )}
                  </div>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={!canClear}
                    aria-describedby={`diary-lock-helper-${tok.tokenId}`}
                    data-diary-lock-clear-token={tok.tokenId}
                    aria-label={t('account.diaryLock.clearTokenFor', { label: tok.label })}
                    className="w-full shrink-0 sm:w-auto"
                    onClick={() => setConfirmTarget({ kind: 'token', token: tok })}
                  >
                    {t('account.diaryLock.clearButton')}
                  </Button>
                </div>
              </li>
            );
          })}
        </ul>
        {status.taintedLineageCount > 0 && (
          <p className="text-xs text-fg-subtle">
            {status.taintedLineageCount === 1
              ? t('account.diaryLock.lineageCount.one', { count: '1' })
              : t('account.diaryLock.lineageCount.other', { count: String(status.taintedLineageCount) })}
          </p>
        )}
        {notice && (
          <p role="alert" className={notice.ok ? 'text-xs text-fg-muted' : 'text-xs text-danger'}>
            {notice.text}
          </p>
        )}
      </div>

      <Confirm
        open={confirmTarget?.kind === 'token'}
        title={
          confirmTarget?.kind === 'token'
            ? t('account.diaryLock.confirmTokenTitle', { label: confirmTarget.token.label })
            : ''
        }
        body={
          confirmTarget?.kind === 'token'
            ? t('account.diaryLock.confirmTokenBody', { label: confirmTarget.token.label })
            : ''
        }
        action={t('account.diaryLock.clearButton')}
        onConfirm={() => {
          if (confirmTarget) void runClear(confirmTarget);
        }}
        onClose={() => setConfirmTarget(null)}
      />
    </Section>
  );
}
