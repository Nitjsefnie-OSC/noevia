import { useId, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Switch } from '../components/ui/switch';
import type { ServiceToken, TokenDays } from '../data/service-tokens-api';
import {
  SERVICE_TOKEN_DAY_MS,
  SERVICE_TOKEN_MIN_DAYS,
  isNeverExpiring,
  maxDaysFor,
  parseDays,
} from '../lib/service-tokens-model';
import '../i18n/account';
import '../i18n/common';
import { useT } from '../i18n';
import { formatDateTime, formatDay } from '../i18n/format';

// When a key ends: the choice while making one ("Never expires" is on until it is switched off), and the switch in the row of a key
// that exists already. The switch changes the end and nothing else: the key itself is neither replaced nor shown.

/** "Expires on 3 Jan (up to 90 days).", or what may be typed. */
function DaysField({ id, days, max, disabled, autoFocus, invalid, onDays }: {
  id: string; days: string; max: number; disabled?: boolean; autoFocus?: boolean; invalid?: boolean; onDays: (days: string) => void;
}) {
  const t = useT();
  const parsed = parseDays(days, max);
  return (
    <div className="flex flex-col gap-1.5">
      <label htmlFor={id} className="text-xs font-medium text-fg-muted">{t('account.serviceTokens.expiryLabel')}</label>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
        <Input
          id={id}
          name="days"
          type="number"
          inputMode="numeric"
          min={SERVICE_TOKEN_MIN_DAYS}
          max={max}
          step={1}
          value={days}
          disabled={disabled}
          autoFocus={autoFocus}
          aria-invalid={invalid || undefined}
          aria-describedby={`${id}-hint`}
          className="w-28 max-md:min-h-touch"
          onChange={(e) => onDays(e.target.value)}
        />
        <span id={`${id}-hint`} className="text-xs text-fg-subtle">
          {parsed !== null
            ? t('account.serviceTokens.expiryPreview', { when: formatDay(Date.now() + parsed * SERVICE_TOKEN_DAY_MS), max: String(max) })
            : invalid ? null : t('account.serviceTokens.expiryHint', { max: String(max) })}
        </span>
      </div>
    </div>
  );
}

function SwitchLine({ id, label, name, checked, disabled, onChange }: {
  id: string; label: ReactNode; name?: string; checked: boolean; disabled?: boolean; onChange: (on: boolean) => void;
}) {
  return (
    <label htmlFor={id} className="flex min-h-touch cursor-pointer items-center justify-between gap-3 text-sm text-fg">
      <span>{label}</span>
      <Switch id={id} aria-label={name} checked={checked} disabled={disabled} onCheckedChange={onChange} />
    </label>
  );
}

/** The end of a key that is about to be made. */
export function NewKeyExpiry({ id, never, days, max, disabled, onNever, onDays }: {
  id: string; never: boolean; days: string; max: number; disabled?: boolean; onNever: (never: boolean) => void; onDays: (days: string) => void;
}) {
  const t = useT();
  return (
    <div data-new-key-expiry="" className="flex flex-col gap-1">
      <SwitchLine id={`${id}-never`} label={t('account.serviceTokens.neverExpiresOption')} checked={never} disabled={disabled} onChange={onNever} />
      {never
        ? <p data-never-note="" className="text-xs text-fg-subtle">{t('account.serviceTokens.neverExpiresWarning')}</p>
        : <DaysField id={`${id}-days`} days={days} max={max} disabled={disabled} onDays={onDays} />}
    </div>
  );
}

/** The switch in a key's row. Off asks for a number of days first; nothing is sent before Save. */
export function KeyExpirySwitch({ token, disabled, onSave }: {
  token: Pick<ServiceToken, 'id' | 'label' | 'scopes' | 'never'>;
  disabled?: boolean;
  /** Saves, and answers with the new end; throws when the server refused. */
  onSave: (days: TokenDays) => Promise<{ never: boolean; expiresAt: number | null }>;
}) {
  const t = useT();
  const id = useId();
  const max = maxDaysFor(token.scopes);
  const [asking, setAsking] = useState(false);
  const [days, setDays] = useState('');
  const [saving, setSaving] = useState<TokenDays | null>(null);
  const [note, setNote] = useState<{ ok: boolean; text: string } | null>(null);
  // What the server just answered, until the refreshed list arrives (a new `token`): the switch must not jump back meanwhile.
  const [saved, setSaved] = useState<{ over: unknown; never: boolean } | null>(null);
  const never = saved && saved.over === token ? saved.never : isNeverExpiring(token);
  const savingNow = useRef(false);
  const box = useRef<HTMLDivElement>(null);
  const focusSwitch = () => box.current?.querySelector<HTMLElement>('[role="switch"]')?.focus();

  const save = async (to: TokenDays) => {
    if (savingNow.current) return;
    savingNow.current = true;
    setSaving(to);
    setNote(null);
    try {
      const now = await onSave(to);
      setSaved({ over: token, never: now.never });
      setAsking(false);
      focusSwitch();
      setNote({
        ok: true,
        text: now.expiresAt === null ? t('account.serviceTokens.nowNever') : t('account.serviceTokens.expiresAt', { when: formatDateTime(now.expiresAt) }),
      });
    } catch (e) {
      const status = (e as { status?: unknown } | null)?.status;
      // 409: it ended meanwhile. 404: it was revoked somewhere else.
      setNote({ ok: false, text: t(status === 409 || status === 404 ? 'account.serviceTokens.ended' : 'account.serviceTokens.expiryFailed') });
    } finally {
      savingNow.current = false;
      setSaving(null);
    }
  };

  const cancel = () => { setAsking(false); setNote(null); focusSwitch(); };
  const submit = () => {
    const n = parseDays(days, max);
    if (n === null) setNote({ ok: false, text: t('account.serviceTokens.errDays', { max: String(max) }) });
    else void save(n);
  };
  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === 'Escape' && !saving) { e.preventDefault(); e.stopPropagation(); cancel(); }
  };

  const label = t('account.serviceTokens.neverExpiresOption');
  const message = note && (
    <p role={note.ok ? 'status' : 'alert'} data-key-expiry-note="" className={note.ok ? 'text-xs text-fg-muted' : 'text-xs text-danger'}>{note.text}</p>
  );
  return (
    <div ref={box} data-key-expiry={token.label} aria-busy={saving !== null || undefined} className="flex flex-col">
      <SwitchLine
        id={`${id}-never`}
        label={label}
        name={`${label}: ${token.label}`}
        checked={asking ? false : saving === 'never' || never}
        disabled={disabled && saving === null}
        onChange={(on) => {
          if (savingNow.current) return;
          setNote(null);
          if (!on) { setDays(String(max)); setAsking(true); }
          else if (never) setAsking(false);
          else void save('never');
        }}
      />
      {asking && (
        <form noValidate data-key-expiry-days="" className="flex flex-col gap-3 pb-1 pt-1" onKeyDown={onKeyDown} onSubmit={(e) => { e.preventDefault(); submit(); }}>
          <DaysField id={`${id}-days`} days={days} max={max} autoFocus invalid={note?.ok === false} onDays={(d) => { setDays(d); setNote(null); }} />
          {message}
          <span className="flex flex-wrap gap-2">
            <Button type="submit" size="sm" className="max-md:min-h-touch" disabled={disabled && saving === null}>{t('common.save')}</Button>
            <Button type="button" size="sm" variant="ghost" className="max-md:min-h-touch" onClick={cancel}>{t('common.cancel')}</Button>
          </span>
        </form>
      )}
      {!asking && message}
    </div>
  );
}
