import { useMemo, useState } from 'react';
import { Copy, Monitor, Redo2, RotateCcw, Smartphone, Trash2, Undo2 } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import {
  DEFAULT_LAYOUT,
  LAYOUT_HOMES,
  LAYOUT_PINS,
  LAYOUT_STATUS_ITEMS,
  exportLayoutJson,
  importLayoutJson,
  toggleLayoutStatus,
  type AgentRailId,
  type Layout,
  type LayoutHome,
  type LayoutPin,
  type LayoutPreset,
  type LayoutStatusItem,
  type useLayout,
} from './layout';
import '../i18n/common';
import '../i18n/shell';
import '../i18n/settings';
import { useT, type Translate } from '../i18n';

function presetLabel(t: Translate, id: LayoutPreset): string {
  return id === 'simple' ? t('settings.layout.presetSimple') : id === 'pro' ? t('settings.layout.presetPro') : t('settings.layout.presetStandard');
}

function homeLabel(t: Translate, id: LayoutHome): string {
  switch (id) {
    case 'tasks': return t('rail.agent.tasks');
    case 'workflows': return t('settings.agentRail.workflows');
    case 'machines': return t('rail.agent.machines');
    case 'activity': return t('rail.agent.activity');
    case 'thread': return t('settings.layout.homeThread');
    case 'make': return t('settings.layout.homeMake');
    default: return t('settings.layout.homeDefault');
  }
}

function pinLabel(t: Translate, id: LayoutPin): string {
  switch (id) {
    case 'approvals': return t('settings.layout.pinApprovals');
    case 'activity': return t('rail.agent.activity');
    case 'files': return t('settings.layout.pinFiles');
    case 'brain': return t('settings.layout.pinBrain');
    case 'inference': return t('settings.layout.pinInference');
    default: return t('settings.layout.pinNone');
  }
}

function statusLabel(t: Translate, id: LayoutStatusItem): string {
  switch (id) {
    case 'engine': return t('settings.layout.statusEngine');
    case 'machine': return t('settings.layout.statusMachine');
    case 'quota': return t('settings.layout.statusQuota');
    case 'approvals': return t('settings.layout.statusApprovals');
    case 'policy': return t('settings.layout.statusPolicy');
  }
}

function agentItemLabel(t: Translate, id: AgentRailId): string {
  switch (id) {
    case 'tasks': return t('rail.agent.tasks');
    case 'workflows': return t('settings.agentRail.workflows');
    case 'machines': return t('rail.agent.machines');
    case 'activity': return t('rail.agent.activity');
  }
}

/** Undo, redo and reset bar at the top of Settings > Layout. */
export function LayoutHistoryBar({ layoutState }: { layoutState: ReturnType<typeof useLayout> }) {
  const t = useT();
  const { canUndo, canRedo, undo, redo, setLayout } = layoutState;
  return (
    <div className="flex flex-wrap items-center gap-2" data-layout-history="">
      <Button
        type="button"
        variant="ghost"
        size="sm"
        disabled={!canUndo}
        onClick={undo}
        data-layout-undo=""
      >
        <Undo2 className="size-4" strokeWidth={1.75} aria-hidden />
        {t('settings.layout.undo')}
      </Button>
      <Button
        type="button"
        variant="ghost"
        size="sm"
        disabled={!canRedo}
        onClick={redo}
        data-layout-redo=""
      >
        <Redo2 className="size-4" strokeWidth={1.75} aria-hidden />
        {t('settings.layout.redo')}
      </Button>
      <Button
        type="button"
        variant="ghost"
        size="sm"
        onClick={() => setLayout(DEFAULT_LAYOUT)}
        data-layout-reset=""
      >
        <RotateCcw className="size-4" strokeWidth={1.75} aria-hidden />
        {t('settings.layout.reset')}
      </Button>
    </div>
  );
}

