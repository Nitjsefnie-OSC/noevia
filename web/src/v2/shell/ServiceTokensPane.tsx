import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react';
import { Info } from 'lucide-react';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import {
  SERVICE_TOKEN_SCOPES,
  createServiceToken,
  listServiceTokens,
  revokeServiceToken,
  type CreatedServiceToken,
  type ServiceToken,
  type ServiceTokenScope,
} from '../data/service-tokens-api';
import { useSession } from '../data/session';
import { plainError } from '../lib/errors';
import { prefersReducedMotion } from '../lib/motion';
import {
  SERVICE_TOKEN_DAY_MS,
  SERVICE_TOKEN_DEFAULT_DAYS,
  SERVICE_TOKEN_LABEL_MAX,
  SERVICE_TOKEN_MAX,
  SERVICE_TOKEN_MAX_DAYS,
  SERVICE_TOKEN_MIN_DAYS,
  hasOwnerScope,
  isNeverExpiring,
  isOwnerToken,
  orderedScopes,
  ownerScopeSatisfied,
  parseDays,
  validateCreateToken,
  type ServiceTokenValidationError,
} from '../lib/service-tokens-model';
import { Confirm, SecretRow } from './DevicesPane';
import { Section } from './settings-ui';
import '../i18n/common';
import '../i18n/account';
import { t as tNow, useT, type V2Key } from '../i18n';
import { formatDateTime, formatDay } from '../i18n/format';

// Admin-only Settings > Service tokens pane. Guarded twice: SettingsPage omits the page for
// non-admins, and this component renders nothing (and sends no /api/admin/service-tokens request)
// unless the signed-in account is an administrator. Created token secrets stay in React state
// only until dismissed or unmounted — never stored in browser storage, never logged, and never
// shown again after creation.

const SCOPE_DESC_KEYS: Record<ServiceTokenScope, V2Key> = {
  chat: 'account.serviceTokens.scope.chat',
  agent: 'account.serviceTokens.scope.agent',
  brain_read: 'account.serviceTokens.scope.brainRead',
  inference: 'account.serviceTokens.scope.inference',
  'inference:local': 'account.serviceTokens.scope.inferenceLocal',
  'inference:owner': 'account.serviceTokens.scope.inferenceOwner',
  'inference:swap': 'account.serviceTokens.scope.inferenceSwap',
};

const VALIDATION_KEYS: Record<ServiceTokenValidationError, V2Key> = {
  limit: 'account.serviceTokens.errLimit',
  label: 'account.serviceTokens.errLabel',
  duplicate: 'account.serviceTokens.errDuplicate',
  scopes: 'account.serviceTokens.errScopes',
  ownerRequiresInference: 'account.serviceTokens.errOwnerRule',
  days: 'account.serviceTokens.errDays',
};

export function ServiceTokensPane({ onChanged }: { onChanged?: () => void } = {}) {
  const { user } = useSession();
  if (user.role !== 'admin') return null;
  return <ServiceTokens onChanged={onChanged} />;
}

