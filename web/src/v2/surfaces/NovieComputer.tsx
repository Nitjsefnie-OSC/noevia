// Novie's computer, live (A40). `#/workspace/novie-computer`, for the one account the server names. Watching: the picture never takes a click or a key, a tap only says so.
// "Take over" asks for his passkey; her computer checks it and lets him in (data/novie-hand.ts). Then the picture is hers no longer but his to use, until he gives it
// back, five minutes pass without a touch, or the line breaks. The page only shows what it is told: it holds no clock of its own that would count.
import { useCallback, useEffect, useRef, useState, type CSSProperties } from 'react';
import { ClipboardPaste, Keyboard, Maximize2, Minimize2, ZoomIn, ZoomOut } from 'lucide-react';
import { Button } from '../components/ui/button';
import { safeLocal } from '../../shared/safe-storage';
import { StatusDot } from '../components/StatusDot';
import { useFeature } from '../data/features';
import { PASTE_MAX, takeOver, type Hand, type HandEnd, type HandState, type HandTools } from '../data/novie-hand';
import { watchScreen, type NoPicture, type ScreenState, type ScreenTools, type Watching } from '../data/novie-screen';
import { useT } from '../i18n';
import { formatTime } from '../i18n/format';
import { MenuButton } from '../shell/MenuButton';
import '../i18n/shell';
import { TypeHere } from './NovieKeyboard';
import { useHerFingers } from './use-her-fingers';
import './novie-computer.css';

const OFF_TITLE = { silent: 'shell.novieComputer.silent', refused: 'shell.novieComputer.refused', busy: 'shell.novieComputer.busy', lost: 'shell.novieComputer.lost' } as const satisfies Record<NoPicture, string>;
const END_NOTE = {
  idle: 'shell.novieComputer.endIdle', longest: 'shell.novieComputer.endLongest', elsewhere: 'shell.novieComputer.endElsewhere', lost: 'shell.novieComputer.endLost',
  diary: 'shell.novieComputer.endDiary', passkey: 'shell.novieComputer.endPasskey', unable: 'shell.novieComputer.endUnable',
} as const satisfies Record<NonNullable<HandEnd>, string>;
type Note = (typeof END_NOTE)[keyof typeof END_NOTE] | 'shell.novieComputer.fingers' | 'shell.novieComputer.pasteLong' | 'shell.novieComputer.pasteNo';
const TIP_MS = 1800;
const HERS: HandState = { at: 'hers', why: null };
const fingers = () => window.matchMedia?.('(pointer: coarse)').matches === true;
/** One line about pinching and holding, the first time on this device. */
const HINT_KEY = 'noevia.v2.her-screen-hint';
const HINT_MS = 12_000;
const firstTime = () => { if (safeLocal.get(HINT_KEY)) return false; safeLocal.set(HINT_KEY, '1'); return true; };

