import { useId, useMemo, useState } from 'react';
import { ChevronDown, RefreshCw } from 'lucide-react';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { formatClock, formatCount, formatSize } from '../i18n/format';
import { useT, type Translate } from '../i18n';
import '../i18n/engine';
import { cn } from '../lib/utils';
import {
  NO_FILTER, countLibrary, countSpecialty, countType, filterLibrary, isFiltering,
  type LibraryFilter, type LibraryModel, type LibraryState, type LibraryType, type LibraryView,
} from '../data/model-library';

// The Models page's library: every model in the models folder, in sections by type and, inside each, by specialty, with a count on every section, search and
// filters, and a state badge and a location on every model (held and archived ones included). It reads GET /api/model-library through useModelLibrary and
// shows what the server says: a failed read is an error, never an empty-looking list, and an unreachable folder is named. Nothing here is sample data.

/** The language's name for a type the app knows; any other type shows the server's own words. */
function typeLabel(t: Translate, type: LibraryType): string {
  switch (type.id) {
    case 'language-models': return t('ai.library.type.language-models');
    case 'embeddings': return t('ai.library.type.embeddings');
    case 'reranking': return t('ai.library.type.reranking');
    case 'routing': return t('ai.library.type.routing');
    case 'vision': return t('ai.library.type.vision');
    case 'draft': return t('ai.library.type.draft');
    case 'other': return t('ai.library.type.misc');
    case '3d': return t('ai.library.type.3d');
    case 'audio': return t('ai.library.type.audio');
    case 'code': return t('ai.library.type.code');
    case 'documents': return t('ai.library.type.documents');
    case 'extraction': return t('ai.library.type.extraction');
    case 'image': return t('ai.library.type.image');
    case 'screens': return t('ai.library.type.screens');
    case 'video': return t('ai.library.type.video');
    default: return type.label;
  }
}
const specialtyLabel = (t: Translate, id: string, label: string): string => (id === 'general' ? t('ai.library.specialty.general') : label);

const STATE_KEYS = { loaded: 'ai.library.state.loaded', ready: 'ai.library.state.ready', archived: 'ai.library.state.archived', unknown: 'ai.library.state.unknown' } as const;
const STATE_VARIANT = { loaded: 'success', ready: 'default', archived: 'outline', unknown: 'outline' } as const;
const STATES: LibraryState[] = ['loaded', 'ready', 'archived'];

const FIELD = 'h-8 phone:min-h-touch rounded-md bg-field px-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-ring';

function Row({ m }: { m: LibraryModel }) {
  const t = useT();
  const where = m.location === 'archive'
    ? (m.folder ? t('ai.library.at.archive', { folder: m.folder }) : t('ai.library.at.archiveRoot'))
    : (m.folder ? t('ai.library.at.here', { folder: m.folder }) : t('ai.library.at.hereRoot'));
  return (
    <li data-library-model={m.path} data-state={m.state} data-where={m.location} className="flex flex-col gap-1 rounded-md bg-surface px-3 py-2">
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <span className="min-w-0 break-words text-sm font-medium text-fg">{m.name}</span>
        <Badge data-state-badge variant={STATE_VARIANT[m.state]}>{t(STATE_KEYS[m.state])}</Badge>
        {m.held && <Badge data-held-badge variant="warning">{t('ai.library.held')}</Badge>}
        {m.onArchive && m.location !== 'archive' && <Badge variant="outline">{t('ai.library.inArchive')}</Badge>}
        {m.quant && <Badge variant="outline">{m.quant}</Badge>}
        <span className="text-xs text-fg-muted">{m.sizeBytes === null ? t('ai.models.sizeUnknown') : formatSize(m.sizeBytes)}</span>
      </div>
      <p data-library-where className="break-all text-xs text-fg-muted">{where}</p>
    </li>
  );
}

