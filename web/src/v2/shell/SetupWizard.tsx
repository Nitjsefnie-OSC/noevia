import { useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';
import { completeOnboarding, completeSetup, type AuthUser } from '../../shared/api';
import { clearPasskeyStepDeferral, deferPasskeyStep } from '../../shared/passkey-later';
import { SETUP_STEPS, loadSetupSteps, resumeAt, saveSetupSteps, withStep, type SetupStep } from '../../shared/setup-progress';
import { NoeviaMark } from '../components/NoeviaMark';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Switch } from '../components/ui/switch';
import { cn } from '../lib/utils';
import { currentPasskeySupport } from '../lib/get-in-model';
import {
  stepTitle, accountProblem, guessResumeStep, originAdvice, setupErrorMessage, stepsFor, type WizardMode, type WizardStep,
} from '../lib/setup-model';
import type { BackupStatus } from '../data/backup-api';
import { Field, PasswordField } from './GetIn';
import { BackupStep, DiaryStep, ErrorLine, PasskeyChoice, PrefsStep, ProviderStep, readBackupOffer } from './SetupSteps';
import { useTheme } from './theme';
import '../i18n/common';
import '../i18n/setup';
import '../i18n/auth';
import { useT } from '../i18n';

// B3 first-run setup and B4 resumed onboarding. One wizard, three modes (classic's SetupWizard.tsx):
//   fresh    a brand-new server: create the first administrator, then the optional steps. Reachable only when the server's
//            own /api/setup/status says setup is needed (the session gate decides; nothing else renders this mode).
//   resume   an administrator whose account has not finished its start: the optional steps only.
//   invited  a member who has not finished: the shortened list, with no deployment-wide steps.
// Each optional step left forward is recorded on the account (setup-progress.ts), so signing out and back in resumes after it.

/** How long a resumed wizard waits for the account's record of passed steps before it guesses from what the account shows. */
const RESUME_READ_MS = 5000;

export interface SetupWizardProps {
  mode: WizardMode;
  /** The signed-in account for resume and invited modes. */
  initialUser?: AuthUser;
  /** What the server says its web address is, used to fill the address box. */
  publicOrigin?: string;
  /** Setup is finished: hand control back to the page. */
  onFinished: () => void;
  onSignOut: () => Promise<void>;
}

export function Frame({ children }: { children: ReactNode }) {
  return (
    <div className="flex h-dvh-shell flex-col overflow-y-auto bg-bg text-fg">
      <div className="m-auto flex w-full max-w-lg flex-col gap-4 p-4">
        <section className="flex min-w-0 flex-col gap-4 rounded-xl bg-surface p-6 shadow-raised">{children}</section>
      </div>
    </div>
  );
}

function Progress({ steps, step }: { steps: readonly WizardStep[]; step: WizardStep }) {
  const t = useT();
  const index = step === 'done' ? steps.length : steps.indexOf(step) + 1;
  return (
    <div className="flex items-center gap-2" role="group" aria-label={t('setup.progress', { index, count: steps.length })}>
      <span aria-hidden className="flex flex-1 gap-1">
        {steps.map((s, i) => <span key={s} className={cn('h-1 min-w-0 flex-1 rounded-full', s === step ? 'bg-brand' : i < index - 1 ? 'bg-fg-subtle' : 'bg-border')} />)}
      </span>
      <span className="shrink-0 text-xs text-fg-subtle">{index} / {steps.length}</span>
    </div>
  );
}

