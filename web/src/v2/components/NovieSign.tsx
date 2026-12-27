import { useHer } from '../data/novie-mood';
import { useT } from '../i18n';
import '../i18n/shell';
import './novie-sign.css';

/** Her sign in the menus: a sun over an edge. Awake it is filled, asleep empty in her colour, and without colour while the app doesn't know. A dot beside it: she has written to
 *  him first, and he hasn't seen it. */
export function NovieSign() {
  const her = useHer(), mood = her.mood ?? 'unknown';
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.75} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" data-novie-sign={mood} className="novie-sign">
      {mood === 'awake' && <path d="M3.9 15.1A5.9 5.9 0 1 1 15.3 13.9Q9.4 13.2 3.9 15.1Z" className="novie-sun-lit" />}
      {mood !== 'awake' && <path d="M3.9 15.1A5.9 5.9 0 1 1 15.3 13.9" className="novie-sun" />}
      <path d="M1.8 19.8A18 18 0 0 1 22.2 19.8" />
      {her.wrote && <circle cx="19.6" cy="6" r="3.2" className="novie-wrote" data-novie-wrote="" />}
    </svg>
  );
}

/** The same for a screen reader, after her name. */
export function NovieSays() {
  const t = useT();
  const { mood, wrote } = useHer();
  const says = [mood && t(mood === 'awake' ? 'rail.hers.awake' : 'rail.hers.asleep'), wrote && t('rail.hers.wrote')].filter(Boolean);
  return says.length > 0 && <span className="sr-only">, {says.join(', ')}</span>;
}
