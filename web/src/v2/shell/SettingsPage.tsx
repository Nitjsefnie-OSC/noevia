import { useCallback, useEffect, useRef, useState } from 'react';
import {
  AlertTriangle, Archive, ArrowDown, ArrowUp, Bot, Brain, Check, Cpu, Database, Globe, GripVertical, HardDriveDownload, Info, Keyboard, KeyRound, LayoutDashboard,
  MessageSquare, Monitor, Moon, Palette, PenLine, Plug, Puzzle, RotateCcw, ScrollText, Server, Shield, SlidersHorizontal, Smartphone, Sparkles, Sun, User, Users,
  Workflow, type LucideIcon,
} from 'lucide-react';
import { cn } from '../lib/utils';
import { Switch } from '../components/ui/switch';
import { Button, buttonVariants } from '../components/ui/button';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle, AlertDialogTrigger,
} from '../components/ui/alert-dialog';
import {
  DENSITY, INSPECTOR_DEFAULT, RAIL_SECTIONS, SHOW_HIDE,
  moveRailSection, reorderRail, setRailVisible, type Layout, type RailSectionId, type useLayout,
} from './layout';
import {
  AMBIENTS, CUSTOM_KEYS, DISPLAY_FONTS, MONO_FONTS, RADII, UI_FONTS,
  FONT_SETS, type FontSet, RICH_PRESETS, contrastIssues, parseHex, readPresetColors,
  type Appearance, type CustomColors, type ThemeChoice, type useTheme,
} from './theme';
import { Later, lazyNamed } from './lazy';
import { SurfaceLayout } from './SurfaceLayout';
import { ThemePicker } from './ThemePicker';
import { SettingsDialog } from './SettingsDialog';
import { modelsPhoneHash, useHashFragment, useSubroute } from './routes';
import { closeSettingsPage, selectSettingsPage, settingsSlug } from './settings-nav';
import { useIsMobile } from '../lib/use-mobile';

// Each pane of Settings other than Appearance and Layout is fetched when it is first opened.
const AccountsAiPane = lazyNamed(() => import('./AccountsAiPane'), 'AccountsAiPane');
const ProvidersPagePane = lazyNamed(() => import('./AccountsAiPane'), 'ProvidersPagePane');
const EnginePagePane = lazyNamed(() => import('./AccountsAiPane'), 'EnginePagePane');
const IntegrationsPagePane = lazyNamed(() => import('./AccountsAiPane'), 'IntegrationsPagePane');
const HermesAppPagePane = lazyNamed(() => import('./AccountsAiPane'), 'HermesAppPagePane');
const ServiceTokensPane = lazyNamed(() => import('./ServiceTokensPane'), 'ServiceTokensPane');
const AccountPane = lazyNamed(() => import('./SettingsPanes'), 'AccountPane');
const ArchivedSection = lazyNamed(() => import('./DataPane'), 'ArchivedSection');
const PrivacyPane = lazyNamed(() => import('./SettingsPanes'), 'PrivacyPane');
const ConstitutionPane = lazyNamed(() => import('./ConstitutionPane'), 'ConstitutionPane');
const MembersPane = lazyNamed(() => import('./AdminPanes'), 'MembersPane');
const BackupsPane = lazyNamed(() => import('./BackupsPane'), 'BackupsPane');
const DevicesPane = lazyNamed(() => import('./DevicesPane'), 'DevicesPane');
const WebAddressPane = lazyNamed(() => import('./WebAddressPane'), 'WebAddressPane');
const AssistantPane = lazyNamed(() => import('./AssistantPane'), 'AssistantPane');
const DataPane = lazyNamed(() => import('./DataPane'), 'DataPane');
const MemoryPane = lazyNamed(() => import('./MemoryPane'), 'MemoryPane');
const GeneralPane = lazyNamed(() => import('./MorePanes'), 'GeneralPane');
const KeybindingsPane = lazyNamed(() => import('./MorePanes'), 'KeybindingsPane');
const AboutPane = lazyNamed(() => import('./MorePanes'), 'AboutPane');
const EnvironmentsPane = lazyNamed(() => import('./EnvironmentsPane'), 'EnvironmentsPane');
const AgentPane = lazyNamed(() => import('./AgentPane'), 'AgentPane');
import { useSession } from '../data/session';
import { saveAccountTheme } from '../lib/appearance-import';
import { surfaceVisible } from '../lib/unfinished-model';
import { useNavFacts } from './nav-facts';
import { useFeature } from '../data/features';
import { switchName, useServerSwitches } from '../data/server-switches';
import { isFeaturePlace, switchSection, switchesFor } from '../lib/feature-places';
import { useUnfinishedSetting } from '../lib/unfinished';
import { FeatureRows, FeatureRowsFailed, UnfinishedRow } from './FeatureRows';
import {
  DEFAULT_SETTINGS_GROUP,
  PERSONAL_GROUPS,
  SETTINGS_ADMIN_ONLY,
  SETTINGS_CONSOLIDATED_GROUPS,
  SETTINGS_GROUPS,
  adminKeywords,
  SETTINGS_KEYWORDS,
  resolveSettingsPage,
  resolveSettingsRoute,
  searchConsolidatedSettings,
  searchSettingsPages,
  type SettingsGroupId,
  type SettingsPageName,
} from '../lib/settings-search';
import { SettingCard, SettingRow } from './settings-ui';
import { useSettingsValues } from './settings-values';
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
import { scrollPaneTo } from '../lib/scroll-pane';