/** Live Desktop / Phone schematic preview of the current layout. */
export function LayoutPreview({ layout }: { layout: Layout }) {
  const t = useT();
  const [device, setDevice] = useState<'desktop' | 'phone'>('desktop');
  const visibleNav = layout.agentRail.filter((e) => e.visible);
  const densityText = layout.density === 'compact' ? t('settings.opt.densityCompact') : t('settings.opt.densityComfortable');
  const phoneTabs = visibleNav.slice(0, 3).map((e) => agentItemLabel(t, e.id));

  return (
    <div className="flex flex-col gap-3 rounded-lg bg-surface p-3" data-layout-preview-wrap="">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-xs font-medium text-fg-muted">{t('settings.layout.preview')}</span>
        <div role="radiogroup" aria-label={t('settings.layout.previewDevice')} className="inline-flex rounded-md bg-bg p-0.5">
          <button
            type="button"
            role="radio"
            aria-checked={device === 'desktop'}
            data-layout-preview-mode="desktop"
            onClick={() => setDevice('desktop')}
            className={cn(
              'inline-flex min-h-touch items-center gap-1.5 rounded-sm px-2.5 text-xs transition-colors duration-fast',
              device === 'desktop' ? 'bg-surface-2 text-fg' : 'text-fg-muted hover:text-fg',
            )}
          >
            <Monitor className="size-3.5" strokeWidth={1.75} aria-hidden />
            {t('settings.layout.previewDesktop')}
          </button>
          <button
            type="button"
            role="radio"
            aria-checked={device === 'phone'}
            data-layout-preview-mode="phone"
            onClick={() => setDevice('phone')}
            className={cn(
              'inline-flex min-h-touch items-center gap-1.5 rounded-sm px-2.5 text-xs transition-colors duration-fast',
              device === 'phone' ? 'bg-surface-2 text-fg' : 'text-fg-muted hover:text-fg',
            )}
          >
            <Smartphone className="size-3.5" strokeWidth={1.75} aria-hidden />
            {t('settings.layout.previewPhone')}
          </button>
        </div>
      </div>

      {device === 'desktop' ? (
        <div
          aria-hidden="true"
          data-layout-preview="desktop"
          className="flex flex-col overflow-hidden rounded-md bg-bg"
        >
          <div className="flex min-h-32">
            <div className="flex w-28 shrink-0 flex-col gap-1 border-r border-border bg-surface p-2">
              {visibleNav.map((e) => (
                <span
                  key={e.id}
                  className={cn(
                    'truncate rounded-sm px-1.5 py-0.5 text-xs',
                    layout.homeView === e.id ? 'bg-surface-2 text-fg' : 'text-fg-muted',
                  )}
                >
                  {agentItemLabel(t, e.id)}
                </span>
              ))}
              {layout.agentRecent === 'show' && (
                <span className="mt-1 truncate border-t border-border pt-1 text-xs text-fg-subtle">
                  {t('settings.agentRail.recent')}
                </span>
              )}
            </div>
            <div className={cn('flex min-w-0 flex-1 flex-col p-2.5', layout.density === 'compact' ? 'gap-1' : 'gap-2')}>
              <span className="truncate text-xs font-medium text-fg">{homeLabel(t, layout.homeView)}</span>
              <div className="h-5 rounded-sm bg-surface-2" />
              <div className="h-3 rounded-sm bg-surface" />
              <div className="h-3 w-3/4 rounded-sm bg-surface" />
              {layout.density === 'compact' && <div className="h-3 w-2/3 rounded-sm bg-surface" />}
            </div>
            {layout.pin !== 'none' && (
              <div className="flex w-24 shrink-0 flex-col gap-1.5 border-l border-border bg-surface p-2" data-preview-pin={layout.pin}>
                <span className="truncate text-xs font-medium text-fg">{pinLabel(t, layout.pin)}</span>
                <div className="h-3 rounded-sm bg-surface-2" />
                <div className="h-3 w-4/5 rounded-sm bg-surface-2" />
              </div>
            )}
          </div>
          {layout.status.length > 0 && (
            <div className="flex flex-wrap gap-2 border-t border-border bg-surface px-2.5 py-1 text-xs text-fg-subtle" data-preview-status="">
              {layout.status.map((item) => (
                <span key={item}>{statusLabel(t, item)}</span>
              ))}
            </div>
          )}
        </div>
      ) : (
        <div
          aria-hidden="true"
          data-layout-preview="phone"
          className="mx-auto flex w-48 flex-col overflow-hidden rounded-lg bg-bg"
        >
          <div className="border-b border-border bg-surface px-2.5 py-1.5 text-center text-xs font-medium text-fg">
            {homeLabel(t, layout.homeView)}
          </div>
          <div className={cn('flex min-h-28 flex-col p-2.5', layout.density === 'compact' ? 'gap-1' : 'gap-2')}>
            <div className="h-5 rounded-sm bg-surface-2" />
            <div className="h-3 rounded-sm bg-surface" />
            <div className="h-3 w-3/4 rounded-sm bg-surface" />
            {layout.density === 'compact' && <div className="h-3 w-2/3 rounded-sm bg-surface" />}
          </div>
          <div className="grid grid-cols-4 gap-1 border-t border-border bg-surface px-1.5 py-1.5 text-center text-xs text-fg-muted">
            {phoneTabs.map((label) => (
              <span key={label} className="truncate">{label}</span>
            ))}
            <span className="truncate">{t('settings.layout.previewMore')}</span>
          </div>
        </div>
      )}

      <p className="text-xs text-fg-subtle" data-layout-preview-caption="">
        {presetLabel(t, layout.preset)} · {densityText} · {t('settings.layout.pinCaption', { pane: pinLabel(t, layout.pin) })}
      </p>
    </div>
  );
}

