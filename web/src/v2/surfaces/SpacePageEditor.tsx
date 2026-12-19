import { useEffect, useId, useRef, useState, useSyncExternalStore } from 'react';
import { Trash2 } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Textarea } from '../components/ui/textarea';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { goPath } from '../shell/routes';
import { PageAutosave, type SaveState } from '../../shared/page-autosave';
import { clearPageDraft, readPageDraft, writePageDraft } from '../../shared/page-drafts';
import { createPage, deletePage, readPage, writePage, type Page, type Space } from '../../shared/spaces-api';
import { PAGE_BYTES_MAX, utf8Bytes } from '../../shared/spaces-limits';
import { BackLink, ConfirmDelete, Notice, takeFresh } from './space-parts';
import { bytesText, noSpaceAction, saveStatusText, saveFaultText, statusOf, untitled } from '../lib/spaces-model';
import { useT } from '../i18n';
import '../i18n/spaces';
import '../i18n/common';

// The page editor (H1): a title, text with a preview, and an autosave that says what it is doing. The save logic is classic's pure state machine
// (src/page-autosave.ts): a save carries the version it is based on, and a refused write (the page changed somewhere else) is never overwritten silently:
// the person chooses "Keep mine" or "Use the newer one". Unsaved text is also kept on this device until a save goes through.

/** Reads the page, then hands it to the editor. A page that is gone, or a read that failed, leaves the Space's other pages one click away. */
export function SpacePageEditorRoute({ space, pageId }: { space: Space; pageId: string }) {
  const t = useT();
  const [page, setPage] = useState<Page | null>(null);
  const [problem, setProblem] = useState<'missing' | 'failed' | null>(null);
  const [attempt, setAttempt] = useState(0);
  const back = () => goPath('spaces', space.id);
  useEffect(() => {
    const controller = new AbortController();
    setProblem(null);
    readPage(space.id, pageId, controller.signal).then(setPage).catch((e: unknown) => { if (!controller.signal.aborted) setProblem(statusOf(e) === 404 ? 'missing' : 'failed'); });
    return () => controller.abort();
  }, [space.id, pageId, attempt]);
  if (page) return <PageEditor space={space} page={page} fresh={takeFresh(page.id)} onBack={back} />;
  if (problem === 'missing') return <><BackLink label={space.name} onClick={back} /><Notice title={t('spaces.ed.missingTitle')} action={<Button variant="brand" onClick={back}>{t('spaces.ed.backTo', { name: space.name })}</Button>}>{t('spaces.missingBody')}</Notice></>;
  if (problem === 'failed') return <><BackLink label={space.name} onClick={back} /><Notice alert title={t('spaces.ed.failedTitle')} action={<Button variant="outline" onClick={() => setAttempt((n) => n + 1)}>{t('common.tryAgain')}</Button>}>{t('spaces.ed.failedBody')}</Notice></>;
  return <p role="status" className="py-6 text-sm text-fg-subtle">{t('spaces.ed.loading')}</p>;
}

/** One controller per open page. Leaving never aborts a save in flight: whatever is unsaved is kept on this device first, and a last save is attempted. */
function useAutosave(spaceId: string, page: Page) {
  const [controller] = useState(() => {
    const instance = new PageAutosave({
      save: (id, body, signal) => writePage(spaceId, id, body, signal),
      load: (id, signal) => readPage(spaceId, id, signal),
      persist: (draft, saved) => {
        if (draft) return writePageDraft(spaceId, page.id, { ...draft, savedAt: Date.now() });
        clearPageDraft(spaceId, page.id, undefined, saved);
      },
    });
    instance.receive(page, readPageDraft(spaceId, page.id));
    return instance;
  });
  const state: SaveState = useSyncExternalStore(controller.subscribe, controller.getSnapshot, controller.getSnapshot);
  useEffect(() => {
    const onHide = () => controller.keepForLeaving();
    window.addEventListener('pagehide', onHide);
    return () => { window.removeEventListener('pagehide', onHide); controller.leave(); };
  }, [controller]);
  return { controller, state };
}

