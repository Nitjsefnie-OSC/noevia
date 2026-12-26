import { useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ChevronLeft, ChevronRight } from 'lucide-react';
import { plainError } from '../lib/errors';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { HeldHash, useSubroute } from '../shell/routes';
import { openSettingsPage } from '../shell/settings-nav';
import { useDiaryStorageChanged, useSharingHidden } from '../data/diary-sharing';
import { ImportOfferNote, StorageBanner, useStorageHealth } from './DiaryStorage';
import { Later, lazyNamed } from '../shell/lazy';

// The Files workspace, Sharing and Extras are fetched when their tab is first opened; the journal itself is the first thing the Diary shows.
const DiaryFiles = lazyNamed(() => import('./DiaryFiles'), 'DiaryFiles');
const DiaryShare = lazyNamed(() => import('./DiaryShare'), 'DiaryShare');
const DiaryExtras = lazyNamed(() => import('./DiaryExtras'), 'DiaryExtras');
import { NoeviaMark } from '../components/NoeviaMark';
import { useSession } from '../data/session';
import { dayBody, dayMatches, dayTitle, isDayId, forgetDay, hasNoteWords, listUnsavedDays, searchWords } from '../lib/diary-model';
import { fetchDiaryMonth, fetchDiarySource } from '../../shared/api';
import { dayLabel, localDay, monthLabel, shiftDay, splitDays } from '../../shared/diary-data';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { DiaryCalendar } from './DiaryCalendar';
import { DiaryEditor } from './DiaryEditor';
import { DiaryTalk } from './DiaryTalk';
import { DiaryWaiting } from './DiaryWaiting';
import { useTalkSwitch } from '../data/diary-talk-switch';
import { unsentDiaryWords } from '../../shared/diary-unsent';
import { DiaryOnThisDay } from './DiaryOnThisDay';
import { safeSession, type SafeStorage } from '../../shared/safe-storage';
import { useT } from '../i18n';
import '../i18n/diary';
import '../i18n/common';

type Section = 'journal' | 'files' | 'sharing' | 'extras';
const SECTIONS: readonly string[] = ['journal', 'files', 'sharing', 'extras'];

function draftStore(): SafeStorage {
  return safeSession;
}

/**
 * The Diary: write today's entry (or any other day) and save it, and read what you have written, month by month. The months
 * come from the server (GET /api/diary/source) and each month's text from GET /api/diary/today?month=; saving goes through
 * the Diary's own file routes (see DiaryEditor). Nothing is invented and no entry text is logged.
 */
