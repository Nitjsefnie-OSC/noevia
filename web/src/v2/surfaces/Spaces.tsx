import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { FileText, FolderOpen, Pencil, Plus, Search, Trash2 } from 'lucide-react';
import { Button } from '../components/ui/button';
import { Card } from '../components/ui/card';
import { Input } from '../components/ui/input';
import { Badge } from '../components/ui/badge';
import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { goPath, useHashParts } from '../shell/routes';
import { useSpaceList } from '../data/spaces-data';
import { SpacePageEditorRoute } from './SpacePageEditor';
import { BackLink, ConfirmDelete, markFresh, NameDialog, Notice } from './space-parts';
import { codeOf, pageCountText, spaceActionText, statusOf, untitled, validId } from '../lib/spaces-model';
import { activeLocale, useT } from '../i18n';
import '../i18n/spaces';
import '../i18n/common';
import { bytesText } from '../lib/spaces-model';
import { createPage, createSpace, deleteSpace, listPages, renameSpace, type PageRow, type Space } from '../../shared/spaces-api';
import { PAGE_LIST_LIMIT, PAGE_SEARCH_MAX, searchQuery } from '../../shared/spaces-limits';
import { pageName, relativeTime } from '../../shared/spaces-format';

// Spaces (H1): folders of pages that you and your assistants can write in. Routes: #/spaces (the library), #/spaces/<space> (its pages), #/spaces/<space>/<page> (the editor).
// The data modules (spaces-api, spaces-limits, spaces-format) are classic's pure ones; every screen and every sentence is v2's own.

const SEARCH_DELAY_MS = 300;
const when = (ts: number) => relativeTime(ts, activeLocale());

export function SpacesSurface() {
  const t = useT();
  const [spaceId, pageId] = useHashParts();
  const spaces = useSpaceList();
  const space = validId(spaceId) ? spaces.list?.spaces.find((s) => s.id === spaceId) : undefined;
  const openSpace = useCallback((id: string) => goPath('spaces', id), []);
  const library = useCallback(() => goPath('spaces'), []);

  let body;
  if (!spaceId) body = <Library state={spaces} onOpen={openSpace} />;
  else if (spaces.status === 'loading') body = <p role="status" className="py-6 text-sm text-fg-subtle">{t('spaces.loading')}</p>;
  else if (spaces.status === 'failed') body = <Notice alert title={t('spaces.loadFailedTitle')} action={<Button variant="outline" onClick={spaces.reload}>{t('common.tryAgain')}</Button>}>{t('spaces.loadFailedBody')}</Notice>;
  else if (!space) body = <Notice title={t('spaces.missingTitle')} action={<Button variant="brand" onClick={library}>{t('spaces.all')}</Button>}>{t('spaces.missingBody')}</Notice>;
  else if (pageId && validId(pageId)) body = <SpacePageEditorRoute key={`${space.id}/${pageId}`} space={space} pageId={pageId} />;
  else body = <SpacePages key={space.id} space={space} revision={spaces.list?.revision ?? 0} reloadSpaces={spaces.reload} />;

  return (
    <SurfaceLayout title={t('spaces.title')} ownHeading>
      <Column width="page" className="flex min-w-0 flex-col gap-6 py-10">{body}</Column>
    </SurfaceLayout>
  );
}

// ── The library ───────────────────────────────────────────────────────────────────────────────

function Library({ state, onOpen }: { state: ReturnType<typeof useSpaceList>; onOpen: (id: string) => void }) {
  const t = useT();
  const [creating, setCreating] = useState(false);
  const spaces = state.list?.spaces ?? [];
  const create = async (name: string) => {
    try { const made = await createSpace(name); state.reload(); onOpen(made.id); }
    catch (e) { throw new Error(spaceActionText(e)); }
  };
  const newButton = <Button variant="brand" onClick={() => setCreating(true)}><Plus /> {t('spaces.new')}</Button>;
  return (
    <>
      <div className="flex flex-col gap-1">
        <h1 className="font-display text-display">{t('spaces.title')}</h1>
        <p className="text-base text-fg-muted">{t('spaces.intro')}</p>
      </div>
      {state.status === 'ready' && spaces.length > 0 && <div className="flex">{newButton}</div>}
      {state.status === 'loading' && <p role="status" className="text-sm text-fg-subtle">{t('spaces.loading')}</p>}
      {state.status === 'failed' && <Notice alert title={t('spaces.loadFailedTitle')} action={<Button variant="outline" onClick={state.reload}>{t('common.tryAgain')}</Button>}>{t('spaces.loadFailedBody')}</Notice>}
      {state.status === 'ready' && spaces.length === 0 && <Notice title={t('spaces.noneTitle')} action={newButton}>{t('spaces.noneBody')}</Notice>}
      {state.status === 'ready' && spaces.length > 0 && (
        <ul aria-label={t('spaces.listAria')} className="grid min-w-0 gap-3 sm:grid-cols-2 lg:grid-cols-3">
          {spaces.map((s) => <SpaceCard key={s.id} space={s} revision={state.list?.revision ?? 0} reload={state.reload} onOpen={onOpen} />)}
        </ul>
      )}
      {creating && <NameDialog title={t('spaces.new')} confirmLabel={t('spaces.createAction')} initial="" onSubmit={create} onClose={() => setCreating(false)} />}
    </>
  );
}

