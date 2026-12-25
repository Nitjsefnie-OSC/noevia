// Noevia's start page where it is Novie's (`#/agents`): the talk with her, and nothing before it. Her answers go through the chat's own safe renderer; what
// she asks to run is shown as plain text, by this app, from the real command.
import { Fragment, memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode, type RefObject } from 'react';
import { ArrowDown, ArrowUp, KeyRound, Mic, Square, X } from 'lucide-react';
import { ApprovalCard, ApproveButton, DenyButton } from '../components/ApprovalCard';
import { Button } from '../components/ui/button';
import { Textarea } from '../components/ui/textarea';
import { useFeature } from '../data/features';
import { Hearing, putIn, type HearDeps, type HearWhy } from '../data/hearing';
import { SessionContext } from '../data/session';
import { useHeldPlace } from '../lib/held-place';
import { LONGEST_S } from '../lib/plain-sound';
import { useIsMobile } from '../lib/use-mobile';
import { tooLongForNow, useNovieTab, type Card, type Code, type Failed, type Line, type NovieState, type NovieTab, type Waiting } from '../data/novie-tab';
import { AgentStopSection } from '../shell/Rail';
import { SurfaceLayout } from '../shell/SurfaceLayout';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { composerKeyAction, useAccountPreferences } from '../../shared/user-preferences';
import { showDirectionControls } from '../../shared/visible-controls';
import { activeLocale, useT } from '../i18n';
import { formatDay, formatLongDay, formatTime } from '../i18n/format';
import '../i18n/common';
import '../i18n/novie';
import './novie-chat.css';

const WHY = {
  bad_request: 'novie.why.wrong', door_failed: 'novie.why.wrong', not_found: 'novie.why.wrong', already_sent: 'novie.why.wrong', too_large: 'novie.why.tooLarge', locked: 'novie.why.locked',
  touch_refused: 'novie.why.refused', challenge_over: 'novie.why.late', approval_over: 'novie.why.over', too_many: 'novie.why.tooMany', away: 'novie.why.away', lost: 'novie.why.lost',
  update: 'novie.why.update', cancelled: 'novie.why.cancelled', no_passkey: 'novie.why.noPasskey', not_now: 'novie.why.cancelled', full: 'novie.why.full', not_read: 'novie.why.notRead',
} as const satisfies Record<Code, string>;
const FAILED = { kept: 'novie.failed.kept', back: 'novie.failed.back', silent: 'novie.failed.silent', away: 'novie.failed.away', gone: 'novie.failed.gone', model: 'novie.failed.model', too_long: 'novie.failed.tooLong', door: 'novie.failed', failed: 'novie.failed' } as const satisfies Record<Failed, string>;
const HEAR_WHY = {
  refused: 'novie.hear.refused', not_ready: 'novie.hear.notReady', reload: 'novie.hear.reload', none: 'novie.hear.none', in_use: 'novie.hear.inUse', cannot: 'novie.hear.cannot', nothing: 'novie.hear.nothing', too_long: 'novie.hear.tooLong',
  busy: 'novie.hear.busy', no_room: 'novie.hear.noRoom', away: 'novie.hear.away', broken: 'novie.hear.broken',
} as const satisfies Record<HearWhy, string>;
const TOLD = { going: 'novie.sending', step: 'novie.told.step', thought: 'novie.told.thought', read: 'novie.told.read', next: 'novie.told.next', asking: 'novie.told.asking' } as const;
const OUTCOME = { once: 'novie.over.once', deny: 'novie.over.deny', expired: 'novie.over.expired', stopped: 'novie.over.stopped' } as const;

