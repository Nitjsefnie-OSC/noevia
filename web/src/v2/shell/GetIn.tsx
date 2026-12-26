import { useEffect, useId, useState, type FormEvent, type ReactNode } from 'react';
import { Eye, EyeOff } from 'lucide-react';
import { NoeviaMark } from '../components/NoeviaMark';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Switch } from '../components/ui/switch';
import { MAX_PASSWORD_LENGTH, MIN_PASSWORD_LENGTH, newPasswordProblem } from '../lib/get-in-model';
import type { InviteForm } from '../data/session';
import '../i18n/auth';
import { useT } from '../i18n';

/** The card every get-in screen sits on. */
export function GetInCard({ title, children, onSubmit }: { title: string; children: ReactNode; onSubmit: (e: FormEvent) => void }) {
  return (
    <div className="flex h-dvh-shell items-center justify-center bg-bg px-4 text-fg">
      <form className="flex w-full max-w-sm flex-col gap-4 rounded-xl bg-surface p-6 shadow-raised" onSubmit={onSubmit}>
        <div className="flex items-center gap-2">
          <NoeviaMark className="size-7 text-fg" />
          <h1 className="font-display text-xl">{title}</h1>
        </div>
        {children}
      </form>
    </div>
  );
}

/** #1643: another tab signed in as someone else and this tab's reload was declined. Nothing here can be saved under the new account. */
export function AccountChangedScreen() {
  const t = useT();
  return (
    <GetInCard title={t('auth.accountChanged.title')} onSubmit={(e) => { e.preventDefault(); window.location.reload(); }}>
      <p role="alert" className="text-sm text-fg-muted">{t('auth.accountChanged.body')}</p>
      <Button type="submit">{t('auth.accountChanged.reload')}</Button>
    </GetInCard>
  );
}

/** The session is over and words he wrote in the Diary were not saved. They are hidden until he asks for them: whoever sits here now may be somebody else. */
export function WordsLeftScreen({ words, onLeave }: { words: string[]; onLeave: () => void }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const [did, setDid] = useState<'yes' | 'no' | null>(null);
  useEffect(() => {
    if (did === 'yes') return;
    const warn = (e: BeforeUnloadEvent) => { e.preventDefault(); };
    window.addEventListener('beforeunload', warn);
    return () => { window.removeEventListener('beforeunload', warn); };
  }, [did]);
  const copy = async () => { try { await navigator.clipboard.writeText(words.join('\n\n')); setDid('yes'); } catch { setDid('no'); setOpen(true); } };
  return (
    <GetInCard title={t('auth.wordsLeft.title')} onSubmit={(e) => { e.preventDefault(); void copy(); }}>
      <p role="alert" className="text-sm text-fg-muted">{t('auth.wordsLeft.body')}</p>
      <Button type="submit" data-words-copy="">{t('auth.wordsLeft.copy')}</Button>
      {did && <p role="status" className="text-sm text-fg-muted">{t(did === 'yes' ? 'auth.wordsLeft.copied' : 'auth.wordsLeft.copyFailed')}</p>}
      <Button type="button" variant="outline" aria-expanded={open} data-words-show="" onClick={() => setOpen(!open)}>{t(open ? 'auth.wordsLeft.hide' : 'auth.wordsLeft.show')}</Button>
      {open && <div data-words-left="" className="flex max-h-80 flex-col gap-3 overflow-y-auto text-left text-sm text-fg">{words.map((w, i) => <p key={i} className="whitespace-pre-wrap break-words">{w}</p>)}</div>}
      <Button type="button" variant="ghost" data-words-leave="" onClick={onLeave}>{t(did === 'yes' ? 'auth.wordsLeft.leave' : 'auth.wordsLeft.leaveWithout')}</Button>
    </GetInCard>
  );
}

/** A recovery or invitation link opened in a browser that is already signed in. The link is for someone signed out: signing out
 *  keeps it and goes on to its form; staying signed in lets it go. Nothing is sent with the link before the person chooses. */
export function LinkWhileSignedInScreen({ kind, name, onSignOut, onStay }: { kind: 'invite' | 'recovery'; name: string; onSignOut: () => Promise<void>; onStay: () => void }) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const signOut = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setFailed(false);
    try { await onSignOut(); } catch { setFailed(true); setBusy(false); }
  };
  return (
    <GetInCard title={t(kind === 'recovery' ? 'auth.linkSignedIn.recoveryTitle' : 'auth.linkSignedIn.inviteTitle')} onSubmit={(e) => void signOut(e)}>
      <p className="text-sm text-fg-muted">{t(kind === 'recovery' ? 'auth.linkSignedIn.recoveryBody' : 'auth.linkSignedIn.inviteBody', { name })}</p>
      {failed && <p role="alert" className="text-sm text-danger">{t('auth.linkSignedIn.signOutFailed')}</p>}
      <Button type="submit" variant="brand" disabled={busy}>{busy ? t('auth.linkSignedIn.signingOut') : t('auth.linkSignedIn.signOut')}</Button>
      <Button type="button" variant="link" size="sm" disabled={busy} onClick={onStay}>{t('auth.linkSignedIn.stay')}</Button>
    </GetInCard>
  );
}

export function Field({ label, hint, htmlFor, children }: { label: string; hint?: string; htmlFor?: string; children: ReactNode }) {
  if (htmlFor) {
    return (
      <div className="flex flex-col gap-1.5 text-sm">
        <label htmlFor={htmlFor} className="text-fg-muted">{label}</label>
        {children}
        {hint && <span className="text-xs text-fg-subtle">{hint}</span>}
      </div>
    );
  }
  return (
    <label className="flex flex-col gap-1.5 text-sm">
      <span className="text-fg-muted">{label}</span>
      {children}
      {hint && <span className="text-xs text-fg-subtle">{hint}</span>}
    </label>
  );
}