const SpaceCard = memo(function SpaceCard({ space, revision, reload, onOpen }: { space: Space; revision: number; reload: () => void; onOpen: (id: string) => void }) {
  const t = useT();
  return (
    <li className="min-w-0">
      <Card className="h-full gap-2">
        <div className="flex min-w-0 items-start gap-2">
          <FolderOpen className="mt-0.5 size-5 shrink-0 text-brand" strokeWidth={1.75} aria-hidden />
          <button type="button" aria-label={t('spaces.open', { name: space.name })} onClick={() => onOpen(space.id)} className="min-w-0 flex-1 break-words text-left text-base font-medium text-fg outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring">{space.name}</button>
        </div>
        <p className="text-xs text-fg-subtle">{t('spaces.updated', { when: when(space.updatedAt) })}</p>
        <SpaceActions space={space} revision={revision} reload={reload} />
      </Card>
    </li>
  );
});

/** Rename and delete for one Space. A delete of a Space that still holds pages says so first and sends `withPages`; a write answered 409 `stale_revision`
 *  reloads the list and says so (nothing is lost: the person tries again on the fresh list). */
function SpaceActions({ space, revision, reload, onDeleted }: { space: Space; revision: number; reload: () => void; onDeleted?: () => void }) {
  const t = useT();
  const [renaming, setRenaming] = useState(false);
  const [confirm, setConfirm] = useState<null | { withPages: boolean }>(null);
  const [message, setMessage] = useState('');
  const refused = (e: unknown): string => { if (codeOf(e) === 'stale_revision') reload(); return spaceActionText(e); };
  const askDelete = async () => {
    setMessage('');
    try { setConfirm({ withPages: (await listPages(space.id, { limit: 1 })).pages.length > 0 }); }
    catch (e) { setMessage(refused(e)); }
  };
  const remove = async () => {
    const withPages = confirm?.withPages ?? false;
    setConfirm(null);
    try { await deleteSpace(space.id, revision, withPages); onDeleted?.(); reload(); }
    catch (e) {
      // The Space gained a page since we looked: ask again, now with the pages in the question.
      if (statusOf(e) === 409 && codeOf(e) !== 'stale_revision' && !withPages) { setConfirm({ withPages: true }); return; }
      setMessage(refused(e));
    }
  };
  return (
    <>
      <div className="flex flex-wrap items-center gap-1">
        <Button size="sm" variant="ghost" aria-label={t('spaces.renameName', { name: space.name })} onClick={() => setRenaming(true)}><Pencil /> {t('spaces.rename')}</Button>
        <Button size="sm" variant="ghost" aria-label={t('spaces.deleteName', { name: space.name })} onClick={() => void askDelete()}><Trash2 /> {t('spaces.delete')}</Button>
      </div>
      {message && <p role="alert" className="text-sm text-danger">{message}</p>}
      {renaming && <NameDialog title={t('spaces.renameTitle')} confirmLabel={t('spaces.saveName')} initial={space.name} onClose={() => setRenaming(false)}
        onSubmit={async (name) => { try { await renameSpace(space.id, name, revision); reload(); } catch (e) { throw new Error(refused(e)); } }} />}
      {confirm && <ConfirmDelete title={t('spaces.deleteTitle', { name: space.name })} confirmLabel={t('spaces.deleteAction')} onCancel={() => setConfirm(null)} onConfirm={() => void remove()}
        body={confirm.withPages ? t('spaces.deleteWithPages') : t('spaces.deleteEmpty')} />}
    </>
  );
}

// ── One Space's pages ─────────────────────────────────────────────────────────────────────────

