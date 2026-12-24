import { ChevronRight, ShieldAlert } from 'lucide-react';
import { useWaiting, waitingFrom } from '../data/waiting';
import { waitingLine } from '../lib/waiting-model';
import { useHash } from '../shell/routes';
import '../i18n/shell';
import { useT } from '../i18n';
import './waiting.css';

/** The line above every page while something waits for his answer. It only opens the list; nothing is asked or answered here, and nothing of a question is told. */
export function WaitingLine() {
  const t = useT();
  const { code, agents } = useWaiting();
  const says = waitingLine([code, agents], useHash());
  return (
    <div role="status" className="waiting-slot">
      {says !== null && (
        <a href="#/waiting" className="waiting-line" data-waiting-line={says} onClick={waitingFrom.note}>
          <ShieldAlert className="waiting-mark" strokeWidth={1.75} aria-hidden />
          <span>{says === 'unknown' ? t('shell.waiting.unknown') : t.plural('shell.waiting.line', says)}</span>
          <ChevronRight className="waiting-go" strokeWidth={1.75} aria-hidden />
        </a>
      )}
    </div>
  );
}
