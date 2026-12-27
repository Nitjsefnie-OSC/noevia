import { useEffect, useRef, useState } from 'react';
import { KeyRound } from 'lucide-react';
import { StartupMark } from './StartupMark';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import '../i18n/auth';
import { useT } from '../i18n';
import type { SignInProps } from '../data/session';
import { AcceptInviteForm, Field, GetInCard, PasswordField, ResetPasswordForm } from './GetIn';
import { MfaChallenge } from './MfaChallenge';

/** Sign-in for the v2 page: passkey first when this browser can, password otherwise, plus invitation and reset links.
 *  First-run setup of a brand-new server is its own wizard (SetupWizard), which the session gate shows instead of this
 *  screen when the server says it has never been set up. */
export function SignIn({ onSubmit, onPasskey, onAcceptInvite, onResetPassword, onLeaveLink, mfa, error, notice, checking, passkeys, link }: SignInProps) {
  const [username, setUsername] = useState('');
  const [password, setPassword] = useState('');
  const [usePassword, setUsePassword] = useState(passkeys !== 'ok');
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | undefined>();
  const t = useT();
  // Pressing a link that then goes, or a button that is off while it sends, leaves the focus nowhere. It goes to what is needed next: the name while there is
  // none, else the password, or the passkey button.
  const nameField = useRef<HTMLInputElement>(null);
  const submitButton = useRef<HTMLButtonElement>(null);
  const place = useRef(false);
  useEffect(() => {
    if (!place.current || busy) return;
    place.current = false;
    if (document.activeElement && document.activeElement !== document.body) return;
    const secret = nameField.current?.form?.querySelector<HTMLInputElement>('input[autocomplete="current-password"]');
    (!username.trim() ? nameField.current : secret ?? submitButton.current)?.focus();
  }, [usePassword, busy, username]);
  const swap = (withPassword: boolean) => { place.current = true; setUsePassword(withPassword); setProblem(undefined); };
  // The mark shows while the session is checked and, in another language, while its few sign-in words arrive: never a flash of English.
  if (checking || !t.ready) {
    return <StartupMark />;
  }
  if (link?.kind === 'recovery') return <ResetPasswordForm onReset={onResetPassword} onLeave={onLeaveLink} error={error} />;
  if (link?.kind === 'invite') return <AcceptInviteForm onAccept={onAcceptInvite} onLeave={onLeaveLink} error={error} />;

  if (mfa) return <MfaChallenge onSubmit={mfa.onSubmit} onCancel={mfa.onCancel} error={mfa.error} />;

  const passwordMode = usePassword || passkeys !== 'ok';
  const submit = async () => {
    const name = username.trim();
    if (!name) { setProblem(t('auth.enterUsername')); return; }
    if (passwordMode && !password) { setProblem(t('auth.enterPassword')); return; }
    setProblem(undefined);
    place.current = true;
    setBusy(true);
    try { await (passwordMode ? onSubmit(name, password) : onPasskey(name)); } finally { setBusy(false); setPassword(''); }
  };
  const shown = problem ?? error;
  return (
    <GetInCard title={t('auth.title')} onSubmit={(e) => { e.preventDefault(); void submit(); }}>
      {notice && <p role="status" className="text-sm text-fg-muted">{notice}</p>}
      <Field label={t('auth.username')}>
        <Input ref={nameField} autoComplete="username webauthn" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={username} onChange={(e) => setUsername(e.target.value)} autoFocus />
      </Field>
      {passwordMode && (
        <PasswordField label={t('auth.password')} value={password} onChange={setPassword} autoComplete="current-password" />
      )}
      {shown && <p role="alert" className="text-sm text-danger">{shown}</p>}
      {passwordMode ? (
        <>
          <Button ref={submitButton} type="submit" variant="brand" disabled={busy}>{busy ? t('auth.submitting') : t('auth.submit')}</Button>
          {passkeys === 'ok' && <Button type="button" variant="link" size="sm" disabled={busy} onClick={() => swap(false)}>{t('auth.usePasskeyInstead')}</Button>}
        </>
      ) : (
        <>
          <Button ref={submitButton} type="submit" variant="brand" disabled={busy}><KeyRound />{busy ? t('auth.waitingDevice') : t('auth.passkeyButton')}</Button>
          <p className="text-xs text-fg-subtle">{t('auth.passkeyHint')}</p>
          <Button type="button" variant="link" size="sm" disabled={busy} onClick={() => swap(true)}>{t('auth.usePasswordInstead')}</Button>
        </>
      )}
      {passkeys === 'ip-address' && <p className="text-xs text-fg-subtle">{t('auth.passkeyIpNote')}</p>}
    </GetInCard>
  );
}
