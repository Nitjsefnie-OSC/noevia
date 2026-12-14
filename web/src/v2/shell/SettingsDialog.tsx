import { useEffect, useRef, useState } from 'react';
import { AlertTriangle, ArrowDown, ArrowUp, Check, GripVertical, Monitor, Moon, RotateCcw, Sun } from 'lucide-react';
import { cn } from '../lib/utils';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '../components/ui/dialog';
import { Switch } from '../components/ui/switch';
import { Button, buttonVariants } from '../components/ui/button';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle, AlertDialogTrigger,
} from '../components/ui/alert-dialog';
import {
  AGENT_MODES, DENSITY, INSPECTOR_DEFAULT, MODE_SWITCH, RAIL_SECTIONS, SHOW_HIDE, type AgentMode,
  moveRailSection, reorderRail, setRailVisible, type Layout, type RailSectionId, type useLayout,
  moveAgentRail, reorderAgentRail, setAgentRailVisible, type AgentRailId,
} from './layout';
import {
  AMBIENTS, CUSTOM_KEYS, DISPLAY_FONTS, MONO_FONTS, PRESETS, RADII, UI_FONTS,
  contrastIssues, parseHex, readPresetColors,
  type Appearance, type CustomColors, type ThemeChoice, type useTheme,
} from './theme';
import { Later, lazyNamed } from './lazy';

// Each page of Settings other than Appearance and Layout is fetched when it is first opened.
const AccountPane = lazyNamed(() => import('./SettingsPanes'), 'AccountPane');
const AdvancedPane = lazyNamed(() => import('./SettingsPanes'), 'AdvancedPane');
const EnginePane = lazyNamed(() => import('./SettingsPanes'), 'EnginePane');
const IntegrationsPane = lazyNamed(() => import('./SettingsPanes'), 'IntegrationsPane');
const PrivacyPane = lazyNamed(() => import('./SettingsPanes'), 'PrivacyPane');
const FeaturesPane = lazyNamed(() => import('./AdminPanes'), 'FeaturesPane');
const MembersPane = lazyNamed(() => import('./AdminPanes'), 'MembersPane');
const ServiceTokensPane = lazyNamed(() => import('./ServiceTokensPane'), 'ServiceTokensPane');
const BackupsPane = lazyNamed(() => import('./BackupsPane'), 'BackupsPane');
const DevicesPane = lazyNamed(() => import('./DevicesPane'), 'DevicesPane');
const WebAddressPane = lazyNamed(() => import('./WebAddressPane'), 'WebAddressPane');
const AssistantPane = lazyNamed(() => import('./AssistantPane'), 'AssistantPane');
const DataPane = lazyNamed(() => import('./DataPane'), 'DataPane');
const MemoryPane = lazyNamed(() => import('./MemoryPane'), 'MemoryPane');
const GeneralPane = lazyNamed(() => import('./MorePanes'), 'GeneralPane');
const ChatPane = lazyNamed(() => import('./MorePanes'), 'ChatPane');
const KeybindingsPane = lazyNamed(() => import('./MorePanes'), 'KeybindingsPane');
const AboutPane = lazyNamed(() => import('./MorePanes'), 'AboutPane');
const ArchivePane = lazyNamed(() => import('./MorePanes'), 'ArchivePane');
const ProvidersPane = lazyNamed(() => import('./ProvidersPane'), 'ProvidersPane');
const EnvironmentsPane = lazyNamed(() => import('./EnvironmentsPane'), 'EnvironmentsPane');
const AgentPane = lazyNamed(() => import('./AgentPane'), 'AgentPane');
import { useSession } from '../data/session';
import { saveAccountTheme } from '../lib/appearance-import';
import { useShowUnfinished } from '../lib/unfinished';
import { surfaceListHint, surfaceVisible } from '../lib/unfinished-model';
import { useNavFacts } from './nav-facts';
import { SETTINGS_ADMIN_ONLY, SETTINGS_GROUPS, SETTINGS_PAGE_LIST, searchSettings } from '../lib/settings-search';
import { SettingCard, SettingRow } from './settings-ui';
import { LayoutHistoryBar, LayoutImportExportSection, LayoutPresetTiles, LayoutPreview, LayoutSavedSection } from './LayoutEditor';
import { ModsPane } from './ModsPane';
import { useMods } from './mods';
import { Search } from 'lucide-react';
import { Input } from '../components/ui/input';
import { LAYOUT_OPTIONS, useLayoutMode } from '../lib/layout-mode';
import '../i18n/common';
import '../i18n/shell';
import '../i18n/settings';
import { useT, type Translate, type V2Key } from '../i18n';
import { formatCount, formatFixed } from '../i18n/format';
import { settingsPageLabel, surfaceLabel } from '../i18n/labels';

