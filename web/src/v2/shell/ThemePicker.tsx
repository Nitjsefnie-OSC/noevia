import { useEffect, useRef, useState } from 'react';
import { ArrowLeftRight, RotateCcw } from 'lucide-react';
import { Button } from '../components/ui/button';
import { PRESETS, type Appearance, type Look, type useTheme } from './theme';
import type { useColorSource } from './color-source';
import { formatList } from '../i18n/format';
import '../i18n/settings';
import { useT, type V2Key } from '../i18n';

const HOLD_MS = 320;
const SLOP_PX = 8;

/** The themes. A tap picks one. Holding one shows the whole app in it until you let go; Compare does the same for the theme you had before, so there is a way
 *  that needs no secret gesture. Nothing is saved by looking. */
export function ThemePicker({ themeState, colors }: { themeState: ReturnType<typeof useTheme>; colors: ReturnType<typeof useColorSource> }) {
  const t = useT();
  const { appearance, setAppearance, mode, peek } = themeState;
  const [before, setBefore] = useState<Look | null>(null);
  const [comparing, setComparing] = useState(false);
  const [held, setHeld] = useState<Appearance['preset'] | null>(null);
  const hold = useRef<{ timer: number; x: number; y: number; showing: boolean } | null>(null);
  const swallowClick = useRef(false);

  const letGo = () => {
    const h = hold.current;
    if (!h) return;
    window.clearTimeout(h.timer);
    hold.current = null;
    if (h.showing) { peek(null); setComparing(false); setHeld(null); }
  };
  // Another theme or colour of your own, from anywhere on the page, is what you want to see now: stop looking.
  const look = JSON.stringify([appearance.preset, appearance.custom]);
  useEffect(() => { peek(null); setComparing(false); setHeld(null); }, [look, peek]);
  // Leaving the page while looking puts the saved theme back.
  useEffect(() => () => { if (hold.current) window.clearTimeout(hold.current.timer); peek(null); }, [peek]);

  const pick = (preset: Appearance['preset']) => {
    if (swallowClick.current) { swallowClick.current = false; return; } // the end of a hold, not a tap
    peek(null); setComparing(false);
    if (appearance.custom === null && appearance.preset === preset && !colors.setting.length) return;
    setBefore(colors.take());
    setAppearance({ ...appearance, preset, custom: null });
  };
  const changed = before !== null && (before.preset !== appearance.preset || before.custom !== null || (!!before.modColors && !!colors.off?.names.length)) && appearance.custom === null;

  // Straight after a pick over own colours the Undo beside Compare gives them back; in every other case this line does.
  const ownLine = !!colors.off?.own && !(changed && before?.custom);
  const quoted = (names: readonly string[]) => formatList(names.map((n) => `“${n}”`), t.locale);
  const nameOf = (preset: Appearance['preset']) => t(`settings.preset.${preset}` as V2Key);
  // The outline is on the theme you see, the check on the one that is saved.
  const looking: Look | null = held ? { preset: held, custom: null } : comparing ? before : null;
  const seen = looking ? (looking.modColors ? null : looking) : colors.setting.length ? null : appearance; // with a change's colours on screen, no theme is
  const line = !looking ? t('settings.theme.hint') : looking.custom || looking.modColors ? t('settings.theme.showingBefore') : t('settings.theme.showing', { name: nameOf(looking.preset) });

  return (
    <div className="flex flex-col gap-3">
      {/* Both can be so at once: Light switches off the change that sets the page, and another one goes on setting the accent. The way back stays either way. */}
      {colors.setting.length > 0 && <p role="status" data-theme-mod="on" className="text-sm text-fg-muted wrap-anywhere">{t('settings.theme.modSets', { name: quoted(colors.setting) })}</p>}
      {colors.off && (colors.off.names.length > 0 || ownLine) && (
        <div role="status" data-theme-mod="off" className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1 text-sm text-fg-muted">
          <span className="min-w-0 wrap-anywhere">
            {colors.off.names.length > 0 && t('settings.theme.modOff', { name: quoted(colors.off.names) })}
            {colors.off.own && <> <span data-own-off="">{t('settings.theme.ownOff')}</span></>}
          </span>
          <Button type="button" size="sm" variant="ghost" className="pointer-coarse:min-h-touch" data-theme-mod-undo="" onClick={() => { peek(null); setComparing(false); setBefore(null); colors.undo(); }}>
            <RotateCcw aria-hidden strokeWidth={1.75} /> {t('settings.mods.undo')}
          </Button>
        </div>
      )}
        </div>
      )}
      <div className="preset-grid">
        {PRESETS.map((p) => (
          <button
            key={p.id}
            type="button"
            aria-label={nameOf(p.id)}
            aria-pressed={appearance.custom === null && appearance.preset === p.id}
            data-held={held === p.id || undefined}
            data-shown={(seen !== null && seen.custom === null && seen.preset === p.id) || undefined}
            className="swatch hold-to-see"
            onClick={() => pick(p.id)}
            onContextMenu={(e) => { if (hold.current) e.preventDefault(); }}
            onPointerDown={(e) => {
              swallowClick.current = false;
              if (e.button !== 0) return;
              const timer = window.setTimeout(() => {
                if (!hold.current) return;
                hold.current.showing = true;
                swallowClick.current = true;
                setHeld(p.id);
                peek({ preset: p.id, custom: null });
                // The click that ends a hold comes right after the release, or not at all when it was let go elsewhere.
                const released = () => {
                  window.removeEventListener('pointerup', released); window.removeEventListener('pointercancel', released);
                  window.setTimeout(() => { swallowClick.current = false; }, 100);
                };
                window.addEventListener('pointerup', released); window.addEventListener('pointercancel', released);
              }, HOLD_MS);
              hold.current = { timer, x: e.clientX, y: e.clientY, showing: false };
            }}
            onPointerMove={(e) => {
              const h = hold.current;
              if (h && !h.showing && Math.hypot(e.clientX - h.x, e.clientY - h.y) > SLOP_PX) letGo(); // scrolling, not holding
            }}
            onPointerUp={letGo}
            onPointerCancel={letGo}
            onPointerLeave={letGo}
          >
            <i data-theme={mode} data-preset={p.id} data-black={(appearance.trueBlack && mode === 'dark') || undefined} aria-hidden><b /><u /><u /><s /><em /></i>
            <span aria-hidden>{t(`settings.preset.short.${p.id}` as V2Key)}</span>
          </button>
        ))}
      </div>
      {/* What you are looking at while you hold one or compare; how to hold is only said to a screen reader, where the pictures do not say it. */}
      <p role="status" data-theme-line="" className={looking ? 'text-sm text-fg-muted' : 'sr-only'}>{line}</p>
      {changed && (
        <div data-theme-compare="" className="flex flex-wrap items-center gap-2">
          <Button type="button" size="sm" variant="secondary" className="pointer-coarse:min-h-touch" data-comparing={comparing || undefined}
            onClick={() => { peek(comparing ? null : before); setComparing(!comparing); }}>
            <ArrowLeftRight aria-hidden strokeWidth={1.75} /> {comparing ? t('settings.theme.show', { name: nameOf(appearance.preset) }) : t('settings.theme.compare')}
          </Button>
          {!colors.off?.names.length && <Button type="button" size="sm" variant="ghost" className="pointer-coarse:min-h-touch" onClick={() => { peek(null); setComparing(false); setAppearance({ ...appearance, preset: before.preset, custom: before.custom }); setBefore(null); }}>
            <RotateCcw aria-hidden strokeWidth={1.75} /> {t('settings.mods.undo')}
          </Button>}
        </div>
      )}
    </div>
  );
}