export function SetupWizard({ mode, initialUser, publicOrigin, onFinished, onSignOut }: SetupWizardProps) {
  const t = useT();
  const passkeys = useState(currentPasskeySupport)[0];
  const themeState = useTheme();
  const [user, setUser] = useState<AuthUser | null>(initialUser ?? null);
  const [diaryEnabled, setDiaryEnabled] = useState(initialUser?.diaryEnabled ?? false);
  const [backup, setBackup] = useState<BackupStatus | null>(null);
  const [step, setStep] = useState<WizardStep>(mode === 'fresh' ? 'welcome' : guessResumeStep(mode, initialUser?.diaryEnabled ?? false));
  const [resolving, setResolving] = useState(mode !== 'fresh');
  const [finishing, setFinishing] = useState(false);
  const [error, setError] = useState('');
  const heading = useRef<HTMLHeadingElement>(null);
  const passedRef = useRef<SetupStep[] | null>(mode === 'fresh' ? [] : null);
  // A resumed wizard only saves once it knows the whole record; otherwise a save would replace earlier steps with this session's alone.
  const recordKnown = useRef(mode === 'fresh');
  const saving = useRef<Promise<void>>(Promise.resolve());

  const reloadBackup = useCallback(async () => {
    const offer = mode === 'invited' ? null : await readBackupOffer();
    setBackup(offer);
    return offer;
  }, [mode]);

  // The backup step is the administrator's, and only when the server offers it. A fresh wizard asks once the account exists (before that it could not).
  useEffect(() => { if (mode === 'fresh' && user) void reloadBackup(); }, [mode, user, reloadBackup]);

  useEffect(() => {
    if (mode === 'fresh') return;
    let settled = false;
    const settle = (done: SetupStep[] | null, offered: boolean) => {
      if (settled) return;
      settled = true;
      recordKnown.current = done !== null;
      passedRef.current = done;
      const seen = SETUP_STEPS.filter((s) => (s !== 'provider' || mode === 'resume') && (s !== 'backup' || offered) && (s !== 'passkey' || passkeys === 'ok'));
      setStep(resumeAt(seen, done, guessResumeStep(mode, initialUser?.diaryEnabled ?? false)));
      setResolving(false);
    };
    const timer = window.setTimeout(() => settle(null, false), RESUME_READ_MS);
    void Promise.all([loadSetupSteps(), reloadBackup()]).then(([done, offer]) => settle(done, !!offer));
    return () => { settled = true; window.clearTimeout(timer); };
    // Once per wizard: the gate keys it by account.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mode]);

  useEffect(() => { heading.current?.focus(); }, [step, resolving]);

  const steps = stepsFor(mode, { backup: !!backup, passkey: passkeys === 'ok' });
  const created = user !== null;
  const go = (next: WizardStep) => { setError(''); setStep(next); };
  // Leaves `from` forward and records it as passed. Best effort: a failed save only means the step shows again when setup resumes.
  const pass = (from: SetupStep, next: WizardStep) => {
    go(next);
    const done = withStep(passedRef.current ?? [], from);
    passedRef.current = done;
    if (recordKnown.current) saving.current = saving.current.then(() => saveSetupSteps(done)).catch(() => undefined);
  };
  /** The step after `from` in this person's list (the last one is "done"). */
  const after = (from: WizardStep): WizardStep => steps[steps.indexOf(from) + 1] ?? 'done';

  const finish = async (deferPasskey: boolean) => {
    setFinishing(true); setError('');
    try {
      await completeOnboarding();
      // "Set up later" is remembered for 30 days in this browser (the same choice classic keeps), so the next sign-in does not ask again at once.
      if (deferPasskey && user) deferPasskeyStep(user.id);
      onFinished();
    } catch { setError(t('setup.finishFailed')); }
    finally { setFinishing(false); }
  };

  const leave = async () => {
    setFinishing(true);
    // The step just left is recorded first (waiting at most three seconds) so the next sign-in resumes after it.
    await Promise.race([saving.current, new Promise<void>((r) => { window.setTimeout(r, 3000); })]);
    try { await onSignOut(); } catch { setError(t('setup.signOutFailed')); }
    setFinishing(false); // he may have stayed after all
  };

  if (resolving) return <Frame><div role="status" className="flex items-center gap-2 text-sm text-fg-muted"><NoeviaMark className="size-6 text-fg nv-mark-pulse" />{t('setup.opening')}</div></Frame>;

  const back = created && steps.indexOf(step) > (mode === 'fresh' ? steps.indexOf('provider') : 0) ? steps[steps.indexOf(step) - 1] : null;
  const member = mode === 'invited';
  return (
    <Frame>
      <div className="flex items-center gap-2">
        <NoeviaMark className="size-7 text-fg" />
        <h1 ref={heading} tabIndex={-1} className="font-display text-xl outline-none">{stepTitle(step)}</h1>
      </div>
      <Progress steps={steps} step={step} />
      {created && step !== 'done' && <p className="text-xs text-fg-subtle">{t('setup.savedAsYouGo')}</p>}

      {step === 'welcome' && (
        <div className="flex flex-col gap-4">
          <p className="text-sm text-fg-muted">{t('setup.welcome')}</p>
          <Button variant="brand" className="self-start" onClick={() => go('account')}>{t('setup.getStarted')}</Button>
        </div>
      )}

      {step === 'account' && <AccountStep publicOrigin={publicOrigin} diaryEnabled={diaryEnabled} onDiary={setDiaryEnabled} onCreated={(u) => { setUser(u); setDiaryEnabled(u.diaryEnabled ?? diaryEnabled); go('provider'); }} />}

      {step === 'provider' && <ProviderStep onDone={() => pass('provider', after('provider'))} onSkip={() => pass('provider', after('provider'))} />}
      {step === 'diary' && <DiaryStep enabled={diaryEnabled} onEnabled={setDiaryEnabled} member={member} onDone={() => pass('diary', after('diary'))} />}
      {step === 'backup' && backup && <BackupStep offer={backup} reload={reloadBackup} onDone={() => pass('backup', after('backup'))} />}
      {step === 'prefs' && <PrefsStep theme={themeState.theme} setTheme={themeState.setTheme} member={member} onDone={() => pass('prefs', after('prefs'))} />}
      {step === 'passkey' && <PasskeyChoice support={passkeys} busyOverride={finishing} onCreated={() => go('done')} onLater={() => void finish(true)} />}

      {step === 'done' && (
        <div className="flex flex-col gap-4">
          <p className="text-sm text-fg-muted">{t('setup.allSet')}</p>
          <Button variant="brand" className="self-start" disabled={finishing} onClick={() => void finish(false)}>{finishing ? t('setup.finishing') : t('setup.start')}</Button>
        </div>
      )}

      {error && step !== 'account' && <ErrorLine>{error}</ErrorLine>}

      {created && step !== 'done' && (
        <div className="flex flex-wrap gap-2 border-t border-border pt-4">
          {back && <Button variant="ghost" disabled={finishing} onClick={() => go(back)}>{t('common.back')}</Button>}
          <Button variant="ghost" disabled={finishing} onClick={() => void leave()}>{t('setup.signOutLater')}</Button>
        </div>
      )}
    </Frame>
  );
}

/** First-run account: the one-time code from the server log, the web address people will use, and the first administrator. */
function AccountStep({ publicOrigin, diaryEnabled, onDiary, onCreated }: { publicOrigin?: string; diaryEnabled: boolean; onDiary: (v: boolean) => void; onCreated: (user: AuthUser) => void }) {
  const t = useT();
  const [setupCode, setSetupCode] = useState('');
  const [origin, setOrigin] = useState(publicOrigin || (typeof window === 'undefined' ? '' : window.location.origin));
  const [username, setUsername] = useState('');
  const [displayName, setDisplayName] = useState('');
  const [password, setPassword] = useState('');
  const [problem, setProblem] = useState('');
  const [busy, setBusy] = useState(false);
  const advice = originAdvice(origin);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    const bad = accountProblem({ setupCode, origin, username, password });
    if (bad) { setProblem(bad); return; }
    setProblem(''); setBusy(true);
    try {
      const { user } = await completeSetup({ setupCode: setupCode.trim(), publicOrigin: origin.trim(), username: username.trim(), displayName: displayName.trim() || username.trim(), password, diaryEnabled });
      // The code and password are not kept past this point.
      setSetupCode(''); setPassword('');
      onCreated(user);
    } catch (err) { setProblem(setupErrorMessage(err)); setBusy(false); }
  };
  return (
    <form className="flex flex-col gap-4" onSubmit={(e) => void submit(e)}>
      <p className="text-sm text-fg-muted">{t('setup.account.intro')}</p>
      <Field label={t('setup.account.code')} hint={t('setup.account.codeHint')}>
        <Input type="password" autoComplete="off" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={setupCode} onChange={(e) => setSetupCode(e.target.value)} autoFocus />
      </Field>
      <Field label={t('setup.account.origin')} hint={t('setup.account.originHint')}>
        <Input value={origin} autoCapitalize="none" autoCorrect="off" spellCheck={false} onChange={(e) => { setOrigin(e.target.value); setProblem(''); }} />
      </Field>
      <p role="status" className={cn('text-xs', advice.tone === 'good' ? 'text-success' : advice.tone === 'bad' ? 'text-danger' : 'text-fg-subtle')}>{advice.text}</p>
      <Field label={t('auth.username')} hint={t('setup.account.usernameHint')}><Input autoComplete="username" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={username} onChange={(e) => setUsername(e.target.value)} /></Field>
      <Field label={t('setup.account.name')} hint={t('setup.account.nameHint')}><Input autoComplete="name" maxLength={80} value={displayName} onChange={(e) => setDisplayName(e.target.value)} /></Field>
      <PasswordField label={t('auth.password')} hint={t('setup.account.passwordHint')} value={password} onChange={setPassword} autoComplete="new-password" />
      <label className="flex items-start gap-3 text-sm">
        <Switch aria-label={t('setup.account.diary')} checked={diaryEnabled} onCheckedChange={onDiary} />
        <span className="flex flex-col"><span className="text-fg">{t('setup.account.diary')}</span><span className="text-xs text-fg-subtle">{t('setup.account.diaryHint')}</span></span>
      </label>
      {problem && <ErrorLine>{problem}</ErrorLine>}
      <Button type="submit" variant="brand" className="self-start" disabled={busy}>{busy ? t('setup.account.creating') : t('setup.account.create')}</Button>
    </form>
  );
}

/** B7: right after a password sign-in, offer a passkey once. "Set up later" is remembered for 30 days in this browser (classic's passkey-later.ts);
 *  creating one ends that memory. Either way the page opens next. */
export function PasskeyOffer({ user, onFinished, add }: { user: AuthUser; onFinished: () => void; add?: () => Promise<void> }) {
  const t = useT();
  const support = useState(currentPasskeySupport)[0];
  useTheme(); // the page is dark until a screen applies the saved theme; this one is shown before the app does
  return (
    <Frame>
      <div className="flex items-center gap-2">
        <NoeviaMark className="size-7 text-fg" />
        <h1 className="font-display text-xl">{t('setup.secure')}</h1>
      </div>
      <PasskeyChoice support={support} add={add}
        onCreated={() => { clearPasskeyStepDeferral(user.id); onFinished(); }}
        onLater={() => { deferPasskeyStep(user.id); onFinished(); }} />
    </Frame>
  );
}