const CATEGORIES = SETTINGS_PAGE_LIST;
/** Only an administrator is offered these (the panes also render nothing for anyone else). */
const ADMIN_ONLY = SETTINGS_ADMIN_ONLY;
const COLOR_KEYS = { bg: 'settings.color.bg', surface: 'settings.color.surface', text: 'settings.color.text', accent: 'settings.color.accent' } as const satisfies Record<(typeof CUSTOM_KEYS)[number], V2Key>;
/** The contrast checks (theme.ts names them in English) by the key that says them in the interface language. */
const CONTRAST_KEYS: Record<string, V2Key> = {
  'Text on background': 'settings.contrast.name.textOnBg', 'Text on surface': 'settings.contrast.name.textOnSurface', 'Muted text': 'settings.contrast.name.muted',
  'Muted text on surface': 'settings.contrast.name.mutedOnSurface', 'Muted text on chip': 'settings.contrast.name.mutedOnChip',
  'Muted text on raised card': 'settings.contrast.name.mutedOnRaised', 'Role chip text': 'settings.contrast.name.roleChip',
  'Subtle text': 'settings.contrast.name.subtle', 'Accent on background': 'settings.contrast.name.accentOnBg',
};
/** Font choices: a brand name (Inter, Fraunces, JetBrains Mono) is shown as it is; the descriptive ones are translated. */
const FONT_KEYS: Record<string, V2Key> = {
  'ui:system': 'settings.font.systemSans', 'ui:geometric': 'settings.font.geometric', 'ui:technical': 'settings.font.technical',
  'display:editorial': 'settings.font.editorial', 'display:sans': 'settings.font.cleanSans', 'mono:system': 'settings.font.systemMono',
};
const fontOptions = <T extends string>(t: Translate, group: string, list: readonly { id: T; label: string }[]) => list.map((o) => ({ id: o.id, label: FONT_KEYS[`${group}:${o.id}`] ? t(FONT_KEYS[`${group}:${o.id}`]) : o.label }));

function Section({ title, hint, children }: { title: string; hint?: string; children: React.ReactNode }) {
  return (
    <section className="flex flex-col gap-3">
      <div>
        <h3 className="text-sm font-medium text-fg">{title}</h3>
        {hint && <p className="text-xs text-fg-subtle">{hint}</p>}
      </div>
      {children}
    </section>
  );
}

function Segmented<T extends string>({ label, options, value, onChange }: {
  label: string; options: readonly { id: T; label: string }[]; value: T; onChange: (v: T) => void;
}) {
  return (
    <div className="flex flex-col gap-1.5">
      <span className="text-xs text-fg-muted">{label}</span>
      <div role="radiogroup" aria-label={label} className="flex flex-wrap gap-1 rounded-lg bg-surface p-1">
        {options.map((o) => (
          <button
            key={o.id}
            type="button"
            role="radio"
            aria-checked={value === o.id}
            onClick={() => onChange(o.id)}
            className={cn(
              'flex min-h-8 min-w-0 flex-1 items-center justify-center rounded-md px-3 py-1 text-center text-sm leading-tight text-fg-muted transition-colors duration-fast hover:text-fg',
              value === o.id && 'bg-elevated font-medium text-fg shadow-raised',
            )}
          >
            {o.label}
          </button>
        ))}
      </div>
    </div>
  );
}

function ColorField({ label, value, onChange }: { label: string; value: string; onChange: (hex: string) => void }) {
  const t = useT();
  const [draft, setDraft] = useState(value);
  useEffect(() => setDraft(value), [value]);
  return (
    <label className="flex items-center gap-3 rounded-lg bg-surface p-2">
      <input
        type="color"
        aria-label={t('settings.color.aria', { label })}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        className="size-8 shrink-0 cursor-pointer rounded-md bg-field p-0"
      />
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="text-xs text-fg-muted">{label}</span>
        <input
          aria-label={t('settings.color.hexAria', { label })}
          value={draft}
          spellCheck={false}
          onChange={(e) => {
            setDraft(e.target.value);
            const v = e.target.value.trim();
            if (parseHex(v)) onChange((v.startsWith('#') ? v : `#${v}`).toLowerCase());
          }}
          onBlur={() => setDraft(value)}
          className="w-full bg-transparent font-mono text-sm text-fg outline-none"
        />
      </span>
    </label>
  );
}

function PresetCard({ id, label, mode, active, onPick }: { id: string; label: string; mode: 'light' | 'dark'; active: boolean; onPick: () => void }) {
  return (
    <button
      type="button"
      aria-pressed={active}
      onClick={onPick}
      className={cn('group flex flex-col gap-2 rounded-lg p-2 text-left text-sm hover:bg-hover bg-field', active && 'ring-2 ring-brand')}
    >
      {/* The preview resolves the preset's own tokens: tokens.css [data-theme][data-preset] blocks match any element. */}
      <span data-theme={mode} data-preset={id} className="flex h-16 w-full flex-col gap-1.5 overflow-hidden rounded-md bg-bg p-2">
        <span className="flex items-center gap-1.5">
          <span className="size-2.5 rounded-full bg-brand" />
          <span className="h-1.5 w-10 rounded-full bg-fg" />
        </span>
        <span className="h-1.5 w-16 rounded-full bg-fg-muted" />
        <span className="mt-auto flex items-center justify-between rounded-sm bg-surface px-1.5 py-1">
          <span className="h-1 w-8 rounded-full bg-fg-subtle" />
          <span className="h-2 w-4 rounded-sm bg-brand" />
        </span>
      </span>
      <span className="flex items-center justify-between gap-2 px-0.5">
        <span className="truncate">{label}</span>
        {active && <Check className="size-3.5 shrink-0 text-brand" strokeWidth={2} />}
      </span>
    </button>
  );
}

