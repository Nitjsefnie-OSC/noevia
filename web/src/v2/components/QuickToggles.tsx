import { cn } from '../lib/utils';
import { useShell } from '../shell/shell-context';
import { go } from '../shell/routes';
import { useEngineStats } from '../data/engine-status';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from './ui/tooltip';
import '../i18n/chat';
import { useT } from '../i18n';

/**
 * Top-right Engine control: a status light and its name, on a phone too, as quiet text until it is touched or open.
 * On a computer it is the last thing in the strip across the window; on a phone the last thing in the page bar, with a 44 px target.
 */
function TogglePill({ label, hint, on, expanded, controls, onChange, compact, plain }: {
  label: string; hint: string; on: boolean; expanded?: boolean; controls?: string; onChange: (v: boolean) => void; compact: boolean;
  /** A notice button, not a switch: no pressed state, the label stands alone. */
  plain?: boolean;
}) {
  const t = useT();
  const pill = (
    <button
      type="button"
      aria-expanded={expanded}
      aria-controls={controls}
      aria-pressed={expanded !== undefined ? undefined : (plain ? undefined : on)}
      aria-label={plain ? label : on ? t('chat.engine.on', { label }) : t('chat.engine.off', { label })}
      onClick={() => onChange(!on)}
      className={cn(
        'inline-flex shrink-0 items-center gap-2 rounded-full text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg',
        compact ? 'min-h-touch px-3 text-sm' : 'min-h-9 px-3 text-sm font-medium pointer-coarse:min-h-touch',
        expanded && 'bg-selected text-fg',
      )}
    >
      <span aria-hidden className={cn('size-1.5 shrink-0 rounded-full', plain ? 'bg-danger' : on ? 'bg-success' : 'border border-fg-subtle')} />
      <span>{label}</span>
    </button>
  );
  // Its own provider: the pill is drawn on every page for everyone, so it never depends on a page having mounted one above it.
  return (
    <TooltipProvider>
      <Tooltip>
        <TooltipTrigger asChild>{pill}</TooltipTrigger>
        <TooltipContent side="bottom">{hint}</TooltipContent>
      </Tooltip>
    </TooltipProvider>
  );
}

/**
 * The Engine pill: the one way into the Engine page (the sidebar no longer has a Models row, L38-013). It is also the status light, and it is always drawn,
 * for everyone and whatever the engine is doing, so the way into Engine never depends on a layout switch or on the engine being down.
 */
export function QuickToggles() {
  const t = useT();
  const { isMobile, engineDrawerOpen, toggleEngineDrawer } = useShell();
  const stats = useEngineStats();
  const openDrawer = () => {
    if (toggleEngineDrawer) toggleEngineDrawer();
    else go('engine');
  };
  return (
    <div role="group" aria-label={t('chat.engine.togglesGroup')} className="flex items-center gap-1.5" data-engine-entry="">
      {/* The single Engine entry: shows the server's real status light and opens the right-side Engine drawer (bottom sheet on phone). */}
      <TogglePill
        label={t(isMobile ? 'chat.engine.label' : 'chat.engine.name')}
        hint={stats ? (stats.up ? t('chat.engine.hintUp') : t('chat.engine.hintDown')) : t('chat.engine.hintOpen')}
        on={!!stats?.up}
        expanded={toggleEngineDrawer ? !!engineDrawerOpen : undefined}
        controls={toggleEngineDrawer && engineDrawerOpen ? 'v2-engine-drawer' : undefined}
        onChange={openDrawer}
        compact={isMobile}
      />
    </div>
  );
}