export function NovieChat({ tab: given }: { tab?: NovieTab }) {
  const t = useT();
  const user = useContext(SessionContext)?.user;
  const [state, tab] = useNovieTab(user?.id ?? '', given);
  const isMobile = useIsMobile();
  const { at } = state;
  const line = at === 'locked' ? t('novie.locked') : at === 'checking' ? t('novie.checking')
    : at === 'unreachable' || state.mood === 'away' ? t('novie.away')
    : state.live?.lost ? t('novie.noLine') : state.card ? t('novie.waitsForYou')
    : state.live && !state.live.run && !state.live.asleepUntil ? t('novie.sending')
    : state.live && !state.live.asleepUntil ? t('novie.answering')
    : state.mood === 'asleep' && state.wakes ? t('novie.asleepShort', { time: formatTime(new Date(state.wakes)) })
    : state.mood === 'asleep' ? t('novie.asleep') : t('novie.here');
  // Locked, the page says it itself.
  const how = at === 'locked' ? null : <small>{line}</small>;
  return (
    <SurfaceLayout bare ownHeading calm title={isMobile ? <span className="nt-bar"><b>Novie</b>{how}</span> : 'Novie'}>
      <section className="nt" data-novie-tab={at} data-asks={state.card ? '' : undefined} aria-label="Novie">
        {isMobile ? <h1 className="sr-only">Novie</h1> : <header className="nt-bar"><h1>Novie</h1>{how}</header>}
        {/* The quiet place under her name. */}
        <div className="nt-sky" aria-hidden />
        <p role="status" className="sr-only">{line}</p>
        {at === 'checking' ? null
          : at === 'locked' ? <Locked state={state} tab={tab} />
          : at === 'unreachable' ? <Unreachable why={state.why ?? 'lost'} tab={tab} />
          : <Talk state={state} tab={tab} name={user?.displayName || user?.username || ''} />}
      </section>
    </SurfaceLayout>
  );
}

function Middle({ title, children }: { title?: string; children: ReactNode }) {
  return <div className="nt-middle">{title && <h2>{title}</h2>}{children}</div>;
}

/** One button. The sentence about a finger asked for out of nowhere is there until he has unlocked once. */
function Locked({ state, tab }: { state: NovieState; tab: NovieTab }) {
  const t = useT();
  const [first] = useState(() => !tab.heard());
  return (
    <div className="nt-scroll">
      <Middle>
        <p role="status" className="nt-one">{t(state.unlocking ? 'novie.lock.now' : 'novie.lock.body')}</p>
        {first && <p className="nt-heard" data-novie-first="">{t(tab.asks === 'opening' ? 'novie.lock.firstOpening' : 'novie.lock.first')}</p>}
        <Button type="button" variant="brand" className="pointer-coarse:min-h-touch" data-novie-unlock="" disabled={state.unlocking} onClick={() => void tab.unlock()}>
          <KeyRound aria-hidden /> {t(state.unlocking ? 'novie.lock.waiting' : 'novie.lock.button')}
        </Button>
        <p role="alert" className="nt-why">{state.unlockWhy ? t(WHY[state.unlockWhy]) : ''}</p>
        {state.draft.trim() && <p className="nt-kept">{t('novie.lock.kept')}</p>}
        {state.card && <Ask key={state.card.request} card={state.card} state={state} tab={tab} locked />}
        {state.live?.run && <Button type="button" variant="secondary" className="pointer-coarse:min-h-touch" disabled={state.live.stopping} onClick={() => void tab.stop()}><Square aria-hidden className="fill-current" /> {t(state.live.stopping ? 'novie.stopping' : 'novie.stop')}</Button>}
      </Middle>
      {/* While she is locked there is no menu; what stops the old tasks needs no unlock. */}
      <div className="nt-stop"><AgentStopSection collapsed={false} /></div>
    </div>
  );
}

function Unreachable({ why, tab }: { why: Code; tab: NovieTab }) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  return (
    <div className="nt-scroll">
      <Middle title={t(why === 'update' ? 'novie.reach.updateTitle' : 'novie.reach.title')}>
        <p role="alert">{t(why === 'update' ? 'novie.why.update' : why === 'too_many' ? 'novie.why.tooMany' : why === 'lost' || why === 'away' ? 'novie.reach.body' : 'novie.why.wrong')}</p>
        <Button type="button" variant="secondary" className="pointer-coarse:min-h-touch" data-novie-retry="" disabled={busy} onClick={() => { setBusy(true); void tab.open().finally(() => setBusy(false)); }}>{t('common.tryAgain')}</Button>
      </Middle>
    </div>
  );
}

/** How much of the page is still below. */
const stillBelow = (el: HTMLElement) => el.scrollHeight - el.scrollTop - el.clientHeight;

