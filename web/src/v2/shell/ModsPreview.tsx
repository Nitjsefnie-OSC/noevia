import { Check, Sparkles, X } from 'lucide-react';
import { Button } from '../components/ui/button';
import { cn } from '../lib/utils';
import { modTokenKeys, type InstalledMod, type ThemeModTokens } from './mods';
import { contrast } from './theme';
import '../i18n/settings';
import { useT, type V2Key } from '../i18n';

const hex = (code: string) => `#${code}`;

export type CuratedModPreset = {
  id: string;
  nameKey: V2Key;
  descKey: V2Key;
  version: string;
  theme: ThemeModTokens;
};

/** Built-in declarative theme mods using only the strict allowlisted ThemeModTokens schema. */
export const CURATED_MODS: readonly CuratedModPreset[] = [
  {
    id: 'oled-ink',
    nameKey: 'settings.mods.preset.oledInk',
    descKey: 'settings.mods.preset.oledInkDesc',
    version: '1.0.0',
    theme: { bg: hex('000000'), surface: hex('121212'), text: hex('f5f5f5'), accent: hex('c94a6a'), radius: 'default' },
  },
  {
    id: 'paper-editorial',
    nameKey: 'settings.mods.preset.paperEditorial',
    descKey: 'settings.mods.preset.paperEditorialDesc',
    version: '1.0.0',
    theme: { bg: hex('faf8f4'), surface: hex('f0ece3'), text: hex('1f1d1a'), accent: hex('8c2d4a'), radius: 'soft', fontDisplay: 'editorial' },
  },
  {
    id: 'compact-technical',
    nameKey: 'settings.mods.preset.compactTech',
    descKey: 'settings.mods.preset.compactTechDesc',
    version: '1.0.0',
    theme: { radius: 'sharp', fontUi: 'technical', fontMono: 'jetbrains' },
  },
  {
    id: 'forest-calm',
    nameKey: 'settings.mods.preset.forestCalm',
    descKey: 'settings.mods.preset.forestCalmDesc',
    version: '1.0.0',
    theme: { bg: hex('0c1411'), surface: hex('14221d'), text: hex('edf5f1'), accent: hex('3d9970'), radius: 'soft', fontUi: 'geometric' },
  },
];

export function buildModFromPreset(preset: CuratedModPreset, name: string): InstalledMod {
  return {
    id: `mod-${preset.id}-${Date.now().toString(36)}`,
    name,
    version: preset.version,
    enabled: true,
    theme: { ...preset.theme },
  };
}

export function Swatches({ theme }: { theme: ThemeModTokens }) {
  const colors = [theme.bg, theme.surface, theme.text, theme.accent].filter((c): c is string => Boolean(c));
  if (colors.length === 0) return null;
  return (
    <span className="flex items-center gap-1" aria-hidden>
      {colors.map((c, i) => (
        <svg key={`${c}-${i}`} viewBox="0 0 14 14" className="size-3.5 shrink-0">
          <circle cx="7" cy="7" r="6" fill={c} className="stroke-border" strokeWidth={1} />
        </svg>
      ))}
    </span>
  );
}