/** A5: Automatic, Phone layout or Desktop layout, saved in this browser (the same choice classic keeps). */
function ScreenLayout() {
  const t = useT();
  const { mode, device, set } = useLayoutMode();
  return (
    <Section title={t('settings.screen.title')} hint={device === 'mobile' ? t('settings.screen.hintMobile') : t('settings.screen.hintDesktop')}>
      {/* web#308: the hint names this device, so the Automatic segment stays one short word and fits a phone. */}
      <Segmented label={t('settings.screen.title')} options={LAYOUT_OPTIONS.map(([id]) => ({ id, label: t(`settings.screen.${id}` as V2Key) }))} value={mode} onChange={set} />
    </Section>
  );
}

function AppearancePane({ themeState }: { themeState: ReturnType<typeof useTheme> }) {
  const t = useT();
  const userId = useSession().user.id;
  const [syncFailed, setSyncFailed] = useState(false);
  const { theme, setTheme, appearance, setAppearance, mode } = themeState;
  const set = <K extends keyof Appearance>(key: K, v: Appearance[K]) => setAppearance({ ...appearance, [key]: v });
  const custom = appearance.custom;
  const current: CustomColors | null = custom ?? readPresetColors(appearance.preset, mode);
  const issues = custom ? contrastIssues(custom) : [];
  const editColor = (key: keyof CustomColors, hex: string) => {
    const base = custom ?? current;
    if (base) setAppearance({ ...appearance, custom: { ...base, [key]: hex } });
  };

  return (
    <>
      <Section title={t('settings.mode.title')} hint={custom ? t('settings.mode.customHint') : syncFailed ? t('settings.mode.syncFailed') : t('settings.mode.syncHint')}>
        <div className="grid grid-cols-3 gap-3">
          {([
            ['system', t('common.system'), Monitor],
            ['light', t('settings.mode.light'), Sun],
            ['dark', t('settings.mode.dark'), Moon],
          ] as const).map(([id, label, Icon]) => (
            <button
              key={id}
              type="button"
              data-theme-choice={id}
              aria-pressed={theme === id}
              onClick={() => {
                if (custom) setAppearance({ ...appearance, custom: null });
                const choice = id as ThemeChoice;
                setTheme(choice);
                setSyncFailed(false);
                void saveAccountTheme(userId, choice).then((ok) => { if (!ok) setSyncFailed(true); });
              }}
              className={cn(
                'flex flex-col items-center gap-2 rounded-lg p-4 text-sm hover:bg-hover bg-surface',
                theme === id && custom === null && 'ring-2 ring-brand',
              )}
            >
              <Icon className="size-5 text-fg-muted" strokeWidth={1.75} />
              {label}
            </button>
          ))}
        </div>
      </Section>

      <ScreenLayout />

      <Section title={t('settings.theme.title')} hint={t('settings.theme.hint')}>
        <div className="grid grid-cols-2 gap-2 sm:grid-cols-3">
          {PRESETS.map((p) => (
            <PresetCard
              key={p.id}
              id={p.id}
              label={t(`settings.preset.${p.id}` as V2Key)}
              mode={mode}
              active={custom === null && appearance.preset === p.id}
              onPick={() => setAppearance({ ...appearance, preset: p.id, custom: null })}
            />
          ))}
        </div>
      </Section>

      <Section title={t('settings.studio.title')} hint={t('settings.studio.hint')}>
        <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
          {CUSTOM_KEYS.map((k) => (
            <ColorField key={k} label={t(COLOR_KEYS[k])} value={current?.[k] ?? ''} onChange={(hex) => editColor(k, hex)} />
          ))}
        </div>
        <div className="flex flex-wrap items-center justify-between gap-2">
          {custom ? (
            issues.length ? (
              <span role="status" className="inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs text-warning bg-warning/10">
                <AlertTriangle className="size-3.5" strokeWidth={2} />
                {t('settings.contrast.low', { issues: issues.map((i) => t('settings.contrast.issue', { name: CONTRAST_KEYS[i.label] ? t(CONTRAST_KEYS[i.label]) : i.label.toLowerCase(), ratio: formatFixed(i.ratio, 1), floor: formatCount(i.floor, t.locale, 1) })).join(' · ') })}
              </span>
            ) : (
              <span role="status" className="inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs text-success bg-success/10">
                <Check className="size-3.5" strokeWidth={2} /> {t('settings.contrast.ok')}
              </span>
            )
          ) : (
            <span className="text-xs text-fg-subtle">{t('settings.studio.showing', { preset: t(`settings.preset.${appearance.preset}` as V2Key) })}</span>
          )}
          <button
            type="button"
            disabled={!custom}
            onClick={() => set('custom', null)}
            className="inline-flex h-8 items-center gap-1.5 rounded-md px-3 text-sm text-fg-muted hover:bg-hover hover:text-fg disabled:pointer-events-none disabled:opacity-50 bg-field"
          >
            <RotateCcw className="size-3.5" strokeWidth={1.75} /> {t('settings.studio.reset')}
          </button>
        </div>
      </Section>

      <Section title={t('settings.type.title')}>
        <Segmented label={t('settings.type.ui')} options={fontOptions(t, 'ui', UI_FONTS)} value={appearance.fontUi} onChange={(v) => set('fontUi', v)} />
        <Segmented label={t('settings.type.display')} options={fontOptions(t, 'display', DISPLAY_FONTS)} value={appearance.fontDisplay} onChange={(v) => set('fontDisplay', v)} />
        <Segmented label={t('settings.type.code')} options={fontOptions(t, 'mono', MONO_FONTS)} value={appearance.fontMono} onChange={(v) => set('fontMono', v)} />
      </Section>

      <Section title={t('settings.surface.title')}>
        <Segmented label={t('settings.surface.ambient')} options={AMBIENTS.map((o) => ({ id: o.id, label: o.id === 'off' ? t('common.off') : t(`settings.ambient.${o.id}` as V2Key) }))} value={appearance.ambient} onChange={(v) => set('ambient', v)} />
        <Segmented label={t('settings.surface.radius')} options={RADII.map((o) => ({ id: o.id, label: t(`settings.radius.${o.id}` as V2Key) }))} value={appearance.radius} onChange={(v) => set('radius', v)} />
      </Section>

      <SettingCard>
        <SettingRow label={t('settings.motion.title')} hint={t('settings.motion.hint')} isDefault={!appearance.reduceMotion} onReset={() => set('reduceMotion', false)}>
          <Switch aria-label={t('settings.motion.title')} checked={appearance.reduceMotion} onCheckedChange={(v) => set('reduceMotion', v)} />
        </SettingRow>
        <SettingRow label={t('settings.oled.title')} hint={t('settings.oled.hint')} isDefault={appearance.trueBlack} onReset={() => set('trueBlack', true)}>
          <Switch data-testid="settings-true-black" aria-label={t('settings.oled.title')} checked={appearance.trueBlack} onCheckedChange={(v) => set('trueBlack', v)} />
        </SettingRow>
      </SettingCard>
    </>
  );
}