function Talk({ state, tab, name }: { state: NovieState; tab: NovieTab; name: string }) {
  const t = useT();
  const scroll = useRef<HTMLDivElement>(null);
  const atEnd = useRef(true);
  const asked = useRef<string | null>(null);
  const followed = useRef(state.sent);
  const top = useRef(0);
  const { lines, live, card, waiting, sent, told } = state;
  const lastWaiting = waiting[waiting.length - 1]?.id;
  const days = useMemo(() => lines.map((_, i) => whenBefore(lines, i)), [lines]);
  const last = lines[lines.length - 1];
  const newest = last?.id;
  /** Asleep before she has begun with it: it is kept for her. (Found again, nobody knows whether she had: Doing says it.) */
  const asleep = live && !live.lost && live.began === false ? live.asleepUntil : null;
  // Something new, or a question of hers, that is not in view: said so above the box, with a way there.
  const [below, setBelow] = useState<'question' | 'new' | null>(null);
  const fresh = useRef(false);
  const words = live?.text;
  const started = useRef(false);
  const lookBelow = useCallback(() => {
    const el = scroll.current;
    if (!el) return;
    // Also without a scroll: an answered question goes and leaves the page shorter.
    if (stillBelow(el) < 48) atEnd.current = true;
    if (atEnd.current) fresh.current = false;
    top.current = el.scrollTop;
    const ask = el.querySelector('[data-novie-ask]')?.getBoundingClientRect(), view = el.getBoundingClientRect();
    const hidden = !!ask && (ask.top > view.bottom - 48 || ask.bottom < view.top + 48);
    setBelow(hidden ? 'question' : fresh.current ? 'new' : null);
  }, []);
  // He has moved up and the browser has not said so yet: her next word must not take him back.
  useLayoutEffect(() => {
    const el = scroll.current;
    if (el && el.scrollTop < top.current - 1 && stillBelow(el) >= 48) atEnd.current = false;
  });
  // Before the next one, which may move the page: what counts is where he was when it came.
  useLayoutEffect(() => {
    if (started.current && !atEnd.current) fresh.current = true;
    started.current = true;
  }, [newest, words]);
  const { remember, keep } = useHeldPlace(scroll);
  // Follows her words while he is at the end; never pulls him down when he has scrolled up, and never past a question to its end (it must be read there).
  useLayoutEffect(() => {
    const el = scroll.current;
    if (!el) return;
    if (card) { // once for each question: he may be reading its end
      const ask = asked.current === card.request ? null : el.querySelector<HTMLElement>('[data-novie-ask]');
      asked.current = card.request;
      if (ask && atEnd.current) { el.scrollTop = Math.min(ask.offsetTop - 24, el.scrollHeight); atEnd.current = false; remember(); }
      return;
    }
    const justSent = followed.current !== sent;
    followed.current = sent;
    if (atEnd.current || justSent) { el.scrollTop = el.scrollHeight; atEnd.current = true; }
  }, [newest, last, live, card, sent, waiting.length, remember]); // the list above the box takes room from the talk
  useLayoutEffect(lookBelow, [lookBelow, newest, live, card, lastWaiting]);
  // Further up, whatever is drawn leaves in its place what he reads.
  const asks = useRef(false);
  asks.current = !!card;
  const touched = useRef(-Infinity);
  const touch = (e: { target: EventTarget }) => { if (e.target instanceof Element && e.target.closest('button, summary')) touched.current = performance.now(); };
  const loads = useRef(false);
  const room = useRef(0);
  const stay = useCallback(() => {
    const el = scroll.current;
    if (!el) return;
    // The keyboard of a phone, or a box that grows, takes room from the talk: Safari sends no resize of the window for it. Its end stays in view, her question's too.
    const less = el.clientHeight !== room.current;
    room.current = el.clientHeight;
    if (atEnd.current && less) el.scrollTop = el.scrollHeight;
    // What he opens or folds himself at the end moves nothing.
    else if (atEnd.current && performance.now() - touched.current < 1000) atEnd.current = stillBelow(el) < 48;
    else if (atEnd.current && !asks.current) el.scrollTop = el.scrollHeight;
    else if (!atEnd.current) keep();
    lookBelow();
    remember();
  }, [keep, remember, lookBelow]);
  useLayoutEffect(() => { if (!atEnd.current || loads.current) keep(); else remember(); top.current = scroll.current?.scrollTop ?? 0; });
  // And what is ready later: a picture, a font, long Markdown.
  useEffect(() => {
    const el = scroll.current;
    if (!el?.firstElementChild || typeof ResizeObserver === 'undefined') return undefined;
    const watch = new ResizeObserver(stay);
    watch.observe(el); watch.observe(el.firstElementChild);
    return () => watch.disconnect();
  }, [stay]);
  const goBelow = () => {
    const el = scroll.current;
    if (!el) return;
    const ask = below === 'question' ? el.querySelector<HTMLElement>('[data-novie-ask]') : null;
    el.scrollTo({ top: ask ? ask.offsetTop - 24 : el.scrollHeight, behavior: window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
  };
  const older = async () => {
    remember();
    loads.current = true;
    await tab.loadOlder();
    loads.current = false;
    // A short talk stands at its top and its end at once. Now there is more above, and he is no longer at the end only because all of it fits.
    if (scroll.current) atEnd.current = stillBelow(scroll.current) < 48;
  };

  return (
    <>
      <div ref={scroll} className="nt-scroll" tabIndex={-1} onPointerDownCapture={touch} onKeyDownCapture={touch} onScroll={(e) => { const el = e.currentTarget; atEnd.current = stillBelow(el) < 48; lookBelow(); remember(); }}>
        <div className="nt-col">
          {state.older && <Button type="button" variant="ghost" size="sm" className="nt-older pointer-coarse:min-h-touch" disabled={state.loadingOlder} onClick={() => void older()}>{t('novie.older')}</Button>}
          {!lines.length && !live && <Hello name={name} />}
          {lines.map((l, i) => <Said key={l.id} line={l} when={days[i] ?? null} next={isNext(l) && lines.slice(i + 1).every(isNext)} />)}
          {asleep && last?.kind === 'said' && last.who === 'him' && <p className="nt-under" data-novie-kept="">{t('novie.keptUntil', { time: formatTime(new Date(asleep)) })}</p>}
          {live?.began && last?.kind === 'said' && last.who === 'him' && <p className="nt-under" data-novie-seen="">{t('novie.seen')}</p>}
          {live && !asleep && (
            <article aria-label="Novie" className="nt-her" data-novie-live="" data-line="live" aria-busy="true">
              {live.aside && <p className="nt-aside">{live.aside}</p>}
              {live.text && <div dir="auto" className="break-words text-prose text-fg nv-streaming-prose"><MarkdownPreview text={live.text} autolink /></div>}
              <Doing state={state} />
            </article>
          )}
          {told.map((h) => (
            <Fragment key={h.id}>
              <div dir="auto" data-novie-told={h.how} className="msg-u forced-outline whitespace-pre-wrap break-words">{h.text}</div>
              <p className="nt-under" role="status">{t(TOLD[h.how === 'read' && !h.used && live?.stopping ? 'next' : h.how])}{h.cut && ` ${t('novie.cut')}`}</p>
            </Fragment>
          ))}
          {card && <Ask key={card.request} card={card} state={state} tab={tab} scroller={scroll} />}
        </div>
      </div>
      <div className="nt-below">
        {below && <button type="button" data-novie-below={below} onClick={goBelow}><ArrowDown aria-hidden className="size-4" /> {t(below === 'question' ? 'novie.newQuestion' : 'novie.new')}</button>}
      </div>
      <Queue state={state} tab={tab} />
      <Box state={state} tab={tab} />
    </>
  );
}

/** Nothing has been said yet. The page says so itself: words that she didn't say are not put in her mouth. */
function Hello({ name }: { name: string }) {
  const t = useT();
  return (
    <article className="nt-her" data-novie-hello="">
      <h2 className="font-display font-display-greeting nt-hello">{name ? t('novie.hello.title', { name }) : t('novie.hello.titleNoName')}</h2>
      <p className="text-prose text-fg">{t('novie.hello.body')}</p>
    </article>
  );
}

/** What she is doing while there are no new words. */
function Doing({ state }: { state: NovieState }) {
  const t = useT();
  const live = state.live!;
  const words = live.stopping ? t('novie.stopping')
    : live.lost ? t('novie.lostAnswer')
    : live.asleepUntil ? t(live.began ? 'novie.goesOnAt' : 'novie.foundAsleep', { time: formatTime(new Date(live.asleepUntil)) })
    : state.card ? t('novie.waitsForYou')
    : live.tool ? t('novie.uses', { name: live.tool.replaceAll('_', ' ') })
    : live.run && !live.attached ? t('novie.stillAnswering')
    : live.text ? '' : live.run ? t('novie.thinking') : t('novie.sending');
  return words ? <p className="nt-doing">{!live.asleepUntil && !live.lost && !state.card && <i aria-hidden />}{words}</p> : null;
}

/** What waits for her, above the box: in its order, with what becomes of it after Stop, and each can be changed or taken back. */
function Queue({ state, tab }: { state: NovieState; tab: NovieTab }) {
  const t = useT();
  const { waiting, more, tookBack } = state;
  if (!waiting.length && !more && !tookBack) return null;
  return (
    <section className="nt-queue" data-novie-queue="" aria-label={t('novie.waits.label')}>
      {(waiting.length > 0 || more > 0) && <p className="nt-over" data-novie-after-stop="">{t('novie.waits.head')}</p>}
      {more > 0 && <p className="nt-over" data-novie-more-wait="">{t.plural('novie.waits.more', more)}</p>}
      {waiting.length > 0 && <ol>{waiting.map((w, i) => <Waits key={w.id} it={w} first={i === 0 && !more} tab={tab} />)}</ol>}
      {tookBack && <p role="status" className="nt-over" data-novie-took-back=""><span>{t('novie.waits.taken')}</span> <button type="button" onClick={() => tab.putBack()}>{t('novie.waits.toBox')}</button></p>}
    </section>
  );
}
function Waits({ it, first, tab }: { it: Waiting; first: boolean; tab: NovieTab }) {
  const t = useT();
  const text = it.text.slice(0, 60);
  return (
    <li data-novie-waits={it.run ? 'there' : 'going'}>
      <div dir="auto" className="nt-queued">{it.text}</div>
      <p className="nt-over">
        <span>{t(it.taking ? 'novie.waits.taking' : !it.run ? 'novie.sending' : first ? 'novie.waits.next' : 'novie.waits.then')}</span>
        {it.cut && <span>{t('novie.cut')}</span>}
        {it.run && !it.cut && !it.taking && (
          <>
            <button type="button" data-novie-change="" aria-label={t('novie.waits.changeThis', { text })} onClick={() => { void tab.takeBack(it.id); document.querySelector<HTMLTextAreaElement>('[data-novie-box]')?.focus(); }}>{t('novie.waits.change')}</button>
            <button type="button" data-novie-take-back="" aria-label={t('novie.waits.takeBackThis', { text })} onClick={() => void tab.takeBack(it.id, false)}>{t('novie.waits.takeBack')}</button>
          </>
        )}
      </p>
    </li>
  );
}

const isNext = (l: Line): boolean => l.kind === 'said' && !!l.next;
const PAUSE = 30 * 60_000;
/** "Yesterday, 7:50 PM", where a new day or a longer pause begins. */
function whenBefore(lines: Line[], i: number): string | null {
  const line = lines[i]!;
  if (line.kind !== 'said') return null;
  const before = lines.slice(0, i).reverse().find((l) => l.kind === 'said');
  const at = new Date(line.at);
  if (before && formatDay(new Date(before.at)) === formatDay(at) && at.getTime() - Date.parse(before.at) < PAUSE) return null;
  const midnight = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  const ago = Math.round((midnight(new Date()) - midnight(at)) / 86_400_000);
  const day = ago === 0 || ago === 1 ? new Intl.RelativeTimeFormat(activeLocale(), { numeric: 'auto' }).format(-ago, 'day') : formatLongDay(at, at.getFullYear() !== new Date().getFullYear());
  return `${day[0]!.toLocaleUpperCase(activeLocale())}${day.slice(1)}, ${formatTime(at)}`;
}

/** Drawn once: a long talk is not drawn again for every letter he types or every piece of her answer. */
const Said = memo(function Said({ line, when, next }: { line: Line; when: string | null; /** Nothing has been said since, so she still has it for his next message. */ next: boolean }) {
  const t = useT();
  if (line.kind === 'answered') return <p className="nt-over" data-novie-answered={line.outcome}>{t(OUTCOME[line.outcome])}</p>;
  const more = [line.cut && t('novie.cut'), line.pictures > 0 && t.plural('novie.pictures', line.pictures)].filter(Boolean).join(' ');
  return (
    <>
      {when && <p className="nt-day"><time dateTime={line.at}>{when}</time></p>}
      {line.who === 'him'
        ? <div dir="auto" data-novie-him="" data-line={line.id} className="msg-u forced-outline whitespace-pre-wrap break-words">{line.text}</div>
        : (
          <article aria-label="Novie" className="nt-her" data-line={line.id} data-novie-said={line.result ?? 'completed'}>
            {line.text && <div dir="auto" className="break-words text-prose text-fg"><MarkdownPreview text={line.text} autolink /></div>}
            {line.result === 'stopped' && <p className="nt-over">{t('novie.stopped')}</p>}
            {line.result === 'failed' && <p className="nt-over" role="alert" data-novie-failed={line.why}>{t(FAILED[line.why ?? 'failed'])}</p>}
          </article>
        )}
      {next && <p className="nt-under" role="status" data-novie-next="">{t(TOLD.next)}</p>}
      {more && <p className="nt-over">{more}</p>}
    </>
  );
});

/**
 * Her question. The command is plain text and whole, empty lines too; "Allow once" works only after its end was in view, and a line says that it goes on. The
 * two buttons stay in sight meanwhile, so "Deny" is always one press away.
 */
function Ask({ card, state, tab, scroller, locked = false }: { card: Card; state: NovieState; tab: NovieTab; scroller?: RefObject<HTMLDivElement | null>; locked?: boolean }) {
  const t = useT();
  const end = useRef<HTMLSpanElement>(null);
  const foot = useRef<HTMLDivElement>(null);
  const [seen, setSeen] = useState(false);
  const [left, setLeft] = useState(() => Math.max(0, state.cardEnds - Date.now()));
  const may = card.choices.includes('once');
  useEffect(() => {
    const timer = window.setInterval(() => setLeft(Math.max(0, state.cardEnds - Date.now())), 500);
    return () => window.clearInterval(timer);
  }, [state.cardEnds]);
  useEffect(() => {
    if (!end.current || typeof IntersectionObserver === 'undefined') return undefined;
    // What lies under the row of buttons is not in view yet.
    const under = Math.ceil(foot.current?.getBoundingClientRect().height ?? 0);
    const look = new IntersectionObserver((found) => { if (found.some((f) => f.isIntersecting)) setSeen(true); }, { root: scroller?.current ?? null, rootMargin: `0px 0px -${under}px 0px` });
    look.observe(end.current);
    return () => look.disconnect();
  }, [scroller]);
  const over = left === 0;
  const command = showDirectionControls(card.command);
  const count = card.command.split('\n').length;
  const toEnd = useCallback(() => {
    const calm = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
    end.current?.scrollIntoView({ block: 'center', behavior: calm ? 'auto' : 'smooth' });
  }, []);
  const minutes = `${Math.floor(Math.ceil(left / 1000) / 60)}:${String(Math.ceil(left / 1000) % 60).padStart(2, '0')}`;
  return (
    <ApprovalCard as="section" data-novie-ask={card.request} aria-label={t('novie.ask.label')} title={t('novie.ask.title')} className="nt-ask">
      {card.reason && <p className="nt-reason">{t('novie.ask.why')} <bdi>{showDirectionControls(card.reason)}</bdi></p>}
      {card.command && <pre aria-label={t('novie.ask.command')} tabIndex={0} className="nt-command">{command}</pre>}
      {!may && <p className="nt-reason">{t('novie.ask.unreadable')}</p>}
      <span ref={end} data-novie-end="" aria-hidden className="nt-end" />
      <div ref={foot} className="nt-foot">
        {may && !seen && (
          <button type="button" className="nt-more" data-novie-more="" onClick={toEnd}><ArrowDown aria-hidden className="size-4" /> {t.plural('novie.ask.goesOn', count)}</button>
        )}
        <div className="nt-acts">
          {may && !locked && <ApproveButton data-novie-allow="" disabled={!seen || over || state.cardBusy} title={seen ? undefined : t('novie.ask.readFirst')} onClick={() => void tab.allow()}>{t('novie.ask.allow')}</ApproveButton>}
          <DenyButton data-novie-deny="" disabled={over || state.cardBusy} onClick={() => void tab.deny()}>{t('novie.ask.deny')}</DenyButton>
          <span className="nt-left" role="timer" aria-live="off">{over ? t('novie.ask.over') : t('novie.ask.left', { time: minutes })}</span>
        </div>
        <p role="alert" className="nt-why">{state.cardWhy ? t(state.cardWhy === 'cancelled' ? 'novie.ask.cancelled' : WHY[state.cardWhy]) : ''}</p>
      </div>
    </ApprovalCard>
  );
}

/** Speaking into the box, while this page is in view and unlocked. What was said goes where the cursor is. */
function useHearing(tab: NovieTab, box: RefObject<HTMLTextAreaElement | null>, deps?: HearDeps) {
  const [hearing] = useState(() => new Hearing((sound, signal) => tab.writeDown(sound, signal), (heard) => {
    if (tab.snapshot().at !== 'open') return;
    const { draft } = tab.snapshot();
    const el = box.current;
    // The cursor stays where it was when the box is left. A box nobody has been in yet has none: then it goes to the end.
    const own = el && el.value === draft && (document.activeElement === el || el.selectionEnd > 0);
    const { text, end } = putIn(draft, own ? el.selectionStart : draft.length, own ? el.selectionEnd : draft.length, heard);
    tab.type(text);
    // A keyboard goes on from there. On a phone nothing is focused, or its keyboard would cover what he wants to read.
    if (el && window.matchMedia?.('(pointer: fine)').matches) requestAnimationFrame(() => { el.focus(); el.setSelectionRange(end, end); });
  }, deps));
  const state = useSyncExternalStore(hearing.subscribe, hearing.snapshot, hearing.snapshot);
  useEffect(() => {
    const hidden = () => { if (document.visibilityState === 'hidden') hearing.hidden(); };
    const gone = () => hearing.cancel();
    document.addEventListener('visibilitychange', hidden);
    window.addEventListener('pagehide', gone);
    // Also when the chat locks and at a sign-out: this box goes away then.
    return () => { document.removeEventListener('visibilitychange', hidden); window.removeEventListener('pagehide', gone); hearing.cancel(); };
  }, [hearing]);
  return { hearing, ...state };
}

const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;

/** The message box. While she answers there is Stop, and Send beside it as soon as he writes: what he sends then waits for her. Otherwise, while it is empty, the button is the microphone. */
export function Box({ state, tab, deps }: { state: NovieState; tab: NovieTab; /** For tests: a made-up microphone. */ deps?: HearDeps }) {
  const t = useT();
  const { sendKey } = useAccountPreferences();
  const { draft, live, note } = state;
  // On a computer the box is ready to write in; on a phone that would push the keyboard into view.
  const box = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    if (window.matchMedia?.('(hover: hover) and (pointer: fine)').matches && (!document.activeElement || document.activeElement === document.body)) box.current?.focus({ preventScroll: true });
  }, []);
  // She is at something: what he sends now waits until she is done, and the button says so.
  const waits = !!live && !live.lost && !!draft.trim();
  // Or he tells her now, and she reads it after the step she is at. Only where her door can, and not while she sleeps.
  const now = waits && state.steers && !!live.run && !live.stopping && !live.asleepUntil;
  const long = now && tooLongForNow(draft);
  const minutes = note?.retryAfter ? Math.max(1, Math.ceil(note.retryAfter / 60)) : 0;
  const { hearing, at, seconds, why } = useHearing(tab, box, deps);
  const mayHear = useFeature('novieHears').on || !!deps;
  // Her answer has begun: its Stop needs the button.
  const answering = !!live && !live.lost;
  useEffect(() => { if (answering) hearing.hidden(); }, [answering, hearing]);
  const listening = at === 'listening';
  // From the first moment there is a line that says so, and a way out beside it.
  const doing = at === 'off' ? '' : t(listening ? 'novie.hear.listening' : at === 'asking' ? 'novie.hear.asking' : 'novie.hear.writing');
  const speak = mayHear && !answering && (listening || !draft.trim());
  return (
    <div className="nt-box" data-novie-hears={at}>
      <p role="alert" className="nt-note" data-novie-note={note?.code}>{note && <>{t(WHY[note.code])} {minutes > 0 && note.code === 'too_many' && t.plural('novie.why.inMinutes', minutes)} {note.cameBack && t('novie.why.kept')} {note.cut && t('novie.cut')}</>}</p>
      {long && <p role="status" className="nt-note" data-novie-long="">{t('novie.send.long')}</p>}
      {mayHear && (
        <>
          <p role="alert" className="nt-note" data-novie-hear-why={why ?? undefined}>{why && t(HEAR_WHY[why])}</p>
          {why === 'reload' && <Button type="button" variant="secondary" size="sm" className="nt-reload pointer-coarse:min-h-touch" onClick={() => window.location.reload()}>{t('novie.hear.reloadNow')}</Button>}
          <p role="status" className="sr-only">{doing}</p>
          {doing && (
            <div className="nt-hear">
              <span aria-hidden>{listening && <i />}{doing}</span>
              {listening && <span role="timer" aria-live="off">{t('novie.hear.time', { time: clock(seconds), max: clock(LONGEST_S) })}</span>}
              <Button type="button" variant="ghost" size="sm" className="pointer-coarse:min-h-touch" data-novie-hear-cancel="" onClick={() => hearing.cancel()}><X aria-hidden /> {t('common.cancel')}</Button>
            </div>
          )}
        </>
      )}
      <form className="composer forced-outline" data-novie-composer={waits ? 'waits' : undefined} onSubmit={(e) => { e.preventDefault(); void tab.send(); }} onKeyDown={(e) => { if (e.key === 'Escape' && at !== 'off') { e.preventDefault(); hearing.cancel(); } }}>
        <Textarea
          ref={box}
          rows={1} autoComplete="off" value={draft} placeholder={t('novie.box.placeholder')} aria-label={t('novie.box.placeholder')} data-novie-box=""
          className="max-h-96 max-md:max-h-composer-mobile max-md:overflow-y-auto px-0.5"
          onChange={(e) => tab.type(e.target.value)}
          onKeyDown={(e) => {
            if (composerKeyAction({ key: e.key, shiftKey: e.shiftKey, metaKey: e.metaKey, ctrlKey: e.ctrlKey, isComposing: e.nativeEvent.isComposing }, sendKey) !== 'send') return;
            e.preventDefault();
            void tab.send();
          }}
        />
        <div className="comp-row">
          {/* One group: what she may do and how long she thinks get their places before it (feat/novie-choices). */}
          <div className="nt-acts">
          {live && !live.lost && <button type="button" className="send stop" data-novie-stop="" aria-label={t(live.stopping ? 'novie.stopping' : 'novie.stop')} disabled={!live.run || live.stopping} onClick={() => void tab.stop()}><Square className="i s fill-current" strokeWidth={2} /></button>}
          {now && !long && <button type="button" className="nt-send-now" data-novie-tell="" onClick={() => void tab.tellNow()}>{t('novie.send.now')}</button>}
          {waits ? <button type="submit" className="nt-send-later" data-novie-send="later">{t('novie.send.later')}</button>
            : speak
              ? (
                <button type="button" className="send stop" data-novie-speak={at} aria-label={t(listening ? 'novie.hear.stop' : 'novie.hear.start')} title={t(listening ? 'novie.hear.stop' : 'novie.hear.start')}
                  disabled={at === 'asking' || at === 'writing'} onClick={() => void (listening ? hearing.finish() : hearing.start())}>
                  {listening ? <Square className="i s fill-current" strokeWidth={2} aria-hidden /> : <Mic className="i s" aria-hidden />}
                </button>
              )
              : !answering && <button type="submit" className="send" data-novie-send="" aria-label={t('common.send')} disabled={!draft.trim()}><ArrowUp className="i s" /></button>}
          </div>
        </div>
      </form>
    </div>
  );
}
