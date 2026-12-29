import { useEffect, useMemo, useRef, useState } from 'react';
import { plainError } from '../lib/errors';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Textarea } from '../components/ui/textarea';
import { cn } from '../lib/utils';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { invalidateFileListings, randomSessionId, readFile, writeFile, type DiaryFile } from '../../shared/diary-workspace';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { markdownOutline, wikiLinkNameFor, wikiLinkQueryAt } from '../../shared/diary-markdown';
import { saveFailure } from '../lib/diary-model';
import {
  checkNewPath, fileSaveFailure, isFileDirty, listFileDraftPaths, moveConsequence, moveHalfDone, readFileDraft, resolveWikiLink, titleOf, writeFileDraft,
} from '../lib/diary-files-model';
import { trashFile } from '../data/diary-api';
import { LinkedNotes } from './DiaryLinks';
import { DiaryTagSuggestions } from './DiaryTagSuggestions';
import { addTagToText } from '../lib/diary-tag-suggest';
import { safeSession, type SafeStorage } from '../../shared/safe-storage';
import { useT } from '../i18n';
import '../i18n/diary';
import '../i18n/common';

type Load = { phase: 'loading' } | { phase: 'error'; message: string } | { phase: 'ready' };
type Ask = null | 'useSaved' | 'keepMine' | 'discard' | 'trash';

function draftStore(): SafeStorage {
  return safeSession;
}

/**
 * Opens one Markdown file of the Diary, edits it and saves it with the version it read (PUT /api/diary/file): if it changed
 * somewhere else the answer is 409 and nothing is replaced until the person picks the saved version or keeps theirs (both
 * ask first). Unsaved text is kept in this tab as it is typed and comes back on a reload. Rename and Trash need the Diary to be
 * in Noevia's own storage (the Diary's routes have no rename, so a rename is a copy then a move of the old file to Trash).
 */