/** A password box with a Show / Hide button, so a new password can be checked before it is saved. */
export function PasswordInput({ id, value, onChange, autoComplete, autoFocus }: { id?: string; value: string; onChange: (v: string) => void; autoComplete: string; autoFocus?: boolean }) {
  const [shown, setShown] = useState(false);
  const t = useT();
  return (
    <span className="flex gap-2">
      <Input id={id} type={shown ? 'text' : 'password'} autoComplete={autoComplete} autoCapitalize="none" autoCorrect="off" spellCheck={false} maxLength={MAX_PASSWORD_LENGTH} value={value} onChange={(e) => onChange(e.target.value)} autoFocus={autoFocus} />
      <Button type="button" variant="ghost" size="icon" aria-label={shown ? t('auth.hidePassword') : t('auth.showPassword')} aria-pressed={shown} onClick={() => setShown((v) => !v)}>{shown ? <EyeOff /> : <Eye />}</Button>
    </span>
  );
}

/** #4036: associates the Password <label> strictly with <input type="password"> via htmlFor so the Show password button stays outside the label. */
export function PasswordField({ label, hint, value, onChange, autoComplete, autoFocus }: { label: string; hint?: string; value: string; onChange: (v: string) => void; autoComplete: string; autoFocus?: boolean }) {
  const id = useId();
  return (
    <Field label={label} hint={hint} htmlFor={id}>
      <PasswordInput id={id} value={value} onChange={onChange} autoComplete={autoComplete} autoFocus={autoFocus} />
    </Field>
  );
}

/** Invitation link: the same account details classic asks for (username, display name, password, Diary). */
export function AcceptInviteForm({ onAccept, onLeave, error }: { onAccept: (form: InviteForm) => Promise<void>; onLeave: () => void; error?: string }) {
  const [username, setUsername] = useState('');
  const [displayName, setDisplayName] = useState('');
  const [password, setPassword] = useState('');
  const [diaryEnabled, setDiaryEnabled] = useState(false);
  const [problem, setProblem] = useState<string | undefined>();
  const [busy, setBusy] = useState(false);
  const t = useT();
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    const name = username.trim();
    if (!name) { setProblem(t('auth.invite.chooseUsername')); return; }
    const weak = newPasswordProblem(password);
    if (weak) { setProblem(weak); return; }
    setProblem(undefined);
    setBusy(true);
    try { await onAccept({ username: name, displayName: displayName.trim() || name, password, diaryEnabled }); } finally { setBusy(false); }
  };
  const shown = problem ?? error;
  return (
    <GetInCard title={t('auth.invite.title')} onSubmit={(e) => void submit(e)}>
      <p className="text-sm text-fg-muted">{t('auth.invite.intro')}</p>
      <Field label={t('auth.username')} hint={t('auth.invite.usernameHint')}>
        <Input autoComplete="username" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={username} onChange={(e) => setUsername(e.target.value)} autoFocus />
      </Field>
      <Field label={t('auth.invite.nameLabel')} hint={t('auth.invite.nameHint')}>
        <Input autoComplete="name" maxLength={80} value={displayName} onChange={(e) => setDisplayName(e.target.value)} />
      </Field>
      <PasswordField label={t('auth.password')} hint={t('auth.invite.passwordHint', { min: MIN_PASSWORD_LENGTH })} value={password} onChange={setPassword} autoComplete="new-password" />
      <label className="flex items-start gap-3 text-sm">
        <Switch aria-label={t('auth.invite.diaryLabel')} checked={diaryEnabled} onCheckedChange={setDiaryEnabled} />
        <span className="flex flex-col">
          <span className="text-fg">{t('auth.invite.diaryLabel')}</span>
          <span className="text-xs text-fg-subtle">{t('auth.invite.diaryHint')}</span>
        </span>
      </label>
      {shown && <p role="alert" className="text-sm text-danger">{shown}</p>}
      <Button type="submit" variant="brand" disabled={busy}>{busy ? t('auth.invite.submitting') : t('auth.invite.submit')}</Button>
      <p className="text-xs text-fg-subtle">{t('auth.invite.afterNote')}</p>
      <Button type="button" variant="link" size="sm" onClick={onLeave}>{t('auth.invite.haveAccount')}</Button>
    </GetInCard>
  );
}

/** Recovery link: choose a new password. */
export function ResetPasswordForm({ onReset, onLeave, error }: { onReset: (password: string) => Promise<void>; onLeave: () => void; error?: string }) {
  const [password, setPassword] = useState('');
  const [problem, setProblem] = useState<string | undefined>();
  const [busy, setBusy] = useState(false);
  const t = useT();
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    const weak = newPasswordProblem(password);
    if (weak) { setProblem(weak); return; }
    setProblem(undefined);
    setBusy(true);
    try { await onReset(password); } finally { setBusy(false); }
  };
  const shown = problem ?? error;
  return (
    <GetInCard title={t('auth.reset.title')} onSubmit={(e) => void submit(e)}>
      <p className="text-sm text-fg-muted">{t('auth.reset.intro')}</p>
      <PasswordField label={t('auth.reset.label')} hint={t('auth.reset.hint', { min: MIN_PASSWORD_LENGTH })} value={password} onChange={setPassword} autoComplete="new-password" autoFocus />
      {shown && <p role="alert" className="text-sm text-danger">{shown}</p>}
      <Button type="submit" variant="brand" disabled={busy}>{busy ? t('auth.reset.saving') : t('auth.reset.submit')}</Button>
      <Button type="button" variant="link" size="sm" onClick={onLeave}>{t('auth.reset.back')}</Button>
    </GetInCard>
  );
}
