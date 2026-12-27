import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { AlertTriangle, Check, ChevronDown, RotateCcw } from 'lucide-react';
import { Switch } from '../components/ui/switch';
import { useSession } from '../data/session';
import { saveAccountTheme } from '../lib/appearance-import';
import '../i18n/common';
import '../i18n/settings';
import { useT, type V2Key } from '../i18n';
import { formatCount, formatFixed, formatList } from '../i18n/format';
import { APPEARANCE_GROUPS, type AppearanceGroup } from '../lib/settings-search';
import { useColorSource } from './color-source';
import type { ThemeModTokens, useMods } from './mods';
import { SafeColors } from './SafeColors';
import { ThemePicker } from './ThemePicker';
import {
  contrastIssues, CUSTOM_KEYS, DEFAULT_APPEARANCE, FONT_SETS, parseHex, RADII, readPresetColors, studioOnScreen, TRANSPARENCIES,
  type Appearance, type ColorKey, type CustomColors, type FontSet, type ThemeChoice, type useTheme, isLightPage,
} from './theme';
import { canBlur } from './glass';
import './appearance.css';

const GROUPS = APPEARANCE_GROUPS;
type Group = AppearanceGroup;
/** From this width the open group stands beside the list (appearance.css has the same number), so there is always one open. */
const BESIDE_PX = 560;

const COLOR_KEYS = { bg: 'settings.color.bg', surface: 'settings.color.surface', text: 'settings.color.text', accent: 'settings.color.accent' } as const satisfies Record<(typeof CUSTOM_KEYS)[number], V2Key>;
/** The contrast checks (theme.ts names them in English) by the key that says them in the interface language. */
const CONTRAST_KEYS: Record<string, V2Key> = {
  'Text on background': 'settings.contrast.name.textOnBg', 'Text on surface': 'settings.contrast.name.textOnSurface', 'Muted text': 'settings.contrast.name.muted',
  'Muted text on surface': 'settings.contrast.name.mutedOnSurface', 'Muted text on chip': 'settings.contrast.name.mutedOnChip',
  'Muted text on raised card': 'settings.contrast.name.mutedOnRaised', 'Role chip text': 'settings.contrast.name.roleChip',
  'Subtle text': 'settings.contrast.name.subtle', 'Accent on background': 'settings.contrast.name.accentOnBg',
};
const FONT_NAMES: Record<FontSet, V2Key> = { classic: 'settings.type.classic', soft: 'settings.type.soft', onest: 'settings.type.calm', suse: 'settings.type.clear', mix: 'settings.type.mix' };
const FONT_ORDER: readonly FontSet[] = ['classic', 'soft', 'onest', 'suse'];

function useMedia(query: string): boolean {
  const read = () => typeof window.matchMedia === 'function' && window.matchMedia(query).matches === true;
  const [on, setOn] = useState(read);
  useEffect(() => {
    const m = window.matchMedia?.(query);
    const change = () => setOn(m?.matches === true);
    m?.addEventListener?.('change', change);
    return () => m?.removeEventListener?.('change', change);
  }, [query]);
  return on;
}

/** One colour of your own: its name, its value to type, and the colour itself to pick from. */
function ColorLine({ label, value, onChange }: { label: string; value: string; onChange: (hex: string) => void }) {
  const t = useT();
  const [draft, setDraft] = useState(value);
  useEffect(() => setDraft(value), [value]);
  return (
    <div className="ap-line">
      <span className="min-w-0 flex-1 truncate">{label}</span>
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
        className="ap-hex"
      />
      <input type="color" aria-label={t('settings.color.aria', { label })} value={value} onChange={(e) => onChange(e.target.value)} className="ap-color" />
    </div>
  );
}

/** The way back to what somebody had put together by hand, after a set was picked over it. */
function UndoLine({ name, onUndo }: { name: string; onUndo: () => void }) {
  const t = useT();
  return <div><button type="button" data-ap-undo={name} className="ap-text" onClick={onUndo}><RotateCcw className="size-3.5" strokeWidth={1.75} aria-hidden /> {t('settings.mods.undo')}</button></div>;
}

