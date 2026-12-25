import { useEffect, useMemo, useRef } from 'react';
import { ChevronRight, ShieldAlert } from 'lucide-react';
import { useActiveTasks } from '../data/active-tasks';
import { oneAtATime, useWaiting, WAITING_MS, waitingFrom } from '../data/waiting';
import { actionName } from '../lib/code-tab-model';
import { useVisibleInterval } from '../lib/poll';
import { counted, known, type WaitingItem } from '../lib/waiting-model';
import { AGENT_MODE, CLASSIC_MODE, CODE_MODE, DIARY_MODE, useModeIntent, type ModeIntent } from '../shell/mode-intent';
import { useAgentLabel } from '../shell/ModeSwitch';
import { useNovieHome } from '../shell/novie-home';
import { parseHash } from '../shell/routes';
import { SurfaceLayout } from '../shell/SurfaceLayout';
import { useShell } from '../shell/shell-context';
import { showDirectionControls } from '../../shared/visible-controls';
import '../i18n/common';
import '../i18n/projects';
import '../i18n/shell';
import { useT } from '../i18n';
import { surfaceLabel } from '../i18n/labels';
import '../components/waiting.css';

const HOME: Record<ModeIntent, string> = { [AGENT_MODE]: '#/agents', [CLASSIC_MODE]: '#/chat', [CODE_MODE]: '#/code', [DIARY_MODE]: '#/diary' };

/** `#/waiting`: everything that waits for his answer, one row each. A row opens the original card, with all of its text; there is no answer here on purpose. */
export function WaitingSurface() {
  const t = useT();
  const { isMobile } = useShell();
  const { code, agents, codeCut, refresh } = useWaiting();
  // The agents' part is asked for by the shell (useWaitingFeed); the code tasks are asked for more often while this page is open.
  const { refresh: readCode } = useActiveTasks();
  useEffect(() => { void readCode(); }, [readCode]);
  useVisibleInterval(true, useMemo(() => oneAtATime(readCode), [readCode]), WAITING_MS.open);
  const mode = useModeIntent();
  const back = waitingFrom.get() || HOME[mode ?? CLASSIC_MODE];
  const came = parseHash(back);
  // Where the tab is Novie, its menu calls the agents' tasks "Earlier tasks". They are not hers, so this list never says that something of Novie's waits.
  const agentLabel = useAgentLabel();
  const hers = useNovieHome().on;
  const places = [{ name: surfaceLabel(t, 'code'), read: code }, { name: hers ? t('rail.hers.earlier') : surfaceLabel(t, 'agents'), read: agents }];
  const names = { code: places[0].name, agents: places[1].name };
  const items = [...code.items, ...agents.items];
  const sure = known(code) && known(agents);
  const now = counted(code).length + counted(agents).length;
  const loaded = code.loaded && agents.loaded;

  // The line he came by is gone, and so may be the row he was on: the focus goes to the page's name instead of nowhere.
  const heading = useRef<HTMLHeadingElement>(null);
  const keys = items.map((x) => x.key).join(' ');
  useEffect(() => { if (!document.activeElement || document.activeElement === document.body) heading.current?.focus({ preventScroll: true }); }, [keys]);

  const about = (x: WaitingItem) => [names[x.place], showDirectionControls(x.where), x.action ? actionName(x.action) : ''].filter(Boolean).join(' · ');
  return (
    <SurfaceLayout calm title={t('shell.nav.waiting')}
      back={isMobile ? { label: !came.known ? t('common.back') : came.surface === 'agents' ? t(agentLabel) : surfaceLabel(t, came.surface), onClick: () => { window.location.hash = back; } } : undefined}>
      <div className="waiting-page" data-waiting-page="">
        <h1 ref={heading} tabIndex={-1} className="sr-only">{t('shell.nav.waiting')}</h1>
        {!loaded && items.length === 0 && <p>{t('common.loading')}</p>}
        {places.map(({ name, read }) => (read.failed
          ? <div key={name} role="alert" className="waiting-failed">
              <p>{t('shell.waiting.failed', { place: name })}{read.items.length > 0 && ` ${t('shell.waiting.old')}`}</p>
              <button type="button" onClick={refresh}>{t('common.tryAgain')}</button>
            </div>
          : read.locked ? <p key={name} role="status">{t('shell.waiting.locked', { place: name })}</p> : null))}
        {items.length > 0 && (
          <ul className="waiting-list">
            {items.map((x) => (
              <li key={x.key}>
                <a href={x.hash} data-waiting-item={x.key}>
                  <ShieldAlert className="waiting-mark" strokeWidth={1.75} aria-hidden />
                  <span>
                    <span className="waiting-title" dir="auto">{x.title ? showDirectionControls(x.title) : t('projects.active.codeTask')}</span>
                    <span className="waiting-about">{about(x)}</span>
                  </span>
                  <ChevronRight className="waiting-go" strokeWidth={1.75} aria-hidden />
                </a>
              </li>
            ))}
          </ul>
        )}
        {loaded && sure && items.length === 0 && <p className="waiting-none">{t('shell.waiting.none', names)}</p>}
        {codeCut && !code.failed && !code.locked && (
          <p data-waiting-cut="">{now === 0 ? t('shell.waiting.unknown') : t.plural('shell.waiting.atLeast', now)}. {t('projects.active.showing', codeCut)}</p>
        )}
        {loaded && <p>{t('shell.waiting.only', names)}</p>}
      </div>
    </SurfaceLayout>
  );
}
