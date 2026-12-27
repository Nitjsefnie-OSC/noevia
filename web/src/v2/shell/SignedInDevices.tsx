import { Fragment, useEffect, useId, useRef, useState } from 'react';
import { ChevronDown } from 'lucide-react';
import { Badge } from '../components/ui/badge';
import { Button, buttonVariants } from '../components/ui/button';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle, AlertDialogTrigger,
} from '../components/ui/alert-dialog';
import { revokeOtherSessions, type SessionInfo } from '../../shared/api';
import { relativeTime } from '../../shared/spaces-format';
import '../i18n/common';
import '../i18n/settings';
import '../i18n/shell';
import { useT } from '../i18n';
import { cn } from '../lib/utils';
import { deviceName } from '../lib/device-name';
import { Section } from './settings-ui';

// Settings > Your Noevia account > Signed-in devices: the browsers signed in to this account, in plain names, with one button that
// signs out all but this one. App access keys, app passwords and signed-in apps are other credentials and are not touched here.

/** A long-lived account can hold hundreds of sign-ins (#231): the list opens with this device and the 5 most recent others, and each "Show more" adds 20. */
const OTHERS_FIRST = 5;
const OTHERS_STEP = 20;

/** #231: this device first (only when the server flags it with `current: true`; any other value counts as not current), then the rest, most recently used first. */
function splitSessions(sessions: SessionInfo[]): { thisDevice: SessionInfo | null; others: SessionInfo[] } {
  const index = sessions.findIndex((s) => s.current === true);
  const rest = sessions.filter((_, i) => i !== index);
  const stamp = (s: SessionInfo) => (typeof s.lastSeenAt === 'number' ? s.lastSeenAt : 0) || (typeof s.createdAt === 'number' ? s.createdAt : 0);
  return { thisDevice: index >= 0 ? sessions[index] : null, others: rest.sort((a, b) => stamp(b) - stamp(a)) };
}

/** One signed-in device: rows wrap on a phone. What the browser says about itself, word for word, is behind Details. */
function DeviceRow({ session, isThis = false, off = false, ending = false, onSignOut }: { session: SessionInfo; isThis?: boolean; /** Another sign-out is under way. */ off?: boolean; ending?: boolean; onSignOut: () => void }) {
  const t = useT();
  const id = useId();
  const [open, setOpen] = useState(false);
  const { app, system, mayBeIpad } = deviceName(session.userAgent);
  const appName = app === 'noevia' ? t('settings.devices.noeviaApp') : app;
  const known = appName && system ? t('settings.devices.appOn', { app: appName, system }) : appName ?? system;
  const name = known ?? t(isThis ? 'settings.devices.thisDevice' : 'settings.devices.another');
  const raw = typeof session.userAgent === 'string' ? session.userAgent.trim() : '';
  return (
    <li data-device-row={isThis ? 'this' : 'other'} className="flex min-h-touch flex-col gap-2 rounded-lg bg-surface p-3">
      <span className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <span className="flex min-w-0 flex-1 basis-40 flex-col gap-0.5">
          <span className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sm text-fg">
            <span data-device-name="" className="min-w-0 break-words">{name}</span>
            {isThis && known && <Badge variant="success">{t('settings.devices.thisDevice')}</Badge>}
          </span>
          <span id={`${id}-seen`} className="break-words text-xs text-fg-muted">{t('settings.devices.lastSeen', { when: relativeTime(session.lastSeenAt, t.locale) })}</span>
        </span>
        <span className="ml-auto flex shrink-0 items-center gap-1">
          {raw && (
            <Button size="sm" variant="ghost" className="text-fg-muted" aria-expanded={open} aria-controls={`${id}-raw`} aria-label={t('settings.devices.detailsNamed', { device: name })} aria-describedby={`${id}-seen`} onClick={() => setOpen((o) => !o)}>
              <span className="max-md:hidden">{t('settings.devices.details')}</span><ChevronDown aria-hidden className={cn('size-3.5 transition-transform duration-fast motion-reduce:transition-none', open && 'rotate-180')} />
            </Button>
          )}
          <Button size="sm" variant="ghost" aria-label={t('settings.devices.signOutNamed', { device: isThis ? t('settings.devices.thisDevice') : name })} aria-describedby={`${id}-seen`} aria-disabled={off || undefined} onClick={() => { if (!off) onSignOut(); }}>{t(ending ? 'settings.devices.othersBusy' : 'common.signOut')}</Button>
        </span>
      </span>
      {raw && (
        <span id={`${id}-raw`} hidden={!open} className="flex flex-col gap-1 text-xs text-fg-muted">
          {mayBeIpad && <span>{t('settings.devices.mayBeIpad')}</span>}
          <span>{t('settings.devices.says')}</span>
          <span data-device-raw="" className="break-words font-mono">{raw}</span>
        </span>
      )}
    </li>
  );
}

