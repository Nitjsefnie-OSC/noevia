import { useEffect, useState } from 'react';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { QrCode } from '../components/QrCode';
import { Section, Row } from './settings-ui';
import { confirmMfa, disableMfa, fetchMfa, startMfaEnrolment, type MfaEnrolment, type MfaState } from '../../shared/api';
import { plainError } from '../lib/errors';
import '../i18n/common';
import '../i18n/mfa';
import { useT } from '../i18n';

/** What the person is doing now. The recovery codes live only in this state: they are shown once and never fetched again. */
type Step =
  | { kind: 'idle' }
  | { kind: 'enrol'; setup: MfaEnrolment }
  | { kind: 'codes'; codes: string[] }
  | { kind: 'off' };

/** The recovery codes as a text file the person keeps: one per line, a plain header, nothing else. */
export function recoveryFileText(header: string, codes: string[]): string {
  return `${header}\n\n${codes.join('\n')}\n`;
}

/** Two-factor sign-in (TOTP): turn it on with an authenticator app (QR drawn here), keep the one-time recovery codes, turn it off with a code. */
export function MfaSection({ onStatus, username }: { onStatus: (message: string) => void; username: string }) {
  const t = useT();
  const [state, setState] = useState<MfaState | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);
  const [step, setStep] = useState<Step>({ kind: 'idle' });
  const [code, setCode] = useState('');
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState('');
  const [saved, setSaved] = useState(false);
  const [keyCopied, setKeyCopied] = useState(false);

  useEffect(() => {
    let live = true;
    fetchMfa().then((s) => { if (live) setState(s); }).catch(() => { if (live) setLoadFailed(true); });
    return () => { live = false; };
  }, []);

  const reset = () => { setStep({ kind: 'idle' }); setCode(''); setProblem(''); setSaved(false); setKeyCopied(false); };
  const run = async (work: () => Promise<void>) => {
    setBusy(true); setProblem('');
    try { await work(); } catch (e) { setProblem(plainError(e, t('mfa.badCode'))); } finally { setBusy(false); }
  };

  const begin = () => run(async () => { setStep({ kind: 'enrol', setup: await startMfaEnrolment() }); setCode(''); });
  const confirm = () => {
    if (!code.trim()) { setProblem(t('mfa.codeNeeded')); return Promise.resolve(); }
    return run(async () => {
      const done = await confirmMfa(code);
      setStep({ kind: 'codes', codes: done.recoveryCodes });
      setState(await fetchMfa());
      setCode('');
      onStatus(t('mfa.toastOn'));
    });
  };
  const turnOff = () => {
    if (!code.trim()) { setProblem(t('mfa.codeNeeded')); return Promise.resolve(); }
    return run(async () => { setState(await disableMfa(code)); reset(); onStatus(t('mfa.toastOff')); });
  };
  const copy = async (text: string, done: () => void) => {
    try { await navigator.clipboard.writeText(text); done(); } catch { /* the page still shows the text to copy by hand */ }
  };
  const download = (codes: string[]) => {
    const blob = new Blob([recoveryFileText(t('mfa.recoveryFileHeader', { username }), codes)], { type: 'text/plain' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url; a.download = 'noevia-recovery-codes.txt';
    document.body.appendChild(a); a.click(); a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  };

  if (loadFailed) return <Section title={t('mfa.title')} hint={t('mfa.hint')}><p role="alert" className="text-sm text-danger">{t('mfa.loadFailed')}</p></Section>;
  if (!state) return <Section title={t('mfa.title')} hint={t('mfa.hint')}><p className="text-xs text-fg-subtle">{t('mfa.checking')}</p></Section>;

  return (
    <Section title={t('mfa.title')} hint={t('mfa.hint')}>
      {step.kind === 'codes' ? (
        <div data-mfa-codes="" className="flex flex-col gap-3 rounded-lg bg-surface p-3">
          <h4 className="text-sm font-medium text-fg">{t('mfa.recoveryTitle')}</h4>
          <p className="text-xs text-fg-muted">{t('mfa.recoveryHint')}</p>
          <ul className="grid grid-cols-2 gap-x-4 gap-y-1 font-mono text-sm text-fg" aria-label={t('mfa.recoveryTitle')}>
            {step.codes.map((c) => <li key={c} data-recovery-code="">{c}</li>)}
          </ul>
          <div className="flex flex-wrap gap-2">
            <Button variant="secondary" className="max-md:min-h-touch" onClick={() => download(step.codes)}>{t('mfa.recoveryDownload')}</Button>
            <Button variant="secondary" className="max-md:min-h-touch" onClick={() => void copy(step.codes.join('\n'), () => onStatus(t('mfa.recoveryCopied')))}>{t('mfa.recoveryCopy')}</Button>
          </div>
          <label className="flex min-h-touch items-center gap-2 text-sm text-fg">
            <input type="checkbox" checked={saved} onChange={(e) => setSaved(e.target.checked)} className="size-4" />
            {t('mfa.recoverySaved')}
          </label>
          <Button variant="brand" className="self-start" disabled={!saved} onClick={reset}>{t('common.done')}</Button>
        </div>
      ) : step.kind === 'enrol' ? (
        <form data-mfa-enrol="" className="flex flex-col gap-3 rounded-lg bg-surface p-3" onSubmit={(e) => { e.preventDefault(); void confirm(); }}>
          <p className="text-xs text-fg-muted">{t('mfa.scanHint')}</p>
          <QrCode value={step.setup.otpauthUri} label={t('mfa.qrLabel')} className="size-48 max-w-full self-center rounded-lg" />
          <div className="flex flex-col gap-1">
            <span className="text-xs text-fg-muted">{t('mfa.keyLabel')}</span>
            <span className="flex flex-wrap items-center gap-2">
              <code data-mfa-key="" className="break-all rounded bg-surface-sunken px-2 py-1 font-mono text-sm text-fg">{step.setup.secret}</code>
              <Button type="button" size="sm" variant="ghost" className="max-md:min-h-touch" onClick={() => void copy(step.setup.secret, () => setKeyCopied(true))}>{keyCopied ? t('mfa.copied') : t('mfa.copyKey')}</Button>
            </span>
          </div>
          <label className="flex flex-col gap-1.5 text-sm">
            <span className="text-xs text-fg-muted">{t('mfa.codeLabel')}</span>
            <Input value={code} onChange={(e) => setCode(e.target.value)} inputMode="numeric" autoComplete="one-time-code" maxLength={7} autoFocus />
          </label>
          {problem && <p role="alert" className="text-sm text-danger">{problem}</p>}
          <div className="flex flex-wrap gap-2">
            <Button type="submit" variant="brand" disabled={busy}>{busy ? t('mfa.checking') : t('mfa.turnOn')}</Button>
            <Button type="button" variant="ghost" disabled={busy} onClick={reset}>{t('common.cancel')}</Button>
          </div>
        </form>
      ) : step.kind === 'off' ? (
        <form data-mfa-off="" className="flex flex-col gap-3 rounded-lg bg-surface p-3" onSubmit={(e) => { e.preventDefault(); void turnOff(); }}>
          <p className="text-xs text-fg-muted">{t('mfa.turnOffHint')}</p>
          <label className="flex flex-col gap-1.5 text-sm">
            <span className="text-xs text-fg-muted">{t('mfa.turnOffCodeLabel')}</span>
            <Input value={code} onChange={(e) => setCode(e.target.value)} autoComplete="one-time-code" autoCapitalize="none" autoCorrect="off" spellCheck={false} autoFocus />
          </label>
          {problem && <p role="alert" className="text-sm text-danger">{problem}</p>}
          <div className="flex flex-wrap gap-2">
            <Button type="submit" variant="secondary" disabled={busy}>{busy ? t('mfa.checking') : t('mfa.turnOff')}</Button>
            <Button type="button" variant="ghost" disabled={busy} onClick={reset}>{t('common.cancel')}</Button>
          </div>
        </form>
      ) : (
        <Row label={state.enabled ? t('mfa.statusOn') : t('mfa.statusOff')} hint={state.enabled ? t('mfa.recoveryLeft', { count: state.recoveryRemaining }) : undefined}>
          {state.enabled
            ? <Button variant="secondary" className="max-md:min-h-touch" onClick={() => { reset(); setStep({ kind: 'off' }); }}>{t('mfa.turnOff')}</Button>
            : <Button variant="secondary" className="max-md:min-h-touch" disabled={busy} onClick={() => void begin()}>{t('mfa.setUp')}</Button>}
        </Row>
      )}
      {step.kind === 'idle' && problem && <p role="alert" className="text-sm text-danger">{problem}</p>}
    </Section>
  );
}
