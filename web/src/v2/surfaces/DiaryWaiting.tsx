import { useEffect, useRef, useState } from 'react';
import { Button } from '../components/ui/button';
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle, AlertDialogTrigger } from '../components/ui/alert-dialog';
import { diaryTalkOf } from '../data/diary-talk';
import { forgetUnsentDiaryWords, unsentDiaryWords, waitingDiaryDays, type UnsentWords } from '../../shared/diary-unsent';
import { formatLongDay } from '../i18n/format';
import { useT } from '../i18n';
import '../i18n/common';
import '../i18n/diary';
import './diary-talk.css';

/** Words of other days that this tab still holds: what was sent goes on its way, and each day is named until it is safe. Without `onOpen` there is no conversation here
 *  to send them with (the Diary's old page): then they can be copied. */
export function DiaryWaiting({ userId, shown, today, onOpen }: { userId: string; shown: readonly string[]; today: string; onOpen?: (day: string) => void }) {
  const t = useT();
  const [, again] = useState(0);
  const went = useRef(new Set<string>());
  const words = unsentDiaryWords(userId), waiting = waitingDiaryDays(userId);
  const wants = onOpen ? [...waiting.keys()].filter((d) => !shown.includes(d)).join(' ') : '';
  // A day stays watched once it was: its answer goes on, and the page hears when his words are safe.
  useEffect(() => { for (const d of wants.split(' ')) if (d) went.current.add(d); again((n) => n + 1); }, [wants]);
  const watched = [...went.current].filter((d) => !shown.includes(d)).join(' ');
  useEffect(() => {
    const leave = watched.split(' ').filter(Boolean).flatMap((d) => { const talk = diaryTalkOf(userId, d); return [talk.subscribe(() => again((n) => n + 1)), talk.watch()]; });
    return () => { for (const run of leave) run(); };
  }, [userId, watched]);
  const rows = new Map<string, UnsentWords[]>();
  for (const w of words) if (!shown.includes(w.day)) rows.set(w.day, [...(rows.get(w.day) ?? []), w]);
  const name = (d: string) => formatLongDay(new Date(`${d}T12:00:00`), d.slice(0, 4) !== today.slice(0, 4), t.locale);
  return <>
    {[...rows].map(([d, own]) => (
      <div key={d} role="status" className="dt-note" data-waiting={d}>
        <p>{t(own.some((w) => w.kind === 'sent') ? 'diary.talk.waitSent' : own.some((w) => w.kind === 'typed') ? 'diary.talk.waitTyped' : 'diary.talk.waitChange', { day: name(d) })}</p>
        {onOpen ? <Button size="sm" variant="outline" onClick={() => onOpen(d)}>{t('diary.openDay')}</Button> : <><CopyWords words={own.map((w) => w.words).join('\n\n')} /><Discard day={d} onYes={() => { diaryTalkOf(userId, d).close(); forgetUnsentDiaryWords(userId, d); again((n) => n + 1); }} /></>}
      </div>
    ))}
    {[...waiting].filter(([d, w]) => w.queued && !shown.includes(d) && !rows.has(d)).map(([d]) => <p key={d} role="status" className="dt-quiet" data-waiting-server={d}>{t('diary.talk.waitQueued', { day: name(d) })}</p>)}
    {[...went.current].filter((d) => !shown.includes(d) && diaryTalkOf(userId, d).get().deleted).map((d) => <p key={d} role="status" className="dt-quiet" data-waited-gone={d}>{t('diary.talk.waitGone', { day: name(d) })}</p>)}
    {/* Said once all of a day's words are there, and only of words the file really has. */}
    {[...went.current].filter((d) => !shown.includes(d) && !rows.has(d) && !waiting.has(d) && diaryTalkOf(userId, d).get().arrived).map((d) => <p key={d} role="status" className="dt-quiet" data-waited={d}>{t('diary.talk.waitDone', { day: name(d) })}</p>)}
  </>;
}

/** Copies his words, and says so only when the browser did it. */
export function CopyWords({ words }: { words: string }) {
  const t = useT();
  const [did, setDid] = useState<'yes' | 'no' | null>(null);
  const copy = async () => { try { await navigator.clipboard.writeText(words); setDid('yes'); } catch { setDid('no'); } };
  return <span className="flex flex-wrap items-center gap-2"><Button size="sm" variant="outline" onClick={() => void copy()}>{t('common.copy')}</Button>{did && <small role="status">{t(did === 'yes' ? 'diary.talk.copied' : 'diary.talk.copyFailed')}</small>}</span>;
}

/** Puts unsaved words of a day away, after a question. */
export function Discard({ day, onYes }: { day: string; onYes: () => void }) {
  const t = useT();
  return (
    <AlertDialog>
      <AlertDialogTrigger asChild><Button size="sm" variant="ghost">{t('diary.discard')}</Button></AlertDialogTrigger>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{t('diary.discardTitle')}</AlertDialogTitle>
          <AlertDialogDescription>{t('diary.discardBody', { day: formatLongDay(new Date(`${day}T12:00:00`), true, t.locale) })}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter><AlertDialogCancel>{t('diary.keepIt')}</AlertDialogCancel><AlertDialogAction onClick={onYes}>{t('diary.discard')}</AlertDialogAction></AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
