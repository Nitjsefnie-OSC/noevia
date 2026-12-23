// Novie's computer, live, to watch (A40, release 1). `#/workspace/novie-computer`, for the one account the server names. The picture never takes a click or a key:
// it has no pointer events, so a tap lands on the frame around it, which says so.
import { useEffect, useRef, useState, type CSSProperties } from 'react';
import { ZoomIn, ZoomOut } from 'lucide-react';
import { Button } from '../components/ui/button';
import { StatusDot } from '../components/StatusDot';
import { watchScreen, type NoPicture, type ScreenState, type ScreenTools } from '../data/novie-screen';
import { useT } from '../i18n';
import { formatTime } from '../i18n/format';
import { MenuButton } from '../shell/MenuButton';
import '../i18n/shell';
import './novie-computer.css';

const OFF_TITLE = { silent: 'shell.novieComputer.silent', refused: 'shell.novieComputer.refused', busy: 'shell.novieComputer.busy', lost: 'shell.novieComputer.lost' } as const satisfies Record<NoPicture, string>;
const TIP_MS = 1800;

export function NovieComputer({ tools }: { tools?: ScreenTools }) {
  const t = useT();
  const picture = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<ScreenState>({ at: 'connecting' });
  const [size, setSize] = useState({ width: 16, height: 10 });
  const [near, setNear] = useState(false);
  const [small, setSmall] = useState(true);
  const room = useRef<HTMLDivElement>(null);
  const [tip, setTip] = useState(0);

  useEffect(() => {
    if (!picture.current) return undefined;
    return watchScreen(picture.current, (next) => {
      setState(next);
      if (next.at === 'live') setSize({ width: next.width, height: next.height });
    }, tools);
  }, [tools]);
  // Nearer makes sense only while the picture is drawn smaller than it is.
  useEffect(() => {
    const el = room.current;
    if (!el || typeof ResizeObserver === 'undefined') return undefined;
    const look = new ResizeObserver(() => setSmall(Math.min(el.clientWidth / size.width, el.clientHeight / size.height) < 0.95));
    look.observe(el);
    return () => look.disconnect();
  }, [size]);
  useEffect(() => {
    if (!tip) return undefined;
    const timer = window.setTimeout(() => setTip(0), TIP_MS);
    return () => window.clearTimeout(timer);
  }, [tip]);

  const live = state.at === 'live';
  const still = !live && !!state.still;
  const line = live ? t('shell.novieComputer.live')
    : state.at === 'off' ? t('shell.novieComputer.since', { time: formatTime(state.since) })
      : t('shell.novieComputer.connecting');
  const shape = { '--screen-w': size.width, '--screen-h': size.height } as CSSProperties;

  return (
    <section className="her-screen" data-novie-computer={state.at} aria-labelledby="her-screen-title">
      <header className="her-screen-head">
        <MenuButton />
        <div className="min-w-0 flex-1">
          <h1 id="her-screen-title" className="truncate">Novie&#39;s computer</h1>
          <p role="status" className="her-screen-line"><span aria-hidden className="contents"><StatusDot state={live ? 'connected' : state.at === 'off' ? 'waiting' : 'idle'} /></span>{line}</p>
        </div>
        {live && (small || near) && (
          <Button variant="secondary" size="sm" className="her-screen-zoom" aria-pressed={near} onClick={() => setNear(!near)}>
            {near ? <ZoomOut /> : <ZoomIn />} {t(near ? 'shell.novieComputer.showAll' : 'shell.novieComputer.zoomIn')}
          </Button>
        )}
      </header>
      <div ref={room} className="her-screen-room" style={shape}>
        <div className="her-screen-frame" data-near={near && live ? '' : undefined} onClick={() => { if (live) setTip(Date.now()); }}>
          {/* The finger belongs to her screen here, never to the phone's menu. The canvas inside takes no touches, so this says it for it. */}
          <div className="her-screen-scroll" data-own-swipe="" tabIndex={near && live ? 0 : undefined} role="img" aria-label={t('shell.novieComputer.picture')}>
            <div ref={picture} className="her-screen-picture" data-seen={live || still ? '' : undefined} data-old={still ? state.at : undefined} />
          </div>
          {!live && (
            <div className="her-screen-off" data-over={still ? '' : undefined}>
              {state.at === 'connecting' && !still && <span>{t('shell.novieComputer.connecting')}</span>}
              {state.at === 'off' && <><b>{t(OFF_TITLE[state.why])}</b><span>{t('shell.novieComputer.retrying')}</span></>}
            </div>
          )}
          <span className="her-screen-tip" aria-live="polite" data-shown={tip && live ? '' : undefined}>{tip && live ? t('shell.novieComputer.onlyWatching') : ''}</span>
        </div>
      </div>
    </section>
  );
}
