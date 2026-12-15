import { useEffect, useRef, useState, type CSSProperties } from 'react';
import { useT, type Translate } from '../i18n';
import { surfaceLabel } from '../i18n/labels';
import { readPref, writePref } from '../lib/persist';
import { parseHash } from './routes';
import { modeOfRoute, setModeIntent, type ModeIntent } from './mode-intent';
import './mode-switch.css';
import '../i18n/shell';

type Mode = ModeIntent;

/** The mode names, for places that label a mode outside the switch (the phone More sheet). */
export const MODE_LABEL = { agent: 'shell.mode.agent', classic: 'shell.mode.classic' } as const;
type SwitchSegment = Mode | 'make';
const segmentLabel = (t: Translate, m: SwitchSegment) => (
  m === 'make' ? t('shell.make.title')
    : m === 'diary' ? surfaceLabel(t, 'diary')
      : t(MODE_LABEL[m])
);

/** A mode is a view of the current route. Only an explicit choice changes the next
 * start page. Return addresses stay in this tab and never enter preferences.
 * Each mode returns to the last page OF THAT MODE: Chat to a chat or a project, Agents to an Agents page, Diary to a Diary page. Engine, Settings,
 * Assistants and the other pages that belong to no mode are never a return target (they used to be stored as the Chat target).
 * `settled` says whether `canOpen` is final: it is once the Agents probe has answered (for anyone, an administrator included),
 * so a bare visit waits for it instead of landing on Chat once before the answer arrives. */
export function useStartMode(userId: string, canOpen: boolean, settled = true) {
  const key = 'startMode.' + userId;
  const [landing, setLanding] = useState(() =>
    !window.location.hash && readPref<string>(key, 'agent') !== 'classic');
  const last = useRef<Record<Mode, string>>({
    agent: '#/agents',
    classic: '#/chat',
    diary: '#/diary',
  });

  useEffect(() => {
    if (!landing) return;
    // Someone went somewhere while we waited: that address wins.
    if (window.location.hash) { setLanding(false); return; }
    if (canOpen) { window.location.replace('#/agents'); setLanding(false); return; }
    // No Agents for this person: the bare visit stays on Chat, its address untouched.
    if (settled) setLanding(false);
  }, [landing, canOpen, settled]);

  useEffect(() => {
    const remember = () => {
      const hash = window.location.hash;
      const route = parseHash(hash);
      // Commands, unknown addresses and embedded apps have their own return rules.
      if (!hash) last.current.classic = '#/chat';
      const mode = route.known ? modeOfRoute(route.surface, null) : null;
      if (mode) last.current[mode] = hash;
    };
    remember();
    window.addEventListener('hashchange', remember);
    return () => window.removeEventListener('hashchange', remember);
  }, []);

  const choose = (mode: Mode) => {
    setModeIntent(mode);
    // Diary is a place to go, not a start page: only Agents and Chat are remembered as where the next visit begins.
    if (mode !== 'diary') writePref(key, mode);
    window.location.hash = last.current[mode];
  };
  return { landing, choose, key };
}

/** Until the Agents check has answered the switch does not know how many segments it has. It holds the place of all three, empty and invisible, so the header
 *  does not move and the switch does not grow or slide when the answer arrives. */
export function ModeSwitchPending() {
  return <div className="mode-switch" data-pending="" aria-hidden="true" style={{ '--mode-count': 4, '--mode-index': 0 } as CSSProperties} />;
}

/** `Agents | Chat | Diary`, in that order, centred and a fixed width (the header gives it its own column), so it does not move when a segment is missing
 *  for another account or the window changes size. `mode` is the current mode, which on Engine, Settings and Assistants is the mode you came from
 *  (`onModePage` false: the page itself belongs to no mode). These are links between places, so the segments are navigation with `aria-current`, not toggles. */
export function ModeSwitch({
  mode, modes, choose, onModePage = true, includeMake = false, onMake, onMakePage = false,
}: {
  mode: Mode;
  modes: readonly Mode[];
  choose: (mode: Mode) => void;
  onModePage?: boolean;
  includeMake?: boolean;
  onMake?: () => void;
  onMakePage?: boolean;
}) {
  const t = useT();
  const segments: readonly SwitchSegment[] = includeMake ? [...modes, 'make'] : modes;
  const current: SwitchSegment = includeMake && onMakePage ? 'make' : mode;
  const index = Math.max(0, segments.indexOf(current));
  return (
    <nav className="mode-switch" aria-label={t('shell.mode.label')} data-mode-count={segments.length} data-current={current}
      style={{ '--mode-count': segments.length, '--mode-index': index } as CSSProperties}>
      <span className="mode-track" aria-hidden="true" />
      {segments.map((m) => (
        <button
          key={m}
          type="button"
          data-mode={m}
          aria-current={m === current ? (m === 'make' || onModePage ? 'page' : 'true') : undefined}
          onClick={() => (m === 'make' ? onMake?.() : choose(m))}
        >
          {segmentLabel(t, m)}
        </button>
      ))}
    </nav>
  );
}