/** Only an administrator is offered these (the panes also render nothing for anyone else). */
const ADMIN_ONLY = SETTINGS_ADMIN_ONLY;

const GROUP_META: Record<SettingsGroupId, { title: V2Key; subtitle: V2Key; Icon: LucideIcon }> = {
  'accounts-ai': { title: 'settings.cat.accountsAi', subtitle: 'settings.cat.accountsAiSub', Icon: Sparkles },
  'chat-assistant': { title: 'settings.cat.chatAssistant', subtitle: 'settings.cat.chatAssistantSub', Icon: MessageSquare },
  'agents-automation': { title: 'settings.cat.agentsAutomation', subtitle: 'settings.cat.agentsAutomationSub', Icon: Bot },
  appearance: { title: 'settings.cat.appearance', subtitle: 'settings.cat.appearanceSub', Icon: Palette },
  'privacy-data': { title: 'settings.cat.privacyData', subtitle: 'settings.cat.privacyDataSub', Icon: Shield },
  system: { title: 'settings.cat.system', subtitle: 'settings.cat.systemSub', Icon: SlidersHorizontal },
};
/** The desktop sidebar's icons. */
const PAGE_ICONS: Record<SettingsPageName, LucideIcon> = {
  General: SlidersHorizontal, Appearance: Palette, Layout: LayoutDashboard, Mods: Puzzle, Keybindings: Keyboard, Account: User,
  Assistant: PenLine, Memory: Brain, Privacy: Shield, Constitution: ScrollText, 'Your data': Database, Providers: Sparkles, Engine: Cpu, Agent: Bot, Integrations: Plug,
  Environments: Server, Devices: Smartphone, 'Web address': Globe, Members: Users, 'Service tokens': KeyRound,
  Backups: HardDriveDownload, Archive, About: Info,
};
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
        <h3 className="h2">{title}</h3>
        {hint && <p className="help">{hint}</p>}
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
      <div role="radiogroup" aria-label={label} className="seg w-full">
        {options.map((o) => (
          <button
            key={o.id}
            type="button"
            role="radio"
            aria-checked={value === o.id}
            onClick={() => onChange(o.id)}
            className="flex-1"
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
  const current: CustomColors | null = custom ?? readPresetColors(appearance.preset, mode, appearance.trueBlack, appearance.rich);
  const issues = custom ? contrastIssues(custom) : [];
  const editColor = (key: keyof CustomColors, hex: string) => {
    const base = custom ?? current;
    if (base) setAppearance({ ...appearance, custom: { ...base, [key]: hex } });
  };

  return (
    <>
      <Section title={t('settings.mode.title')} hint={custom ? t('settings.mode.customHint') : syncFailed ? t('settings.mode.syncFailed') : t('settings.mode.syncHint')}>
        <div className="tiles">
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
              className="tile"
            >
              <Icon className="i" strokeWidth={1.6} />
              {label}
            </button>
          ))}
        </div>
      </Section>

      <ScreenLayout />

      <Section title={t('settings.theme.title')}>
        <ThemePicker themeState={themeState} />
        {!custom && RICH_PRESETS.includes(appearance.preset) && (
          <SettingCard>
            <SettingRow label={t('settings.theme.rich')}>
              <Switch data-testid="settings-rich" aria-label={t('settings.theme.rich')} checked={appearance.rich} onCheckedChange={(v) => set('rich', v)} />
            </SettingRow>
          </SettingCard>
        )}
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
        <Segmented label={t('settings.type.set')} options={(Object.keys(FONT_SETS) as FontSet[]).map((id) => ({ id, label: id === 'onest' ? 'Onest' : id === 'suse' ? 'SUSE' : t(`settings.type.${id}` as V2Key) }))} value={appearance.font} onChange={(v) => set('font', v)} />
        {appearance.font === 'classic' && <>
        <Segmented label={t('settings.type.ui')} options={fontOptions(t, 'ui', UI_FONTS)} value={appearance.fontUi} onChange={(v) => set('fontUi', v)} />
        <Segmented label={t('settings.type.display')} options={fontOptions(t, 'display', DISPLAY_FONTS)} value={appearance.fontDisplay} onChange={(v) => set('fontDisplay', v)} />
        <Segmented label={t('settings.type.code')} options={fontOptions(t, 'mono', MONO_FONTS)} value={appearance.fontMono} onChange={(v) => set('fontMono', v)} />
        </>}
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
        <Button variant="outline" size="sm" data-restore-defaults="" className="text-danger hover:bg-hover bg-danger/10 max-md:bg-transparent max-md:-mr-2">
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

function LayoutPane({ layoutState }: { layoutState: ReturnType<typeof useLayout> }) {
  const t = useT();
  const { layout, setLayout } = layoutState;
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
    const label = id === 'projects' ? surfaceLabel(t, 'projects') : t('settings.rail.recents');
    return { ...m, label, hint: t(`settings.rail.hint.${id}` as V2Key) };
  };
  const onOff = SHOW_HIDE.map((o) => ({ id: o.id, label: t(o.id === 'show' ? 'settings.opt.show' : 'settings.opt.hide') }));

  return (
    <>
      <LayoutHistoryBar layoutState={layoutState} />
      <LayoutPreview layout={layout} />

      <Section title={t('settings.layout.startFrom')} hint={t('settings.layout.startFromHint')}>
        <LayoutPresetTiles layoutState={layoutState} />
      </Section>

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
          <div data-agent-rail-settings="" className="flex flex-col gap-2">
            <Segmented label={t('settings.agentRail.recent')} options={onOff} value={layout.agentRecent} onChange={(v) => set('agentRecent', v)} />
            <p className="text-xs text-fg-subtle">{t('settings.agentRail.locked')}</p>
          </div>
        </Section>
      )}

      <Section title={t('settings.workspace.title')}>
        <Segmented label={t('settings.workspace.suggestions')} options={onOff} value={layout.suggestions} onChange={(v) => set('suggestions', v)} />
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