export function DiaryFileEditor({ userId, path, known, listing, managed, onOpen, onDirty, onSaved, onGone, onMoved, onBack }: {
  userId: string;
  path: string;
  /** Every file path seen so far in the folders already opened: the names a [[link]] can point at. */
  known: readonly string[];
  listing: boolean;
  managed: boolean;
  onOpen: (path: string) => void;
  onDirty: (dirty: boolean) => void;
  /** A save changed the file (or made it): the listings are read again. */
  onSaved: () => void;
  /** The file went to Trash. */
  onGone: (path: string) => void;
  /** The file was moved: open it at its new path. */
  onMoved: (from: string, to: string) => void;
  onBack: () => void;
}) {
  const t = useT();
  const [load, setLoad] = useState<Load>({ phase: 'loading' });
  const [attempt, setAttempt] = useState(0);
  const [base, setBase] = useState<DiaryFile>({ path, content: null, version: null });
  const [text, setText] = useState('');
  const [restored, setRestored] = useState(false);
  const [mode, setMode] = useState<'edit' | 'preview'>('edit');
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<{ kind: 'conflict' | 'unsure' | 'failed'; message: string } | null>(null);
  const [stored, setStored] = useState<DiaryFile | null>(null);
  const [status, setStatus] = useState('');
  const [ask, setAsk] = useState<Ask>(null);
  const [moving, setMoving] = useState(false);
  const [moveTo, setMoveTo] = useState('');
  const [moveError, setMoveError] = useState('');
  const [suggest, setSuggest] = useState<{ start: number; query: string; active: number } | null>(null);
  const box = useRef<HTMLTextAreaElement>(null);
  const trashId = useRef<{ key: string; id: string } | null>(null);

  const saved = base.content ?? '';
  const dirty = load.phase === 'ready' && isFileDirty(base.content, text);
  useEffect(() => { onDirty(dirty); return () => onDirty(false); }, [dirty, onDirty]);

  useEffect(() => {
    let live = true;
    setLoad({ phase: 'loading' }); setFailure(null); setStored(null); setStatus(''); setRestored(false); setMode('edit');
    readFile(path).then((file) => {
      if (!live) return;
      setBase(file);
      const store = draftStore();
      const draft = store ? readFileDraft(store, userId, path) : null;
      if (draft && isFileDirty(file.content, draft.text)) {
        setText(draft.text); setRestored(true);
        // The saved file moved on since this text was started: say so before anything can overwrite it.
        if (draft.version !== file.version) {
          setBase({ ...file, version: draft.version });
          setStored(file);
          setFailure({ kind: 'conflict', message: t('diary.fe.changedSinceStarted') });
        }
      } else {
        setText(file.content ?? '');
        if (draft && store) writeFileDraft(store, userId, path, null);
      }
      setLoad({ phase: 'ready' });
    }).catch((e: unknown) => { if (live) setLoad({ phase: 'error', message: plainError(e, t('diary.fe.openFailed')) }); });
    return () => { live = false; };
  }, [path, attempt, userId]);

  // Keep the unsaved text in this tab; drop it the moment nothing is unsaved.
  useEffect(() => {
    if (load.phase !== 'ready') return;
    const store = draftStore();
    if (store) writeFileDraft(store, userId, path, dirty ? { text, version: base.version } : null);
  }, [load.phase, dirty, text, base.version, userId, path]);
  useEffect(() => {
    if (!dirty) return;
    const warn = (e: BeforeUnloadEvent) => { e.preventDefault(); };
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, [dirty]);

  const conflict = failure?.kind === 'conflict';
  // A refusal or a failed save is below a tall writing box: bring it into view so it is not missed.
  const problem = useRef<HTMLDivElement>(null);
  useEffect(() => { if (failure) problem.current?.scrollIntoView?.({ block: 'nearest' }); }, [failure]);
  const save = async (version: string | null = base.version) => {
    if (busy) return;
    setBusy(true); setFailure(null); setStored(null); setStatus(t('common.saving'));
    try {
      const file = await writeFile({ path, content: text, version });
      setBase({ ...file, content: file.content ?? text });
      setText(file.content ?? text);
      setRestored(false);
      setStatus(t('diary.ed.saved'));
      onSaved();
    } catch (e) {
      const f = fileSaveFailure(saveFailure(e));
      setFailure(f); setStatus('');
      if (f.kind === 'conflict') { try { setStored(await readFile(path)); } catch { /* the notice stays; Reload shows the saved file */ } }
    } finally { setBusy(false); }
  };
  const discard = () => {
    setText(saved); setRestored(false); setFailure(null); setStored(null); setStatus('');
    const store = draftStore();
    if (store) writeFileDraft(store, userId, path, null);
  };
  const useSaved = () => {
    if (!stored) return;
    setBase(stored); setText(stored.content ?? ''); setRestored(false); setFailure(null); setStored(null); setStatus(t('diary.ed.showingSaved'));
  };

  // ── Trash (the file is saved at its version; a retry reuses the same operation id so it can never move two things) ──
  const moveToTrash = async () => {
    if (!base.version) return;
    const key = `${path}@${base.version}`;
    if (trashId.current?.key !== key) trashId.current = { key, id: randomSessionId() };
    setBusy(true); setFailure(null); setStatus(t('diary.fe.movingTrash'));
    try {
      await trashFile({ id: trashId.current.id, path, version: base.version });
      invalidateFileListings();
      const store = draftStore();
      if (store) writeFileDraft(store, userId, path, null);
      onGone(path);
    } catch (e) {
      setStatus('');
      setFailure({ kind: 'failed', message: plainError(e, t('diary.fe.trashFailed')) });
    } finally { setBusy(false); }
  };

  // ── Rename or move: copy to the new path, then move the old file to Trash ──────────────────────
  const openMove = () => { setMoveTo(path); setMoveError(''); setMoving(true); };
  const doMove = async () => {
    const check = checkNewPath('', moveTo);
    if (!check.ok) { setMoveError(check.message); return; }
    if (check.path === path) { setMoveError(t('diary.fe.sameName')); return; }
    if (!base.version || base.content === null) { setMoveError(t('diary.fe.saveFirst')); return; }
    setBusy(true); setMoveError('');
    try {
      const there = await readFile(check.path);
      if (there.content !== null) { setMoveError(t('diary.fe.existsChoose')); setBusy(false); return; }
      await writeFile({ path: check.path, content: base.content, version: null });
    } catch (e) {
      setMoveError(plainError(e, t('diary.fe.copyFailed')));
      setBusy(false);
      return;
    }
    try {
      await trashFile({ id: randomSessionId(), path, version: base.version });
      invalidateFileListings();
      const store = draftStore();
      if (store) writeFileDraft(store, userId, path, null);
      setMoving(false);
      onMoved(path, check.path);
    } catch {
      invalidateFileListings();
      onSaved();
      setMoving(false);
      setFailure({ kind: 'failed', message: moveHalfDone() });
    } finally { setBusy(false); }
  };

  // ── [[link]] suggestions while typing ──────────────────────────────────────────────────────────
  const names = useMemo(() => {
    const md = known.filter((p) => /\.md$/i.test(p));
    return md.map((p) => ({ path: p, name: wikiLinkNameFor(p, '', md) }));
  }, [known]);
  const matches = useMemo(() => {
    if (!suggest) return [];
    const q = suggest.query.normalize('NFC').trim().toLocaleLowerCase();
    return names.filter((n) => n.path !== path && (!q || n.name.normalize('NFC').toLocaleLowerCase().includes(q))).slice(0, 8);
  }, [suggest, names, path]);
  const updateSuggest = (el: HTMLTextAreaElement) => {
    const found = el.selectionStart === el.selectionEnd ? wikiLinkQueryAt(el.value, el.selectionStart) : null;
    setSuggest(found ? { start: found.start, query: found.query, active: 0 } : null);
  };
  const [caretAfter, setCaretAfter] = useState<number | null>(null);
  useEffect(() => {
    if (caretAfter === null) return;
    const el = box.current;
    setCaretAfter(null);
    if (!el) return;
    el.focus(); el.setSelectionRange(caretAfter, caretAfter);
  }, [caretAfter, text]);
  const accept = (name: string) => {
    const el = box.current;
    if (!el || !suggest) return;
    setText(`${el.value.slice(0, suggest.start)}${name}]]${el.value.slice(el.selectionStart)}`);
    setSuggest(null);
    setCaretAfter(suggest.start + name.length + 2);
  };

  const knownSet = useMemo(() => new Set(known), [known]);
  const headings = useMemo(() => markdownOutline(text), [text]);
  const jumpToHeading = (offset: number) => {
    if (mode !== 'edit') {
      setMode('edit');
      requestAnimationFrame(() => { const el = box.current; if (el) { el.focus(); el.setSelectionRange(offset, offset); } });
      return;
    }
    const el = box.current;
    if (el) { el.focus(); el.setSelectionRange(offset, offset); }
  };
  const drafts = useMemo(() => { const s = draftStore(); return s ? listFileDraftPaths(s, userId).filter((p) => p !== path) : []; }, [userId, path, dirty]);

  const ready = load.phase === 'ready';
  return (
    <section aria-label={t('diary.fe.editing', { path })} className="flex min-w-0 flex-col gap-3">
      <div className="flex items-start gap-2">
        <Button variant="ghost" size="sm" className="md:hidden" onClick={onBack}>{t('diary.fe.backToFiles')}</Button>
        <div className="flex min-w-0 flex-1 flex-col">
          <h2 className="truncate font-diary font-display-greeting text-xl" title={path}>{titleOf(path)}</h2>
          <p className="break-all text-xs text-fg-subtle">{path}</p>
        </div>
      </div>

      {load.phase === 'loading' && <p role="status" className="text-sm text-fg-subtle">{t('diary.fe.opening')}</p>}
      {load.phase === 'error' && (
        <div role="alert" className="flex flex-col items-start gap-2 text-sm text-danger">
          <p>{load.message}</p>
          <Button variant="outline" size="sm" onClick={() => setAttempt((n) => n + 1)}>{t('common.tryAgain')}</Button>
        </div>
      )}

      {ready && (
        <>
          {base.content === null && !dirty && <p role="note" className="text-sm text-fg-muted">{t('diary.fe.notExist')}</p>}
          {restored && <p role="note" className="rounded-md bg-surface px-3 py-2 text-sm text-fg-muted">{t('diary.fe.restored')}</p>}
          {drafts.length > 0 && <p role="note" className="text-xs text-fg-subtle">{t('diary.fe.alsoUnsaved', { files: drafts.join(', ') })}</p>}

          <div role="group" aria-label={t('diary.fe.view')} className="flex gap-1.5">
            {(['edit', 'preview'] as const).map((m) => (
              <button key={m} type="button" aria-pressed={mode === m} onClick={() => setMode(m)}
                className={cn('inline-flex h-7 items-center rounded-full px-3 text-xs transition-colors duration-instant', mode === m ? 'bg-selected font-medium text-fg ring-2 ring-brand' : 'text-fg-muted hover:bg-field hover:text-fg')}>
                {m === 'edit' ? t('diary.fe.write') : t('diary.fe.preview')}
              </button>
            ))}
          </div>

          {headings.length >= 2 && (
            <nav data-diary-outline="" aria-label={t('diary.fe.outline')} className="flex flex-wrap items-center gap-1 rounded-md bg-surface px-2.5 py-1.5 text-xs">
              <span className="mr-1 text-fg-subtle">{t('diary.fe.outline')}</span>
              {headings.map((h) => (
                <button
                  key={`${h.offset}:${h.label}`}
                  type="button"
                  onClick={() => jumpToHeading(h.offset)}
                  className="rounded-md px-2 py-1 text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg"
                >
                  {h.label}
                </button>
              ))}
            </nav>
          )}
          {mode === 'edit' ? (
            <div className="relative">
              <Textarea
                ref={box}
                value={text}
                readOnly={busy}
                spellCheck={false}
                aria-label={t('diary.fe.markdownAria')}
                aria-describedby={matches.length ? 'diary-link-suggestions' : undefined}
                onChange={(e) => { setText(e.target.value); if (status === t('diary.ed.saved')) setStatus(''); updateSuggest(e.currentTarget); }}
                onSelect={(e) => updateSuggest(e.currentTarget)}
                onBlur={() => setSuggest(null)}
                onKeyDown={(e) => {
                  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') { e.preventDefault(); if (dirty && !conflict) void save(); return; }
                  if (!matches.length) return;
                  if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); setSuggest(null); return; }
                  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
                    e.preventDefault();
                    setSuggest((c) => (c ? { ...c, active: (c.active + (e.key === 'ArrowDown' ? 1 : matches.length - 1)) % matches.length } : c));
                    return;
                  }
                  if (e.key === 'Enter' || e.key === 'Tab') { e.preventDefault(); accept(matches[Math.min(suggest?.active ?? 0, matches.length - 1)].name); }
                }}
                className="min-h-72 font-mono text-sm"
              />
              {matches.length > 0 && (
                <div id="diary-link-suggestions" className="mt-1 rounded-md bg-elevated p-1 shadow-raised">
                  <p role="status" className="px-2 py-1 text-xs text-fg-subtle">{t.plural('diary.fe.notesMatch', matches.length)}. {t('diary.fe.matchHint')}</p>
                  <ul role="listbox" aria-label={t('diary.fe.linkTo')}>
                    {matches.map((m, i) => (
                      <li key={m.path} role="option" aria-selected={i === (suggest?.active ?? 0)}>
                        <button type="button" onMouseDown={(e) => { e.preventDefault(); accept(m.name); }}
                          className={cn('flex w-full flex-col items-start rounded px-2 py-1 text-left text-sm hover:bg-hover', i === (suggest?.active ?? 0) && 'bg-selected')}>
                          <span className="font-medium">{m.name}</span>
                          {m.name !== m.path && <span className="text-xs text-fg-subtle">{m.path}</span>}
                        </button>
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </div>
          ) : (
            <div className="min-h-72 break-words rounded-md p-3 text-prose text-fg bg-field">
              <MarkdownPreview
                text={text || t('diary.fe.empty')}
                properties
                internalLink={(href) => { const to = href.replace(/^\.?\/?/, ''); return to && /\.md$/i.test(to) && knownSet.has(to) ? () => onOpen(to) : undefined; }}
                wikiLink={(link) => { const to = resolveWikiLink({ from: path, target: link.target, known: knownSet, listing }); return to ? () => onOpen(to) : undefined; }}
              />
            </div>
          )}

          {failure && (
            <div ref={problem} role="alert" className="flex flex-col gap-2 text-sm text-danger">
              <p>{failure.message}</p>
              {failure.kind === 'unsure' && <Button variant="outline" size="sm" className="self-start" disabled={busy} onClick={() => setAttempt((n) => n + 1)}>{t('diary.fe.reloadCheck')}</Button>}
            </div>
          )}
          {conflict && (
            <div className="flex flex-col gap-2 rounded-md bg-surface p-3 text-sm">
              {stored ? (
                <>
                  <p className="font-medium text-fg">{t('diary.ed.savedNow')}</p>
                  <p className="max-h-48 overflow-y-auto whitespace-pre-wrap break-words text-fg-muted">{stored.content ?? t('diary.fe.gone')}</p>
                  <div className="flex flex-wrap gap-2">
                    <Button variant="outline" size="sm" disabled={busy} onClick={() => setAsk('useSaved')}>{t('diary.ed.useSavedVersion')}</Button>
                    <Button variant="outline" size="sm" disabled={busy} onClick={() => setAsk('keepMine')}>{t('diary.ed.keepMineReplace')}</Button>
                  </div>
                </>
              ) : <Button variant="outline" size="sm" className="self-start" disabled={busy} onClick={() => setAttempt((n) => n + 1)}>{t('diary.fe.reloadFile')}</Button>}
            </div>
          )}

          <div className="flex flex-wrap items-center gap-3">
            <Button disabled={busy || !dirty || conflict} onClick={() => void save()}>{busy ? t('diary.fe.working') : t('diary.fe.saveFile')}</Button>
            <span role="status" className="text-sm text-fg-muted">{status || (dirty ? t('diary.ed.notSavedYet') : base.content !== null ? t('diary.ed.saved') : '')}</span>
            <div className="flex-1" />
            {dirty && <Button variant="ghost" size="sm" disabled={busy} onClick={() => setAsk('discard')}>{t('diary.ed.discardChanges')}</Button>}
          </div>

          {base.content !== null && <DiaryTagSuggestions path={path} dirty={dirty} busy={busy || conflict} onApply={(tag) => { setText((cur) => addTagToText(cur, tag)); setStatus(''); }} />}

          <div className="flex flex-wrap items-center gap-2 border-t border-border pt-3">
            <Button variant="outline" size="sm" disabled={busy || dirty || base.content === null || !managed} onClick={openMove}>{t('diary.fe.rename')}</Button>
            <Button variant="outline" size="sm" disabled={busy || dirty || base.content === null || !managed} onClick={() => setAsk('trash')}>{t('diary.fe.moveTrash')}</Button>
            {!managed && <span className="text-xs text-fg-subtle">{t('diary.fe.needManaged')}</span>}
            {managed && dirty && <span className="text-xs text-fg-subtle">{t('diary.fe.saveFirstHint')}</span>}
          </div>

          <LinkedNotes path={path} text={text} busy={busy} onOpen={onOpen} />
        </>
      )}

      <AlertDialog open={ask !== null} onOpenChange={(o) => { if (!o) setAsk(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{ask === 'trash' ? t('diary.fe.trashTitle') : ask === 'discard' ? t('diary.ed.discardTitle') : ask === 'useSaved' ? t('diary.ed.useSavedTitle') : t('diary.ed.replaceTitle')}</AlertDialogTitle>
            <AlertDialogDescription>
              {ask === 'trash' && t('diary.fe.trashBody', { path })}
              {ask === 'discard' && t('diary.ed.discardBody')}
              {ask === 'useSaved' && t('diary.ed.useSavedBody')}
              {ask === 'keepMine' && t('diary.fe.keepMineBody')}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{ask === 'trash' ? t('diary.fe.keepFile') : t('diary.ed.keepEditing')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => {
              const what = ask; setAsk(null);
              if (what === 'trash') void moveToTrash();
              else if (what === 'discard') discard();
              else if (what === 'useSaved') useSaved();
              else if (what === 'keepMine' && stored) void save(stored.version);
            }}>
              {ask === 'trash' ? t('diary.fe.moveTrash') : ask === 'discard' ? t('diary.discard') : ask === 'useSaved' ? t('diary.ed.useSavedAction') : t('diary.ed.replaceIt')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <Dialog open={moving} onOpenChange={(o) => { if (!o && !busy) setMoving(false); }}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t('diary.fe.moveTitle')}</DialogTitle>
            <DialogDescription>{t('diary.fe.moveDesc')}</DialogDescription>
          </DialogHeader>
          <form className="flex flex-col gap-3" onSubmit={(e) => { e.preventDefault(); void doMove(); }}>
            <label htmlFor="diary-move-to" className="text-sm text-fg">{t('diary.fe.newName')}</label>
            <Input id="diary-move-to" value={moveTo} onChange={(e) => { setMoveTo(e.target.value); setMoveError(''); }} disabled={busy} />
            {(() => { const c = checkNewPath('', moveTo); return c.ok && c.path !== path ? <p className="text-sm text-fg-muted">{moveConsequence(path, c.path)}</p> : null; })()}
            {moveError && <p role="alert" className="text-sm text-danger">{moveError}</p>}
            <DialogFooter>
              <Button type="button" variant="ghost" disabled={busy} onClick={() => setMoving(false)}>{t('common.cancel')}</Button>
              <Button type="submit" disabled={busy || !checkNewPath('', moveTo).ok}>{busy ? t('diary.fe.moving') : t('diary.fe.renameBtn')}</Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </section>
  );
}
