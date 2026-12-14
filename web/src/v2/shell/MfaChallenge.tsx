import { useState } from 'react';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import '../i18n/mfa';
import { useT } from '../i18n';
import { Field, GetInCard } from './GetIn';

/** The second step of a password sign-in on an account with two-factor on: the 6-digit code from the authenticator app,
 *  or (when the phone is lost) one of the one-time recovery codes. */
export function MfaChallenge({ onSubmit, onCancel, error }: { onSubmit: (code: string) => Promise<void>; onCancel: () => void; error?: string }) {
  const t = useT();
  const [code, setCode] = useState('');
  const [recovery, setRecovery] = useState(false);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | undefined>();
  const submit = async () => {
    if (!code.trim()) { setProblem(t('mfa.codeNeeded')); return; }
    setProblem(undefined);
    setBusy(true);
    try { await onSubmit(code.trim()); } finally { setBusy(false); setCode(''); }
  };
  const shown = problem ?? error;
  return (
    <GetInCard title={t('mfa.signin.title')} onSubmit={(e) => { e.preventDefault(); void submit(); }}>
      <p className="text-sm text-fg-muted">{recovery ? t('mfa.signin.recoveryHint') : t('mfa.signin.intro')}</p>
      <Field label={recovery ? t('mfa.signin.recoveryLabel') : t('mfa.signin.codeLabel')}>
        {recovery
          ? <Input name="mfa-recovery" autoComplete="off" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={code} onChange={(e) => setCode(e.target.value)} autoFocus />
          : <Input name="mfa-code" inputMode="numeric" autoComplete="one-time-code" maxLength={7} value={code} onChange={(e) => setCode(e.target.value)} autoFocus />}
      </Field>
      {shown && <p role="alert" className="text-sm text-danger">{shown}</p>}
      <Button type="submit" variant="brand" disabled={busy}>{busy ? t('mfa.checking') : t('mfa.signin.submit')}</Button>
      <Button type="button" variant="link" size="sm" disabled={busy} onClick={() => { setRecovery((r) => !r); setCode(''); setProblem(undefined); }}>{recovery ? t('mfa.signin.useApp') : t('mfa.signin.useRecovery')}</Button>
      <Button type="button" variant="link" size="sm" disabled={busy} onClick={onCancel}>{t('mfa.signin.back')}</Button>
    </GetInCard>
  );
}
