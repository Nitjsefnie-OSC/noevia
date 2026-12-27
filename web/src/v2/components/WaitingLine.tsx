import { ChevronRight, ShieldAlert } from 'lucide-react';
import { useWaiting, waitingFrom } from '../data/waiting';
import { waitingLine } from '../lib/waiting-model';
import { useHash } from '../shell/routes';
import '../i18n/shell';
import { useT } from '../i18n';
import './waiting.css';

/** The line above every page while something waits for his answer. It only opens the list; nothing is asked or answered here, and nothing of a question is told.
 *  `codeListed`: Code's own list is on this screen and shows its tasks under "Waiting for you", other projects' in a line of their own. Then this line speaks only of the rest.
 *  `data-active-tasks`: a very small phone puts the line away while the keyboard is open (tokens.css, data-little-room). */
export function WaitingLine({ codeListed = false }: { codeListed?: boolean }) {
  const t = useT();
  const { code, agents } = useWaiting();
  const says = waitingLine(codeListed ? [agents] : [code, agents], useHash());
  const more = codeListed && code.items.length > 0;
  const words = says === null ? '' : says === 'unknown' ? t('shell.waiting.unknown') : t.plural(says.atLeast ? 'shell.waiting.atLeast' : more ? 'shell.waiting.more' : 'shell.waiting.line', says.n);
  return (
    <div role="status" data-active-tasks="" className="waiting-slot">
      {says !== null && (
        <a href="#/waiting" className="waiting-line" data-waiting-line={says === 'unknown' ? says : says.n} data-short={says === 'unknown' ? '?' : `${says.n}${says.atLeast ? '+' : ''}`} onClick={waitingFrom.note}>
          <ShieldAlert className="waiting-mark" strokeWidth={1.75} aria-hidden />
          <span>{words}</span>
          <ChevronRight className="waiting-go" strokeWidth={1.75} aria-hidden />
        </a>
      )}
    </div>
  );
}
