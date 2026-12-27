import { useEffect, useState, type ReactNode } from 'react';
import { RotateCcw } from 'lucide-react';
import { cn } from '../lib/utils';
import '../i18n/settings';
import { useT } from '../i18n';
import { formatFixed } from '../i18n/format';
import { contrast, studioOnScreen, type CustomColors, type PresetId, type useTheme } from './theme';

/** Draws what is inside in the theme's own colours, whatever the person's own do to the page: the way back must be readable when nothing else is. The theme's blocks in
 *  tokens.css match any element that carries its name. */
export function SafeColors({ preset, mode, on = true, className, children }: { preset: PresetId; mode: 'light' | 'dark'; on?: boolean; className?: string; children: ReactNode }) {
  return <div {...(on ? { 'data-theme': mode, 'data-preset': preset, 'data-safe-colors': '' } : {})} className={cn(on && 'safe-colors', className)}>{children}</div>;
}

/** Below this the words of a page can't be told from its ground. */
const HIDDEN = 2;

/** Own colours that hide the page say so at its top, on every page, with the way back; and after it with Undo, as long as nothing else was picked. */
export function HiddenByColors({ themeState }: { themeState: ReturnType<typeof useTheme> }) {
  const t = useT();
  const { appearance, setAppearance, mode } = themeState;
  const { custom } = appearance;
  const [was, setWas] = useState<CustomColors | null>(null);
  useEffect(() => { if (custom) setWas(null); }, [custom]);
  useEffect(() => { setWas(null); }, [appearance.preset, mode]);
  const shown = custom && studioOnScreen(custom, appearance.trueBlack);
  const ratio = shown ? contrast(shown.text, shown.bg) : null;
  if ((ratio === null || ratio >= HIDDEN) && !was) return null;
  return (
    <SafeColors preset={appearance.preset} mode={mode} className="flex shrink-0 flex-wrap items-center justify-between gap-x-3 px-4 text-sm">
      <p role="status" data-hidden-by-colors={was ? 'back' : 'now'} className="min-w-0">
        {was ? t('settings.theme.ownOff') : t('settings.contrast.low', { issues: t('settings.contrast.issue', { name: t('settings.contrast.name.textOnBg'), ratio: formatFixed(ratio!, 1), floor: '7' }) })}
      </p>
      <button type="button" data-hidden-back="" className="ap-text" onClick={() => { setAppearance({ ...appearance, custom: was }); setWas(was ? null : custom); }}>
        <RotateCcw className="size-3.5" strokeWidth={1.75} aria-hidden /> {t(was ? 'settings.mods.undo' : 'settings.ap.backToTheme')}
      </button>
    </SafeColors>
  );
}