function Section({ type, open, onToggle }: { type: LibraryType; open: boolean; onToggle: () => void }) {
  const t = useT();
  const id = useId();
  const name = typeLabel(t, type);
  const total = countType(type);
  return (
    <section data-library-type={type.id} aria-labelledby={`${id}-h`} className="flex flex-col gap-2">
      <h3 id={`${id}-h`} className="text-base font-medium text-fg">
        <button type="button" data-library-toggle aria-expanded={open} aria-controls={`${id}-body`} aria-label={t('ai.library.section', { name, n: formatCount(total) })} onClick={onToggle}
          className="flex min-h-control w-full items-center gap-2 rounded-md px-1 text-left outline-none hover:bg-surface focus-visible:ring-2 focus-visible:ring-ring">
          <ChevronDown aria-hidden className={cn('size-4 shrink-0 text-fg-muted transition-transform duration-fast motion-reduce:transition-none', open ? '' : '-rotate-90')} />
          <span className="min-w-0 flex-1 break-words">{name}</span>
          <span data-library-count className="rounded-full bg-selected px-2 text-sm text-fg">{formatCount(total)}</span>
        </button>
      </h3>
      {open && (
        <div id={`${id}-body`} className="flex flex-col gap-3 pl-1 sm:pl-6">
          {type.specialties.map((sp) => (
            <div key={sp.id} data-library-specialty={sp.id} className="flex flex-col gap-1.5">
              <h4 className="flex items-baseline gap-2 text-sm font-medium text-fg-muted">
                <span className="min-w-0 break-words">{specialtyLabel(t, sp.id, sp.label)}</span>
                <span data-library-specialty-count className="text-xs">{formatCount(countSpecialty(sp))}</span>
              </h4>
              <ul className="flex flex-col gap-1.5">{sp.models.map((m) => <Row key={`${m.location}:${m.path}`} m={m} />)}</ul>
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

export function ModelLibrary({ view }: { view: LibraryView }) {
  const t = useT();
  const [filter, setFilter] = useState<LibraryFilter>(NO_FILTER);
  const [closed, setClosed] = useState<ReadonlySet<string>>(new Set());
  const { library } = view;
  const shown = useMemo(() => (library ? filterLibrary(library, filter) : null), [library, filter]);
  const filtering = isFiltering(filter);
  const toggle = (id: string) => setClosed((s) => { const next = new Set(s); if (next.has(id)) next.delete(id); else next.add(id); return next; });
  const at = view.lastOk ?? library?.generatedAt ?? null;
  const when = at === null ? '' : formatClock(at);
  const sourceName = (id: string) => (id === 'archive' ? t('ai.library.where.archive') : id === 'local' ? t('ai.library.where.here') : id);

  if (view.status === 'missing') return null;
  if (view.status === 'loading') return <p data-library-loading role="status" className="text-sm text-fg-muted">{t('ai.library.loading')}</p>;
  if (view.status === 'error' || !library || !shown) {
    return (
      <div data-library-error role="alert" className="flex flex-wrap items-center gap-3 rounded-md bg-surface px-3 py-3 text-sm text-danger">
        <span className="min-w-0 flex-1">{t('ai.library.error')}</span>
        <Button type="button" size="sm" variant="outline" onClick={view.refresh} disabled={view.refreshing}>{t('ai.library.refresh')}</Button>
      </div>
    );
  }
  const total = countLibrary(library);
  const matching = countLibrary(shown);
  return (
    <div data-model-library className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-2">
        <Input type="search" data-library-search aria-label={t('ai.library.search.label')} placeholder={t('ai.library.search.placeholder')} value={filter.q}
          onChange={(e) => setFilter({ ...filter, q: e.target.value })} className="min-w-0 flex-1 basis-56" />
        <label className="flex items-center gap-1.5 text-sm text-fg-muted">
          <span>{t('ai.library.state.label')}</span>
          <select data-library-state aria-label={t('ai.library.state.label')} className={FIELD} value={filter.state} onChange={(e) => setFilter({ ...filter, state: e.target.value as LibraryFilter['state'] })}>
            <option value="all">{t('ai.library.state.all')}</option>
            {STATES.map((s) => <option key={s} value={s}>{t(STATE_KEYS[s])}</option>)}
          </select>
        </label>
        <label className="flex items-center gap-1.5 text-sm text-fg-muted">
          <span>{t('ai.library.where.label')}</span>
          <select data-library-where-filter aria-label={t('ai.library.where.label')} className={FIELD} value={filter.where} onChange={(e) => setFilter({ ...filter, where: e.target.value as LibraryFilter['where'] })}>
            <option value="all">{t('ai.library.where.all')}</option>
            <option value="local">{t('ai.library.where.here')}</option>
            <option value="archive">{t('ai.library.where.archive')}</option>
          </select>
        </label>
        <Button type="button" size="sm" variant="outline" data-library-refresh onClick={view.refresh} disabled={view.refreshing}>
          <RefreshCw aria-hidden className={cn('size-3.5', view.refreshing && 'motion-safe:animate-spin')} />
          {view.refreshing ? t('ai.library.refreshing') : t('ai.library.refresh')}
        </Button>
      </div>
      <p data-library-summary role="status" className="text-xs text-fg-muted">
        {filtering ? t('ai.library.total', { shown: formatCount(matching), total: formatCount(total) }) : t('ai.library.totalAll', { total: formatCount(total) })}
        {when && ` · ${t('ai.library.updated', { time: when })}`}
      </p>
      {library.sources.filter((s) => !s.ok).map((s) => (
        <p key={s.id} data-library-source-down role="alert" className="rounded-md bg-surface px-3 py-2 text-sm text-danger">
          {s.error === 'unreadable' ? t('ai.library.sourceUnreadable', { source: sourceName(s.id) }) : t('ai.library.sourceDown', { source: sourceName(s.id) })}
        </p>
      ))}
      {view.refreshFailed && <p data-library-refresh-failed role="alert" className="rounded-md bg-surface px-3 py-2 text-sm text-danger">{t('ai.library.refreshFailed', { time: when || '—' })}</p>}
      {library.stale && !view.refreshFailed && <p data-library-stale className="text-xs text-fg-muted">{t('ai.library.stale')}</p>}
      {total === 0 ? (
        <p data-library-empty className="text-sm text-fg-muted">{t('ai.library.empty')}</p>
      ) : matching === 0 ? (
        <div data-library-no-match className="flex flex-wrap items-center gap-3 text-sm text-fg-muted">
          <span>{t('ai.library.noMatch')}</span>
          <Button type="button" size="sm" variant="outline" onClick={() => setFilter(NO_FILTER)}>{t('ai.library.clear')}</Button>
        </div>
      ) : (
        <div className="flex flex-col gap-4">
          {shown.types.map((type) => <Section key={type.id} type={type} open={filtering || !closed.has(type.id)} onToggle={() => toggle(type.id)} />)}
        </div>
      )}
    </div>
  );
}