/** Settings > Appearance: five quiet rows, what is chosen now on the right, one open at a time. `restore` is "Restore defaults", which asks first. */
export function AppearancePage({ themeState, modsState, restore, asked = null }: {
  themeState: ReturnType<typeof useTheme>; modsState: ReturnType<typeof useMods>; restore: ReactNode;
  /** The group a search in Settings was after; `n` counts, so that asking twice opens it twice. */
  asked?: { group: AppearanceGroup; n: number } | null;
}) {
  const t = useT();
  const session = useSession();
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState<Group | null>(asked?.group ?? 'themes');
  useEffect(() => { if (asked) setOpen(asked.group); }, [asked]);
  // What was there before a set was picked, when it is not a set itself: one tap would be the end of it otherwise.
  const [before, setBefore] = useState<{ font?: Pick<Appearance, 'font'> }>({});
  const [syncFailed, setSyncFailed] = useState(false);
  const { theme, setTheme, appearance, setAppearance, mode, ownGlass } = themeState;
  const colors = useColorSource(themeState, modsState);
  const lessGlass = useMedia('(prefers-reduced-transparency: reduce)');
  const set = (part: Partial<Appearance>) => setAppearance({ ...appearance, ...part });
  const { custom } = appearance;
  // What is on screen: true black takes the page of your own colours as well.
  const current: CustomColors | null = custom ? studioOnScreen(custom, appearance.trueBlack) : readPresetColors(appearance.preset, mode, appearance.trueBlack);
  const issues = custom && current ? contrastIssues(current) : [];
  const { glass } = appearance;
  // True black is of a dark page only, and a change of yours that sets the page has the last word on it.
  const pageSetBy = modsState.mods.filter((m) => m.enabled && !m.colorsOff && m.theme.bg).map((m) => `“${m.name}”`);
  const noBlack = pageSetBy.length ? t('settings.oled.setBy', { name: formatList(pageSetBy, t.locale) }) : mode === 'light' ? t('settings.oled.onlyDark') : null;
  const tooSlow = appearance.glass !== 'off' && document.documentElement.dataset.glass === 'solid';
  const cannotBlur = appearance.glass !== 'off' && !canBlur();
  const ownSolid = appearance.glass !== 'off' && ownGlass === 'solid';
  const solid = cannotBlur || lessGlass || tooSlow || ownSolid;
  const ownMix = (['fontUi', 'fontDisplay', 'fontMono'] as const).some((k) => appearance[k] !== DEFAULT_APPEARANCE[k]);
  // A change of one's own can set fonts and corners as well: then the row names it, as Colors does.
  const setBy = (keys: readonly (keyof ThemeModTokens)[]) => { const m = modsState.mods.filter((x) => x.enabled && keys.some((k) => x.theme[k] !== undefined)); return m.length ? formatList(m.map((x) => `“${x.name}”`), t.locale) : null; };

  const editColor = (key: ColorKey, hex: string) => {
    // Only this colour becomes the person's own; the others stay the theme's (followTheme), and not the black that True black puts on screen.
    const base = custom ?? readPresetColors(appearance.preset, mode);
    if (!base) return;
    const own = custom ? custom.own && [...new Set([...custom.own, key])] : [key];
    colors.take('all', false);
    // A dark page colour of your own would not be seen under true black: picking one switches it off, in light mode too, where the page turns dark with it.
    set({ custom: { ...base, [key]: hex, ...(own ? { own } : {}) }, ...(key === 'bg' && !isLightPage(hex) ? { trueBlack: false } : {}) });
  };
  const pickMode = (choice: ThemeChoice) => {
    colors.take('page'); // a change that sets the page would keep it light or dark
    if (custom) set({ custom: null });
    setTheme(choice);
    setSyncFailed(false);
    void saveAccountTheme(session.user.id, choice).then((ok) => { if (!ok) setSyncFailed(true); });
  };
  const toggle = (g: Group) => {
    const beside = (root.current?.clientWidth ?? 0) >= BESIDE_PX;
    setOpen(open === g && !beside ? null : g);
  };

  const names = colors.setting.length ? formatList(colors.setting.map((n) => `“${n}”`), t.locale) : null;
  const TITLE: Record<Group, string> = { themes: t('settings.ap.themes'), colors: t('settings.ap.colors'), fonts: t('settings.ap.fonts'), shape: t('settings.ap.shape'), transparency: t('settings.ap.transparency') };
  const glassNow = glass === 'off' ? t('common.off') : t(`settings.glass.${glass}`);
  const VALUE: Record<Group, string> = {
    themes: t(`settings.preset.short.${appearance.preset}` as V2Key),
    colors: names ?? t(custom ? 'settings.ap.ownColors' : 'settings.ap.fromTheme'),
    fonts: setBy(['fontUi', 'fontDisplay', 'fontMono']) ?? t(FONT_NAMES[appearance.font]),
    shape: setBy(['radius']) ?? t(`settings.radius.${appearance.radius}` as V2Key),
    transparency: cannotBlur ? t('settings.glass.browser') : lessGlass ? t('settings.glass.device') : tooSlow ? t('settings.glass.slow') : ownSolid ? t('settings.glass.own') : glassNow,
  };

  const PANEL: Record<Group, ReactNode> = {
    themes: (
      <>
        <div role="group" aria-label={t('settings.mode.title')} className="ap-mode">
          {([['light', t('settings.mode.light')], ['dark', t('settings.mode.dark')], ['system', t('common.system')]] as const).map(([choice, label]) => (
            <button key={choice} type="button" data-theme-choice={choice} aria-pressed={theme === choice} onClick={() => pickMode(choice)}>{label}</button>
          ))}
        </div>
        {syncFailed && <p role="status" className="text-sm text-fg-muted">{t('settings.mode.syncFailed')}</p>}
        <ThemePicker themeState={themeState} colors={colors} />
      </>
    ),
    colors: (
      <>
        <label className="ap-line">
          <span className="min-w-0 flex-1">{t('settings.oled.title')}{noBlack && <small id={`${id}-black`} data-black-note="" className="block text-sm text-fg-muted">{noBlack}</small>}</span>
          <Switch data-testid="settings-true-black" aria-label={t('settings.oled.title')} aria-describedby={noBlack ? `${id}-black` : undefined} disabled={noBlack !== null} checked={noBlack === null && appearance.trueBlack} onCheckedChange={(v) => set({ trueBlack: v })} />
        </label>
        {CUSTOM_KEYS.map((k) => <ColorLine key={k} label={t(COLOR_KEYS[k])} value={current?.[k] ?? ''} onChange={(hex) => editColor(k, hex)} />)}
        {custom ? (
          <SafeColors preset={appearance.preset} mode={mode} on={issues.length > 0} className="flex flex-wrap items-center justify-between gap-2">
            {issues.length ? (
              <span role="status" className="inline-flex min-w-0 items-start gap-1.5 rounded-lg px-2.5 py-1 text-xs text-warning bg-warning/10">
                <AlertTriangle className="mt-px size-3.5 shrink-0" strokeWidth={2} aria-hidden />
                <span className="min-w-0 wrap-anywhere">{t('settings.contrast.low', { issues: issues.map((i) => t('settings.contrast.issue', { name: CONTRAST_KEYS[i.label] ? t(CONTRAST_KEYS[i.label]) : i.label.toLowerCase(), ratio: formatFixed(i.ratio, 1), floor: formatCount(i.floor, t.locale, 1) })).join(' · ') })}</span>
              </span>
            ) : (
              <span role="status" className="inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs text-success bg-success/10">
                <Check className="size-3.5" strokeWidth={2} aria-hidden /> {t('settings.contrast.ok')}
              </span>
            )}
            <button type="button" data-colors-back="" className="ap-text" onClick={() => { colors.take('none'); set({ custom: null }); }}><RotateCcw className="size-3.5" strokeWidth={1.75} aria-hidden /> {t('settings.ap.backToTheme')}</button>
          </SafeColors>
        ) : <p className="text-sm text-fg-muted">{t(colors.off?.own ? 'settings.theme.ownOff' : 'settings.ap.colorsHint')}</p>}
        {colors.off?.own && <UndoLine name="colors" onUndo={colors.undo} />}
        {restore}
      </>
    ),
    fonts: (
      <>
      <div role="radiogroup" aria-label={TITLE.fonts} className="ap-fonts">
        {[...FONT_ORDER, ...(ownMix || appearance.font === 'mix' ? ['mix' as const] : [])].map((f) => {
          const s = FONT_SETS[f] ?? { ui: appearance.fontUi, display: appearance.fontDisplay, mono: appearance.fontMono };
          return (
            <button key={f} type="button" role="radio" aria-checked={appearance.font === f} aria-label={t(FONT_NAMES[f])} data-font-set={f} onClick={() => { if (appearance.font === 'mix' && f !== 'mix') setBefore((b) => ({ ...b, font: { font: 'mix' } })); set({ font: f }); }}>
              <span className="ap-font" data-font-ui={s.ui} data-font-display={s.display} data-font-mono={s.mono} aria-hidden>
                <small>{t(FONT_NAMES[f])}</small>
                <b>{t('settings.type.sampleTitle', { name: session.user.displayName || session.user.username })}</b>
                <span>{t('settings.type.sample')} <code>dark = 0</code></span>
              </span>
              {appearance.font === f && <Check className="size-4 shrink-0 text-brand" strokeWidth={2} aria-hidden />}
            </button>
          );
        })}
      </div>
      {before.font && appearance.font !== 'mix' && <UndoLine name="fonts" onUndo={() => { set(before.font!); setBefore((b) => ({ ...b, font: undefined })); }} />}
      </>
    ),
    shape: (
      <div role="radiogroup" aria-label={TITLE.shape} className="ap-three">
        {RADII.map((r) => (
          <button key={r.id} type="button" role="radio" aria-checked={appearance.radius === r.id} onClick={() => set({ radius: r.id })}>
            <i className="shape-mini" data-radius={r.id} aria-hidden><b /><u /><s /></i>
            <span>{t(`settings.radius.${r.id}` as V2Key)}</span>
          </button>
        ))}
      </div>
    ),
    transparency: (
      <>
        {solid && <p role="status" data-glass-note="" className="text-sm text-fg-muted">{t(cannotBlur ? 'settings.glass.browserNote' : lessGlass ? 'settings.glass.deviceNote' : tooSlow ? 'settings.glass.slowNote' : 'settings.glass.ownNote')}</p>}
        <div role="radiogroup" aria-label={TITLE.transparency} className="ap-three">
          {TRANSPARENCIES.map((k) => (
            <button key={k} type="button" role="radio" aria-checked={glass === k} data-transparency-choice={k} onClick={() => set({ glass: k, ambient: 'subtle' })}>
              <i className="glass-mini" data-t={solid ? 'off' : k} aria-hidden><b /><u /><u /><u /><em /></i>
              <span>{k === 'off' ? t('common.off') : t(`settings.glass.${k}`)}</span>
            </button>
          ))}
        </div>
        {/* Below the choice: it comes and goes with a tap, and what is tapped must not move. */}
        {glass !== 'off' && !solid && <p role="status" data-glass-where="" className="text-sm text-fg-muted">{t(appearance.trueBlack && noBlack === null ? 'settings.glass.blackNote' : 'settings.glass.whereNote')}</p>}
      </>
    ),
  };

  return (
    <div ref={root} className="ap" data-appearance-page="">
      <div className="ap-groups">
        {GROUPS.map((g) => (
          <section key={g} data-ap={g} data-open={open === g || undefined}>
            <h3>
              <button type="button" aria-expanded={open === g} aria-controls={`${id}-${g}`} onClick={() => toggle(g)}>
                <span className="ap-name">{TITLE[g]}</span>
                <span className="ap-value" data-ap-value={g}>{VALUE[g]}</span>
                <ChevronDown className="ap-chevron" strokeWidth={1.75} aria-hidden />
              </button>
            </h3>
            <div id={`${id}-${g}`} role="region" aria-label={TITLE[g]} className="ap-panel" hidden={open !== g}>{PANEL[g]}</div>
          </section>
        ))}
      </div>
    </div>
  );
}
