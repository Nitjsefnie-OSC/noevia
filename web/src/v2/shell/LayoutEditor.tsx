import { useMemo, useState } from 'react';
import { Check, Copy, Monitor, Redo2, RotateCcw, Smartphone, Trash2, Undo2 } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import {
  applyLayoutPreset,
  DEFAULT_LAYOUT,
  exportLayoutJson,
  importLayoutJson,
  type AgentRailId,
  type Layout,
  type LayoutPreset,
  type useLayout,
} from './layout';
import '../i18n/common';
import '../i18n/shell';
import '../i18n/settings';
import { useT, type Translate } from '../i18n';

function agentItemLabel(t: Translate, id: AgentRailId): string {
  switch (id) {
    case 'tasks': return t('rail.agent.tasks');
    case 'workflows': return t('settings.agentRail.workflows');
    case 'machines': return t('rail.agent.machines');
    case 'activity': return t('rail.agent.activity');
  }
}

function PresetMiniature({ id, active }: { id: LayoutPreset; active: boolean }) {
  const accent = active ? 'bg-brand/70' : 'bg-fg/20';
  const soft = 'bg-fg/10';
  const bar = 'bg-fg/15';
  if (id === 'simple') {
    return (
      <div aria-hidden className="flex h-20 w-full flex-col justify-between rounded-md bg-bg p-2">
        <div className="flex items-center justify-between">
          <span className={cn('h-1.5 w-6 rounded-full', accent)} />
          <span className="h-1.5 w-4 rounded-full bg-fg/10" />
        </div>
        <div className="mx-auto flex w-4/5 flex-col items-center gap-1.5">
          <span className={cn('h-1.5 w-10 rounded-full', bar)} />
          <span className="h-4 w-full rounded-md bg-surface" />
        </div>
        <div className="mx-auto flex items-center gap-2">
          <span className={cn('h-1.5 w-5 rounded-full', accent)} />
          <span className={cn('h-1.5 w-5 rounded-full', soft)} />
          <span className={cn('h-1.5 w-5 rounded-full', soft)} />
        </div>
      </div>
    );
  }
  if (id === 'pro') {
    return (
      <div aria-hidden className="flex h-20 w-full flex-col gap-1 rounded-md bg-bg p-1.5">
        <div className="flex min-h-0 flex-1 gap-1">
          <div className="flex w-1/4 flex-col gap-1 rounded-sm bg-surface p-1">
            <span className={cn('h-1 w-full rounded-full', accent)} />
            <span className={cn('h-1 w-4/5 rounded-full', soft)} />
            <span className={cn('h-1 w-4/5 rounded-full', soft)} />
            <span className={cn('h-1 w-3/4 rounded-full', soft)} />
          </div>
          <div className="flex flex-1 flex-col justify-between rounded-sm bg-surface/60 p-1">
            <div className="flex flex-col gap-1">
              <span className={cn('h-1 w-2/3 rounded-full', bar)} />
              <span className={cn('h-1 w-full rounded-full', soft)} />
              <span className={cn('h-1 w-5/6 rounded-full', soft)} />
            </div>
            <span className="h-2.5 w-full rounded-sm bg-field" />
          </div>
          <div className="flex w-1/4 flex-col gap-1 rounded-sm bg-surface p-1">
            <span className={cn('h-1 w-3/4 rounded-full', bar)} />
            <span className="h-4 w-full rounded-sm bg-field" />
            <span className={cn('h-1 w-full rounded-full', soft)} />
          </div>
        </div>
        <div className="flex items-center justify-between rounded-sm bg-surface px-1.5 py-0.5">
          <span className={cn('h-1 w-5 rounded-full', accent)} />
          <span className={cn('h-1 w-8 rounded-full', soft)} />
        </div>
      </div>
    );
  }
  return (
    <div aria-hidden className="flex h-20 w-full gap-1.5 rounded-md bg-bg p-1.5">
      <div className="flex w-1/4 flex-col gap-1 rounded-sm bg-surface p-1.5">
        <span className={cn('h-1.5 w-full rounded-full', accent)} />
        <span className={cn('h-1 w-4/5 rounded-full', soft)} />
        <span className={cn('h-1 w-4/5 rounded-full', soft)} />
        <span className={cn('h-1 w-3/4 rounded-full', soft)} />
      </div>
      <div className="flex flex-1 flex-col justify-between rounded-sm bg-surface/60 p-1.5">
        <div className="flex flex-col gap-1.5">
          <span className={cn('h-1.5 w-1/2 rounded-full', bar)} />
          <span className={cn('h-1 w-full rounded-full', soft)} />
          <span className={cn('h-1 w-5/6 rounded-full', soft)} />
        </div>
        <span className="h-3.5 w-full rounded-sm bg-field" />
      </div>
    </div>
  );
}

