import { useContext, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { ChevronDown, Lock, Pencil, Trash2 } from 'lucide-react';
import { plainError } from '../lib/errors';
import { archivePatch, isDirty, memoryText, memoryWithout, parseMemory } from '../lib/projects-model';
import { Button } from '../components/ui/button';
import { Badge } from '../components/ui/badge';
import { Card, CardContent, CardHeader, CardTitle } from '../components/ui/card';
import { Textarea } from '../components/ui/textarea';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { cn } from '../lib/utils';
import { useIsMobile } from '../lib/use-mobile';
import { SessionContext } from '../data/session';
import { dropDraft, keepDraft, unsavedDraft, type InstructionsDraft } from '../data/unsaved-boxes';
import { useWorkspace } from '../data/workspace';
import { saveInstructions, saveMemories, saveProjectConfig } from '../../shared/api';
import type { Project } from '../../shared/types';
import '../i18n/common';
import '../i18n/projects';
import '../i18n/shell';
import { t as tNow, useT } from '../i18n';

const BOX = 'min-h-24 max-h-72 overflow-y-auto rounded-md px-3 py-2 text-sm focus-visible:ring-2 focus-visible:ring-brand bg-field';

/** Saves one change to a project and re-reads the workspace so every screen shows what the server holds. */
export function useProjectSave(firstError: string | null = null) {
  const { refresh } = useWorkspace();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(firstError);
  /** `write` takes the place of the plain save and says whether it saved; `failed` hears of a failure even when the card is gone. */
  const run = async (projectId: string, patch: Parameters<typeof saveProjectConfig>[1], fallback: string, { write, failed }: { write?: () => Promise<boolean>; failed?: (message: string) => void } = {}): Promise<boolean> => {
    setBusy(true); setError(null);
    try {
      let saved = true;
      if (write) saved = await write(); else await saveProjectConfig(projectId, patch);
      await refresh(); return saved;
    } catch (e) { const message = plainError(e, fallback); setError(message); failed?.(message); return false; }
    finally { setBusy(false); }
  };
  return { busy, error, run, clearError: () => setError(null) };
}

// Typing that is not saved yet outlives its card: data/unsaved-boxes.ts.
/** A save can fail after its card is gone and another one stands in its place: every card of that person and project hears of it. */
const onFailed = new Set<(key: string, message: string) => void>();
/** The same for a memory that was saved: `sent` is the text of the box that went off, `lines` what the server was given. */
const onMemorySaved = new Set<(key: string, sent: string, lines: string[]) => void>();
/** Why a save failed that another card of this box had sent off. */
function useLateError(key: string): [string | null, (message: string | null) => void] {
  const [late, setLate] = useState<string | null>(null);
  useEffect(() => {
    const hear = (which: string, message: string) => { if (which === key) setLate(message); };
    onFailed.add(hear);
    return () => { onFailed.delete(hear); };
  }, [key]);
  return [late, setLate];
}
/** What the server keeps of instructions, counted as it counts (UTF-16 units). More could be typed but not saved, so the box ends here. */
const INSTRUCTIONS_MAX = 8000;
/** The most lines of a project's memory, and the most characters of one, counted the same way. The server cuts the rest, so it is said before. */
const MEMORY_LINES = 50, MEMORY_LINE = 500;

/**
 * A text box for a value saved on the project. Follows the saved value until the person starts typing. When the saved value then changes elsewhere (another
 * device), `changed` says so until the person has chosen: `keepMine`, or taking the new text with setDraft. `sending` names a text this card is about to save,
 * so that its own save is not taken for somebody else's change.
 */
function useDraft(saved: string, kept: InstructionsDraft | undefined) {
  const [draft, setDraft] = useState(kept?.draft ?? saved);
  const [base, setBase] = useState(kept?.base ?? saved);
  const sent = useRef<string | null>(kept?.sent ?? null);
  const own = sent.current !== null && !isDirty(sent.current, saved);
  // Before the page is drawn, so nothing is claimed for a moment that is not so.
  useLayoutEffect(() => {
    if (!isDirty(base, draft)) setDraft(saved);
    if (!isDirty(base, draft) || own) { sent.current = null; setBase(saved); }
  }, [saved]);
  const dirty = isDirty(saved, draft);
  useLayoutEffect(() => { if (!dirty) setBase(saved); }, [dirty, saved]);
  return { draft, setDraft, base, dirty, changed: dirty && !own && isDirty(base, saved), keepMine: () => setBase(saved), sent, sending: (text: string) => { sent.current = text; } };
}

/**
 * The project's instructions. On a computer the box is always there. On a phone it is one quiet row (none yet, or the first lines) that opens the box in
 * place; closing it keeps what was typed, and Save is there only when there is something to save.
 */
export function InstructionsCard({ project }: { project: Project }) {
  // A card belongs to one project: its text never follows the page to another one.
  return <Instructions key={project.id} project={project} />;
}

function Instructions({ project }: { project: Project }) {
  const t = useT();
  const phone = useIsMobile();
  const userId = useContext(SessionContext)?.user.id ?? '';
  // What this card has just learnt from the server itself. It counts until the page has read the project again: that read can fail, and says nothing then.
  const read = project.instructions || '';
  const readNow = useRef(read);
  readNow.current = read;
  const [learnt, setLearnt] = useState<string | null>(null);
  useLayoutEffect(() => setLearnt(null), [read]);
  const saved = learnt ?? read;
  const key = `${userId}/${project.id}`;
  const [kept] = useState(() => unsavedDraft(userId, project.id, 'instructions'));
  const { draft, setDraft, base, dirty, changed, keepMine, sent, sending } = useDraft(saved, kept);
  const { busy, error: ownError, run, clearError: clearOwnError } = useProjectSave(kept?.error);
  const [lateError, setLateError] = useLateError(key);
  const error = ownError ?? lateError;
  const clearError = () => { clearOwnError(); setLateError(null); };
  useEffect(() => {
    if (dirty) keepDraft(userId, project.id, 'instructions', { draft, base, sent: sent.current, error }); else dropDraft(userId, project.id, 'instructions');
  }, [userId, project.id, dirty, draft, base, error]);
  const [justSaved, setJustSaved] = useState(false);
  const [open, setOpen] = useState(dirty);
  const bodyId = useId();
  const row = useRef<HTMLButtonElement>(null);
  const box = useRef<HTMLTextAreaElement>(null);
  const actions = useRef<HTMLDivElement>(null);
  // Save and Discard go away once used on a phone: a keyboard or screen reader carries on from the row, not from the top of the page.
  const leaveActions = () => { if (phone && document.activeElement !== box.current) row.current?.focus({ preventScroll: true }); };
  const save = async () => {
    if (!dirty || busy || changed) return;
    clearError();
    const text = draft.replace(/\s+$/, '');
    const done = await run(project.id, { instructions: text }, t('projects.cards.instrSaveFailed'), {
      // This page may have read the project a while ago, and another device can save in this very moment: the server compares.
      write: async () => {
        const before = sent.current;
        sending(text);
        // Kept with the words: a card that takes this one's place must know that the text is his own.
        const mine = unsavedDraft(userId, project.id, 'instructions');
        if (mine) keepDraft(userId, project.id, 'instructions', { ...mine, sent: text });
        let answer = await saveInstructions(project.id, text, base);
        // No change from elsewhere: his own last save, whose answer never came, or a difference nobody can see (spaces at the end, line endings). The server
        // compares every letter, this card does not, so without a second try Save would do nothing and say nothing.
        if (!answer.saved && (answer.now === before || !isDirty(base, answer.now))) answer = await saveInstructions(project.id, text, answer.now);
        if (!answer.saved) setLearnt(answer.now);
        return answer.saved;
      },
      failed: (message) => {
        const mine = unsavedDraft(userId, project.id, 'instructions');
        if (mine) keepDraft(userId, project.id, 'instructions', { ...mine, error: message });
        for (const hear of onFailed) hear(key, message);
      },
    });
    if (done) {
      // He may have gone to another page before the answer: then no card is left to see that his words are saved.
      if (unsavedDraft(userId, project.id, 'instructions')?.draft === draft) dropDraft(userId, project.id, 'instructions');
      // Not read again after the save: this card knows what is there now.
      if (readNow.current === read) setLearnt(text);
      setJustSaved(true); leaveActions();
    }
  };
  // Phone: Save appears under the box while the on-screen keyboard is up, so bring it above the keyboard, now and when the keyboard changes the room there is.
  useEffect(() => {
    if (!phone || !open || !dirty) return;
    const reveal = () => { if (document.activeElement === box.current) actions.current?.scrollIntoView?.({ block: 'nearest' }); };
    reveal();
    window.addEventListener('noevia:viewport', reveal);
    return () => window.removeEventListener('noevia:viewport', reveal);
  }, [phone, open, dirty, changed]);
  const first = draft.trim().slice(0, 160).replace(/\s+/g, ' ');
  const status = changed ? '' : dirty ? t('projects.cards.unsaved') : justSaved ? t('projects.cards.saved') : '';
  return (
    <Card data-project-instructions="">
      {phone ? (
        <button ref={row} type="button" aria-expanded={open} aria-controls={open ? bodyId : undefined} onClick={() => setOpen((v) => !v)} className="-mx-4 -mt-4 -mb-2 flex items-center gap-3 rounded-lg px-4 pt-4 pb-2 text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
          <span className="flex min-w-0 flex-1 flex-col gap-1">
            <span data-slot="card-title" className="text-sm font-medium text-fg">{t('projects.cards.instructions')}</span>
            {!open && first && <span data-instructions-preview="" className="line-clamp-2 break-words text-sm text-fg-muted">{first}</span>}
            {!open && dirty && <span className="text-xs text-fg-subtle">{changed ? t('projects.cards.instrChangedShort') : t('projects.cards.unsaved')}</span>}
          </span>
          {!open && !first && <span className="text-sm text-fg-subtle">{t('projects.cards.instrNone')}</span>}
          <ChevronDown aria-hidden strokeWidth={1.75} className={cn('size-4 shrink-0 text-fg-subtle transition-transform duration-sm ease-standard motion-reduce:transition-none', open && 'rotate-180')} />
        </button>
      ) : <CardHeader><CardTitle>{t('projects.cards.instructions')}</CardTitle></CardHeader>}
      {phone && !open && error && <p role="alert" className="text-sm text-danger">{error}</p>}
      {(!phone || open) && (
        <div id={bodyId} className="flex flex-col gap-3">
          <p className="text-xs text-fg-subtle">{t('projects.cards.instrHint')}</p>
          <Textarea
            ref={box}
            value={draft}
            onChange={(e) => { setDraft(e.target.value); setJustSaved(false); clearError(); }}
            onKeyDown={(e) => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); void save(); } }}
            rows={4}
            maxLength={INSTRUCTIONS_MAX}
            placeholder={t('projects.cards.instrPlaceholder')}
            aria-label={t('projects.cards.instrAria')}
            className={BOX}
          />
          {error && <p role="alert" className="text-sm text-danger">{error}</p>}
          {changed && (
            <div ref={actions} role="group" aria-label={t('projects.cards.instrChangedShort')} data-instructions-changed="" className="flex scroll-mb-4 flex-col gap-2">
              <p role="alert" className="text-sm text-fg">{t(saved ? 'projects.cards.instrChanged' : 'projects.cards.instrRemoved')}</p>
              {saved && <p tabIndex={0} role="region" aria-label={t('projects.cards.instrNewText')} className="max-h-40 overflow-y-auto whitespace-pre-wrap break-words rounded-md bg-bg px-3 py-2 text-sm text-fg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">{saved}</p>}
              <span className="flex flex-wrap justify-end gap-2">
                <Button size="sm" variant="secondary" disabled={busy} onClick={() => { setDraft(saved); clearError(); leaveActions(); }}>{t('projects.cards.instrUseNew')}</Button>
                <Button size="sm" variant="secondary" disabled={busy} onClick={() => { keepMine(); leaveActions(); }}>{t('projects.cards.instrKeepMine')}</Button>
              </span>
            </div>
          )}
          <div ref={changed ? undefined : actions} className={cn('flex flex-wrap items-center justify-between gap-2', phone && 'scroll-mb-4', (phone || changed) && status === '' && 'sr-only')}>
            {/* A line of its own: beside two buttons there is room for one word. */}
            <span role="status" className={cn('text-xs text-fg-subtle', (phone || status !== '') && 'w-full')}>{status}</span>
            {!changed && (!phone || dirty) && (
              <span className={cn('ml-auto flex flex-wrap justify-end gap-2', phone && 'w-full')}>
                {dirty && <Button size="sm" variant="ghost" disabled={busy} onClick={() => { setDraft(saved); clearError(); leaveActions(); }}>{t('projects.cards.discard')}</Button>}
                <Button size="sm" variant="brand" disabled={!dirty || busy} onClick={() => void save()}>{busy ? t('common.saving') : t('projects.cards.saveInstr')}</Button>
              </span>
            )}
          </div>
        </div>
      )}
    </Card>
  );
}

