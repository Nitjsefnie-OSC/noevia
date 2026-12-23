import { useEffect, useRef, useState } from 'react';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import type { ServiceToken } from '../data/service-tokens-api';
import { useSession } from '../data/session';
import { plainError } from '../lib/errors';
import { hermesGateway, isHermesAppToken } from '../lib/hermes-app-model';
import { HERMES_TOKEN_MAX_DAYS, isNeverExpiring } from '../lib/service-tokens-model';
import { Confirm, SecretRow } from './DevicesPane';
import { KeyExpirySwitch, NewKeyExpiry } from './KeyExpiry';
import type { useHermesApp } from './use-hermes-app';
import '../i18n/account';
import '../i18n/common';
import { useT } from '../i18n';
import { formatDateTime } from '../i18n/format';

// Settings > Accounts & AI > "Hermes phone app" (administrators, when the Hermes workspace is on):
// what to type into the app, and its tokens. A token is a `workspace:hermes` service token: it opens
// /app/hermes/ and nothing else (docs/hermes-phone-app.md). The "Create app token" button is on the
// section's own row (AccountsAiPane).

export function HermesAppCard(props: {
  /** Every service token of this account; null while loading. */
  tokens: ServiceToken[] | null;
  failed: boolean;
  app: ReturnType<typeof useHermesApp>;
}) {
  const { user } = useSession();
  if (user.role !== 'admin') return null;
  return <HermesAppCardBody {...props} />;
}

function HermesAppCardBody({
  tokens,
  failed,
  app,
}: {
  tokens: ServiceToken[] | null;
  failed: boolean;
  app: ReturnType<typeof useHermesApp>;
}) {
  const t = useT();
  const [confirm, setConfirm] = useState<ServiceToken | null>(null);
  const once = useRef<HTMLElement>(null);
  const { created, failure } = app;
  // A new token can appear below the fold: bring it into view.
  useEffect(() => {
    once.current?.scrollIntoView?.({ block: 'nearest' });
  }, [created]);

  const mine = (tokens ?? []).filter(isHermesAppToken);

  return (
    <div data-hermes-app="" className="flex flex-col gap-3">
      <p className="text-sm text-fg-muted">{t('account.hermesApp.intro')}</p>

      {failure && (
        <p role="alert" className="text-xs text-danger">
          {plainError(
            failure.cause,
            t(failure.what === 'create' ? 'account.serviceTokens.createFailed' : 'account.serviceTokens.revokeFailed'),
          )}
        </p>
      )}

      <ol className="flex list-decimal flex-col gap-1 pl-5 text-sm text-fg">
        <li>{t('account.hermesApp.stepGateway')}</li>
        <li>{t('account.hermesApp.stepSignIn')}</li>
        <li>{t('account.hermesApp.stepToken')}</li>
      </ol>
      <SecretRow label={t('account.hermesApp.gateway')} value={hermesGateway(window.location.origin)} />

      {created && (
        <section
          ref={once}
          role="region"
          aria-label={t('account.hermesApp.sessionToken')}
          data-hermes-app-once=""
          className="flex flex-col gap-2 rounded-lg bg-warning/10 p-3 max-md:scroll-mb-24"
        >
          <div className="flex flex-wrap items-center gap-2">
            <p className="text-xs font-medium text-warning">{t('account.serviceTokens.onceWarning')}</p>
            {isNeverExpiring(created) && (
              <Badge data-never-expires-badge="">
                {t('account.serviceTokens.neverExpiresBadge')}
              </Badge>
            )}
          </div>
          <SecretRow label={t('account.hermesApp.sessionToken')} value={created.token} />
          <Button size="sm" variant="outline" className="self-start max-md:min-h-touch" onClick={app.dismiss}>
            {t('common.done')}
          </Button>
        </section>
      )}

      {failed && <p role="status" className="text-xs text-warning">{t('account.serviceTokens.loadFailed')}</p>}

      {mine.length > 0 && (
        <ul aria-label={t('account.hermesApp.tokens')} className="flex flex-col gap-2">
          {mine.map((tok) => (
            <li key={tok.id} data-hermes-app-token={tok.label} className="flex flex-col gap-2 rounded-lg bg-field p-3">
              <div className="flex items-center gap-3">
                <span className="min-w-0 flex-1">
                  <span className="block break-all text-sm font-medium text-fg">{tok.label}</span>
                  <span className="block text-xs text-fg-subtle">
                    {/* Without an end the switch below says so: no need to say it twice. */}
                    {isNeverExpiring(tok)
                      ? `${t('account.serviceTokens.createdLabel')} ${tok.createdAt > 0 ? formatDateTime(tok.createdAt) : '—'}`
                      : tok.expiresAt !== null && tok.expiresAt > 0
                        ? t('account.serviceTokens.expiresAt', { when: formatDateTime(tok.expiresAt) })
                        : '—'}
                  </span>
                </span>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={app.busy}
                  aria-label={t('account.serviceTokens.revokeFor', { label: tok.label })}
                  className="shrink-0 bg-danger/10 text-danger hover:bg-hover max-md:min-h-touch"
                  onClick={() => setConfirm(tok)}
                >
                  {t('account.serviceTokens.revoke')}
                </Button>
              </div>
              <div className="border-t border-border pt-1">
                <KeyExpirySwitch token={tok} disabled={app.busy} onSave={(days) => app.saveExpiry(tok, days)} />
              </div>
            </li>
          ))}
        </ul>
      )}

      <div className="flex flex-col gap-1">
        <h4 className="text-xs font-medium text-fg-muted">{t('account.hermesApp.newToken')}</h4>
        <NewKeyExpiry
          id="hermes-app"
          never={app.neverExpires}
          days={app.daysText}
          max={HERMES_TOKEN_MAX_DAYS}
          disabled={app.busy}
          onNever={app.setNeverExpires}
          onDays={app.setDaysText}
        />
      </div>

      <Confirm
        open={confirm !== null}
        title={confirm ? t('account.serviceTokens.revokeTitle', { label: confirm.label }) : ''}
        body={confirm ? t('account.serviceTokens.revokeBody', { label: confirm.label }) : ''}
        action={t('account.serviceTokens.revokeConfirm')}
        onConfirm={() => {
          if (confirm) void app.revoke(confirm);
          setConfirm(null);
        }}
        onClose={() => setConfirm(null)}
      />
    </div>
  );
}