/** Compact UI preview showing how the selected declarative theme tokens affect surfaces, text, radius, and accent. */
export function ModMiniPreview({ theme }: { theme: ThemeModTokens }) {
  const t = useT();
  const rx = theme.radius === 'sharp' ? 0 : theme.radius === 'soft' ? 10 : 5;
  return (
    <svg
      data-mods-preview-card=""
      viewBox="0 0 280 76"
      role="img"
      aria-label={t('settings.mods.previewSampleTitle')}
      className="w-full rounded-md bg-bg text-fg"
    >
      <rect x="0" y="0" width="280" height="76" rx={rx} fill={theme.bg} className={!theme.bg ? 'fill-bg' : undefined} />
      <text x="12" y="22" fontSize={11} fontWeight={600} fill={theme.text} className={!theme.text ? 'fill-fg' : undefined}>
        {t('settings.mods.previewSampleTitle')}
      </text>
      <rect x="206" y="8" width="62" height="20" rx={rx} fill={theme.accent} className={!theme.accent ? 'fill-brand' : undefined} />
      <text x="237" y="21" textAnchor="middle" fontSize={10} fill={theme.accent ? (contrast(hex('111111'), theme.accent) >= contrast(hex('ffffff'), theme.accent) ? hex('111111') : hex('ffffff')) : undefined} className={!theme.accent ? 'fill-brand-fg' : undefined}>
        {t('settings.mods.previewSampleAction')}
      </text>
      <rect x="12" y="34" width="256" height="32" rx={rx} fill={theme.surface} className={!theme.surface ? 'fill-surface' : undefined} />
      <text x="20" y="54" fontSize={10} fill={theme.text} className={!theme.text ? 'fill-fg-muted' : undefined}>
        {t('settings.mods.previewSampleBody')}
      </text>
    </svg>
  );
}

export function ModsChooser({
  selectedId,
  onSelect,
}: {
  selectedId: string | null;
  onSelect: (preset: CuratedModPreset) => void;
}) {
  const t = useT();
  return (
    <section className="flex flex-col gap-2" data-mods-chooser="">
      <h3 className="text-sm font-medium text-fg">{t('settings.mods.chooseTitle')}</h3>
      <p className="text-xs text-fg-subtle">{t('settings.mods.chooseHint')}</p>
      <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
        {CURATED_MODS.map((preset) => {
          const active = selectedId === preset.id;
          return (
            <button
              key={preset.id}
              type="button"
              data-mods-choice={preset.id}
              aria-pressed={active}
              onClick={() => onSelect(preset)}
              className={cn(
                'flex min-h-touch flex-col items-start gap-1.5 rounded-lg bg-surface p-3 text-left transition-colors hover:bg-hover',
                active && 'ring-2 ring-brand',
              )}
            >
              <div className="flex w-full items-center justify-between gap-2">
                <span className="text-sm font-medium text-fg">{t(preset.nameKey)}</span>
                <Swatches theme={preset.theme} />
              </div>
              <span className="text-xs text-fg-subtle">{t(preset.descKey)}</span>
            </button>
          );
        })}
      </div>
    </section>
  );
}

export function ModsPreviewPanel({
  preset,
  onApply,
  onDecline,
}: {
  preset: CuratedModPreset;
  onApply: () => void;
  onDecline: () => void;
}) {
  const t = useT();
  const keys = modTokenKeys({ id: preset.id, name: t(preset.nameKey), version: preset.version, enabled: true, theme: preset.theme });

  return (
    <section
      data-mods-preview=""
      aria-label={t('settings.mods.previewTitle')}
      className="flex flex-col gap-3 rounded-lg bg-surface p-3"
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <Sparkles className="size-4 shrink-0 text-fg-subtle" strokeWidth={1.75} aria-hidden />
          <h4 className="text-sm font-medium text-fg">
            {t('settings.mods.previewHeading', { name: t(preset.nameKey) })}
          </h4>
        </div>
        <Swatches theme={preset.theme} />
      </div>
      <ModMiniPreview theme={preset.theme} />
      <p className="text-xs text-fg-subtle">
        {t('settings.mods.previewTouches', { tokens: keys.join(', ') })}
      </p>
      <div className="flex flex-wrap items-center justify-end gap-2">
        <Button variant="ghost" size="sm" className="min-h-touch" data-mods-decline="" onClick={onDecline}>
          <X className="size-4" strokeWidth={1.75} aria-hidden />
          {t('settings.mods.decline')}
        </Button>
        <Button size="sm" className="min-h-touch" data-mods-apply="" onClick={onApply}>
          <Check className="size-4" strokeWidth={1.75} aria-hidden />
          {t('settings.mods.apply')}
        </Button>
      </div>
    </section>
  );
}
