import { useEffect, useRef, useState } from 'react';
import { plainError } from '../lib/errors';
import { go } from '../shell/routes';
import { Button } from '../components/ui/button';
import { Textarea } from '../components/ui/textarea';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { fetchDiaryMonth } from '../../shared/api';
import { readFile, writeFile, type DiaryFile } from '../../shared/diary-workspace';
import { splitDays } from '../../shared/diary-data';
import { composeEntry, composeKey as composeKeyOf, dayBody, dayTitle, editWords, entryPath, isEntryDirty, readDraft, readNoteEdit, saveFailure, splitEntry, writeDraft, writeNoteEdit, type NoteEdit, type SaveFailure } from '../lib/diary-model';
import { appendNote, noteTime, parseNotes, replaceNote } from '../lib/diary-notes';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { usePref } from '../lib/persist';
import { cn } from '../lib/utils';
import { safeSession, type SafeStorage } from '../../shared/safe-storage';
import { useT } from '../i18n';
import '../i18n/diary';
import '../i18n/common';

type Load = { phase: 'loading' } | { phase: 'error'; message: string } | { phase: 'elsewhere' } | { phase: 'ready' };
type Ask = null | 'useSaved' | 'keepMine' | 'clear' | 'discard';

/** This tab's own storage for the unsaved draft; null where the browser has it turned off. */
function draftStore(): SafeStorage {
  return safeSession;
}

/**
 * Writes one day of the Diary. It opens the day's file (POST /api/diary/file), shows the text under its date heading, and
 * saves with PUT /api/diary/file carrying the version it read, the way classic's editor does: if the day changed somewhere
 * else the server answers 409 and nothing is replaced until the person chooses. The text is kept in this tab as it is typed
 * and comes back after a reload; it is removed when the entry is saved or discarded. Entry text is never logged.
 */