/** Miniature screen preset tiles (Simple / Standard / Pro) wired to live layout state + undo history. */
export function LayoutPresetTiles({ layoutState }: { layoutState: ReturnType<typeof useLayout> }) {
  const t = useT();
  const { layout, setLayout } = layoutState;
  const presets: { id: LayoutPreset; title: string; desc: string; changes: string }[] = [
    {
      id: 'simple',
      title: t('settings.layout.presetSimple'),
      desc: t('settings.layout.presetSimpleDesc'),
      changes: t('settings.layout.presetSimpleChanges'),
    },
    {
      id: 'standard',
      title: t('settings.layout.presetStandard'),
      desc: t('settings.layout.presetStandardDesc'),
      changes: t('settings.layout.presetStandardChanges'),
    },
    {
      id: 'pro',
      title: t('settings.layout.presetPro'),
      desc: t('settings.layout.presetProDesc'),
      changes: t('settings.layout.presetProChanges'),
    },
  ];
  return (
    <div role="radiogroup" aria-label={t('settings.layout.startFrom')} data-layout-presets="" className="grid grid-cols-1 gap-3 sm:grid-cols-3">
      {presets.map((p) => {
        const active = layout.preset === p.id;
        return (
          <button
            key={p.id}
            type="button"
            role="radio"
            aria-checked={active}
            data-layout-preset={p.id}
            onClick={() => setLayout(applyLayoutPreset(layout, p.id))}
            className={cn(
              'group flex min-h-touch flex-col gap-2.5 rounded-lg p-3 text-left transition-colors duration-fast focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand',
              active ? 'bg-selected ring-2 ring-brand' : 'bg-surface hover:bg-hover',
            )}
          >
            <PresetMiniature id={p.id} active={active} />
            <div className="flex items-center justify-between gap-2">
              <span className="text-sm font-medium text-fg">{p.title}</span>
              {active && (
                <span data-preset-check="" className="inline-flex size-5 shrink-0 items-center justify-center rounded-full bg-brand text-bg">
                  <Check className="size-3" strokeWidth={2.5} aria-hidden />
                </span>
              )}
            </div>
            <p className="text-xs text-fg-muted">{p.desc}</p>
            <p data-preset-changes="" className="mt-auto text-xs text-fg-subtle">{p.changes}</p>
          </button>
        );
      })}
    </div>
  );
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
  const visibleNames = visibleNav.map((e) => agentItemLabel(t, e.id));
  const densityText = layout.density === 'compact' ? t('settings.opt.densityCompact') : t('settings.opt.densityComfortable');
  const phoneTabs = visibleNames.slice(0, 3);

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
              {visibleNav.map((e, i) => (
                <span
                  key={e.id}
                  className={cn(
                    'truncate rounded-sm px-1.5 py-0.5 text-xs',
                    i === 0 ? 'bg-surface-2 text-fg' : 'text-fg-muted',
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
              <div className="h-5 rounded-sm bg-surface-2" />
              <div className="h-3 rounded-sm bg-surface" />
              <div className="h-3 w-3/4 rounded-sm bg-surface" />
              {layout.density === 'compact' && <div className="h-3 w-2/3 rounded-sm bg-surface" />}
            </div>
          </div>
        </div>
      ) : (
        <div
          aria-hidden="true"
          data-layout-preview="phone"
          className="mx-auto flex w-52 flex-col overflow-hidden rounded-lg bg-bg"
        >
          <div className={cn('flex min-h-36 flex-col p-2.5', layout.density === 'compact' ? 'gap-1' : 'gap-2')}>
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
        {visibleNames.length > 0 ? `${densityText} · ${visibleNames.join(', ')}` : densityText}
      </p>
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
          {savedLayouts.map((s) => {
            const visible = s.layout.agentRail.filter((e) => e.visible).map((e) => agentItemLabel(t, e.id));
            const density = s.layout.density === 'compact' ? t('settings.opt.densityCompact') : t('settings.opt.densityComfortable');
            return (
              <li key={s.id} className="flex min-h-touch items-center gap-2 rounded-lg bg-surface p-2">
                <div className="min-w-0 flex-1">
                  <div className="truncate text-sm text-fg">{s.name}</div>
                  <div className="truncate text-xs text-fg-subtle">
                    {visible.length > 0 ? `${density} · ${visible.join(', ')}` : density}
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
            );
          })}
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
          placeholder='{"layout": {"nav": [["tasks", 1]], "density": "compact"}}'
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