export function MemoryCard({ project }: { project: Project }) {
  return <Memory key={project.id} project={project} />;
}

function Memory({ project }: { project: Project }) {
  const t = useT();
  // What a save has just said is there. It counts until the page has read the project again.
  const read = memoryText(project.memories);
  const [learnt, setLearnt] = useState<string[] | null>(null);
  useLayoutEffect(() => setLearnt(null), [read]);
  const memories = learnt ?? project.memories ?? [];
  const userId = useContext(SessionContext)?.user.id ?? '';
  const key = `${userId}/${project.id}/memory`;
  // Words he left here unsaved open the box again. Unless they are there by now: then a save went through after he had gone.
  const [kept] = useState(() => { const left = unsavedDraft(userId, project.id, 'memory'); return left && isDirty(read, left.draft) ? left : undefined; });
  const { busy, error: ownError, run, clearError: clearOwnError } = useProjectSave(kept?.error);
  const [lateError, setLateError] = useLateError(key);
  const error = ownError ?? lateError;
  const clearError = () => { clearOwnError(); setLateError(null); };
  const [editing, setEditing] = useState(!!kept);
  const [draft, setDraft] = useState(kept?.draft ?? '');
  // The list the change is made to: what he had before him, whatever comes in meanwhile.
  const [base, setBase] = useState<string[]>(kept?.base ?? []);
  const dirty = editing && isDirty(memoryText(base), draft);
  useEffect(() => {
    if (dirty) keepDraft(userId, project.id, 'memory', { draft, base, error }); else dropDraft(userId, project.id, 'memory');
  }, [userId, project.id, dirty, draft, base, error]);
  // A line he changed or forgot was changed or forgotten somewhere else, too: this is there now, and nothing was saved.
  const [now, setNow] = useState<string[] | null>(null);
  const [forget, setForget] = useState<{ from: string[]; index: number | 'all' } | null>(null);
  const text = forget && forget.index !== 'all' ? forget.from[forget.index] ?? '' : '';
  const start = () => { setBase(memories); setDraft(memoryText(memories)); setNow(null); clearError(); setEditing(true); };
  const write = (next: string[], was: string[], fallback: string, failed?: (message: string) => void) => {
    setNow(null); clearError();
    return run(project.id, {}, fallback, { failed, write: async () => {
      const answer = await saveMemories(project.id, next, was);
      setLearnt(answer.saved ? answer.kept : answer.now);
      if (!answer.saved) setNow(answer.now);
      return answer.saved;
    } });
  };
  const unsavedText = dirty && !now ? t('projects.cards.unsaved') : '';
  const typed = useRef(draft);
  typed.current = draft;
  const lines = parseMemory(draft);
  const long = lines.find((line) => line.length > MEMORY_LINE);
  const over = lines.length > MEMORY_LINES ? t('projects.cards.memTooMany', { count: lines.length, max: MEMORY_LINES })
    : long ? t('projects.cards.memTooLong', { max: MEMORY_LINE, line: `${long.slice(0, 40).trimEnd()}…` }) : '';
  useEffect(() => {
    const hear = (which: string, sent: string, saved: string[]) => {
      if (which !== key) return;
      // He typed on while it was saved: the box stays, and the next save starts from what this one sent, so that lines from elsewhere aren't taken for ones he forgot.
      if (typed.current === sent) setEditing(false); else setBase(saved);
    };
    onMemorySaved.add(hear);
    return () => { onMemorySaved.delete(hear); };
  }, [key]);
  const save = async () => {
    const left = () => unsavedDraft(userId, project.id, 'memory');
    const saved = await write(lines, base, t('projects.cards.memSaveFailed'), (message) => {
      const mine = left();
      if (mine) keepDraft(userId, project.id, 'memory', { ...mine, error: message });
      for (const hear of onFailed) hear(key, message);
    });
    if (!saved) return;
    // He may have gone to another page meanwhile, or come back to a new card.
    const mine = left();
    if (mine?.draft === draft) dropDraft(userId, project.id, 'memory');
    else if (mine) keepDraft(userId, project.id, 'memory', { ...mine, base: lines });
    for (const hear of onMemorySaved) hear(key, draft, lines);
  };
  const confirmForget = async () => {
    const target = forget;
    setForget(null);
    if (!target) return;
    await write(target.index === 'all' ? [] : memoryWithout(target.from, target.index), target.from, t('projects.cards.forgetFailed'));
  };
  return (
    <Card>
      <CardHeader>
        <CardTitle>{t('settingsPage.memory')}</CardTitle>
        <span className="flex items-center gap-1">
          <Badge variant="outline"><Lock /> {t('projects.cards.onlyYou')}</Badge>
          {!editing && <Button variant="ghost" size="icon-sm" aria-label={t('projects.cards.editMemory')} onClick={start}><Pencil /></Button>}
        </span>
      </CardHeader>
      <p className="text-xs text-fg-subtle">{t('projects.cards.memHint')}</p>
      {editing ? (
        <>
          <Textarea value={draft} onChange={(e) => setDraft(e.target.value)} rows={5} aria-label={t('projects.cards.memAria')} placeholder={t('projects.cards.memPlaceholder')} className={BOX} />
          {over && <p role="alert" data-memory-over="" className="text-sm text-danger">{over}</p>}
          {error && <p role="alert" className="text-sm text-danger">{error}</p>}
          {now && (
            <div role="group" aria-label={t('projects.cards.instrChangedShort')} data-memory-changed="" className="flex flex-col gap-2">
              <p role="alert" className="text-sm text-fg">{t('projects.cards.memChanged')}</p>
              {now.length > 0 && <p tabIndex={0} role="region" aria-label={t('projects.cards.instrNewText')} className="max-h-40 overflow-y-auto whitespace-pre-wrap break-words rounded-md bg-bg px-3 py-2 text-sm text-fg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">{memoryText(now)}</p>}
              <span className="flex flex-wrap justify-end gap-2">
                <Button size="sm" variant="secondary" onClick={() => { setDraft(memoryText(now)); setBase(now); setNow(null); }}>{t('projects.cards.instrUseNew')}</Button>
                <Button size="sm" variant="secondary" onClick={() => { setBase(now); setNow(null); }}>{t('projects.cards.instrKeepMine')}</Button>
              </span>
            </div>
          )}
          <p role="status" data-memory-unsaved="" className={unsavedText ? 'text-xs text-fg-subtle' : 'sr-only'}>{unsavedText}</p>
          <div className="flex flex-wrap justify-end gap-2">
            <Button size="sm" variant="ghost" disabled={busy} onClick={() => { setEditing(false); setNow(null); clearError(); }}>{t('common.cancel')}</Button>
            {!now && <Button size="sm" variant="brand" disabled={busy || !!over || !dirty} onClick={() => void save()}>{busy ? t('common.saving') : t('projects.cards.saveMemory')}</Button>}
          </div>
        </>
      ) : (
        <CardContent>
          {now && <p role="alert" data-memory-changed="" className="text-sm text-fg">{t('projects.cards.memChanged')}</p>}
          {memories.length === 0 && <span className="text-sm text-fg-subtle">{t('projects.cards.memEmpty')}</span>}
          {memories.map((m, i) => (
            <span key={`${i}-${m}`} className="flex items-start gap-2 text-sm text-fg-muted">
              <span className="min-w-0 flex-1 break-words">{m}</span>
              <Button variant="ghost" size="icon-sm" aria-label={t('projects.cards.forgetLine', { line: m })} disabled={busy} onClick={() => setForget({ from: memories, index: i })}><Trash2 /></Button>
            </span>
          ))}
          {memories.length > 1 && <Button size="sm" variant="ghost" className="self-start" disabled={busy} onClick={() => setForget({ from: memories, index: 'all' })}>{t('projects.cards.forgetAll')}</Button>}
          {error && <p role="alert" className="text-sm text-danger">{error}</p>}
        </CardContent>
      )}
      <AlertDialog open={!!forget} onOpenChange={(o) => { if (!o) setForget(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{forget?.index === 'all' ? t('projects.cards.forgetAllTitle') : t('projects.cards.forgetThis')}</AlertDialogTitle>
            <AlertDialogDescription>
              {forget?.index === 'all' ? t.plural('projects.cards.forgetAllBody', forget.from.length) : forget ? t('projects.cards.forgetOneBody', { text }) : ''}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('projects.cards.keepIt')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => void confirmForget()}>{forget?.index === 'all' ? t('projects.cards.forgetAll') : t('projects.cards.forget')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Card>
  );
}

/** Archive moves a project out of the way and keeps everything in it; Restore brings it back. Both are one saved change. */
export function useSetArchived() {
  const { busy, error, run, clearError } = useProjectSave();
  const set = (project: Project, archived: boolean) =>
    run(project.id, archivePatch(archived), archived ? tNow('projects.cards.archiveFailed') : tNow('projects.cards.restoreFailed'));
  return { busy, error, set, clearError };
}

/** The confirm before a project is archived. Nothing is deleted; the copy says where to find it again. */
export function ArchiveDialog({ project, onClose, onArchive }: { project: Project | null; onClose: () => void; onArchive: (p: Project) => void }) {
  const t = useT();
  return (
    <AlertDialog open={!!project} onOpenChange={(o) => { if (!o) onClose(); }}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{t('projects.cards.archiveTitle', { name: project?.name ?? '' })}</AlertDialogTitle>
          <AlertDialogDescription>{t('projects.cards.archiveBody')}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
          <AlertDialogAction onClick={() => { if (project) onArchive(project); }}>{t('projects.cards.archiveAction')}</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