/** Home screen, pinned side pane and status line controls. */
export function LayoutSchemaControls({ layoutState }: { layoutState: ReturnType<typeof useLayout> }) {
  const t = useT();
  const { layout, setLayout } = layoutState;
  const set = <K extends keyof Layout>(key: K, v: Layout[K]) => setLayout({ ...layout, [key]: v });

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-surface p-2.5">
        <label htmlFor="layout-home-select" className="text-sm text-fg">
          {t('settings.layout.homeLabel')}
        </label>
        <select
          id="layout-home-select"
          data-layout-home=""
          value={layout.homeView}
          onChange={(e) => set('homeView', e.target.value as LayoutHome)}
          className="min-h-touch rounded-md bg-bg px-2.5 text-sm text-fg"
        >
          {LAYOUT_HOMES.map((h) => (
            <option key={h.id} value={h.id}>
              {homeLabel(t, h.id)}
            </option>
          ))}
        </select>
      </div>

      <div className="flex flex-col gap-1.5">
        <span className="text-sm text-fg">{t('settings.layout.pinLabel')}</span>
        <div role="radiogroup" aria-label={t('settings.layout.pinLabel')} className="flex flex-wrap gap-1.5">
          {LAYOUT_PINS.map((p) => (
            <button
              key={p.id}
              type="button"
              role="radio"
              aria-checked={layout.pin === p.id}
              data-layout-pin={p.id}
              onClick={() => set('pin', p.id)}
              className={cn(
                'min-h-touch rounded-md px-3 text-xs transition-colors duration-fast',
                layout.pin === p.id ? 'bg-surface-2 text-fg ring-2 ring-brand' : 'bg-surface text-fg-muted hover:text-fg',
              )}
            >
              {pinLabel(t, p.id)}
            </button>
          ))}
        </div>
      </div>

      <div className="flex flex-col gap-1.5">
        <span className="text-sm text-fg">{t('settings.layout.statusLabel')}</span>
        <div className="flex flex-wrap gap-2">
          {LAYOUT_STATUS_ITEMS.map((item) => {
            const checked = layout.status.includes(item.id);
            return (
              <label
                key={item.id}
                className="inline-flex min-h-touch cursor-pointer items-center gap-2 rounded-md bg-surface px-2.5 text-xs text-fg"
              >
                <input
                  type="checkbox"
                  data-layout-status={item.id}
                  checked={checked}
                  onChange={() => set('status', toggleLayoutStatus(layout.status, item.id))}
                />
                {statusLabel(t, item.id)}
              </label>
            );
          })}
        </div>
      </div>
    </div>
  );
}