function ServiceTokens({ onChanged }: { onChanged?: () => void }) {
  const t = useT();
  const [tokens, setTokens] = useState<ServiceToken[] | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState('');
  const [busy, setBusy] = useState(false);
  const busyNow = useRef(false);
  const asked = useRef(0);
  const onceRef = useRef<HTMLElement>(null);

  const [label, setLabel] = useState('');
  const [selectedScopes, setSelectedScopes] = useState<Set<ServiceTokenScope>>(() => new Set());
  const [daysText, setDaysText] = useState(String(SERVICE_TOKEN_DEFAULT_DAYS));
  const [neverExpires, setNeverExpires] = useState(false);
  const [formError, setFormError] = useState('');
  const [status, setStatus] = useState<{ ok: boolean; text: string } | null>(null);
  const [created, setCreated] = useState<CreatedServiceToken | null>(null);
  const [confirmRevoke, setConfirmRevoke] = useState<ServiceToken | null>(null);

  const load = useCallback(async () => {
    const mine = ++asked.current;
    setLoading(true);
    try {
      const list = await listServiceTokens();
      if (mine === asked.current) {
        setTokens(list);
        setLoadError('');
      }
    } catch {
      if (mine === asked.current) setLoadError(tNow('account.serviceTokens.loadFailed'));
    } finally {
      if (mine === asked.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
    return () => {
      asked.current += 1;
    };
  }, [load]);

  const scopeList = orderedScopes(selectedScopes);
  const ownerRuleBroken = hasOwnerScope(scopeList) && !ownerScopeSatisfied(scopeList);
  const parsedDays = parseDays(daysText);
  const atLimit = (tokens?.length ?? 0) >= SERVICE_TOKEN_MAX;
  const showLimitNotice = atLimit && !created;

  useEffect(() => {
    const el = onceRef.current;
    if (!created || !el) return;
    const reduced = prefersReducedMotion();
    el.scrollIntoView?.({ behavior: reduced ? 'auto' : 'smooth', block: 'start' });
    const target = el.querySelector<HTMLElement>('[data-secret-copy]') ?? el;
    target.focus?.({ preventScroll: true });
  }, [created]);

  const toggleScope = (scope: ServiceTokenScope) => {
    setSelectedScopes((prev) => {
      const next = new Set(prev);
      if (next.has(scope)) next.delete(scope);
      else next.add(scope);
      return next;
    });
    setFormError('');
  };

  const onCreate = async (e: FormEvent) => {
    e.preventDefault();
    if (busyNow.current) return;
    setFormError('');
    setStatus(null);
    const check = validateCreateToken({
      rawLabel: label,
      selectedScopes,
      rawDays: daysText,
      neverExpires,
      existingLabels: (tokens ?? []).map((x) => x.label),
    });
    if (!check.ok) {
      setFormError(t(VALIDATION_KEYS[check.code]));
      return;
    }
    busyNow.current = true;
    setBusy(true);
    try {
      const made = await createServiceToken({
        label: check.label,
        scopes: check.scopes,
        days: check.days,
      });
      setCreated(made);
      setLabel('');
      setSelectedScopes(new Set());
      setDaysText(String(SERVICE_TOKEN_DEFAULT_DAYS));
      setNeverExpires(false);
      setStatus({ ok: true, text: t('account.serviceTokens.createdStatus', { label: made.label }) });
      try {
        const list = await listServiceTokens();
        setTokens(list);
        setLoadError('');
        onChanged?.();
      } catch {
        onChanged?.();
        setStatus({ ok: true, text: `${t('account.serviceTokens.createdStatus', { label: made.label })} ${t('account.serviceTokens.refreshFailed')}` });
      }
    } catch (err) {
      setFormError(plainError(err, t('account.serviceTokens.createFailed')));
    } finally {
      busyNow.current = false;
      setBusy(false);
    }
  };

  const doRevoke = async (tok: ServiceToken) => {
    if (busyNow.current) return;
    setConfirmRevoke(null);
    busyNow.current = true;
    setBusy(true);
    setStatus(null);
    try {
      await revokeServiceToken(tok.id);
      if (created && created.id === tok.id) setCreated(null);
      setStatus({ ok: true, text: t('account.serviceTokens.revokedStatus', { label: tok.label }) });
      try {
        const list = await listServiceTokens();
        setTokens(list);
        setLoadError('');
        onChanged?.();
      } catch {
        onChanged?.();
        setStatus({ ok: true, text: `${t('account.serviceTokens.revokedStatus', { label: tok.label })} ${t('account.serviceTokens.refreshFailed')}` });
      }
    } catch (err) {
      setStatus({ ok: false, text: plainError(err, t('account.serviceTokens.revokeFailed')) });
    } finally {
      busyNow.current = false;
      setBusy(false);
    }
  };

  const expiryPreview = parsedDays !== null ? formatDay(Date.now() + parsedDays * SERVICE_TOKEN_DAY_MS) : '';

  return (
    <div data-service-tokens-pane="" className="flex flex-col gap-6">
      <div
        role="note"
        data-diary-lock-note=""
        className="rounded-lg border border-border bg-surface p-3.5 text-xs leading-relaxed text-fg-muted"
      >
        <p className="flex items-center gap-1.5 font-medium text-fg"><Info className="size-3.5 shrink-0 text-fg-muted" strokeWidth={1.75} aria-hidden="true" />{t('account.serviceTokens.diaryLock.title')}</p>
        <p className="mt-1.5">{t('account.serviceTokens.diaryLock.body')}</p>
        <p className="mt-1">{t('account.serviceTokens.diaryLock.followup')}</p>
      </div>
      {created && (
        <section
          ref={onceRef}
          tabIndex={-1}
          role="region"
          aria-label={t('account.serviceTokens.onceTitle', { label: created.label })}
          data-service-token-once=""
          className="flex flex-col gap-3 rounded-lg bg-warning/10 p-4"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="break-all text-sm font-medium text-fg">
                {t('account.serviceTokens.onceTitle', { label: created.label })}
              </h3>
              {isOwnerToken(created) && (
                <Badge variant="warning" data-owner-priority-badge="">
                  {t('account.serviceTokens.ownerBadge')}
                </Badge>
              )}
              {isNeverExpiring(created) && (
                <Badge variant="warning" data-never-expires-badge="">
                  {t('account.serviceTokens.neverExpiresBadge')}
                </Badge>
              )}
            </div>
            <Button size="sm" variant="outline" onClick={() => setCreated(null)}>
              {t('common.done')}
            </Button>
          </div>
          <p className="text-xs font-medium text-warning">{t('account.serviceTokens.onceWarning')}</p>
          <SecretRow label={t('account.serviceTokens.tokenFieldLabel')} value={created.token} />
          <div className="flex flex-wrap items-center gap-1.5">
            {created.scopes.map((sc) => (
              <Badge key={sc} variant="outline" className="font-mono">
                {sc}
              </Badge>
            ))}
          </div>
          {isNeverExpiring(created) ? (
            <p className="text-xs text-fg-subtle">
              {t('account.serviceTokens.neverExpiresBadge')}
            </p>
          ) : created.expiresAt !== null && created.expiresAt > 0 ? (
            <p className="text-xs text-fg-subtle">
              {t('account.serviceTokens.expiresAt', { when: formatDateTime(created.expiresAt) })}
            </p>
          ) : null}
        </section>
      )}

      <Section
        title={t('account.serviceTokens.listTitle')}
        hint={t('account.serviceTokens.listHint', { count: String(tokens?.length ?? 0), max: String(SERVICE_TOKEN_MAX) })}
      >
        {loading && !tokens ? (
          <p className="text-xs text-fg-subtle">{t('account.serviceTokens.loading')}</p>
        ) : loadError ? (
          <div className="flex flex-col items-start gap-2 rounded-lg bg-surface p-3">
            <p role="alert" className="text-xs text-danger">{loadError}</p>
            <Button size="sm" variant="outline" onClick={() => void load()}>
              {t('account.serviceTokens.reload')}
            </Button>
          </div>
        ) : tokens && tokens.length === 0 ? (
          <p className="text-xs text-fg-subtle">{t('account.serviceTokens.empty')}</p>
        ) : (
          <ul aria-label={t('account.serviceTokens.listTitle')} className="flex flex-col gap-2">
            {(tokens ?? []).map((tok) => (
              <li
                key={tok.id}
                data-service-token-row={tok.label}
                className="flex flex-col gap-2 rounded-lg bg-surface p-3"
              >
                <div className="flex flex-wrap items-start justify-between gap-2">
                  <div className="flex min-w-0 flex-wrap items-center gap-2">
                    <span className="break-all text-sm font-medium text-fg">{tok.label}</span>
                    {isOwnerToken(tok) && (
                      <Badge variant="warning" data-owner-priority-badge="">
                        {t('account.serviceTokens.ownerBadge')}
                      </Badge>
                    )}
                    {isNeverExpiring(tok) && (
                      <Badge variant="warning" data-never-expires-badge="">
                        {t('account.serviceTokens.neverExpiresBadge')}
                      </Badge>
                    )}
                  </div>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={busy}
                    aria-label={t('account.serviceTokens.revokeFor', { label: tok.label })}
                    className="shrink-0 bg-danger/10 text-danger hover:bg-hover"
                    onClick={() => setConfirmRevoke(tok)}
                  >
                    {t('account.serviceTokens.revoke')}
                  </Button>
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {tok.scopes.map((sc) => (
                    <Badge key={sc} variant="outline" className="font-mono">
                      {sc}
                    </Badge>
                  ))}
                </div>
                <dl className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-fg-subtle">
                  <div className="flex gap-1">
                    <dt>{t('account.serviceTokens.createdLabel')}</dt>
                    <dd>{tok.createdAt > 0 ? formatDateTime(tok.createdAt) : '—'}</dd>
                  </div>
                  <div className="flex gap-1">
                    <dt>{t('account.serviceTokens.expiresLabel')}</dt>
                    <dd>
                      {isNeverExpiring(tok)
                        ? t('account.serviceTokens.neverExpires')
                        : tok.expiresAt !== null && tok.expiresAt > 0
                          ? formatDateTime(tok.expiresAt)
                          : '—'}
                    </dd>
                  </div>
                  <div className="flex gap-1">
                    <dt>{t('account.serviceTokens.lastUsedLabel')}</dt>
                    <dd>{tok.lastUsedAt > 0 ? formatDateTime(tok.lastUsedAt) : '—'}</dd>
                  </div>
                </dl>
              </li>
            ))}
          </ul>
        )}
      </Section>

      <Section
        title={t('account.serviceTokens.createTitle')}
        hint={t('account.serviceTokens.createHint')}
      >
        <form onSubmit={(e) => void onCreate(e)} noValidate className="flex flex-col gap-4 rounded-lg bg-surface p-4">
          <div className="flex flex-col gap-1.5">
            <label htmlFor="service-token-name" className="text-xs font-medium text-fg-muted">
              {t('account.serviceTokens.nameLabel')}
            </label>
            <Input
              id="service-token-name"
              name="label"
              type="text"
              value={label}
              maxLength={SERVICE_TOKEN_LABEL_MAX}
              spellCheck={false}
              autoComplete="off"
              disabled={busy || atLimit}
              placeholder={t('account.serviceTokens.namePlaceholder')}
              onChange={(e) => {
                setLabel(e.target.value);
                setFormError('');
              }}
            />
            <span className="text-xs text-fg-subtle">{t('account.serviceTokens.nameHint')}</span>
          </div>

          <fieldset className="flex flex-col gap-2">
            <legend className="pb-1 text-xs font-medium text-fg-muted">
              {t('account.serviceTokens.scopesLabel')}
            </legend>
            <div className="flex flex-wrap items-center gap-2">
              <Button
                type="button"
                size="sm"
                variant="outline"
                data-service-token-preset="diary-bridge"
                aria-pressed={selectedScopes.size === 1 && selectedScopes.has('inference:local')}
                disabled={busy || atLimit}
                onClick={() => {
                  setSelectedScopes(new Set<ServiceTokenScope>(['inference:local']));
                  setFormError('');
                }}
              >
                {t('account.serviceTokens.presetDiaryBridge')}
              </Button>
            </div>
            <div className="flex flex-col gap-2">
              {SERVICE_TOKEN_SCOPES.map((scope) => {
                const checked = selectedScopes.has(scope);
                return (
                  <label
                    key={scope}
                    className="flex min-h-touch cursor-pointer items-start gap-2.5 rounded-md bg-field p-2.5 text-sm text-fg"
                  >
                    <input
                      type="checkbox"
                      checked={checked}
                      disabled={busy || atLimit}
                      onChange={() => toggleScope(scope)}
                      className="mt-0.5 size-4 shrink-0 accent-brand"
                    />
                    <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                      <span className="font-mono text-xs font-medium text-fg">{scope}</span>
                      <span className="break-words text-xs text-fg-subtle">{t(SCOPE_DESC_KEYS[scope])}</span>
                    </span>
                  </label>
                );
              })}
            </div>
            {ownerRuleBroken && (
              <p role="alert" data-owner-rule-error="" className="text-xs text-danger">
                {t('account.serviceTokens.errOwnerRule')}
              </p>
            )}
          </fieldset>

          <div className="flex flex-col gap-2">
            <label htmlFor="service-token-days" className="text-xs font-medium text-fg-muted">
              {t('account.serviceTokens.expiryLabel')}
            </label>
            <div className="flex flex-wrap items-center gap-3">
              <Input
                id="service-token-days"
                name="days"
                type="number"
                min={SERVICE_TOKEN_MIN_DAYS}
                max={SERVICE_TOKEN_MAX_DAYS}
                step={1}
                value={daysText}
                disabled={busy || atLimit || neverExpires}
                className="w-28"
                onChange={(e) => {
                  setDaysText(e.target.value);
                  setFormError('');
                }}
              />
              {!neverExpires && (
                <span className="text-xs text-fg-subtle">
                  {expiryPreview
                    ? t('account.serviceTokens.expiryPreview', { when: expiryPreview, max: String(SERVICE_TOKEN_MAX_DAYS) })
                    : t('account.serviceTokens.expiryHint', { max: String(SERVICE_TOKEN_MAX_DAYS) })}
                </span>
              )}
            </div>
            <label className="flex min-h-touch cursor-pointer items-center gap-2 text-sm text-fg">
              <input
                type="checkbox"
                name="neverExpires"
                data-service-token-never=""
                checked={neverExpires}
                disabled={busy || atLimit}
                onChange={(e) => {
                  setNeverExpires(e.target.checked);
                  setFormError('');
                }}
                className="size-4 shrink-0 accent-brand"
              />
              <span>{t('account.serviceTokens.neverExpiresOption')}</span>
            </label>
            {neverExpires && (
              <p role="note" data-service-token-never-warning="" className="text-xs text-warning">
                {t('account.serviceTokens.neverExpiresWarning')}
              </p>
            )}
          </div>

          {showLimitNotice && (
            <p role="status" data-service-token-limit-notice="" className="text-xs text-fg-muted">
              {t('account.serviceTokens.errLimit')}
            </p>
          )}
          {formError && (
            <p role="alert" data-service-token-form-error="" className="text-xs text-danger">
              {formError}
            </p>
          )}

          <div className="flex flex-wrap items-center gap-2">
            <Button type="submit" size="sm" disabled={busy || atLimit || ownerRuleBroken}>
              {busy ? t('account.serviceTokens.creating') : t('account.serviceTokens.createButton')}
            </Button>
          </div>
        </form>
      </Section>

      {status && (
        <p role="status" className={status.ok ? 'text-xs text-fg-muted' : 'text-xs text-danger'}>
          {status.text}
        </p>
      )}

      <Confirm
        open={confirmRevoke !== null}
        title={confirmRevoke ? t('account.serviceTokens.revokeTitle', { label: confirmRevoke.label }) : ''}
        body={confirmRevoke ? t('account.serviceTokens.revokeBody', { label: confirmRevoke.label }) : ''}
        action={t('account.serviceTokens.revokeConfirm')}
        onConfirm={() => {
          if (confirmRevoke) void doRevoke(confirmRevoke);
        }}
        onClose={() => setConfirmRevoke(null)}
      />
    </div>
  );
}