type PageProps = {
  themeState: ReturnType<typeof useTheme>;
  layoutState: ReturnType<typeof useLayout>; modsState?: ReturnType<typeof useMods>; onResetUi: () => void;
  /** Desktop and tablet: drawn in a dialog over the page the person came from. */
  modal?: boolean;
};

/** Settings has addresses (`#/settings` and `#/settings/<page>`), so Back, reload and deep links all work. The app always shows it as a dialog, on a phone as a sheet; without `modal` (tests that mount the page alone) it draws its own frame. Its words for the interface language
 *  are fetched with the page code, so the page waits for them the first time (a moment, never English-then-German). */
export function SettingsPage(props: PageProps) {
  const ready = useT().ready;
  const shown = useRef(false);
  if (ready) shown.current = true;
  return shown.current ? <SettingsPageBody {...props} /> : null;
}

function WorkspacesJumpSection() {
  const t = useT();
  const hermes = useFeature('workspaceHermes').on;
  const n8n = useFeature('workspaceN8n').on;
  if (!hermes && !n8n) return null;
  return (
    <section data-settings-section="workspaces" className="flex flex-col gap-3 border-t border-border pt-6">
      <div className="flex flex-col gap-0.5">
        <h2 className="text-base font-medium text-fg">{t('settings.automation.workspacesTitle')}</h2>
        <p className="text-sm text-fg-muted">{t('settings.automation.workspacesHint')}</p>
      </div>
      <div className="flex flex-wrap gap-2">
        {hermes && (
          <Button type="button" size="sm" variant="secondary" className="max-md:min-h-touch" onClick={() => { window.location.hash = '#/workspace/hermes'; }}>
            <Bot aria-hidden strokeWidth={1.75} className="size-4" /> {t('settings.automation.openHermes')}
          </Button>
        )}
        {n8n && (
          <Button type="button" size="sm" variant="secondary" className="max-md:min-h-touch" onClick={() => { window.location.hash = '#/workspace/n8n'; }}>
            <Workflow aria-hidden strokeWidth={1.75} className="size-4" /> {t('settings.automation.openN8n')}
          </Button>
        )}
      </div>
    </section>
  );
}

/** How long a jump waits for its section to exist, and then holds it in place while the panes above it load. */
const ANCHOR_WAIT_MS = 2000;
const ANCHOR_HOLD_MS = 4000;
/** The person taking over: any of these ends a jump. */
const TAKEOVER_EVENTS = ['wheel', 'touchstart', 'pointerdown', 'keydown'] as const;