function SpacePages({ space, revision, reloadSpaces }: { space: Space; revision: number; reloadSpaces: () => void }) {
  const t = useT();
  const [raw, setRaw] = useState('');
  const [typed, setTyped] = useState('');
  const [rows, setRows] = useState<PageRow[] | null>(null);
  const [truncated, setTruncated] = useState(false);
  const [failed, setFailed] = useState<'load' | 'search' | null>(null);
  const [creating, setCreating] = useState(false);
  const [createError, setCreateError] = useState('');
  const [attempt, setAttempt] = useState(0);
  const heading = useRef<HTMLHeadingElement>(null);
  const search = searchQuery(typed);
  const q = search.kind === 'ok' ? search.q : '';

  useEffect(() => { heading.current?.focus(); }, [space.id]);
  // The box is debounced; the request follows the debounced text, so typing sends one request, not one per key.
  useEffect(() => { const id = setTimeout(() => setTyped(raw), SEARCH_DELAY_MS); return () => clearTimeout(id); }, [raw]);
  useEffect(() => {
    // Over the limit nothing is sent: the server would refuse it and the screen would read that as "no match".
    if (search.kind === 'too-long') { setFailed(null); return; }
    const controller = new AbortController();
    setFailed(null);
    listPages(space.id, { q: q || undefined, limit: PAGE_LIST_LIMIT, signal: controller.signal })
      .then((r) => { setRows(r.pages); setTruncated(r.truncated); })
      .catch(() => { if (!controller.signal.aborted) setFailed(q ? 'search' : 'load'); });
    return () => controller.abort();
  }, [space.id, q, search.kind, attempt]);

  const openPage = useCallback((id: string) => goPath('spaces', space.id, id), [space.id]);
  const newPage = async () => {
    setCreating(true); setCreateError('');
    try { const page = await createPage(space.id, untitled()); markFresh(page.id); openPage(page.id); }
    catch (e) { setCreateError(spaceActionText(e)); setCreating(false); }
  };

  const searching = search.kind !== 'none';
  const shown = useMemo(() => (search.kind === 'too-long' ? [] : rows ?? []), [rows, search.kind]);
  const loading = rows === null && failed === null && search.kind !== 'too-long';
  const newButton = <Button variant="brand" disabled={creating} onClick={() => void newPage()}><Plus /> {t('spaces.newPage')}</Button>;

  return (
    <>
      <BackLink label={t('spaces.all')} onClick={() => goPath('spaces')} />
      <div className="flex flex-col gap-2">
        <h1 ref={heading} tabIndex={-1} className="break-words font-display text-display outline-none">{space.name}</h1>
        <SpaceActions space={space} revision={revision} reload={reloadSpaces} onDeleted={() => goPath('spaces')} />
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <label className="flex h-control min-w-0 flex-1 items-center gap-2 rounded-md px-3 focus-within:ring-2 focus-within:ring-brand bg-field">
          <Search className="size-4 shrink-0 text-fg-subtle" aria-hidden />
          <Input type="search" value={raw} onChange={(e) => setRaw(e.target.value)} placeholder={t('spaces.searchPages')} aria-label={t('spaces.searchPages')} aria-invalid={search.kind === 'too-long'} className="h-auto min-w-0 bg-transparent px-0 focus-visible:ring-0" />
        </label>
        {newButton}
      </div>
      {search.kind === 'too-long' && <p role="alert" className="text-sm text-danger">{t('spaces.searchTooLong', { max: PAGE_SEARCH_MAX })}</p>}
      {createError && <p role="alert" className="text-sm text-danger">{createError}</p>}
      {failed === 'search' && <p role="alert" className="text-sm text-danger">{t('spaces.searchFailed')}</p>}
      {truncated && <p role="status" className="text-sm text-fg-muted">{searching ? t('spaces.firstMatches') : t('spaces.firstPages', { count: shown.length })}</p>}

      {failed === 'load' && rows === null ? (
        <Notice alert title={t('spaces.pagesFailedTitle')} action={<Button variant="outline" onClick={() => setAttempt((n) => n + 1)}>{t('common.tryAgain')}</Button>}>{t('spaces.pagesFailedBody')}</Notice>
      ) : loading ? (
        <p role="status" className="text-sm text-fg-subtle">{t('spaces.loadingPages')}</p>
      ) : search.kind === 'too-long' ? null : shown.length === 0 ? (
        searching
          ? <Notice title={t('spaces.noMatchTitle')} action={<Button variant="outline" onClick={() => { setRaw(''); setTyped(''); }}>{t('spaces.clearSearch')}</Button>}>{t('spaces.noMatchBody', { q })}</Notice>
          : <Notice title={t('spaces.noPagesTitle')} action={newButton}>{t('spaces.noPagesBody')}</Notice>
      ) : (
        <section aria-label={searching ? t('spaces.matchingPages') : t('spaces.pages')} className="flex min-w-0 flex-col gap-2">
          <h2 className="text-sm font-medium text-fg-muted">{searching ? t('spaces.matchingPages') : t('spaces.pages')} · {pageCountText(shown.length)}</h2>
          <ul className="flex min-w-0 flex-col gap-2">
            {shown.map((p) => <PageItem key={p.id} page={p} onOpen={openPage} />)}
          </ul>
        </section>
      )}
    </>
  );
}

const PageItem = memo(function PageItem({ page, onOpen }: { page: PageRow; onOpen: (id: string) => void }) {
  const t = useT();
  return (
    <li className="min-w-0">
      <button type="button" onClick={() => onOpen(page.id)} className="flex w-full min-w-0 flex-col items-start gap-1 rounded-lg bg-surface p-3 text-left outline-none transition-colors duration-instant hover:bg-hover focus-visible:ring-2 focus-visible:ring-ring">
        <span className="flex w-full min-w-0 items-center gap-2"><FileText className="size-4 shrink-0 text-fg-subtle" strokeWidth={1.75} aria-hidden /><span className="min-w-0 flex-1 truncate text-sm font-medium text-fg">{pageName(page.title, untitled())}</span></span>
        <span className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-fg-subtle">
          <span>{t('spaces.edited', { when: when(page.updatedAt) })}</span><span>{bytesText(page.bytes)}</span>
          {page.savedBy !== 'you' && <Badge variant="outline">{t('spaces.byAssistant')}</Badge>}
        </span>
      </button>
    </li>
  );
});