export function NovieComputer({ tools, handTools }: { tools?: ScreenTools; handTools?: HandTools }) {
  const t = useT();
  const canTakeOver = useFeature('workspaceNovieHand').on;
  const picture = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<ScreenState>({ at: 'connecting' });
  const [size, setSize] = useState({ width: 16, height: 10 });
  const [touch] = useState(fingers);
  const [near, setNear] = useState(false);
  const [full, setFull] = useState(false);
  const [small, setSmall] = useState(true);
  const room = useRef<HTMLDivElement>(null);
  const [tip, setTip] = useState(0);
  const [who, setWho] = useState<HandState>(HERS);
  const [note, setNote] = useState<Note | null>(null);
  const [typing, setTyping] = useState(false);
  const screen = useRef<Watching | null>(null);
  const hand = useRef<Hand | null>(null);
  const seeing = useRef(false);
  const holds = useRef(false); // he has it, and hasn't pressed "Give back"
  const main = useRef<HTMLButtonElement>(null);
  const keys = useRef<HTMLTextAreaElement>(null);
  const mine = who.at === 'mine';
  const { frame, picture: part, mark, drop } = useHerFingers({
    on: touch, room, size, typing, may: () => holds.current && seeing.current, send: (m) => hand.current?.touch(m), tapped: () => { if (seeing.current && !holds.current) setTip(Date.now()); },
  });

  useEffect(() => {
    if (!picture.current) return undefined;
    const watching = watchScreen(picture.current, (next) => {
      if (next.at !== 'live') drop(); // first let go, then stop sending
      seeing.current = next.at === 'live';
      hand.current?.sees(seeing.current);
      setState(next);
      if (next.at === 'live') setSize((was) => (was.width === next.width && was.height === next.height ? was : { width: next.width, height: next.height }));
    }, tools);
    screen.current = watching;
    return () => { drop(); holds.current = false; hand.current?.stop(); hand.current = null; screen.current = null; watching.stop(); };
  }, [tools, drop]);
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
  useEffect(() => {
    screen.current?.grip(mine ? { touch: (m) => hand.current?.touch(m), near: near && !touch, fingers: touch } : null);
  }, [mine, near, touch]);
  useEffect(() => { if (mine && !touch) screen.current?.focus(); }, [mine, touch]);
  useEffect(() => {
    if (note !== 'shell.novieComputer.fingers') return undefined;
    const timer = window.setTimeout(() => setNote(null), HINT_MS);
    return () => window.clearTimeout(timer);
  }, [note]);

  const take = () => {
    setNote(null);
    setTip(0);
    let had = false;
    hand.current?.stop();
    hand.current = takeOver((next) => {
      if (next.at === 'mine' && !had) { had = true; holds.current = true; if (touch && firstTime()) setNote('shell.novieComputer.fingers'); }
      if (next.at === 'hers') { drop(); holds.current = false; }
      setWho(next);
      if (next.at !== 'hers') return;
      hand.current = null;
      setTyping(false);
      setNote(next.why && END_NOTE[next.why]);
    }, handTools);
    hand.current.sees(seeing.current);
  };
  const giveBack = () => { drop(); holds.current = false; hand.current?.giveBack(); };
  const paste = async () => {
    if (!seeing.current) return;
    let text: string;
    try { text = await navigator.clipboard.readText(); } catch { setNote('shell.novieComputer.pasteNo'); return; }
    if ([...text].length > PASTE_MAX) { setNote('shell.novieComputer.pasteLong'); return; }
    setNote(null);
    if (text) hand.current?.text(text);
    if (!touch) screen.current?.focus();
  };
  const type = useCallback((text: string) => hand.current?.text(text), []);
  const tap = useCallback((sym: number) => hand.current?.tap(sym), []);

  const live = state.at === 'live';
  const still = !live && !!state.still;
  const line = who.at === 'mine' && (live || who.backIn !== null) ? (who.backIn === null ? t('shell.novieComputer.mine') : t('shell.novieComputer.backSoon', { seconds: who.backIn }))
    : live ? t('shell.novieComputer.live')
      : state.at === 'off' ? t('shell.novieComputer.since', { time: formatTime(state.since) })
        : t('shell.novieComputer.connecting');
  const hint = note === 'shell.novieComputer.fingers';
  const short = touch && live && who.at === 'mine' && (full || typing || (hint && who.backIn === null)) ? (who.backIn === null ? t('shell.novieComputer.mineShort') : t('shell.novieComputer.soonShort', { seconds: who.backIn })) : null;
  const shape = { '--screen-w': size.width, '--screen-h': size.height } as CSSProperties;
  const soon = who.at === 'mine' && who.backIn !== null;
  const buttons = canTakeOver && (live || who.at !== 'hers');

  return (
    <section className="her-screen" data-novie-computer={state.at} data-has-it={who.at === 'hers' ? 'novie' : who.at} data-soon={soon ? '' : undefined} data-typing={typing ? '' : undefined}
      data-touch={touch ? '' : undefined} data-full={full ? '' : undefined} data-own-swipe={full ? '' : undefined} aria-labelledby="her-screen-title"
      onKeyDown={(e) => { if (full && !mine && e.key === 'Escape') setFull(false); }}>
      <header className="her-screen-head">
        <MenuButton />
        <div className="min-w-0 flex-1">
          <h1 id="her-screen-title" className="truncate">Novie&#39;s computer</h1>
          <p role="status" className="her-screen-line"><span aria-hidden className="contents"><StatusDot state={soon ? 'waiting' : live ? 'connected' : state.at === 'off' ? 'waiting' : 'idle'} /></span><span className="her-screen-long">{line}</span>{short && <span className="her-screen-short">{short}</span>}</p>
        </div>
        {touch && (
          <Button variant="secondary" size="sm" className="her-screen-zoom" aria-pressed={full} onPointerDown={(e) => { if (typing) e.preventDefault(); }} onClick={() => setFull(!full)}>
            {full ? <Minimize2 /> : <Maximize2 />} <span className="her-screen-word">{t(full ? 'shell.novieComputer.leaveFull' : 'shell.novieComputer.full')}</span>
          </Button>
        )}
        {!touch && live && (small || near) && (
          <Button variant="secondary" size="sm" className="her-screen-zoom" aria-pressed={near} onClick={() => setNear(!near)}>
            {near ? <ZoomOut /> : <ZoomIn />} <span className="her-screen-word">{t(near ? 'shell.novieComputer.showAll' : 'shell.novieComputer.zoomIn')}</span>
          </Button>
        )}
      </header>
      <div ref={room} className="her-screen-room" style={shape} data-own-swipe="">
        <div className="her-screen-frame" style={frame} data-near={near && live ? '' : undefined} data-mine={mine ? '' : undefined} onClick={() => { if (live && !mine) setTip(Date.now()); }}
          // The picture takes every key, Tab too. This is the way out for somebody without a mouse.
          onKeyDownCapture={(e) => { if (mine && e.shiftKey && e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); main.current?.focus(); } }}>
          {/* The finger belongs to her screen here, never to the phone's menu. While watching, the canvas inside takes no touches, so this says it for it. */}
          <div className="her-screen-scroll" data-own-swipe="" tabIndex={near && live && !mine ? 0 : undefined} role={mine ? 'application' : 'img'} aria-label={t('shell.novieComputer.picture')}>
            <div ref={picture} className="her-screen-picture" style={part} data-seen={live || still ? '' : undefined} data-old={still ? state.at : undefined} />
          </div>
          {mark && <span key={mark.key} aria-hidden className="her-screen-mark" data-what={mark.what} style={mark.style} />}
          {!live && (
            <div className="her-screen-off" data-over={still ? '' : undefined}>
              {state.at === 'connecting' && (mine ? <b>{t('shell.novieComputer.connecting')}</b> : !still && <span>{t('shell.novieComputer.connecting')}</span>)}
              {state.at === 'off' && <><b>{t(OFF_TITLE[state.why])}</b><span>{t('shell.novieComputer.retrying')}</span></>}
              {mine && <span role="alert">{t('shell.novieComputer.notSent')}</span>}
            </div>
          )}
          {mine && <TypeHere ref={keys} blind={!live} type={type} tap={tap} onOpen={setTyping} />}
          <span className="her-screen-tip" aria-live="polite" data-shown={tip && live && !mine ? '' : undefined}>{tip && live && !mine ? t('shell.novieComputer.onlyWatching') : ''}</span>
        </div>
      </div>
      {buttons && (
        <div className="her-screen-act">
          <Button ref={main} variant={mine ? 'brand' : 'default'} className="her-screen-go" aria-disabled={who.at === 'asking' || undefined}
            onClick={() => { if (who.at === 'hers') take(); else if (mine) giveBack(); }}>
            {t(mine ? 'shell.novieComputer.giveBack' : who.at === 'asking' ? 'shell.novieComputer.asking' : 'shell.novieComputer.takeOver')}
          </Button>
          {mine && <>
            <Button variant="secondary" className="her-screen-touch" aria-pressed={typing} onPointerDown={(e) => e.preventDefault()} onClick={() => { if (typing) keys.current?.blur(); else keys.current?.focus(); }}><Keyboard /> <span className="her-screen-word">{t('shell.novieComputer.keyboard')}</span></Button>
            <Button variant="secondary" aria-disabled={!live || undefined} onPointerDown={(e) => { if (typing) e.preventDefault(); }} onClick={() => void paste()}><ClipboardPaste /> <span className="her-screen-word">{t('shell.novieComputer.paste')}</span></Button>
            <span className="her-screen-out">{t('shell.novieComputer.leavePicture')}</span>
          </>}
        </div>
      )}
      {buttons && <p className="her-screen-before">{t('shell.novieComputer.before')}</p>}
      <p aria-live="polite" className="her-screen-note">{note && !(typing && hint) && t(note)}</p>
    </section>
  );
}
