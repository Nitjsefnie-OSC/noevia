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
const modeLabel = (t: Translate, m: Mode) => (m === 'diary' ? surfaceLabel(t, 'diary') : t(MODE_LABEL[m]));

/** A mode is a view of the current route. Only an explicit choice changes the next
 * start page. Return addresses stay in this tab and never enter preferences.
 * Each mode returns to the last page OF THAT MODE: Chat to a chat or a project, Agents to an Agents page, Diary to a Diary page. Engine, Settings,
 * Assistants and the other pages that belong to no mode are never a return target (they used to be stored as the Chat target).
 * `settled` says whether `canOpen` is final: an administrator knows at once, a member only once the Agents probe has answered,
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

/** `Agents | Chat | Diary`, in that order, centred and a fixed width (the header gives it its own column), so it does not move when a segment is missing
 *  for another account or the window changes size. `mode` is the current mode, which on Engine, Settings and Assistants is the mode you came from. */
export function ModeSwitch({ mode, modes, choose }: { mode: Mode; modes: readonly Mode[]; choose: (mode: Mode) => void }) {
  const t = useT();
  const index = Math.max(0, modes.indexOf(mode));
  return (
    <div className="mode-switch" role="group" aria-label={t('shell.mode.label')} data-mode-count={modes.length} data-current={mode}
      style={{ '--mode-count': modes.length, '--mode-index': index } as CSSProperties}>
      <span className="mode-track" aria-hidden="true" />
      {modes.map((m) => (
        <button key={m} type="button" data-mode={m} aria-pressed={m === mode} onClick={() => choose(m)}>
          {modeLabel(t, m)}
        </button>
      ))}
    </div>
  );
}