export function DiarySurface() {
  const t = useT();
  const userId = useSession().user.id;
  const [today, setToday] = useState(() => localDay());
  const [editing, setEditing] = useState(today);
  const [editorOpen, setEditorOpen] = useState(false);
  // The Diary is a conversation when the server says so; calendar, list and the day's page are one step behind it. While nobody knows, the box stays: his words wait in it.
  const sw = useTalkSwitch();
  const says = sw.says ? sw.says === 'on' : sw.asked ? true : null;
  // Nothing changes under his hands: not while he writes on the old page, and not while words of his wait in the conversation.
  const shownAs = useRef<boolean | null>(null);
  if (says !== null && (shownAs.current === null || (says ? !editorOpen : unsentDiaryWords(userId).length === 0))) shownAs.current = says;
  const talkOn = shownAs.current === true;
  const [chosen, setView] = useState<'talk' | 'calendar' | 'list' | 'day'>('talk');
  const view = chosen === 'talk' && !talkOn ? 'calendar' : chosen;
  const [talkDay, setDay] = useState(today);
  const [evening, setEvening] = useState<string | null>(null);
  const setTalkDay = (day: string) => { setDay(day); setEvening(null); };
  const [restore, setRestore] = useState<string | null>(null);
  const back = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => { if (view === 'day') back.current?.focus(); }, [view]);
  // Back in the month the focus is on the day he came from, while the box above it is still being read. When it has grown, that day is kept in view
  // (Safari does not hold the place by itself).
  useLayoutEffect(() => {
    const at = document.activeElement;
    if (editorOpen && at?.closest('.journal-days')) at.scrollIntoView?.({ block: 'nearest' });
  }, [editorOpen]);
  const [drafts, setDrafts] = useState<string[]>([]);
  const [discardDay, setDiscardDay] = useState<string | null>(null);
  const [pick, setPick] = useState('');
  const [months, setMonths] = useState<{ id: string; label: string }[] | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [days, setDays] = useState<[string, string][] | null>(null);
  const [error, setError] = useState('');
  const [monthError, setMonthError] = useState('');
  const [tick, setTick] = useState(0);
  const [notice, setNotice] = useState('');
  // List search (D3b): filters only the days of the month already read; it is cleared when the month changes and makes no request.
  const [query, setQuery] = useState('');
  const searchBox = useRef<HTMLInputElement>(null);
  const words = useMemo(() => searchWords(query, t.locale), [query, t.locale]);
  useEffect(() => { setQuery(''); }, [open]);
  const justSaved = useRef<string | null>(null);
  const sub = useSubroute();
  // The sections are entries of the Diary's menu (shell/Rail.tsx, DiaryList); the address says which one is open.
  const hideSharing = useSharingHidden();
  const held = useContext(HeldHash) !== null;
  // Two addresses now live in Settings: where the Diary is kept and, for a Diary in the person's own storage, the apps that have access.
  const moved = sub === 'storage' ? 'Integrations' : sub === 'sharing' && hideSharing ? 'Devices' : null;
  const tab = (SECTIONS.includes(sub) && !moved ? sub : 'journal') as Section;
  useEffect(() => {
    if (!moved || held) return;
    // First the plain Diary, so that Back and Close in Settings return here and not to the old address. No clean-up: the change itself re-renders this page,
    // which would take the listener away before it is told.
    window.addEventListener('hashchange', () => openSettingsPage(moved), { once: true });
    window.location.replace('#/diary');
  }, [moved === null, held]);
  // Storage health: read when the Diary opens, on focus, and after a save (revision). A copy of the old Diary also moves the months.
  const [revision, setRevision] = useState(0);
  const storage = useStorageHealth(revision);
  useDiaryStorageChanged(useCallback(() => { setTick((n) => n + 1); setRevision((n) => n + 1); }, []));
  // The Files section is built the first time it is opened, and then kept (hidden) so an open file and its unsaved text are not torn down.
  const [filesSeen, setFilesSeen] = useState(false);
  useEffect(() => { if (tab === 'files') setFilesSeen(true); }, [tab]);

  // Unsaved writing kept in this tab for days other than the one open: offered back after a reload. For the open day itself only what the box of the month
  // does not show: a note half changed or not added yet.
  useEffect(() => {
    const store = draftStore();
    setDrafts(store ? listUnsavedDays(store, userId).filter((d) => d !== editing || (view !== 'day' && hasNoteWords(store, userId, d))) : []);
  }, [userId, editing, discardDay, view]);

  useEffect(() => {
    let live = true;
    fetchDiarySource().then((r) => {
      if (!live) return;
      const rows = [...new Map(r.months.map((m) => [m.id, m])).values()].sort((a, b) => b.id.localeCompare(a.id));
      setMonths(rows);
      setOpen((cur) => cur ?? today.slice(0, 7));
    }).catch((e: unknown) => { if (live) setError(plainError(e, t('diary.readFailed'))); });
    return () => { live = false; };
  }, [tick]);
  useEffect(() => {
    if (!open) { setDays(null); return; }
    let live = true;
    setDays(null);
    setMonthError('');
    fetchDiaryMonth(open)
      .then((c) => {
        if (!live) return;
        const rows = Object.entries(splitDays(c.todayLog ?? '')).sort((a, b) => b[0].localeCompare(a[0]));
        setDays(rows);
        // A saved day that the month does not list yet is said out loud rather than left to look lost.
        const day = justSaved.current;
        justSaved.current = null;
        setNotice(day && day.startsWith(open) && !rows.some(([d]) => d === day) ? t('diary.savedNotListed') : '');
      })
      .catch((e: unknown) => { if (live) setMonthError(plainError(e, t('diary.monthFailed'))); });
    return () => { live = false; };
  }, [open, tick]);

  const changeMonth = (id: string) => {
    if (id === open) return;
    setDays(null);
    setMonthError('');
    setOpen(id);
  };
  /** The day's page in the editor. */
  const openPage = (day: string) => {
    changeMonth(day.slice(0, 7));
    setEditing(day);
    setView('day');
  };
  const selectDay = (day: string) => {
    if (!talkOn) { openPage(day); return; }
    setTalkDay(day);
    setView('talk');
  };
  const previous = shiftDay(editing, -1);
  const next = shiftDay(editing, 1);
  const saved = async (day: string) => {
    justSaved.current = day;
    setOpen(day.slice(0, 7));
    setTick((n) => n + 1);
    setRevision((n) => n + 1);
  };
  const forget = (day: string) => {
    const store = draftStore();
    if (store) forgetDay(store, userId, day);
    setDiscardDay(null);
  };

  // What he came for stands first: the box for today, or for the day he opened. One place in every view, so a change of view never tears it down.
  const offers = (
    <>
        {!talkOn && sw.says === 'old' && <p role="status" data-diary-old="" className="text-sm text-fg-muted">{t('diary.talk.old')}</p>}
        {notice && <p role="status" className="text-sm text-fg-muted">{notice}</p>}
        {drafts.map((d) => (
          <div key={d} role="note" className="flex flex-wrap items-center gap-2 rounded-md bg-surface px-3 py-2 text-sm text-fg-muted">
            <span className="flex-1">{t('diary.unsavedFor', { day: dayTitle(d, today) })}</span>
            <Button size="sm" variant="outline" onClick={() => openPage(d)}>{t('diary.continueIt')}</Button>
            {/* The open day's words are still in its editor: there he discards exactly what he sees. */}
            {d !== editing && <Button size="sm" variant="ghost" onClick={() => setDiscardDay(d)}>{t('diary.discard')}</Button>}
          </div>
        ))}
    </>
  );
  const writing = (
    <div data-diary-writing="" className={cn('journal-write', view !== 'day' && 'journal-write-first')}>
        {offers}
        <DiaryWaiting userId={userId} shown={[]} today={today} onOpen={talkOn ? selectDay : undefined} />
        {/* With the conversation there is one place to write; the day's page is opened from there. */}
        {(!talkOn || view === 'day') && <DiaryEditor
          key={editing}
          userId={userId}
          day={editing}
          today={today}
          onSaved={saved}
          onOpen={setEditorOpen}
          layout={view === 'day' ? 'notes' : 'page'}
          onTalk={talkOn ? () => { setTalkDay(editing); setView('talk'); } : undefined}
          onClose={editing === today ? undefined : () => {
            setEditing(today);
            if (view === 'day') changeMonth(today.slice(0, 7));
          }}
        />}
    </div>
  );
  const otherDay = (
        <form
          className="flex flex-wrap items-center gap-2 text-sm text-fg-muted"
          onSubmit={(e) => { e.preventDefault(); if (isDayId(pick) && pick <= today) { selectDay(pick); setPick(''); } }}
        >
          <label htmlFor="diary-other-day">{t('diary.writeOther')}</label>
          <Input id="diary-other-day" type="date" value={pick} max={today} onChange={(e) => setPick(e.target.value)} className="w-auto" />
          <Button type="submit" size="sm" variant="outline" disabled={!isDayId(pick) || pick > today}>{t('diary.openDay')}</Button>
        </form>
  );

  const discard = (
        <AlertDialog open={discardDay !== null} onOpenChange={(o) => { if (!o) setDiscardDay(null); }}>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>{t('diary.discardTitle')}</AlertDialogTitle>
              <AlertDialogDescription>{discardDay ? t('diary.discardBody', { day: dayTitle(discardDay, today) }) : ''}</AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel>{t('diary.keepIt')}</AlertDialogCancel>
              <AlertDialogAction onClick={() => { if (discardDay) forget(discardDay); }}>{t('diary.discard')}</AlertDialogAction>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
  );

  // Until the server has said which of the two it is, neither is shown: no page that is gone a moment later.
  if (shownAs.current === null && tab === 'journal') return <SurfaceLayout title={t('diary.title')}><p role="status" data-diary-wait="" className="text-sm text-fg-muted">{t('common.loading')}</p></SurfaceLayout>;
  if (view === 'talk' && tab === 'journal') {
    return <>
      <DiaryTalk userId={userId} day={talkDay} today={today} evening={evening} onDay={setTalkDay}
        onNewDay={(now, before) => { setToday(now); setEditing((d) => (d === today ? now : d)); setDay(now); setEvening(before); }} onPage={openPage}
        offers={<><StorageBanner storage={storage} /><ImportOfferNote storage={storage} onOpen={() => openSettingsPage('Integrations')} />{offers}</>}
        onCalendar={() => { changeMonth(talkDay.slice(0, 7)); setRestore(talkDay === today ? null : talkDay); setView('calendar'); }} />
      {discard}
    </>;
  }

  const heading = tab === 'journal' ? t('diary.title') : t(`diary.tab.${tab}`);

  return (
    <SurfaceLayout title={heading} ownHeading>
      <Column width={tab === 'files' || (tab === 'journal' && view === 'calendar') ? 'page' : 'diary'} className={cn('journal-column flex flex-col gap-6 py-12', tab === 'journal' && view === 'calendar' && 'journal-wide')}>
        <div className="diary-head"><div className="diary-head-t">
          <span className="mb-2 flex items-center gap-2 text-xs text-fg-subtle"><NoeviaMark className="size-4" />{tab === 'journal' ? t('diary.privateJournal') : t('diary.title')}</span>
          <h1 className="display h1" data-diary-heading={tab}>{heading}</h1>
          {tab === 'journal' && !talkOn && <p className="diary-priv-line">{t('diary.intro')}</p>}
        </div></div>

        <StorageBanner storage={storage} />
        <ImportOfferNote storage={storage} onOpen={() => openSettingsPage('Integrations')} />

        {filesSeen && (
          <div data-diary-section="files" hidden={tab !== 'files'}>
            <Later><DiaryFiles userId={userId} storage={storage} active={tab === 'files'} /></Later>
          </div>
        )}
        {tab === 'sharing' && (hideSharing === false || hideSharing === null) && <div data-diary-section="sharing"><Later><DiaryShare /></Later></div>}
        {tab === 'extras' && <div data-diary-section="extras"><Later><DiaryExtras /></Later></div>}
        {/* The journal stays mounted while another section is open, so a half-written entry is never torn down. */}
        <div data-diary-section="journal" hidden={tab !== 'journal'} className="flex flex-col gap-6">
        {talkOn && <Button variant="ghost" size="sm" data-back-talk="" className="-ml-3 self-start justify-start phone:min-h-touch" onClick={() => setView('talk')}><ChevronLeft /> {t('diary.talk.back')}</Button>}
        {view === 'day' && (
          <div className="journal-day-nav">
            <button ref={back} type="button" className="journal-back" data-back-month onClick={() => {
              setRestore(editing);
              changeMonth(editing.slice(0, 7));
              setEditing(today);
              setView('calendar');
            }}>
              <ChevronLeft /> {monthLabel(editing.slice(0, 7), t.locale)}
            </button>
            <button type="button" disabled={editing <= '0001-01-01'} aria-label={dayLabel(previous, t.locale)} onClick={() => selectDay(previous)}><ChevronLeft /></button>
            <button type="button" disabled={editing >= today} aria-label={dayLabel(next, t.locale)} onClick={() => selectDay(next)}><ChevronRight /></button>
          </div>
        )}
        {writing}
        {view !== 'day' && (
          <div className="journal-view" role="group" aria-label={t('diary.entries')}>
            <button type="button" aria-pressed={view === 'calendar'} onClick={() => {
              setRestore(null);
              setView('calendar');
            }}>{t('diary.cal.calendar')}</button>
            <button type="button" data-journal-list aria-pressed={view === 'list'} onClick={() => {
              if (months?.length && !months.some(m => m.id === open)) changeMonth(months[0].id);
              setView('list');
            }}>{t('diary.cal.list')}</button>
          </div>
        )}
        {view === 'calendar' && <DiaryCalendar month={open ?? today.slice(0, 7)} today={today} days={days}
          months={months} error={error || monthError} change={changeMonth} select={selectDay} restore={restore}
          retry={() => { setMonthError(''); setError(''); setTick(n => n + 1); }} />}
        {otherDay}

        {(view === 'list' || (view === 'day' && !editorOpen && days?.some(([day]) => day === editing))) && <div className="flex flex-col gap-4 border-t border-border pt-6">
          <h2 className="text-sm font-medium text-fg">{t('diary.entries')}</h2>
          {error && <p role="alert" className="text-sm text-danger">{error}</p>}
          {monthError && <p role="alert" className="text-sm text-danger">{monthError}</p>}
          {!error && months === null && <p className="text-sm text-fg-subtle">{t('diary.reading')}</p>}
          {months?.length === 0 && <p className="text-sm text-fg-subtle">{t('diary.none')}</p>}
          {view === 'list' && months && months.length > 0 && (
            <div role="radiogroup" aria-label={t('diary.month')} className="flex flex-wrap gap-1.5">
              {months.map((m) => (
                <button key={m.id} type="button" role="radio" aria-checked={open === m.id} onClick={() => changeMonth(m.id)}
                  className={cn('inline-flex h-7 items-center rounded-full px-3 text-xs transition-colors duration-instant', open === m.id ? 'bg-selected font-medium text-fg ring-2 ring-brand' : 'text-fg-muted hover:bg-field hover:text-fg')}>
                  {m.label}
                </button>
              ))}
            </div>
          )}
          {open && days === null && !error && !monthError && <p className="text-sm text-fg-subtle">{t('diary.readingMonth')}</p>}
          {days?.length === 0 && <p className="text-sm text-fg-subtle">{t('diary.emptyMonth')}</p>}
          {view === 'list' && days && days.length > 0 && (() => {
            const shown = days.filter(([, text]) => dayMatches(text, words, t.locale)).length;
            return (
              <div data-diary-search className="flex flex-col gap-1.5">
                <div className="flex items-center gap-2">
                  <Input ref={searchBox} type="text" role="searchbox" enterKeyHint="search" autoComplete="off" value={query} aria-label={t('diary.search.label')} placeholder={t('diary.search.label')}
                    className="flex-1" onChange={(e) => setQuery(e.target.value)}
                    onKeyDown={(e) => { if (e.key === 'Escape' && query) { e.preventDefault(); e.stopPropagation(); setQuery(''); } }} />
                  {query && <Button type="button" variant="ghost" onClick={() => { setQuery(''); searchBox.current?.focus(); }}>{t('diary.search.clear')}</Button>}
                </div>
                <p role="status" className="min-h-4 text-xs text-fg-subtle">{words.length > 0 ? t('diary.search.count', { shown, total: days.length }) : ''}</p>
                {words.length > 0 && shown === 0 && <p className="text-sm text-fg-subtle">{t('diary.search.none')}</p>}
              </div>
            );
          })()}
          {days?.filter(([day, text]) => view === 'day' ? day === editing && !editorOpen : !(editorOpen && day === editing) && (view !== 'list' || dayMatches(text, words, t.locale))).map(([day, text]) => (
            <article key={day} className="flex flex-col gap-1.5 border-t border-border pt-4">
              <div className="flex items-center justify-between gap-2">
                <h3 className="text-sm font-medium text-fg-muted">{dayTitle(day, today)}</h3>
                <Button size="sm" variant="ghost" aria-label={t('diary.editDay', { day: dayTitle(day, today) })} onClick={() => (talkOn ? selectDay(day) : setEditing(day))}>{t(talkOn ? 'diary.openDay' : 'common.edit')}</Button>
              </div>
              <div className="break-words text-prose text-fg"><MarkdownPreview text={dayBody(text, day)} /></div>
            </article>
          ))}
        </div>}
        <DiaryOnThisDay today={today} refresh={revision} onOpen={selectDay} />
        </div>

        {discard}
      </Column>
    </SurfaceLayout>
  );
}
