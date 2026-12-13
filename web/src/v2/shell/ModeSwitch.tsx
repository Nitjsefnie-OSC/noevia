import { useEffect, useRef, useState } from 'react';
import { useT } from '../i18n';
import { readPref, writePref } from '../lib/persist';
import { parseHash } from './routes';
import { getModeIntent, setModeIntent } from './mode-intent';
import './mode-switch.css';
import '../i18n/shell';

type Mode = 'agent' | 'classic';

/** The two mode names, for places that label a mode outside the switch (the phone More sheet). */
export const MODE_LABEL = { agent: 'shell.mode.agent', classic: 'shell.mode.classic' } as const;

/** A mode is a view of the current route. Only an explicit choice changes the next
 * start page. Return addresses stay in this tab and never enter preferences.
 * `settled` says whether `canOpen` is final: an administrator knows at once, a member only once the Agents probe has answered,
 * so a bare visit waits for it instead of landing on Chat once before the answer arrives. */
export function useStartMode(userId: string, canOpen: boolean, settled = true) {
  const key = 'startMode.' + userId;
  const [landing, setLanding] = useState(() =>
    !window.location.hash && readPref<Mode>(key, 'agent') !== 'classic');
  const last = useRef({
    agent: '#/agents',
    classic: '#/chat',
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
      // Engine counts for the mode it was opened in (Machines in Agent, Models in Classic).
      if (route.known) last.current[route.surface === 'agents' || (route.surface === 'engine' && getModeIntent() === 'agent') ? 'agent' : 'classic'] = hash;
    };
    remember();
    window.addEventListener('hashchange', remember);
    return () => window.removeEventListener('hashchange', remember);
  }, []);

  const choose = (mode: Mode) => {
    setModeIntent(mode);
    writePref(key, mode);
    window.location.hash = last.current[mode];
  };
  return { landing, choose, key };
}

export function ModeSwitch({ agent, choose }: { agent: boolean; choose: (mode: Mode) => void }) {
  const t = useT();
  return (
    <div className="mode-switch" role="group" aria-label={t('shell.mode.label')} data-agent={agent}>
      <span className="mode-track" aria-hidden="true" />
      <button type="button" data-mode="agent" aria-pressed={agent} onClick={() => choose('agent')}>
        {t(MODE_LABEL.agent)}
      </button>
      <button type="button" data-mode="classic" aria-pressed={!agent} onClick={() => choose('classic')}>
        {t(MODE_LABEL.classic)}
      </button>
    </div>
  );
}
