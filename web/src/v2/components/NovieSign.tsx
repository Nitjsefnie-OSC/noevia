import { useHer } from '../data/novie-mood';
import './novie-sign.css';

/** Her sign in the menus: a sun over an edge, filled while she is known to be awake, else an outline. The one place that decides how her entry stands out. */
export function NovieSign({ className }: { className?: string }) {
  const awake = useHer().mood === 'awake';
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.6} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" data-novie-sign={awake ? 'awake' : 'unknown'} className={`novie-sign ${className ?? ''}`}>
      <path d="M3.9 15.1A5.9 5.9 0 1 1 15.3 13.9" className="novie-sun" />
      {awake && <path d="M3.9 15.1A5.9 5.9 0 1 1 15.3 13.9Q9.4 13.2 3.9 15.1Z" className="novie-sun-lit" />}
      <path d="M1.8 19.8A18 18 0 0 1 22.2 19.8" />
    </svg>
  );
}