function PageEditor({ space, page, fresh, onBack }: { space: Space; page: Page; fresh: boolean; onBack: () => void }) {
  const t = useT();
  const { controller, state } = useAutosave(space.id, page);
  const heading = useRef<HTMLHeadingElement>(null);
  const titleInput = useRef<HTMLInputElement>(null);
  const textArea = useRef<HTMLTextAreaElement>(null);
  const [mode, setMode] = useState<'write' | 'preview'>('write');
  const [leaving, setLeaving] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [moving, setMoving] = useState(false);
  const [deleteFailed, setDeleteFailed] = useState(false);
  const faultId = useId();
  const draft = state.draft ?? { title: page.title, content: page.content };
  const title = draft.title.trim() || untitled();

  // Focus lands on the page when it opens (the title field for a page just made). A conflict or a failed save shows up while the person is typing, so it never
  // takes focus (that would swallow their next keystrokes); it is announced as an alert instead and sits before the text in reading order.
  useEffect(() => { if (fresh) titleInput.current?.focus(); else heading.current?.focus(); }, [fresh]);
  // Closing or reloading the tab with something unsaved asks first (the draft is also kept on this device).
  useEffect(() => {
    const warn = (e: BeforeUnloadEvent) => { if (controller.dirty) { e.preventDefault(); e.returnValue = ''; } };
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, [controller]);

  const tryLeave = async () => {
    const saved = controller.dirty ? await controller.flush() : true;
    if (saved || !controller.dirty) onBack(); else setLeaving(true);
  };
  // A banner's own buttons vanish when it resolves; focus goes back to the text instead of dropping to the page.
  const resolved = async (action: Promise<boolean>) => { await action; if (!document.activeElement || document.activeElement === document.body) textArea.current?.focus(); };
  // The page was deleted somewhere else: the text is not lost, it becomes a new page.
  const saveAsNew = async () => {
    setMoving(true);
    try { const made = await createPage(space.id, draft.title.trim() || untitled(), draft.content); controller.discard(); goPath('spaces', space.id, made.id); }
    catch { setDeleteFailed(true); setMoving(false); }
  };
  const remove = async () => {
    setDeleting(false);
    try { await deletePage(space.id, page.id); controller.discard(); onBack(); }
    catch { setDeleteFailed(true); }
  };

  const bytes = utf8Bytes(draft.content);
  const nearLimit = bytes > PAGE_BYTES_MAX * 0.9;
  const kept = state.keptOnDevice !== false;
  const faultShown = state.status === 'error' || (state.status === 'conflict' && state.fault?.kind === 'load-failed');
  const problemFault = state.fault?.kind === 'problem' ? state.fault.problem : null;

  return (
    <>
      <BackLink label={space.name} onClick={() => void tryLeave()} />
      <h1 ref={heading} tabIndex={-1} className="sr-only">{title}</h1>
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <label className="sr-only" htmlFor="space-page-title">{t('spaces.ed.titleLabel')}</label>
        <Input id="space-page-title" data-field-size="large" ref={titleInput} value={draft.title} placeholder={untitled()} className="min-w-0 flex-1 text-lg font-medium"
          aria-invalid={problemFault === 'title-empty' || problemFault === 'title-long'} aria-describedby={faultShown ? faultId : undefined}
          onChange={(e) => controller.edit({ title: e.target.value })} />
        <p role="status" aria-live="polite" data-save-state={state.status} className={cn('flex shrink-0 items-center gap-1.5 text-xs', state.status === 'error' || state.status === 'conflict' ? 'text-danger' : 'text-fg-subtle')}>
          <span aria-hidden className={cn('size-1.5 rounded-full', state.status === 'saved' ? 'bg-success' : state.status === 'error' || state.status === 'conflict' ? 'bg-danger' : 'bg-warning')} />
          {saveStatusText(state.status)}
        </p>
      </div>

      {state.restored && <p role="status" className="text-sm text-fg-muted">{t('spaces.ed.restored')}</p>}

      {state.status === 'conflict' && (
        <div role="alert" className="flex flex-col gap-3 rounded-lg bg-surface p-4">
          <h2 className="text-base font-medium text-fg">{t('spaces.ed.conflictTitle')}</h2>
          <p className="text-sm text-fg-muted">{t('spaces.ed.conflictBody')}</p>
          {state.fault?.kind === 'load-failed' && <p id={faultId} className="text-sm text-danger">{t('spaces.fault.loadFailed')}</p>}
          <div className="flex flex-wrap gap-2">
            <Button variant="brand" onClick={() => void resolved(controller.keepMine())}>{t('spaces.ed.keepMine')}</Button>
            <Button variant="outline" onClick={() => void resolved(controller.takeTheirs())}>{t('spaces.ed.useNewer')}</Button>
          </div>
          <p className="text-xs text-fg-subtle">{t('spaces.ed.nothingReplaced')}</p>
        </div>
      )}
      {state.status === 'error' && (
        <div role="alert" className="flex flex-col gap-3 rounded-lg bg-surface p-4">
          <p id={faultId} className="text-sm text-danger">{saveFaultText(state.fault, kept)}</p>
          {/* Editing the text saves again by itself; a retry button for a refused draft could only fail the same way. */}
          {state.fault?.kind === 'problem' ? null
            : state.fault?.kind === 'server' && state.fault.code === 'not_found'
              ? <div><Button variant="brand" disabled={moving} onClick={() => void saveAsNew()}>{t('spaces.ed.saveAsNew')}</Button></div>
              : <div><Button variant="outline" onClick={() => void resolved(controller.flush(true))}>{t('spaces.ed.trySaving')}</Button></div>}
        </div>
      )}

      <div role="group" aria-label={t('spaces.ed.viewAria')} className="flex gap-1">
        {(['write', 'preview'] as const).map((m) => (
          <Button key={m} size="sm" variant={mode === m ? 'secondary' : 'ghost'} aria-pressed={mode === m} onClick={() => setMode(m)}>{m === 'write' ? t('spaces.ed.write') : t('spaces.ed.preview')}</Button>
        ))}
      </div>
      {mode === 'write'
        ? <Textarea ref={textArea} aria-label={t('spaces.ed.contentAria')} spellCheck value={draft.content} aria-invalid={problemFault === 'too-large'} aria-describedby={faultShown ? faultId : undefined}
            className="min-h-80 resize-y rounded-md p-3 text-prose focus-visible:ring-2 focus-visible:ring-brand bg-field" onChange={(e) => controller.edit({ content: e.target.value })} />
        : <div role="region" aria-label={t('spaces.ed.preview')} className="min-h-80 break-words rounded-md p-3 text-prose text-fg bg-field"><MarkdownPreview text={draft.content || t('spaces.ed.nothingPreview')} /></div>}
      <div className="flex flex-wrap items-center justify-between gap-2">
        {nearLimit ? <span role="status" className="text-xs text-warning">{t('spaces.ed.bytesOf', { size: bytesText(bytes), max: bytesText(PAGE_BYTES_MAX) })}</span> : <span />}
        <Button variant="ghost" size="sm" onClick={() => setDeleting(true)}><Trash2 /> {t('spaces.ed.deletePage')}</Button>
      </div>
      {deleteFailed && <p role="alert" className="text-sm text-danger">{noSpaceAction()}</p>}
      {deleting && <ConfirmDelete title={t('spaces.deleteTitle', { name: title })} body={t('spaces.ed.deleteBody')} confirmLabel={t('spaces.ed.deletePage')} onCancel={() => setDeleting(false)} onConfirm={() => void remove()} />}
      {leaving && <ConfirmDelete title={t('spaces.ed.leaveTitle')} confirmLabel={t('spaces.ed.leave')} onCancel={() => setLeaving(false)} onConfirm={() => { setLeaving(false); onBack(); }}
        body={kept ? t('spaces.ed.leaveKept') : t('spaces.ed.leaveLost')} />}
    </>
  );
}