/** "Restore defaults" in the page header: confirms first, then resets theme, appearance and layout. */
function ResetUiButton({ onReset }: { onReset: () => void }) {
  const t = useT();
  return (
    <AlertDialog>
      <AlertDialogTrigger asChild>
        <Button variant="outline" size="sm" data-restore-defaults="" className="text-danger hover:bg-hover bg-danger/10">
          <RotateCcw strokeWidth={1.75} /> {t('settings.restoreDefaults')}
        </Button>
      </AlertDialogTrigger>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{t('settings.reset.title')}</AlertDialogTitle>
          <AlertDialogDescription>{t('settings.reset.body')} {t('settings.reset.note')}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
          <AlertDialogAction className={buttonVariants({ variant: 'destructive' })} onClick={onReset}>{t('settings.reset.confirm')}</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

/** Tiny schematic of each Agent Workspace Mode, drawn with tokens only (no images). */
function AgentModeSketch({ mode }: { mode: AgentMode }) {
  const bar = 'rounded-sm bg-border';
  if (mode === 'stream') {
    return (
      <div aria-hidden className="flex h-16 flex-col justify-end gap-1 rounded-md bg-bg p-2">
        <span className="flex gap-1 self-end"><span className="size-1 rounded-full bg-success" /><span className="size-1 rounded-full bg-warning" /><span className="size-1 rounded-full bg-fg-subtle" /></span>
        <span className={cn(bar, 'h-1.5 w-3/4')} />
        <span className={cn(bar, 'h-1.5 w-1/2 self-end')} />
        <span className="h-2.5 rounded-sm bg-field" />
      </div>
    );
  }
  if (mode === 'console') {
    return (
      <div aria-hidden className="grid h-16 grid-cols-3 gap-1 rounded-md bg-bg p-2">
        <span className="flex flex-col gap-1"><span className={cn(bar, 'h-1.5')} /><span className={cn(bar, 'h-1.5')} /><span className={cn(bar, 'h-1.5 w-2/3')} /></span>
        <span className="flex flex-col gap-1 border-x border-border px-1"><span className={cn(bar, 'h-1.5 w-2/3')} /><span className={cn(bar, 'ml-1 h-1.5 w-2/3')} /><span className={cn(bar, 'ml-2 h-1.5 w-1/2')} /></span>
        <span className="flex flex-col gap-1"><span className={cn(bar, 'h-1.5 w-1/2')} /><span className="flex-1 rounded-sm bg-field" /></span>
      </div>
    );
  }
  return (
    <div aria-hidden className="flex h-16 flex-col gap-1 rounded-md bg-bg p-2">
      <span className="h-3 rounded-sm bg-brand/10" />
      <span className="flex gap-1"><span className="h-1.5 w-6 rounded-full bg-selected" /><span className="h-1.5 w-6 rounded-full bg-border" /><span className="h-1.5 w-6 rounded-full bg-border" /></span>
      <span className="h-3 rounded-sm bg-warning/10" />
    </div>
  );
}

function AgentModePicker({ value, onChange }: { value: AgentMode; onChange: (m: AgentMode) => void }) {
  return (
    <div role="radiogroup" aria-label="Agent workspace mode" className="grid grid-cols-1 gap-2 sm:grid-cols-3">
      {AGENT_MODES.map((m) => (
        <button
          key={m.id}
          type="button"
          role="radio"
          aria-checked={value === m.id}
          onClick={() => onChange(m.id)}
          className={cn(
            'flex flex-col gap-2 rounded-lg p-2 text-left transition-colors duration-fast hover:bg-hover bg-field',
            value === m.id ? 'ring-2 ring-brand' : '',
          )}
        >
          <AgentModeSketch mode={m.id} />
          <span className="flex items-center gap-1.5 text-sm font-medium">
            {m.label}
            {value === m.id && <Check className="size-3.5 text-brand" strokeWidth={2} />}
          </span>
          <span className="text-xs text-fg-subtle">{m.hint}</span>
        </button>
      ))}
    </div>
  );
}

function LayoutPane({ layoutState }: { layoutState: ReturnType<typeof useLayout> }) {
  const t = useT();
  const { layout, setLayout } = layoutState;
  const unfinished = useShowUnfinished();
  const set = <K extends keyof Layout>(key: K, v: Layout[K]) => setLayout({ ...layout, [key]: v });
  const [dragFrom, setDragFrom] = useState<number | null>(null);
  // A move button that reaches the end of the list becomes disabled; hand focus to its twin so keyboard users are not dropped on <body>.
  const moveRail = (id: RailSectionId, dir: -1 | 1) => {
    set('rail', moveRailSection(layout.rail, id, dir));
    requestAnimationFrame(() => {
      // The dialog's focus scope may already have parked focus on a container, so test the pressed button, not activeElement.
      const pressed = document.querySelector<HTMLButtonElement>(`[data-rail-move="${id}:${dir === -1 ? 'up' : 'down'}"]`);
      if (pressed && !pressed.disabled) return;
      document.querySelector<HTMLButtonElement>(`[data-rail-move="${id}:${dir === -1 ? 'down' : 'up'}"]`)?.focus();
    });
  };
  const facts = useNavFacts();
  // The Surfaces line names only the surfaces this person can open (the rail's own rule), not a fixed list.
  const meta = (id: string) => {
    const m = RAIL_SECTIONS.find((r) => r.id === id);
    if (!m) return m;
    const label = id === 'quick' ? t('rail.quickActions') : id === 'surfaces' ? t('rail.surfaces') : id === 'projects' ? surfaceLabel(t, 'projects') : t('settings.rail.recents');
    return { ...m, label, hint: id === 'surfaces' ? surfaceListHint(facts, (s) => surfaceLabel(t, s)) : t(`settings.rail.hint.${id}` as V2Key) };
  };
  const onOff = SHOW_HIDE.map((o) => ({ id: o.id, label: t(o.id === 'show' ? 'settings.opt.show' : 'settings.opt.hide') }));
  // Agent rail rows (slice 11): the same arrows, drag and switches as the classic rail list, for the rows Agent mode shows.
  const [agentDrag, setAgentDrag] = useState<number | null>(null);
  const agentLabel = (id: AgentRailId) => id === 'tasks' ? t('rail.agent.tasks') : id === 'workflows' ? t('settings.agentRail.workflows') : id === 'machines' ? t('rail.agent.machines') : t('rail.agent.activity');
  const moveAgent = (id: AgentRailId, dir: -1 | 1) => {
    set('agentRail', moveAgentRail(layout.agentRail, id, dir));
    requestAnimationFrame(() => {
      const pressed = document.querySelector<HTMLButtonElement>(`[data-agent-rail-move="${id}:${dir === -1 ? 'up' : 'down'}"]`);
      if (pressed && !pressed.disabled) return;
      document.querySelector<HTMLButtonElement>(`[data-agent-rail-move="${id}:${dir === -1 ? 'down' : 'up'}"]`)?.focus();
    });
  };

  return (
    <>
      <LayoutHistoryBar layoutState={layoutState} />
      <LayoutPreview layout={layout} />

      <Section title={t('settings.layout.startFrom')} hint={t('settings.layout.startFromHint')}>
        <LayoutPresetTiles layoutState={layoutState} />
      </Section>
      {unfinished && (
        <Section title="Agent workspace mode" hint="How the Agents surface looks. Switch any time; it is also in the Agents header.">
          <AgentModePicker value={layout.agentMode} onChange={(v) => set('agentMode', v)} />
        </Section>
      )}

      <Section title={t('settings.rail.title')} hint={t('settings.rail.hint')}>
        <ol aria-label={t('settings.rail.list')} className="flex flex-col gap-1.5">
          {layout.rail.map((entry, i) => {
            const m = meta(entry.id);
            return (
              <li
                key={entry.id}
                draggable
                onDragStart={(e) => { setDragFrom(i); e.dataTransfer.effectAllowed = 'move'; }}
                onDragOver={(e) => { if (dragFrom !== null) e.preventDefault(); }}
                onDrop={(e) => {
                  e.preventDefault();
                  if (dragFrom !== null) set('rail', reorderRail(layout.rail, dragFrom, i));
                  setDragFrom(null);
                }}
                onDragEnd={() => setDragFrom(null)}
                className={cn(
                  'flex min-h-touch items-center gap-2 rounded-lg bg-surface p-2 transition-colors duration-fast',
                  dragFrom === i && 'ring-2 ring-brand',
                  entry.visible === false && 'text-fg-subtle',
                )}
              >
                <GripVertical aria-hidden className="size-4 shrink-0 cursor-grab text-fg-subtle" strokeWidth={1.75} />
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="truncate text-sm">{m?.label}</span>
                  <span className="text-xs text-fg-subtle">{m?.hint}</span>
                </span>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={t('settings.rail.moveUp', { name: m?.label ?? '' })}
                  disabled={i === 0}
                  data-rail-move={`${entry.id}:up`}
                  onClick={() => moveRail(entry.id, -1)}
                >
                  <ArrowUp strokeWidth={1.75} />
                </Button>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={t('settings.rail.moveDown', { name: m?.label ?? '' })}
                  disabled={i === layout.rail.length - 1}
                  data-rail-move={`${entry.id}:down`}
                  onClick={() => moveRail(entry.id, 1)}
                >
                  <ArrowDown strokeWidth={1.75} />
                </Button>
                <Switch
                  aria-label={t('settings.rail.show', { name: m?.label ?? '' })}
                  checked={entry.visible}
                  onCheckedChange={(v) => set('rail', setRailVisible(layout.rail, entry.id, v))}
                />
              </li>
            );
          })}
        </ol>
      </Section>

      {surfaceVisible('agents', facts) && (
        <Section title={t('settings.agentRail.title')} hint={t('settings.agentRail.hint')}>
          <ol aria-label={t('settings.agentRail.list')} data-agent-rail-settings="" className="flex flex-col gap-1.5">
            {layout.agentRail.map((entry, i) => {
              const label = agentLabel(entry.id);
              return (
                <li
                  key={entry.id}
                  draggable
                  onDragStart={(e) => { setAgentDrag(i); e.dataTransfer.effectAllowed = 'move'; }}
                  onDragOver={(e) => { if (agentDrag !== null) e.preventDefault(); }}
                  onDrop={(e) => { e.preventDefault(); if (agentDrag !== null) set('agentRail', reorderAgentRail(layout.agentRail, agentDrag, i)); setAgentDrag(null); }}
                  onDragEnd={() => setAgentDrag(null)}
                  className={cn('flex min-h-touch items-center gap-2 rounded-lg bg-surface p-2 transition-colors duration-fast', agentDrag === i && 'ring-2 ring-brand', entry.visible === false && 'text-fg-subtle')}
                >
                  <GripVertical aria-hidden className="size-4 shrink-0 cursor-grab text-fg-subtle" strokeWidth={1.75} />
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="truncate text-sm">{label}</span>
                    {entry.id === 'workflows' && <span className="text-xs text-fg-subtle">{t('settings.agentRail.workflowsHint')}</span>}
                  </span>
                  <Button variant="ghost" size="icon-sm" aria-label={t('settings.rail.moveUp', { name: label })} disabled={i === 0} data-agent-rail-move={`${entry.id}:up`} onClick={() => moveAgent(entry.id, -1)}>
                    <ArrowUp strokeWidth={1.75} />
                  </Button>
                  <Button variant="ghost" size="icon-sm" aria-label={t('settings.rail.moveDown', { name: label })} disabled={i === layout.agentRail.length - 1} data-agent-rail-move={`${entry.id}:down`} onClick={() => moveAgent(entry.id, 1)}>
                    <ArrowDown strokeWidth={1.75} />
                  </Button>
                  <Switch aria-label={t('settings.rail.show', { name: label })} checked={entry.visible} onCheckedChange={(v) => set('agentRail', setAgentRailVisible(layout.agentRail, entry.id, v))} />
                </li>
              );
            })}
          </ol>
          <Segmented label={t('settings.agentRail.recent')} options={onOff} value={layout.agentRecent} onChange={(v) => set('agentRecent', v)} />
          <p className="text-xs text-fg-subtle">{t('settings.agentRail.locked')}</p>
        </Section>
      )}

      <Section title={t('settings.workspace.title')}>
        {unfinished && <Segmented label="Chat | Agent switcher" options={MODE_SWITCH} value={layout.modeSwitch} onChange={(v) => set('modeSwitch', v)} />}
        <Segmented label={t('settings.workspace.suggestions')} options={onOff} value={layout.suggestions} onChange={(v) => set('suggestions', v)} />
        <Segmented label={unfinished ? 'Top-right Engine pill' : t('settings.workspace.status')} options={onOff} value={layout.quickPills} onChange={(v) => set('quickPills', v)} />
        <Segmented label={t('settings.workspace.inspector')} options={INSPECTOR_DEFAULT.map((o) => ({ id: o.id, label: t(o.id === 'auto' ? 'settings.opt.inspectorAuto' : o.id === 'pinned' ? 'settings.opt.inspectorPinned' : 'settings.opt.inspectorCollapsed') }))} value={layout.inspector} onChange={(v) => set('inspector', v)} />
        <Segmented label={t('settings.workspace.density')} options={DENSITY.map((o) => ({ id: o.id, label: t(o.id === 'comfortable' ? 'settings.opt.densityComfortable' : 'settings.opt.densityCompact') }))} value={layout.density} onChange={(v) => set('density', v)} />
      </Section>

      <Section title={t('settings.layout.savedTitle')} hint={t('settings.layout.savedHint')}>
        <LayoutSavedSection layoutState={layoutState} />
      </Section>

      <Section title={t('settings.layout.transferTitle')} hint={t('settings.layout.transferHint')}>
        <LayoutImportExportSection layoutState={layoutState} />
      </Section>
    </>
  );
}

type DialogProps = {
  open: boolean; category?: string; onOpenChange: (o: boolean) => void; themeState: ReturnType<typeof useTheme>;
  layoutState: ReturnType<typeof useLayout>; modsState?: ReturnType<typeof useMods>; onResetUi: () => void;
};

/** Settings opens in the interface language: its words for this language are fetched with the page code, so the dialog waits for them the first time (a
 *  moment, never English-then-German). Once shown it stays, so a language switched inside Settings does not close or reset it. */
export function SettingsDialog(props: DialogProps) {
  const ready = useT().ready;
  const shown = useRef(false);
  if (ready) shown.current = true;
  return shown.current ? <SettingsDialogBody {...props} /> : null;
}

// Settings is a dialog (C6), not a route: no Settings-to-detour loops.
function SettingsDialogBody({ open, category, onOpenChange, themeState, layoutState, modsState, onResetUi }: DialogProps) {
  const t = useT();
  const fallbackMods = useMods();
  const activeMods = modsState ?? fallbackMods;
  const [chosen, setCat] = useState<(typeof CATEGORIES)[number]>('Appearance');
  // Something outside Settings can open it on a named category (the composer's "Tools and connections").
  useEffect(() => { if (open && category && (CATEGORIES as readonly string[]).includes(category)) setCat(category as (typeof CATEGORIES)[number]); }, [open, category]);
  // Members, Features, Backups, Web address and Advanced (the unfinished-features switch) are for administrators only.
  const isAdmin = useSession().user.role === 'admin';
  const categories = CATEGORIES.filter((c) => isAdmin || !(ADMIN_ONLY as readonly string[]).includes(c));
  // A page that is not offered to this person (a stored or requested administrator page) falls back to the first one.
  const cat = categories.includes(chosen) ? chosen : categories[0];
  // A16: find a page by what you want to do. The page you are on stays open while the list still shows it.
  const [query, setQuery] = useState('');
  // A page is found by its name in the interface language as well as by its English name and task words.
  const findPages = (q: string) => searchSettings(categories, q).concat(q.trim() ? categories.filter((c) => settingsPageLabel(t, c).toLowerCase().includes(q.trim().toLowerCase()) && !searchSettings(categories, q).some((m) => m.id === c)).map((id) => ({ id, via: null })) : []);
  // One order for the grouped list and the phone's select: the groups' order, then anything the groups do not name.
  const groupOrder = SETTINGS_GROUPS.flatMap((g) => g.pages.map(String));
  const rank = (id: string) => { const i = groupOrder.indexOf(id); return i < 0 ? groupOrder.length : i; };
  const matches = findPages(query).slice().sort((a, b) => rank(a.id) - rank(b.id));
  const noMatch = !!query.trim() && matches.length === 0;
  // Typing that hides the open page opens the first match, so the page on screen is always one the list shows.
  const searchFor = (next: string) => {
    setQuery(next);
    const found = findPages(next);
    if (next.trim() && found.length && !found.some((m) => m.id === cat)) setCat(found[0].id as (typeof CATEGORIES)[number]);
  };
  useEffect(() => { if (!open) setQuery(''); }, [open]);
  // "/" jumps to the search box (as long as the person is not already typing somewhere).
  useEffect(() => {
    if (!open) return undefined;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== '/' || e.metaKey || e.ctrlKey || e.altKey) return;
      const el = e.target as HTMLElement | null;
      if (el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.tagName === 'SELECT' || el.isContentEditable)) return;
      const box = [...document.querySelectorAll<HTMLInputElement>('[data-settings-search]')].find((x) => x.offsetParent !== null);
      if (box) { e.preventDefault(); box.focus(); }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [open]);
  const search = (
    <div className="relative">
      <Search aria-hidden className="pointer-events-none absolute left-2.5 top-1/2 size-4 -translate-y-1/2 text-fg-subtle" strokeWidth={1.75} />
      <Input
        type="search"
        aria-label={t('settings.search')}
        placeholder={t('settings.search')}
        value={query}
        data-settings-search=""
        className="pl-8"
        onChange={(e) => searchFor(e.target.value)}
        onKeyDown={(e) => { if (e.key === 'Enter' && matches[0]) { e.preventDefault(); setCat(matches[0].id as (typeof CATEGORIES)[number]); } }}
      />
    </div>
  );
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-sheet max-w-5xl gap-0 overflow-hidden p-0 h-dialog">
        <div className="flex min-h-0 flex-1 flex-col md:min-h-96 md:flex-row">
          {/* Phones: one labelled list of every page (native, so touch and keyboard both reach all of them) with room kept
              on the right for the dialog's Close button. Wider screens: the vertical page list. */}
          <div className="flex shrink-0 flex-col gap-2 bg-surface p-2 pr-14 md:hidden">
            {search}
            <label className="flex flex-col gap-1 text-xs text-fg-subtle">
              {t('settings.pageLabel')}
              <select
                aria-label={t('settings.pageLabel')}
                value={cat}
                onChange={(e) => setCat(e.target.value as (typeof CATEGORIES)[number])}
                className="min-h-touch w-full rounded-md bg-field px-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand"
              >
                {matches.map((m) => <option key={m.id} value={m.id}>{settingsPageLabel(t, m.id)}</option>)}
                {!matches.some((m) => m.id === cat) && <option value={cat}>{settingsPageLabel(t, cat)}</option>}
              </select>
            </label>
          </div>
          <nav aria-label={t('settings.pagesNav')} className="hidden shrink-0 flex-col gap-0.5 overflow-y-auto bg-surface p-2 md:flex md:w-56">
            <div className="pb-1.5">{search}</div>
            {[...SETTINGS_GROUPS.map((g) => ({ id: g.id as string, pages: g.pages.map(String) })), { id: 'other', pages: matches.map((m) => m.id).filter((id) => !SETTINGS_GROUPS.some((g) => (g.pages as readonly string[]).includes(id))) }].map((g) => {
              const items = matches.filter((m) => g.pages.includes(m.id));
              if (!items.length) return null;
              return (
                <div key={g.id} role="group" aria-label={g.id === 'other' ? undefined : t(`settings.group.${g.id}` as V2Key)} data-settings-group={g.id} className="flex flex-col gap-0.5 pb-2">
                  {g.id !== 'other' && <h2 className="px-2 pb-0.5 pt-1.5 text-xs font-medium text-fg-subtle">{t(`settings.group.${g.id}` as V2Key)}</h2>}
                  {items.map((m) => (
                    <button
                      key={m.id}
                      type="button"
                      onClick={() => setCat(m.id as (typeof CATEGORIES)[number])}
                      aria-current={cat === m.id ? 'page' : undefined}
                      aria-describedby={m.via ? `settings-match-${m.id}` : undefined}
                      className={cn('flex min-h-row flex-col justify-center rounded-md px-2 py-1 text-left text-sm text-fg-muted hover:bg-hover hover:text-fg', cat === m.id && 'bg-selected font-medium text-fg')}
                    >
                      {settingsPageLabel(t, m.id)}
                      {m.via && <span id={`settings-match-${m.id}`} aria-hidden className="text-xs font-normal text-fg-subtle">{t('rail.matchesWord', { word: m.via })}</span>}
                    </button>
                  ))}
                </div>
              );
            })}
          </nav>
          <div className="flex min-h-0 flex-1 flex-col gap-6 overflow-y-auto p-6">
            <div className={cn('flex flex-wrap items-center justify-between gap-2 pr-8', noMatch && 'sr-only')}>
              <div className="flex items-baseline gap-2 text-lg"><span aria-hidden data-settings-crumb="" className="text-fg-subtle">{t('settings.crumb')} /</span><DialogTitle asChild><h1 className="font-medium">{settingsPageLabel(t, cat)}</h1></DialogTitle></div>
              {(cat === 'Appearance' || cat === 'Layout' || cat === 'Mods') && !noMatch && <ResetUiButton onReset={onResetUi} />}
            </div>
            <DialogDescription className="sr-only">{t('settings.pageDescription', { page: settingsPageLabel(t, cat) })}</DialogDescription>
            {/* A search that finds nothing hides the page behind it, so what is on screen always matches the list. */}
            {noMatch ? (
              <div role="status" data-testid="settings-no-match" className="flex flex-col items-start gap-3 text-sm text-fg-muted">
                <p>{t('settings.noMatch')}</p>
                <Button size="sm" variant="outline" onClick={() => setQuery('')}>{t('settings.clearSearch')}</Button>
              </div>
            ) : cat === 'Appearance' || cat === 'Layout' || cat === 'Mods' ? (
              cat === 'Appearance' ? <AppearancePane themeState={themeState} /> : cat === 'Layout' ? <LayoutPane layoutState={layoutState} /> : <ModsPane modsState={activeMods} />
            ) : <Later>{cat === 'Account' ? <AccountPane />
              : cat === 'Devices' ? <DevicesPane />
              : cat === 'Assistant' ? <AssistantPane />
              : cat === 'Memory' ? <MemoryPane />
              : cat === 'General' ? <GeneralPane onOpenPage={(p) => setCat(p as (typeof CATEGORIES)[number])} />
              : cat === 'Chat' ? <ChatPane appearance={themeState.appearance} setAppearance={themeState.setAppearance} onOpenPage={(p) => setCat(p as (typeof CATEGORIES)[number])} />
              : cat === 'Keybindings' ? <KeybindingsPane />
              : cat === 'About' ? <AboutPane />
              : cat === 'Archive' ? <ArchivePane />
              : cat === 'Providers' ? <ProvidersPane />
              : cat === 'Environments' ? <EnvironmentsPane />
              : cat === 'Agent' ? <AgentPane />
              : cat === 'Integrations' ? <IntegrationsPane />
              : cat === 'Privacy' ? <PrivacyPane onOpenData={() => setCat('Your data')} />
              : cat === 'Your data' ? <DataPane />
              : cat === 'Members' ? <MembersPane />
              : cat === 'Service tokens' ? <ServiceTokensPane />
              : cat === 'Features' ? <FeaturesPane />
              : cat === 'Backups' ? <BackupsPane />
              : cat === 'Web address' ? <WebAddressPane />
              : cat === 'Advanced' ? <AdvancedPane />
              : <EnginePane />}</Later>}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