export function SignedInDevices({ sessions, onSignOut, onEnd, reload }: {
  sessions: SessionInfo[]; onSignOut: () => void; /** Signs one device out; throws when the server didn't say yes. */
  onEnd: (id: string) => Promise<void>; reload: () => Promise<SessionInfo[]>;
}) {
  const t = useT();
  const [othersShown, setOthersShown] = useState(OTHERS_FIRST);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  const resultRef = useRef<HTMLParagraphElement>(null);
  const { thisDevice, others } = splitSessions(sessions);
  // What became of one device is said where its row was: the end of a long list is out of sight.
  const [ended, setEnded] = useState<{ id: string; at: number; ok: boolean; text: string } | null>(null);
  const [ending, setEnding] = useState<string | null>(null);
  const endedRef = useRef<HTMLLIElement>(null);
  useEffect(() => {
    if (!ended) return;
    if (!document.activeElement || document.activeElement === document.body) endedRef.current?.focus({ preventScroll: true });
    endedRef.current?.scrollIntoView?.({ block: 'nearest' });
  }, [ended, sessions]);
  /** As below: signed out is said only when the server said yes and the list, read again, no longer has it. */
  const endOne = async (id: string, at: number) => {
    if (ending || busy) return;
    setEnding(id); setResult(null); setEnded(null);
    const yes = await onEnd(id).then(() => true, () => false);
    try {
      const gone = !(await reload()).some((s) => s.id === id);
      setEnded({ id, at, ok: gone, text: t(!gone ? 'settings.devices.oneStillIn' : yes ? 'settings.devices.signedOut' : 'settings.devices.oneGone') });
    } catch { setEnded({ id, at, ok: false, text: t('settings.devices.oneUnchecked') }); }
    finally { setEnding(null); }
  };
  const note = ended && (
    <li ref={endedRef} tabIndex={-1} data-device-ended="" className="outline-none">
      <p role={ended.ok ? 'status' : 'alert'} className={cn('rounded-lg px-3 py-2 text-xs', ended.ok ? 'text-fg-muted' : 'text-danger')}>{ended.text}</p>
    </li>
  );
  const list = others.slice(0, othersShown);
  // Over its row while that is there, else where it was.
  const stands = ended ? list.findIndex((s) => s.id === ended.id) : -1;
  const noteAt = ended ? (stands >= 0 ? stands : Math.min(ended.at, list.length)) : -1;
  const total = others.length + (thisDevice ? 1 : 0);
  const shownCount = Math.min(othersShown, others.length) + (thisDevice ? 1 : 0);

  // The button goes away with the last other device; the keyboard then stands on the result instead of nowhere.
  useEffect(() => {
    if (result && (!document.activeElement || document.activeElement === document.body)) resultRef.current?.focus();
  }, [result]);

  /** What is said comes from the list read again afterwards, never from the click or the answer alone. */
  const endOthers = async () => {
    if (busy || ending) return;
    setBusy(true); setResult(null); setEnded(null);
    const asked = await revokeOtherSessions().then(() => true, () => false);
    try {
      const left = splitSessions(await reload()).others.length;
      if (left === 0) setResult({ ok: true, text: t('settings.devices.othersDone') });
      else setResult({ ok: false, text: t(asked ? 'settings.devices.othersSomeLeft' : 'settings.devices.othersFailed') });
    } catch { setResult({ ok: false, text: t('settings.devices.othersUnchecked') }); }
    finally { setBusy(false); }
  };

  return (
    <Section title={t('settings.devices.title')}>
      <ul className="flex flex-col gap-3">
        {thisDevice && <DeviceRow key={thisDevice.id} session={thisDevice} isThis onSignOut={onSignOut} />}
        {list.map((s, i) => <Fragment key={s.id}>{noteAt === i && note}<DeviceRow session={s} off={busy || !!ending} ending={ending === s.id} onSignOut={() => void endOne(s.id, i)} /></Fragment>)}
        {noteAt === list.length && note}
      </ul>
      {others.length > OTHERS_FIRST && (
        <>
          <p role="status" aria-live="polite" aria-atomic="true" className="text-xs text-fg-muted">{t('settings.devices.count', { total, shown: shownCount })}</p>
          <div className="flex flex-wrap gap-2">
            {othersShown < others.length && <Button size="sm" variant="ghost" onClick={() => setOthersShown((n) => n + OTHERS_STEP)}>{t('settings.devices.showMore')}</Button>}
            {othersShown > OTHERS_FIRST && <Button size="sm" variant="ghost" onClick={() => setOthersShown(OTHERS_FIRST)}>{t('settings.devices.showFewer')}</Button>}
          </div>
        </>
      )}
      {thisDevice && others.length > 0 && (
        <AlertDialog>
          <AlertDialogTrigger asChild>
            <Button variant="secondary" className="self-start" data-sign-out-others="" aria-disabled={busy || !!ending || undefined} onClick={(e) => { if (busy || ending) e.preventDefault(); }}>{t(busy ? 'settings.devices.othersBusy' : 'settings.devices.others')}</Button>
          </AlertDialogTrigger>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>{t('settings.devices.othersAsk')}</AlertDialogTitle>
              <AlertDialogDescription>{t('settings.devices.othersBody')}</AlertDialogDescription>
            </AlertDialogHeader>
            <p className="text-sm text-fg-muted">{t('settings.devices.othersKeeps')} {t('settings.devices.othersLost', { account: t('settings.cat.accountsAi'), devices: t('settingsPage.devices') })}</p>
            <AlertDialogFooter className="flex-wrap">
              <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
              <AlertDialogAction className={buttonVariants({ variant: 'destructive' })} onClick={() => void endOthers()}>{t('settings.devices.othersConfirm')}</AlertDialogAction>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      )}
      <p ref={resultRef} tabIndex={-1} role="status" data-others-result="" className={cn('text-xs outline-none empty:hidden', result?.ok === false ? 'text-danger' : 'text-fg-muted')}>{result?.text}</p>
    </Section>
  );
}