export function DiaryEditor({ userId, day, today, onSaved, onClose, onOpen, onTalk, layout = 'page' }: {
  userId: string;
  day: string;
  today: string;
  /** `notes` (a day opened from the calendar): the day reads as notes with a box to add one; the whole page stays one tap away. */
  layout?: 'page' | 'notes';
  /** Called after a successful save so the reader can read the month again. */
  onSaved: (day: string) => void | Promise<void>;
  /** Set when a day other than today is open: goes back to today. */
  onClose?: () => void;
  /** True while the day's text is in the writing box, so the reader does not show the same day twice. */
  onOpen?: (open: boolean) => void;
  /** Set when the Diary is a conversation: where a day without a page of its own is read and changed. */
  onTalk?: () => void;
}) {
  const t = useT();
  const path = entryPath(day);
  const [load, setLoad] = useState<Load>({ phase: 'loading' });
  const [attempt, setAttempt] = useState(0);
  const [base, setBase] = useState<{ content: string | null; version: string | null }>({ content: null, version: null });
  const [heading, setHeading] = useState<string | null>(null);
  const [saved, setSaved] = useState('');
  const [text, setText] = useState('');
  const [restored, setRestored] = useState(false);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<SaveFailure | null>(null);
  const [stored, setStored] = useState<DiaryFile | null>(null);
  const [status, setStatus] = useState('');
  const [ask, setAsk] = useState<Ask>(null);
  const box = useRef<HTMLTextAreaElement>(null);
  const [dayLayout, setDayLayout] = usePref<'notes' | 'page'>('diaryDayLayout', 'notes');
  const asNotes = layout === 'notes' && dayLayout !== 'page';
  // A note being changed: which one, what stood there when he began, and his words so far. It outlives a change of view, so it never counts by its number alone.
  const [edit, setEdit] = useState<NoteEdit | null>(() => readNoteEdit(draftStore(), userId, day)?.edit ?? null);
  // Words of an edit that was never saved and has lost its note, or was left for another one. Shown until he takes or discards them.
  const [aside, setAside] = useState(() => readNoteEdit(draftStore(), userId, day)?.aside ?? '');
  // Both are kept in this tab as he types, so another day, a reload or leaving the Diary takes nothing from him; gone once saved, cancelled or discarded.
  useEffect(() => { writeNoteEdit(draftStore(), userId, day, { edit, aside }); }, [edit, aside, userId, day]);
  const composeKey = composeKeyOf(userId, day);
  const [compose, setComposeState] = useState(() => draftStore()?.getItem(composeKey) ?? '');
  // The note being written is kept in this tab like the page draft, and dropped once it is in the text.
  const setCompose = (v: string) => {
    setComposeState(v);
    const store = draftStore();
    if (!store) return;
    if (v.trim()) store.setItem(composeKey, v); else store.removeItem(composeKey);
  };

  const adopt = (file: { content: string | null; version: string | null }) => {
    const split = splitEntry(file.content, day);
    // The box shows the writing without the spaces that end the file; they are put back on save.
    const parts = { heading: split.heading, body: split.body.replace(/\s+$/, '') };
    setBase({ content: file.content, version: file.version });
    setHeading(parts.heading);
    setSaved(parts.body);
    return parts;
  };

  useEffect(() => {
    let live = true;
    setLoad({ phase: 'loading' }); setFailure(null); setStored(null); setStatus(''); setRestored(false);
    const month = day.slice(0, 7);
    Promise.all([
      readFile(path),
      // A day the Diary already holds in a place other than its own day file must not get a second copy written beside it.
      fetchDiaryMonth(month).then((c) => (splitDays(c.todayLog ?? '')[day] ?? '').trim()).catch(() => ''),
    ]).then(([file, existing]) => {
      if (!live) return;
      if (file.content === null && existing) { setLoad({ phase: 'elsewhere' }); return; }
      const parts = adopt(file);
      const store = draftStore();
      const draft = store ? readDraft(store, userId, day) : null;
      if (draft && isEntryDirty(parts.body, draft.text)) {
        setText(draft.text); setRestored(true);
        // The saved day moved on since this draft was started: say so before anything can overwrite it.
        if (draft.version !== file.version) {
          setBase({ content: file.content, version: draft.version });
          setStored(file);
          setFailure({ kind: 'conflict', message: t('diary.ed.changedSinceStarted') });
        }
      } else {
        setText(parts.body);
        if (draft && store) writeDraft(store, userId, day, null);
      }
      setLoad({ phase: 'ready' });
    }).catch((e: unknown) => {
      if (live) setLoad({ phase: 'error', message: plainError(e, t('diary.ed.openFailed')) });
    });
    return () => { live = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [day, attempt, userId]);

  const dirty = load.phase === 'ready' && isEntryDirty(saved, text);
  // Keep the unsaved text in this tab, and drop it the moment there is nothing unsaved.
  useEffect(() => {
    if (load.phase !== 'ready') return;
    const store = draftStore();
    if (store) writeDraft(store, userId, day, dirty ? { text, version: base.version } : null);
  }, [load.phase, dirty, text, base.version, userId, day]);
  // Closing the tab with unsaved text asks first.
  useEffect(() => {
    if (!dirty) return;
    const warn = (e: BeforeUnloadEvent) => { e.preventDefault(); };
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, [dirty]);

  const ready = load.phase === 'ready';
  useEffect(() => { onOpen?.(ready); return () => onOpen?.(false); }, [ready, onOpen]);
  const conflict = failure?.kind === 'conflict';

  const save = async (version: string | null = base.version, body: string = text): Promise<boolean> => {
    if (busy) return false;
    setBusy(true); setFailure(null); setStored(null); setStatus(t('common.saving'));
    try {
      const content = composeEntry({ heading, body });
      const file = await writeFile({ path, content, version });
      const parts = adopt({ content: file.content ?? content, version: file.version });
      setText(parts.body);
      setRestored(false);
      setStatus(t('diary.ed.saved'));
      await onSaved(day);
      return true;
    } catch (e) {
      const f = saveFailure(e);
      setFailure(f); setStatus('');
      if (f.kind === 'conflict') { try { setStored(await readFile(path)); } catch { /* the notice stays; Reload shows the saved day */ } }
      return false;
    } finally { setBusy(false); }
  };

  // Notes: every change is the whole day written back through the same versioned save, so a conflict or an unsure save reads the same.
  const addNote = async () => {
    if (!compose.trim()) return;
    const next = appendNote(text, compose, noteTime());
    // Keep the typed draft in the compose box until save succeeds so a failed save never drops it or renders a phantom note.
    if (await save(base.version, next)) {
      setCompose('');
    }
  };
  /** The edit still has its note: the same text under the same time at the same place. Only then may it be shown there, and only then may it replace anything. */
  const holds = (e: NoteEdit | null, body: string): boolean => {
    const n = e && parseNotes(body)[e.index];
    return !!e && !!n && n.time === e.time && n.text === e.from;
  };
  const saveNote = () => {
    if (!edit || !holds(edit, text)) return; // looked at again here: his words then stand above the notes, and nothing is written
    const next = replaceNote(text, edit.index, edit.text);
    setText(next);
    setEdit(null);
    void save(base.version, next);
  };

  const onSave = () => {
    if (!text.trim() && saved.trim()) { setAsk('clear'); return; }
    void save();
  };
  const discard = () => {
    setText(saved); setRestored(false); setFailure(null); setStored(null); setStatus('');
    const store = draftStore();
    if (store) writeDraft(store, userId, day, null);
  };
  const useSaved = () => {
    if (!stored) return;
    const parts = adopt(stored);
    setText(parts.body); setRestored(false); setFailure(null); setStored(null); setStatus(t('diary.ed.showingSaved'));
  };
  const keepMine = () => { if (stored) void save(stored.version); };

  const title = dayTitle(day, today);
  const notes = asNotes ? parseNotes(text) : [];
  const changing = asNotes && holds(edit, text) ? edit : null;
  const join = (...parts: string[]) => parts.filter(Boolean).join('\n\n');
  const kept = join(aside, changing ? '' : editWords(edit));
  const editButton = (i: number) => (
    <Button variant="ghost" size="sm" disabled={busy || conflict} aria-label={t('diary.notes.editAria', { n: i + 1 })}
      onClick={() => { setAside(join(aside, editWords(edit))); setEdit({ index: i, time: notes[i].time, from: notes[i].text, text: notes[i].text }); }}>{t('common.edit')}</Button>
  );
  // A first note without a time would have a row for its Edit alone: that button stands beside the choice of layout instead, and his words come sooner.
  const editAbove = notes.length > 0 && !notes[0].time;

  return (
    <section aria-label={t('diary.ed.aria')} data-diary-phase={load.phase} className="flex flex-col gap-3">
      <div className="flex items-start justify-between gap-3">
        <div className="flex flex-col gap-1">
          <h2 className="font-diary font-display-greeting text-xl">{title}</h2>
          {day === today && <p className="text-sm text-fg-muted">{t('diary.ed.breath')}</p>}
          {layout === 'notes' && <span className="journal-filename">{day}.md</span>}
        </div>
        {onClose && <Button variant="ghost" size="sm" onClick={onClose}>{t('diary.ed.backToToday')}</Button>}
      </div>

      {load.phase === 'loading' && <p role="status" className="text-sm text-fg-subtle">{t('diary.ed.opening')}</p>}
      {load.phase === 'error' && (
        <div role="alert" className="flex flex-col items-start gap-2 text-sm text-danger">
          <p>{load.message}</p>
          <Button variant="outline" size="sm" onClick={() => setAttempt((n) => n + 1)}>{t('common.tryAgain')}</Button>
        </div>
      )}
      {load.phase === 'elsewhere' && (
        <div role="note" className="flex flex-col items-start gap-2 text-sm text-fg-muted">
          <p>{t(onTalk ? 'diary.talk.dayIsTalk' : 'diary.ed.elsewhere')}</p>
          <Button variant="outline" size="sm" onClick={() => (onTalk ? onTalk() : go('diary', 'files'))}>{t(onTalk ? 'diary.talk.openTalk' : 'diary.ed.openFiles')}</Button>
        </div>
      )}

      {load.phase === 'ready' && (
        <>
          {restored && (
            <p role="note" className="rounded-md bg-surface px-3 py-2 text-sm text-fg-muted">
              {t('diary.ed.restored')}
            </p>
          )}
          {layout === 'notes' && (
            <div className="flex flex-wrap items-center gap-2">
            {editAbove && changing?.index !== 0 && editButton(0)}
            <div role="group" aria-label={t('diary.notes.layoutAria')} data-diary-layout="" className="ms-auto flex gap-1 rounded-md bg-surface p-0.5 text-xs">
              {(['notes', 'page'] as const).map((id) => (
                <button key={id} type="button" aria-pressed={(id === 'notes') === asNotes} onClick={() => setDayLayout(id)}
                  className={cn('min-h-touch rounded-sm px-3 text-fg-muted transition-colors duration-instant hover:text-fg', (id === 'notes') === asNotes && 'bg-selected font-medium text-fg')}>
                  {id === 'notes' ? t('diary.notes.asNotes') : t('diary.notes.wholePage')}
                </button>
              ))}
            </div>
            </div>
          )}
          {/* Also over the whole page, which shows no note edits: there the way leads back to the notes. */}
          {layout === 'notes' && kept && (
            <div role="status" data-diary-kept="" className="flex flex-col gap-2 rounded-md bg-surface p-3 text-sm">
              <p className="text-fg">{t('diary.notes.kept')}</p>
              <p dir="auto" className="max-h-48 overflow-y-auto whitespace-pre-wrap break-words text-fg-muted">{kept}</p>
              <div className="flex flex-wrap gap-2">
                {asNotes
                  ? <Button variant="outline" size="sm" disabled={busy} onClick={() => { setCompose(join(compose.trimEnd(), kept)); setAside(''); if (!changing) setEdit(null); }}>{t('diary.notes.keptAdd')}</Button>
                  : <Button variant="outline" size="sm" disabled={busy} onClick={() => setDayLayout('notes')}>{t('diary.continueIt')}</Button>}
                <Button variant="ghost" size="sm" disabled={busy} onClick={() => { setAside(''); if (!changing) setEdit(null); }}>{t('diary.discard')}</Button>
              </div>
            </div>
          )}
          {asNotes ? (
            <div data-diary-notes="" className="flex flex-col gap-4">
              {notes.length === 0 && <p className="text-sm text-fg-subtle">{t('diary.notes.empty')}</p>}
              {notes.length > 0 && (
                <ol aria-label={t('diary.notes.listAria')} className="flex flex-col gap-4">
                  {notes.map((n, i) => (
                    <li key={`${i}:${n.start}`} data-diary-note={i} className="flex flex-col gap-1.5">
                      {!(i === 0 && editAbove) && (
                        <div className="flex min-h-touch items-center justify-between gap-2 text-xs text-fg-subtle">
                          {n.time ? <time aria-label={t('diary.notes.timeAria', { time: n.time })}>{n.time}</time> : <span />}
                          {changing?.index !== i && editButton(i)}
                        </div>
                      )}
                      {changing?.index === i ? (
                        <div className="flex flex-col gap-2 rounded-lg bg-elevated p-3 shadow-raised">
                          <Textarea autoFocus value={changing.text} readOnly={busy} onChange={(e) => setEdit({ ...changing, text: e.target.value })} aria-label={t('diary.notes.editAria', { n: i + 1 })}
                            className="min-h-24 px-0 font-diary font-display-body text-prose" />
                          <div className="flex flex-wrap gap-2">
                            <Button size="sm" disabled={busy || !changing.text.trim() || changing.text.trim() === n.text} onClick={saveNote}>{t('diary.notes.saveNote')}</Button>
                            <Button size="sm" variant="ghost" disabled={busy} onClick={() => setEdit(null)}>{t('common.cancel')}</Button>
                          </div>
                        </div>
                      ) : (
                        <div className="break-words rounded-lg bg-surface px-4 py-3 text-prose text-fg">
                          {n.text ? <MarkdownPreview text={n.text} /> : <span className="text-fg-subtle">{t('diary.notes.blank')}</span>}
                        </div>
                      )}
                    </li>
                  ))}
                </ol>
              )}
              <form data-diary-compose="" className="flex flex-col gap-2 rounded-lg bg-elevated p-3 shadow-raised" onSubmit={(e) => { e.preventDefault(); addNote(); }}>
                <Textarea value={compose} readOnly={busy} onChange={(e) => setCompose(e.target.value)} aria-label={t('diary.notes.addAria')}
                  placeholder={t('diary.notes.placeholder')} className="min-h-20 px-0 font-diary font-display-body text-prose"
                  onKeyDown={(e) => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); addNote(); } }} />
                <div className="flex items-center justify-end gap-2">
                  <Button type="submit" size="sm" disabled={busy || conflict || !compose.trim()}>{t('diary.notes.add')}</Button>
                </div>
              </form>
            </div>
          ) : (
          <div className="dcomp">
            <div className="dcomp-h">
              <label htmlFor="diary-entry-box" className="fw5">{day === today ? t('diary.ed.cardToday', { file: `${day}.md` }) : t('diary.ed.cardDay', { file: `${day}.md` })}</label>
              {/* "Local only · never sent to cloud" is true today: the Diary is never read by a cloud model. It MUST change if the Diary/brain cloud toggle ever ships. */}
              <span className="text-xs text-fg-subtle">{t('diary.ed.localOnly')}</span>
            </div>
            <Textarea
              id="diary-entry-box"
              ref={box}
              value={text}
              readOnly={busy}
              onChange={(e) => { setText(e.target.value); if (status === t('diary.ed.saved')) setStatus(''); }}
              placeholder={day === today ? t('diary.ed.startWriting') : t('diary.ed.writeAbout')}
              aria-label={t('diary.ed.entryAria')}
              className="min-h-14 px-0 font-diary font-display-body text-prose"
            />
            <div className="dcomp-f">
              <span role="status" className="text-sm text-fg-muted">
                {status || (dirty ? t('diary.ed.notSavedYet') : saved.trim() ? t('diary.ed.saved') : '')}
              </span>
              <div className="dcomp-acts">
                {dirty && <button type="button" className="btn sm ghost" disabled={busy} onClick={() => setAsk('discard')}>{t('diary.ed.discardChanges')}</button>}
                <button type="button" className="btn sm ink" disabled={busy || !dirty || conflict} onClick={onSave}>{busy ? t('common.saving') : t('diary.ed.saveEntry')}</button>
              </div>
            </div>
          </div>
          )}

          {failure && (
            <div role="alert" className="flex flex-col gap-2 text-sm text-danger">
              <p>{failure.message}</p>
              {failure.kind === 'unsure' && <Button variant="outline" size="sm" className="self-start" disabled={busy} onClick={() => setAttempt((n) => n + 1)}>{t('diary.ed.reloadCheck')}</Button>}
            </div>
          )}
          {conflict && (
            <div className="flex flex-col gap-2 rounded-md bg-surface p-3 text-sm">
              {stored ? (
                <>
                  <p className="font-medium text-fg">{t('diary.ed.savedNow')}</p>
                  <p className="max-h-48 overflow-y-auto whitespace-pre-wrap break-words text-fg-muted">{dayBody(stored.content ?? '', day) || t('diary.ed.nothingWritten')}</p>
                  <div className="flex flex-wrap gap-2">
                    <Button variant="outline" size="sm" disabled={busy} onClick={() => setAsk('useSaved')}>{t('diary.ed.useSavedVersion')}</Button>
                    <Button variant="outline" size="sm" disabled={busy} onClick={() => setAsk('keepMine')}>{t('diary.ed.keepMineReplace')}</Button>
                  </div>
                </>
              ) : <Button variant="outline" size="sm" className="self-start" disabled={busy} onClick={() => setAttempt((n) => n + 1)}>{t('diary.ed.reloadDay')}</Button>}
            </div>
          )}

          {asNotes && (
            <div className="flex flex-wrap items-center gap-3">
              <Button disabled={busy || !dirty || conflict} onClick={onSave}>{busy ? t('common.saving') : t('diary.ed.saveEntry')}</Button>
              <span role="status" className="text-sm text-fg-muted">
                {status || (dirty ? t('diary.ed.notSavedYet') : saved.trim() ? t('diary.ed.saved') : '')}
              </span>
              <div className="flex-1" />
              {dirty && <Button variant="ghost" size="sm" disabled={busy} onClick={() => setAsk('discard')}>{t('diary.ed.discardChanges')}</Button>}
            </div>
          )}
        </>
      )}

      <AlertDialog open={ask !== null} onOpenChange={(o) => { if (!o) setAsk(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{ask === 'clear' ? t('diary.ed.clearTitle') : ask === 'discard' ? t('diary.ed.discardTitle') : ask === 'useSaved' ? t('diary.ed.useSavedTitle') : t('diary.ed.replaceTitle')}</AlertDialogTitle>
            <AlertDialogDescription>
              {ask === 'clear' && t('diary.ed.clearBody')}
              {ask === 'discard' && t('diary.ed.discardBody')}
              {ask === 'useSaved' && t('diary.ed.useSavedBody')}
              {ask === 'keepMine' && t('diary.ed.keepMineBody')}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('diary.ed.keepEditing')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => {
              const what = ask; setAsk(null);
              if (what === 'clear') void save();
              else if (what === 'discard') discard();
              else if (what === 'useSaved') useSaved();
              else if (what === 'keepMine') keepMine();
            }}>
              {ask === 'clear' ? t('diary.ed.clearAction') : ask === 'discard' ? t('diary.discard') : ask === 'useSaved' ? t('diary.ed.useSavedAction') : t('diary.ed.replaceIt')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}
