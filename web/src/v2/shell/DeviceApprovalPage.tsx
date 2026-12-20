import { useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';
import { fetchSession, logout, type AuthUser } from '../../shared/api';
import { decideDeviceCode, formatCodeInput, lookupDeviceCode, type DeviceRequest } from '../../shared/device-api';
import '../i18n/common';
import '../i18n/setup';
import { useT } from '../i18n';
import { formatDateTime } from '../i18n/format';
import { NoeviaMark } from '../components/NoeviaMark';
import { Button, buttonVariants } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { useFeature } from '../data/features';
import { deviceText, codeComplete, deviceProblem } from '../lib/device-model';

// A6 The /device page: where a signed-in person approves a native app's sign-in request. It replaces the app (src/v2/main.tsx) inside the
// session gate, so a signed-out visitor signs in first. The code can arrive in the link (?code=), but it is only ever looked up, never approved, until
// the person has seen the app's name, when (and where, if the server reports it) the request came from, the code to compare with the one the app
// shows, and which account it will sign in to (on a shared browser that may not be theirs). The server answers 404 for the page while native
// sign-in is off; if this page is reached anyway, it says so and asks nothing of the device routes. Nothing here is kept in browser storage.

type Step = { kind: 'enter' } | { kind: 'confirm'; request: DeviceRequest } | { kind: 'done'; approved: boolean; clientName: string };

function Card({ title, headingRef, children, onSubmit }: { title: string; headingRef?: React.Ref<HTMLHeadingElement>; children: ReactNode; onSubmit?: (e: FormEvent) => void }) {
  const inner = (
    <>
      <div className="flex items-center gap-2">
        <NoeviaMark className="size-7 text-fg" />
        <h1 ref={headingRef} tabIndex={-1} className="font-display text-xl outline-none">{title}</h1>
      </div>
      {children}
    </>
  );
  const cls = 'flex w-full max-w-sm min-w-0 flex-col gap-4 rounded-xl bg-surface p-6 shadow-raised';
  return (
    <div className="flex h-dvh-shell items-center justify-center overflow-y-auto bg-bg px-4 text-fg">
      {onSubmit ? <form className={cls} onSubmit={onSubmit}>{inner}</form> : <section className={cls}>{inner}</section>}
    </div>
  );
}

export function DeviceApprovalPage({ initialCode = '' }: { initialCode?: string }) {
  const t = useT();
  const DEVICE_TEXT = deviceText();
  const { on, known } = useFeature('nativeClientAuth');
  const [code, setCode] = useState(() => formatCodeInput(initialCode));
  const [step, setStep] = useState<Step>({ kind: 'enter' });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [account, setAccount] = useState<AuthUser | null>(null);
  const heading = useRef<HTMLHeadingElement>(null);

  // The account the approval would sign the app in to.
  useEffect(() => {
    if (!on) return;
    let live = true;
    fetchSession().then((s) => { if (live) setAccount(s.user); }).catch(() => undefined);
    return () => { live = false; };
  }, [on]);
  // Each step change moves focus to its heading, so a screen reader announces the new question.
  useEffect(() => { if (step.kind !== 'enter') heading.current?.focus(); }, [step.kind]);

  // Sign out and come back to this page with the same code, to approve as someone else.
  const switchAccount = async () => {
    setBusy(true);
    try { await logout(); } catch { /* signed out already, or unreachable: the reload shows which */ }
    window.location.assign(`/device${code ? `?code=${encodeURIComponent(code)}` : ''}`);
  };
  const look = async (event?: FormEvent) => {
    event?.preventDefault();
    if (busy || !codeComplete(code)) return;
    setBusy(true); setError('');
    try { setStep({ kind: 'confirm', request: await lookupDeviceCode(code) }); } catch (e) { setError(deviceProblem(e)); } finally { setBusy(false); }
  };
  const decide = async (approve: boolean) => {
    if (step.kind !== 'confirm' || busy) return;
    setBusy(true); setError('');
    try { const r = await decideDeviceCode(step.request.userCode, approve); setStep({ kind: 'done', approved: r.approved, clientName: r.clientName }); }
    catch (e) { setError(deviceProblem(e)); } finally { setBusy(false); }
  };
  const errorLine = error ? <p role="alert" className="text-sm text-danger">{error}</p> : null;

  // Known to be off: say so and ask nothing. Not known (the read failed): the server is still the authority, so the page works and its refusal is worded.
  if (known && !on) return <Card title={DEVICE_TEXT.title}><p role="status" className="text-sm text-fg-muted">{DEVICE_TEXT.notOn}</p><a className={buttonVariants({ variant: 'outline' })} href="/">{t('setup.device.open')}</a></Card>;
  if (!known) return <div className="flex h-dvh-shell items-center justify-center bg-bg text-fg"><NoeviaMark className="size-9 text-fg motion-safe:nv-mark-pulse" /></div>;

  if (step.kind === 'done') {
    return (
      <Card title={step.approved ? t('setup.device.approved') : t('setup.device.denied')} headingRef={heading}>
        <p role="status" className="text-sm text-fg-muted">{step.approved ? t('setup.device.signedIn', { name: step.clientName }) : t('setup.device.notSignedIn', { name: step.clientName })}</p>
        <a className={buttonVariants({ variant: 'outline' })} href="/">{t('setup.device.open')}</a>
      </Card>
    );
  }
  if (step.kind === 'confirm') {
    const { request } = step;
    const when = formatDateTime(request.requestedAt);
    return (
      <Card title={t('setup.device.signInQuestion', { name: request.clientName })} headingRef={heading}>
        <p className="text-sm text-fg-muted">{DEVICE_TEXT.compare}</p>
        <output aria-label={t('setup.device.codeToCompare')} className="rounded-lg bg-elevated py-3 text-center font-mono text-2xl tracking-widest text-fg">{request.userCode}</output>
        <p className="text-sm text-fg-muted">{request.ip ? t('setup.device.askedFrom', { ip: request.ip, when }) : t('setup.device.askedOn', { when })}</p>
        {account && <p className="text-sm text-fg">{t('setup.device.asAccount')} <strong>{account.displayName}</strong> ({account.username}).</p>}
        <p className="text-xs text-fg-subtle">{DEVICE_TEXT.warning}</p>
        {errorLine}
        <Button type="button" variant="brand" disabled={busy} onClick={() => void decide(true)}>{busy ? t('setup.device.working') : t('setup.device.approve', { name: request.clientName })}</Button>
        <Button type="button" variant="outline" disabled={busy} onClick={() => void decide(false)}>{t('setup.device.deny')}</Button>
        {account && <Button type="button" variant="link" size="sm" disabled={busy} onClick={() => void switchAccount()}>{t('setup.device.notYou')}</Button>}
      </Card>
    );
  }
  return (
    <Card title={DEVICE_TEXT.title} headingRef={heading} onSubmit={(e) => void look(e)}>
      <p className="text-sm text-fg-muted">{DEVICE_TEXT.intro}</p>
      <label className="flex flex-col gap-1.5 text-sm">
        <span className="text-fg-muted">{t('setup.device.codeFromApp')}</span>
        <Input value={code} autoComplete="one-time-code" autoCapitalize="characters" autoCorrect="off" spellCheck={false} placeholder="BCDF-GHJK" className="font-mono tracking-widest" autoFocus
          onChange={(e) => { setCode(formatCodeInput(e.target.value)); setError(''); }} />
      </label>
      {errorLine}
      <Button type="submit" variant="brand" disabled={busy || !codeComplete(code)}>{busy ? t('setup.device.checking') : t('common.continue')}</Button>
    </Card>
  );
}