function SettingsPageBody({ themeState, layoutState, modsState, onResetUi, modal }: PageProps) {
  const t = useT();
  const isMobile = useIsMobile();
  const fallbackMods = useMods();
  const activeMods = modsState ?? fallbackMods;
  const slug = useSubroute();
  const fragment = useHashFragment();
  // Members, Service tokens, Backups, Web address and Agent are for administrators only.
  const isAdmin = useSession().user.role === 'admin';
  // The server's switches, read once here and shown on the pages they belong to.
  const switches = useServerSwitches(isAdmin);
  const [unfinishedOn] = useUnfinishedSetting();
  const canSeePage = (c: string) => isAdmin || !(ADMIN_ONLY as readonly string[]).includes(c);

  // A phone lists six groups; wider screens list every page in a sidebar and show one at a time.
  const resolved = resolveSettingsRoute(slug, isAdmin, fragment);
  const view = resolveSettingsPage(slug, isAdmin, fragment);
  const arrival = isMobile ? resolved.sectionId : view.sectionId;
  const [targetSection, setTargetSection] = useState<string | null>(() => arrival);
  const [targetNonce, setTargetNonce] = useState(0);
  const [pendingScroll, setPendingScroll] = useState<string | null>(() => arrival);

  const triggerSection = (section: string | null) => {
    setTargetSection(section);
    setPendingScroll(section);
    if (section) setTargetNonce((n) => n + 1);
  };

  // Redirect legacy `#/settings/<old-slug>` hashes in place to their consolidated group while preserving the target section,
  // and react to `#/settings/<group>#<section>` fragment changes.
  useEffect(() => {
    if (!isMobile) {
      if (view.sectionId) triggerSection(view.sectionId);
      if (view.canonical) window.location.replace(view.canonical);
      return;
    }
    // A part of the Models page has its own full page on a phone (a window narrowed with the dialog open).
    const away = slug === 'engine' ? modelsPhoneHash(fragment) : null;
    if (away) { window.location.replace(away); return; }
    if (resolved.redirected && resolved.groupId) {
      triggerSection(resolved.sectionId);
      // The section stays in the address, so the next read of it (and a reload) still names where to land.
      window.location.replace(`#/settings/${resolved.groupId}${resolved.sectionId ? `#${resolved.sectionId}` : ''}`);
    } else if (resolved.sectionId) {
      triggerSection(resolved.sectionId);
    }
  }, [slug, fragment, isMobile, resolved.redirected, resolved.groupId, resolved.sectionId, view.sectionId, view.canonical]);

  // On a phone `#/settings` alone shows the clean 6-group home list; desktop opens Accounts & AI first.
  const onList = isMobile && !resolved.groupId;
  const activeGroup: SettingsGroupId = resolved.groupId ?? DEFAULT_SETTINGS_GROUP;
  const viewKey: string = isMobile ? activeGroup : view.page;
  const pageLabel = (p: SettingsPageName) => settingsPageLabel(t, p);

  const groupLabel = (id: SettingsGroupId) => t(GROUP_META[id].title);
  const openGroup = (id: SettingsGroupId, section: string | null = null) => {
    triggerSection(section);
    selectSettingsPage(id);
  };
  const openPage = (page: SettingsPageName, section: string | null = null) => {
    triggerSection(section);
    selectSettingsPage(page);
  };
  const openTargetPage = (pageName: string) => {
    if (!isMobile) { openPage(pageName as SettingsPageName); return; }
    const r = resolveSettingsRoute(settingsSlug(pageName), isAdmin);
    if (r.groupId) openGroup(r.groupId, r.sectionId);
    else openGroup(DEFAULT_SETTINGS_GROUP, null);
  };

  // The jump: wait for the section to exist (lazy panes), then keep it at the top while the panes above it load and grow,
  // which would otherwise push it far down the page. Bounded, and the first wheel, touch, click or key ends it.
  const reached = useRef<{ nonce: number; key: string } | null>(null);
  useEffect(() => {
    if (!pendingScroll || onList) return;
    // Already landed, and the person has since moved to another page: the jump is over.
    if (reached.current?.nonce === targetNonce && reached.current.key !== viewKey) { setPendingScroll(null); return; }
    let until = Date.now() + ANCHOR_WAIT_MS;
    let found = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let frame = 0;
    const stop = () => {
      cancelAnimationFrame(frame);
      if (timer !== null) clearTimeout(timer);
      timer = null;
      TAKEOVER_EVENTS.forEach((name) => window.removeEventListener(name, done, true));
    };
    // Forget the target so coming back to this group later does not reopen or re-scroll it.
    function done() {
      stop();
      setPendingScroll(null);
      setTargetSection(null);
    }
    const attempt = () => {
      const el = document.querySelector(`[data-settings-section="${pendingScroll}"]`);
      if (el) {
        scrollPaneTo(el);
        if (!found) {
          found = true;
          until = Date.now() + ANCHOR_HOLD_MS;
          reached.current = { nonce: targetNonce, key: viewKey };
          setTargetSection(null);
        }
      }
      if (Date.now() < until) timer = setTimeout(attempt, 100);
      else done();
    };
    frame = requestAnimationFrame(attempt);
    TAKEOVER_EVENTS.forEach((name) => window.addEventListener(name, done, { capture: true, passive: true }));
    return stop;
  }, [viewKey, pendingScroll, targetNonce, onList]);

  // Always-visible top search: finds any setting by group, sub-section, or keyword ("sign in", "login", "claude", "gemini", "chatgpt", "codex", "account", etc.).
  const [query, setQuery] = useState('');
  // An administrator also finds every switch on screen by its name, and the pages that are gone by theirs.
  const switchWords = (page: string) => (isFeaturePlace(page) ? switchesFor(page, switches.list) : []).flatMap((f) => [switchName(f), f.label, t('settingsPage.features')]);
  // A hit on the name of a switch goes right to the switches of that page, which can be far down.
  const hitSection = (page: string | undefined): string | null => {
    const q = query.trim().toLowerCase();
    return q && page && isFeaturePlace(page) && switchesFor(page, switches.list).some((f) => switchName(f).toLowerCase().includes(q) || f.label.toLowerCase().includes(q)) ? switchSection(page) : null;
  };
  const groupHit = (group: SettingsGroupId, section: string | null) =>
    hitSection(SETTINGS_CONSOLIDATED_GROUPS.find((g) => g.id === group)?.sections.find((s) => s.slug === section)?.page) ?? section;
  const keywords = isAdmin
    ? adminKeywords((page) => [...switchWords(page), ...(page === 'Layout' && unfinishedOn ? [t('settings.unfinished.title'), t('settingsPage.advanced')] : [])])
    : SETTINGS_KEYWORDS;
  const matches = searchConsolidatedSettings(isAdmin, query, groupLabel, pageLabel, keywords);
  const sidebarPages = SETTINGS_GROUPS.flatMap((g) => g.pages).filter(canSeePage);
  const pageMatches = searchSettingsPages(sidebarPages, query, pageLabel, keywords);
  const searching = Boolean(query.trim());
  const values = useSettingsValues(themeState, !isMobile || onList, view.page);
  const noMatch = Boolean(query.trim()) && (isMobile ? matches.length : pageMatches.length) === 0;
  // Two pages answer to "sign out": Enter opens the one that signs you out of Noevia, not of an AI account.
  const bestPage = (found: typeof pageMatches, typed: string) => (found.find((m) => m.byName) ?? (/^(sign|log) ?out$/i.test(typed.trim()) ? found.find((m) => m.page === 'Account') : undefined) ?? found[0])?.page;

  // Typing switches groups on desktop when the current group is filtered out, without leaving collapsible sub-sections expanded mid-typing.
  const searchFor = (next: string) => {
    setQuery(next);
    if (isMobile || !next.trim()) return;
    // The page on screen stays while it still matches; otherwise the best match opens.
    const found = searchSettingsPages(sidebarPages, next, pageLabel, keywords);
    const best = bestPage(found, next);
    if (best && !found.some((m) => m.page === view.page)) openPage(best);
  };

  // "/" jumps to the search box (as long as the person is not already typing somewhere).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== '/' || e.metaKey || e.ctrlKey || e.altKey) return;
      const el = e.target as HTMLElement | null;
      if (el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.tagName === 'SELECT' || el.isContentEditable)) return;
      const box = [...document.querySelectorAll<HTMLInputElement>('[data-settings-search]')].find((x) => x.offsetParent !== null);
      if (box) { e.preventDefault(); box.focus(); }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, []);

  // Escape clears search first; a second Escape steps back to the phone list or leaves Settings.
  useEffect(() => {
    // The dialog handles its own Escape (nested menus and confirms first).
    if (modal) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented || e.isComposing) return;
      const el = e.target as HTMLElement | null;
      if (el?.hasAttribute?.('data-settings-search')) {
        e.preventDefault();
        if (query) setQuery('');
        else if (isMobile && resolved.groupId) selectSettingsPage(undefined);
        else closeSettingsPage();
        return;
      }
      if (el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.tagName === 'SELECT' || el.isContentEditable)) return;
      if (document.querySelector('[role="dialog"],[role="alertdialog"],[role="menu"],[role="listbox"]')) return;
      e.preventDefault();
      if (isMobile && resolved.groupId) selectSettingsPage(undefined);
      else closeSettingsPage();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [isMobile, resolved.groupId, query, modal]);

  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    if (!document.activeElement?.hasAttribute?.('data-settings-search')) {
      heading.current?.focus({ preventScroll: true });
    }
  }, [viewKey, onList]);

  // A page opens at its top, not at the last page's scroll position.
  useEffect(() => {
    if (isMobile || pendingScroll) return;
    let pane = heading.current?.parentElement ?? null;
    while (pane && !/(auto|scroll)/.test(getComputedStyle(pane).overflowY)) pane = pane.parentElement;
    if (pane) pane.scrollTop = 0;
    // Only a change of page does this: the end of a jump must not undo where it landed.
  }, [view.page, isMobile]);

  const noMatchNote = (
    <div role="status" data-testid="settings-no-match" className="flex flex-col items-start gap-3 text-sm text-fg-muted">
      <p>{t('settings.noMatch')}</p>
      <Button size="sm" variant="outline" onClick={() => setQuery('')}>{t('settings.clearSearch')}</Button>
    </div>
  );

  const searchBar = (
    <div className="settings-top flex flex-col gap-2">
      <div className="relative">
        <Search aria-hidden className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-fg-subtle" strokeWidth={1.75} />
        <Input
          type="search"
          aria-label={t('settings.search')}
          placeholder={t('settings.search')}
          value={query}
          data-settings-search=""
          className="h-10 pl-9"
          onChange={(e) => searchFor(e.target.value)}
          onKeyDown={(e) => {
            if (e.key !== 'Enter') return;
            if (!isMobile) {
              const best = bestPage(pageMatches, query);
              if (best) { e.preventDefault(); openPage(best, hitSection(best)); }
            } else if (matches[0]) {
              e.preventDefault();
              openGroup(matches[0].groupId, groupHit(matches[0].groupId, matches[0].sectionId));
              setQuery('');
            }
          }}
        />
      </div>
      {isMobile && !onList && query.trim() && (
        <div data-settings-search-results="" role="region" aria-label={t('settings.pagesNav')} className="overflow-hidden rounded-xl bg-surface divide-y divide-border">
          {matches.length === 0 ? (
            <div className="px-4 py-3">{noMatchNote}</div>
          ) : (
            matches.map((m) => {
              const { Icon, subtitle } = GROUP_META[m.groupId];
              return (
                <button
                  key={m.groupId}
                  type="button"
                  data-settings-search-hit={m.groupId}
                  onClick={() => { openGroup(m.groupId, groupHit(m.groupId, m.sectionId)); setQuery(''); }}
                  className="flex min-h-touch w-full items-center gap-3 px-4 py-2.5 text-left text-sm transition-colors duration-instant hover:bg-hover"
                >
                  <Icon aria-hidden strokeWidth={1.75} className="size-4 shrink-0 text-fg-subtle" />
                  <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                    <span className="truncate font-medium text-fg">{groupLabel(m.groupId)}</span>
                    <span className="text-xs text-fg-muted wrap-anywhere">
                      {m.via ? t('rail.matchesWord', { word: m.via }) : t(subtitle)}
                    </span>
                  </span>
                </button>
              );
            })
          )}
        </div>
      )}
    </div>
  );

  const renderSectionPane = (cat: string) => {
    if (!canSeePage(cat)) return null;
    if (cat === 'Appearance') return <AppearancePane themeState={themeState} />;
    if (cat === 'Layout') return <><LayoutPane layoutState={layoutState} /><UnfinishedRow /></>;
    if (cat === 'Mods') return <ModsPane modsState={activeMods} />;
    return (
      <Later>
        {cat === 'Devices' ? <DevicesPane />
          : cat === 'Assistant' ? <AssistantPane />
          : cat === 'Memory' ? <MemoryPane />
          : cat === 'General' ? <GeneralPane appearance={themeState.appearance} setAppearance={themeState.setAppearance} />
          : cat === 'Keybindings' ? <KeybindingsPane />
          : cat === 'About' ? <AboutPane />
          : cat === 'Environments' ? <EnvironmentsPane />
          : cat === 'Agent' ? <AgentPane />
          : cat === 'Privacy' ? <PrivacyPane onOpenData={() => openTargetPage('Your data')} />
          : cat === 'Constitution' ? <ConstitutionPane />
          : cat === 'Your data' ? <DataPane archive={isMobile} />
          : cat === 'Providers' ? <ProvidersPagePane targetSection={targetSection} targetNonce={targetNonce} />
          : cat === 'Engine' ? <EnginePagePane />
          : cat === 'Integrations' ? <IntegrationsPagePane />
          : cat === 'Service tokens' ? <ServiceTokensPane />
          : cat === 'Account' ? <AccountPane />
          : cat === 'Archive' ? <ArchivedSection />
          : cat === 'Members' ? <MembersPane />
          : cat === 'Backups' ? <BackupsPane />
          : cat === 'Web address' ? <WebAddressPane />
          : null}
      </Later>
    );
  };

  const groupDef = SETTINGS_CONSOLIDATED_GROUPS.find((g) => g.id === activeGroup) ?? SETTINGS_CONSOLIDATED_GROUPS[0];
  // Archive lives inside DataPane's ArchivedSection (data-settings-section="archive") so Privacy & Data has one archive list, not two.
  const visibleSections = groupDef.sections.filter((s) => canSeePage(s.page) && s.page !== 'Archive');

  // On a phone inside a group page the search results (above the page) carry the no-match note instead of the page body.
  const phoneDetail = isMobile && !onList;
  const headSrOnly = noMatch && !phoneDetail;
  const pane = noMatch && !phoneDetail ? noMatchNote : !isMobile ? (
    <section data-settings-section={settingsSlug(view.page)} className="flex flex-col gap-5">
      {renderSectionPane(view.page)}
      {isFeaturePlace(view.page) && <><FeatureRows key={view.page} place={view.page} from={switches} /><FeatureRowsFailed from={switches} /></>}
      {view.page === 'Environments' && <WorkspacesJumpSection />}
      {view.page === 'Devices' && <Later><HermesAppPagePane /></Later>}
    </section>
  ) : activeGroup === 'accounts-ai' ? (
    <Later><AccountsAiPane targetSection={targetSection} targetNonce={targetNonce} switches={switches} /></Later>
  ) : (
    <div className="flex flex-col gap-8">
      {visibleSections.map((s) => (
        <section
          key={s.slug}
          data-settings-section={s.slug}
          className="flex flex-col gap-4 border-t border-border pt-6 first:border-t-0 first:pt-0"
        >
          {/* A page named like its group already has that heading above it. */}
          {settingsPageLabel(t, s.page) !== groupLabel(activeGroup) && <h2 className="text-base font-medium text-fg">{settingsPageLabel(t, s.page)}</h2>}
          <div className="flex flex-col gap-5">{renderSectionPane(s.page)}{isFeaturePlace(s.page) && <FeatureRows place={s.page} from={switches} />}</div>
        </section>
      ))}
      {visibleSections.some((s) => isFeaturePlace(s.page)) && <FeatureRowsFailed from={switches} />}
      {activeGroup === 'agents-automation' && <WorkspacesJumpSection />}
    </div>
  );

  const pageTitle = isMobile ? groupLabel(activeGroup) : pageLabel(view.page);
  const appearancePage = isMobile ? activeGroup === 'appearance' : view.page === 'Appearance' || view.page === 'Layout';

  // Keeps the open page's entry inside the list's own scroll box (scrollIntoView would move the boxes above it too).
  const revealCurrent = useCallback((list: HTMLElement | null) => {
    const current = list?.querySelector('[aria-current="page"]');
    if (!list || !current) return;
    const box = list.getBoundingClientRect();
    const item = current.getBoundingClientRect();
    // One more row beyond it, so it is plain that the list goes on.
    if (item.bottom > box.bottom) list.scrollTop += item.bottom - box.bottom + item.height;
    else if (item.top < box.top) list.scrollTop -= box.top - item.top + item.height;
  }, [view.page, pageMatches.length]);

  const sidebar = (
    <div className="snav-col">
      {searchBar}
      <nav ref={revealCurrent} aria-label={t('settings.pagesNav')} className="snav">
        {SETTINGS_GROUPS.map((g, i) => {
          const found = pageMatches.filter((m) => g.pages.includes(m.page));
          if (!found.length) return null;
          const { Icon: GroupIcon } = GROUP_META[g.id];
          const here = g.pages.includes(view.page);
          const value = values[g.id];
          // At rest: six rows, each with what it is set to, and the open group's pages under it. A search lists every page it finds.
          const shown = searching || here ? found : [];
          const caption = searching ? null : i === 0 ? t('settings.nav.personal') : i === PERSONAL_GROUPS.length ? t('settings.nav.workspace') : null;
          return (
            <div key={g.id} role="group" aria-labelledby={`settings-group-${g.id}`} data-settings-group={g.id} className="snav-group">
              {caption && <p aria-hidden className="grp">{caption}</p>}
              {searching ? <p id={`settings-group-${g.id}`} className="grp">{groupLabel(g.id)}</p> : (
                <button type="button" data-settings-group-btn={g.id} aria-expanded={here} onClick={() => { if (!here) openPage(found[0].page); }} className="snav-top">
                  <GroupIcon aria-hidden strokeWidth={1.75} className={cn('size-4 shrink-0', here ? 'text-fg' : 'text-fg-subtle')} />
                  <span className="flex min-w-0 flex-1 flex-wrap items-baseline justify-between gap-x-3">
                    <span id={`settings-group-${g.id}`}>{groupLabel(g.id)}</span>
                    {value && <span data-settings-value={g.id} className={cn('text-xs', value.warn ? 'text-warning' : 'text-fg-muted')}>{value.text}</span>}
                  </span>
                </button>
              )}
              {shown.map(({ page, via }) => {
                const Icon = PAGE_ICONS[page];
                const id = settingsSlug(page);
                const active = view.page === page;
                return (
                  <button key={page} type="button" data-settings-page-btn={id} onClick={() => openPage(page, hitSection(page))} aria-current={active ? 'page' : undefined} aria-describedby={via ? `settings-match-${id}` : undefined} className={searching ? undefined : 'snav-sub'}>
                    {searching && <Icon aria-hidden strokeWidth={1.75} className={cn('size-4 shrink-0', active ? 'text-fg' : 'text-fg-subtle')} />}
                    <span className="flex min-w-0 flex-1 flex-col">
                      <span className="truncate">{pageLabel(page)}</span>
                      {via && <span id={`settings-match-${id}`} className="text-xs text-fg-muted wrap-anywhere">{t('rail.matchesWord', { word: via })}</span>}
                    </span>
                  </button>
                );
              })}
            </div>
          );
        })}
      </nav>
    </div>
  );

  const body = (
    <div className="settings" data-settings-page="">
      {isMobile ? searchBar : sidebar}
      {onList && (
        <nav aria-label={t('settings.pagesNav')} className="snav snav-list">
          <div role="group" data-settings-group="consolidated" className="snav-group">
            {matches.map((m) => {
              const { Icon, subtitle } = GROUP_META[m.groupId];
              const label = groupLabel(m.groupId);
              const value = values[m.groupId];
              return (
                <button
                  key={m.groupId}
                  type="button"
                  data-settings-group-btn={m.groupId}
                  onClick={() => openGroup(m.groupId, groupHit(m.groupId, m.sectionId))}
                  aria-describedby={m.via ? `settings-match-${m.groupId}` : undefined}
                >
                  <Icon aria-hidden strokeWidth={1.75} className="mt-0.5 size-4 shrink-0 text-fg-subtle" />
                  <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                    <span className="flex flex-wrap items-baseline justify-between gap-x-3">
                      <span className="font-medium text-fg">{label}</span>
                      {value && <span data-settings-value={m.groupId} className={cn('text-xs font-normal', value.warn ? 'text-warning' : 'text-fg-muted')}>{value.text}</span>}
                    </span>
                    {m.via ? (
                      <span id={`settings-match-${m.groupId}`} className="text-xs font-normal text-fg-muted wrap-anywhere">
                        {t('rail.matchesWord', { word: m.via })}
                      </span>
                    ) : (
                      <span data-settings-sub className="text-xs font-normal text-fg-subtle">{t(subtitle)}</span>
                    )}
                  </span>
                </button>
              );
            })}
          </div>
          {noMatch && pane}
        </nav>
      )}
      {!onList && (
        <div className={cn('sbody', isMobile && 'sbody-only')}>
          <div className={cn('row sbody-head', headSrOnly && 'sr-only')}>
            <div className="flex flex-col gap-1">
              <h1 ref={heading} tabIndex={-1} className="outline-none">{pageTitle}</h1>
              {isMobile && <p className="text-sm text-fg-muted">{t(GROUP_META[activeGroup].subtitle)}</p>}
            </div>
            <span className="sp" />
            {appearancePage && !noMatch && <ResetUiButton onReset={onResetUi} />}
          </div>
          <p className="sr-only">{t('settings.pageDescription', { page: pageTitle })}</p>
          <div className="flex flex-col gap-6 pt-5">{pane}</div>
        </div>
      )}
    </div>
  );

  if (modal) {
    return (
      <SettingsDialog
        onClose={closeSettingsPage}
        onBack={isMobile && !onList ? () => selectSettingsPage(undefined) : undefined}
        group={isMobile && !onList ? groupLabel(activeGroup) : undefined}
        onEscape={(e) => {
          if (query && e.target instanceof HTMLElement && e.target.hasAttribute('data-settings-search')) { e.preventDefault(); setQuery(''); }
        }}
      >
        {body}
      </SettingsDialog>
    );
  }

  return (
    <SurfaceLayout
      title={onList || !isMobile ? t('common.settings') : groupLabel(activeGroup)}
      back={isMobile && !onList ? { label: t('common.settings'), onClick: () => selectSettingsPage(undefined), testId: 'settings' } : undefined}
    >
      {body}
    </SurfaceLayout>
  );
}
