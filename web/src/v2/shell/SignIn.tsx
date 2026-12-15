import { useState } from 'react';
import { KeyRound } from 'lucide-react';
import { StartupMark } from './StartupMark';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import '../i18n/auth';
import { useT } from '../i18n';
import type { SignInProps } from '../data/session';
import { AcceptInviteForm, Field, GetInCard, PasswordInput, ResetPasswordForm } from './GetIn';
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
    setBusy(true);
    try { await (passwordMode ? onSubmit(name, password) : onPasskey(name)); } finally { setBusy(false); setPassword(''); }
  };
  const shown = problem ?? error;
  return (
    <GetInCard title={t('auth.title')} onSubmit={(e) => { e.preventDefault(); void submit(); }}>
      {notice && <p role="status" className="text-sm text-fg-muted">{notice}</p>}
      <Field label={t('auth.username')}>
        <Input autoComplete="username webauthn" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={username} onChange={(e) => setUsername(e.target.value)} autoFocus />
      </Field>
      {passwordMode && (
        <Field label={t('auth.password')}>
          <PasswordInput value={password} onChange={setPassword} autoComplete="current-password" />
        </Field>
      )}
      {shown && <p role="alert" className="text-sm text-danger">{shown}</p>}
      {passwordMode ? (
        <>
          <Button type="submit" variant="brand" disabled={busy}>{busy ? t('auth.submitting') : t('auth.submit')}</Button>
          {passkeys === 'ok' && <Button type="button" variant="link" size="sm" disabled={busy} onClick={() => { setUsePassword(false); setProblem(undefined); }}>{t('auth.usePasskeyInstead')}</Button>}
        </>
      ) : (
        <>
          <Button type="submit" variant="brand" disabled={busy}><KeyRound />{busy ? t('auth.waitingDevice') : t('auth.passkeyButton')}</Button>
          <p className="text-xs text-fg-subtle">{t('auth.passkeyHint')}</p>
          <Button type="button" variant="link" size="sm" disabled={busy} onClick={() => { setUsePassword(true); setProblem(undefined); }}>{t('auth.usePasswordInstead')}</Button>
        </>
      )}
      {passkeys === 'ip-address' && <p className="text-xs text-fg-subtle">{t('auth.passkeyIpNote')}</p>}
    </GetInCard>
  );
}
