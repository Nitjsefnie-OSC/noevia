import { useCallback, useEffect, useRef, useState } from 'react';
import { Button } from '../components/ui/button';
import { Switch } from '../components/ui/switch';
import { NovieDiaryError, disableNovieDiary, enableNovieDiary, fetchNovieDiary, type NovieDiary } from '../data/novie-diary';
import { Choice, Row } from './settings-ui';
import '../i18n/common';
import '../i18n/diary';
import { useT } from '../i18n';

// Settings > Account, under the Diary switch: one switch that lets Novie use the Diary until it is turned off. Turning it on asks once,
// in place, with the one consequence that matters. The row is absent for members, on a server without the bridge, and before the first answer.

const WAIT_MS = 10_000;

export function NovieDiarySwitch({ admin }: { admin: boolean }) {
  return admin ? <NovieDiaryRow /> : null;
}

function NovieDiaryRow() {
  const t = useT();
  const [data, setData] = useState<NovieDiary | null>(null);
  const [hidden, setHidden] = useState(false);
  const [loadFailed, setLoadFailed] = useState(false);
  const [asking, setAsking] = useState(false);
  const [token, setToken] = useState('');
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState('');
  const busyNow = useRef(false);
  const seq = useRef(0);
  const switchRef = useRef<HTMLSpanElement>(null);

  const load = useCallback(async () => {
    const mine = ++seq.current;
    try {
      const next = await fetchNovieDiary();
      if (mine !== seq.current) return; // a change made meanwhile has the newer answer
      setData(next); setLoadFailed(false);
    } catch (e) {
      if (mine !== seq.current) return;
      if (e instanceof NovieDiaryError && [401, 403, 404, 405].includes(e.status)) setHidden(true); else setLoadFailed(true);
    }
  }, []);
  useEffect(() => { void load(); return () => { seq.current++; }; }, [load]);

  // Novie's computer picks the access up the next time she uses the Diary, and jobs pause from her first read: look again while someone is looking.
  const changing = data?.state === 'waiting_for_mac' || (data?.state === 'on') !== (data?.jobsPaused === true);
  useEffect(() => {
    if (!changing) return undefined;
    const id = window.setInterval(() => { if (!document.hidden && !busyNow.current) void load(); }, WAIT_MS);
    return () => window.clearInterval(id);
  }, [changing, load]);

  const change = async (run: () => Promise<NovieDiary>, failed: 'diary.novie.onFailed' | 'diary.novie.offFailed') => {
    if (busyNow.current) return;
    busyNow.current = true; seq.current++;
    setBusy(true); setProblem('');
    try {
      setData(await run()); setAsking(false); setLoadFailed(false);
      switchRef.current?.querySelector<HTMLElement>('[role="switch"]')?.focus();
    } catch {
      setProblem(t(failed));
      busyNow.current = false;
      await load(); // whatever went wrong, show what the server holds now
    } finally { busyNow.current = false; setBusy(false); }
  };

  if (hidden || (!data && !loadFailed)) return null;
  const label = t('diary.novie.title');
  if (!data) {
    return (
      <Row label={label} hint={t('diary.novie.loadFailed')}>
        <Button size="sm" variant="secondary" className="max-md:min-h-touch" onClick={() => void load()}>{t('common.tryAgain')}</Button>
      </Row>
    );
  }
  const blocked = !data.available && !data.enabled;
  const hint = blocked ? t(data.unavailableReason === 'no_service_token' ? 'diary.novie.needsKey' : 'diary.novie.notReady')
    : data.state === 'on' ? t('diary.novie.on') : data.state === 'waiting_for_mac' ? t('diary.novie.waiting') : t('diary.novie.off');
  const tokens = data.candidateTokens;
  const mustChoose = tokens.length > 1;
  return (
    <div data-novie-diary={data.state} className="flex flex-col rounded-lg bg-surface">
      <Row label={label} hint={asking && !data.enabled ? undefined : hint}>
        <span ref={switchRef} className="flex min-h-touch items-center">
          <Switch aria-label={label} checked={data.enabled} disabled={busy || blocked}
            onCheckedChange={(v) => { setProblem(''); if (v) { setToken(''); setAsking(true); } else { setAsking(false); void change(disableNovieDiary, 'diary.novie.offFailed'); } }} />
        </span>
      </Row>
      {data.state === 'on' && data.deviceCode && <p data-novie-diary-code className="m-0 px-3 pb-3 text-xs text-fg-muted">{t('diary.novie.code', { code: data.deviceCode })}</p>}
      {data.jobsPaused && !asking && <p role="status" data-novie-diary-paused className="m-0 px-3 pb-3 text-xs text-fg-muted">{t('diary.novie.paused')}</p>}
      {asking && !data.enabled && (
        <div role="group" aria-label={label} data-novie-diary-confirm className="mx-3 flex flex-col gap-3 border-t border-border py-3">
          <p className="m-0 text-sm text-fg">{t('diary.novie.confirm')}</p>
          <p data-novie-diary-pauses className="m-0 text-xs text-fg-muted">{t('diary.novie.pauses')}</p>
          {mustChoose && <Choice label={t('diary.novie.which')} options={tokens.map((x) => [x.id, x.label] as const)} value={token} onChange={setToken} disabled={busy} />}
          <span className="flex flex-wrap gap-2">
            <Button variant="brand" className="max-md:min-h-touch" autoFocus disabled={busy || (mustChoose && !token)}
              onClick={() => void change(() => enableNovieDiary(mustChoose ? token : undefined), 'diary.novie.onFailed')}>{t('diary.novie.turnOn')}</Button>
            <Button variant="ghost" className="max-md:min-h-touch" disabled={busy}
              onClick={() => { setAsking(false); switchRef.current?.querySelector<HTMLElement>('[role="switch"]')?.focus(); }}>{t('common.cancel')}</Button>
          </span>
        </div>
      )}
      {problem && <p role="alert" className="m-0 px-3 pb-3 text-xs text-danger">{problem}</p>}
    </div>
  );
}