/** Named saved layouts: save current, apply, delete. */
export function LayoutSavedSection({ layoutState }: { layoutState: ReturnType<typeof useLayout> }) {
  const t = useT();
  const { savedLayouts, saveLayout, applySavedLayout, deleteSavedLayout } = layoutState;
  const [name, setName] = useState('');

  const handleSave = (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = name.trim();
    if (!trimmed) return;
    saveLayout(trimmed);
    setName('');
  };

  return (
    <div className="flex flex-col gap-3">
      <form onSubmit={handleSave} className="flex items-center gap-2" data-layout-save-form="">
        <label htmlFor="layout-save-name" className="sr-only">
          {t('settings.layout.saveNameLabel')}
        </label>
        <Input
          id="layout-save-name"
          data-layout-save-input=""
          value={name}
          onChange={(e) => setName(e.target.value)}
          maxLength={32}
          placeholder={t('settings.layout.savePlaceholder')}
        />
        <Button type="submit" size="sm" disabled={!name.trim()} data-layout-save-btn="">
          {t('settings.layout.saveBtn')}
        </Button>
      </form>

      {savedLayouts.length > 0 && (
        <ul className="flex flex-col gap-1.5" data-layout-saved-list="">
          {savedLayouts.map((s) => (
            <li key={s.id} className="flex min-h-touch items-center gap-2 rounded-lg bg-surface p-2">
              <div className="min-w-0 flex-1">
                <div className="truncate text-sm text-fg">{s.name}</div>
                <div className="truncate text-xs text-fg-subtle">
                  {presetLabel(t, s.layout.preset)} · {s.layout.density === 'compact' ? t('settings.opt.densityCompact') : t('settings.opt.densityComfortable')} · {pinLabel(t, s.layout.pin)}
                </div>
              </div>
              <Button
                type="button"
                variant="secondary"
                size="sm"
                data-layout-apply={s.id}
                onClick={() => applySavedLayout(s.id)}
              >
                {t('settings.layout.useBtn')}
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                aria-label={t('settings.layout.deleteNamed', { name: s.name })}
                data-layout-delete={s.id}
                onClick={() => deleteSavedLayout(s.id)}
              >
                <Trash2 className="size-4" strokeWidth={1.75} aria-hidden />
              </Button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

/** Allowlisted JSON export and import. */
export function LayoutImportExportSection({ layoutState }: { layoutState: ReturnType<typeof useLayout> }) {
  const t = useT();
  const { layout, setLayout } = layoutState;
  const exported = useMemo(() => exportLayoutJson(layout), [layout]);
  const [importText, setImportText] = useState('');
  const [importErr, setImportErr] = useState('');
  const [importOk, setImportOk] = useState('');
  const [copied, setCopied] = useState(false);

  const handleCopy = () => {
    try {
      void navigator.clipboard?.writeText(exported);
    } catch {
      /* clipboard may be unavailable */
    }
    setCopied(true);
    setTimeout(() => setCopied(false), 1800);
  };

  const handleImport = () => {
    const res = importLayoutJson(importText, layout);
    if (!res.ok) {
      setImportOk('');
      if (res.error === 'keys' && res.badKeys?.length) {
        setImportErr(t('settings.layout.importErrKeys', { keys: res.badKeys.join(', ') }));
      } else {
        setImportErr(t('settings.layout.importErrInvalid'));
      }
      return;
    }
    setImportErr('');
    setLayout(res.layout);
    setImportOk(res.name ? t('settings.layout.importOkNamed', { name: res.name }) : t('settings.layout.importOk'));
  };

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-col gap-1.5">
        <label htmlFor="layout-export-json" className="text-xs text-fg-muted">
          {t('settings.layout.exportLabel')}
        </label>
        <textarea
          id="layout-export-json"
          data-layout-export=""
          readOnly
          rows={5}
          value={exported}
          className="w-full rounded-md bg-bg p-2 font-mono text-xs text-fg"
        />
        <div className="flex items-center gap-2">
          <Button type="button" variant="secondary" size="sm" onClick={handleCopy} data-layout-copy="">
            <Copy className="size-3.5" strokeWidth={1.75} aria-hidden />
            {copied ? t('settings.layout.copied') : t('settings.layout.copyBtn')}
          </Button>
        </div>
      </div>

      <div className="flex flex-col gap-1.5">
        <label htmlFor="layout-import-json" className="text-xs text-fg-muted">
          {t('settings.layout.importLabel')}
        </label>
        <textarea
          id="layout-import-json"
          data-layout-import-input=""
          rows={4}
          value={importText}
          onChange={(e) => setImportText(e.target.value)}
          placeholder='{"layout": {"preset": "standard", "nav": [["tasks", 1]]}}'
          className="w-full rounded-md bg-bg p-2 font-mono text-xs text-fg"
        />
        {importErr && (
          <p role="alert" data-layout-import-error="" className="text-xs text-danger">
            {importErr}
          </p>
        )}
        {importOk && (
          <p role="status" data-layout-import-ok="" className="text-xs text-fg-muted">
            {importOk}
          </p>
        )}
        <div className="flex items-center gap-2">
          <Button type="button" size="sm" onClick={handleImport} data-layout-import-btn="">
            {t('settings.layout.importBtn')}
          </Button>
        </div>
      </div>
    </div>
  );
}
