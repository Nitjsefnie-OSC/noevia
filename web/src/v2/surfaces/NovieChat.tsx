// The Agents tab as a plain chat with Novie (`#/agents` for the one account whose switch is on). Her answers go through the chat's own safe renderer; what
// she asks to run is shown as plain text, by this app, from the real command.
import { memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import { ArrowDown, ArrowUp, FileText, KeyRound, Plus, RotateCw, Square, X } from 'lucide-react';
import { ApprovalCard, ApproveButton, DenyButton } from '../components/ApprovalCard';
import { NoeviaMark } from '../components/NoeviaMark';
import { StatusDot } from '../components/StatusDot';
import { Button } from '../components/ui/button';
import { Textarea } from '../components/ui/textarea';
import { SessionContext } from '../data/session';
import { useIsMobile } from '../lib/use-mobile';
import { useNovieTab, type Card, type Code, type Failed, type Line, type NovieState, type NovieTab, type Shown, type Waiting } from '../data/novie-tab';
import { MOST_FILES, type Attached, type FileWhy } from '../data/novie-files';
import { SurfaceLayout } from '../shell/SurfaceLayout';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { composerKeyAction, useAccountPreferences } from '../../shared/user-preferences';
import { showDirectionControls } from '../../shared/visible-controls';
import { useT } from '../i18n';
import { formatClock, formatDay, formatLongDay } from '../i18n/format';
import '../i18n/common';
import '../i18n/novie';
import './novie-chat.css';

const WHY = {
  bad_request: 'novie.why.wrong', door_failed: 'novie.why.wrong', not_found: 'novie.why.wrong', already_sent: 'novie.why.wrong', too_large: 'novie.why.tooLarge', locked: 'novie.why.locked',
  touch_refused: 'novie.why.refused', challenge_over: 'novie.why.late', approval_over: 'novie.why.over', too_many: 'novie.why.tooMany', away: 'novie.why.away', lost: 'novie.why.lost',
  update: 'novie.why.update', cancelled: 'novie.why.cancelled', full: 'novie.why.full', unfinished: 'novie.why.filesAgain', no_passkey: 'novie.why.noPasskey',
} as const satisfies Record<Code, string>;
const FAILED = { kept: 'novie.failed.kept', back: 'novie.failed.back', silent: 'novie.failed.silent', away: 'novie.failed.away', gone: 'novie.failed.gone', model: 'novie.failed.model', too_long: 'novie.failed.tooLong', door: 'novie.failed', failed: 'novie.failed' } as const satisfies Record<Failed, string>;
const FILE_WHY = {
  too_large: 'novie.file.tooLarge', empty: 'novie.file.empty', heic: 'novie.file.heic', no_room: 'novie.file.noRoom', no_folder: 'novie.file.noFolder', file_broken: 'novie.file.broken',
  locked: 'novie.why.locked', lost: 'novie.file.lost', too_old: 'novie.file.tooOld', wrong: 'novie.why.wrong',
} as const satisfies Record<FileWhy, string>;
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
    : state.live && !state.live.asleepUntil ? t('novie.answering')
    : state.mood === 'asleep' && state.wakes ? t(isMobile ? 'novie.asleepShort' : 'novie.asleepUntil', { time: formatClock(new Date(state.wakes)) })
    : upTo(state.doing, t) ?? t('novie.here');
  const dot = at === 'open' && state.mood !== 'away' ? (state.mood === 'asleep' || state.live?.lost ? 'idle' : state.card ? 'waiting' : state.live ? 'running' : 'connected') : 'idle';
  const how = <><span aria-hidden className="contents"><StatusDot state={dot} /></span>{line}</>;
  return (
    <SurfaceLayout bare ownHeading title={isMobile ? <span className="nt-bar"><b>Novie</b><small>{how}</small></span> : 'Novie'}>
      <section className="nt" data-novie-tab={at} data-asks={state.card ? '' : undefined} aria-label="Novie">
        {isMobile ? <h1 className="sr-only">Novie</h1> : <header className="nt-head"><NoeviaMark className="size-5" /><h1>Novie</h1><p>{how}</p></header>}
        <p role="status" className="sr-only">{line}</p>
        {at === 'checking' ? null
          : at === 'locked' ? <Locked state={state} tab={tab} />
          : at === 'unreachable' ? <Unreachable why={state.why ?? 'lost'} tab={tab} />
          : <Talk state={state} tab={tab} name={user?.displayName || user?.username || ''} />}
      </section>
    </SurfaceLayout>
  );
}

/** Her own words where she gives them; the numbers only both together. Otherwise no more than her door says. */
function upTo(doing: NovieState['doing'], t: ReturnType<typeof useT>): string | null {
  if (!doing) return null;
  if (doing.words) return doing.done !== null && doing.of !== null ? t('novie.doing.counted', { words: doing.words, done: doing.done, of: doing.of }) : doing.words;
  return doing.kind === 'elsewhere' ? t('novie.doing.elsewhere') : doing.kind === 'own' ? t('novie.doing.own') : null;
}

function Middle({ title, children }: { title: string; children: ReactNode }) {
  return <div className="nt-middle"><NoeviaMark className="size-10" /><h2>{title}</h2>{children}</div>;
}

/** One button. The sentence about a finger asked for out of nowhere is there until he has unlocked once. */
function Locked({ state, tab }: { state: NovieState; tab: NovieTab }) {
  const t = useT();
  const [first] = useState(() => !tab.heard());
  return (
    <div className="nt-scroll">
      <Middle title={t('novie.lock.title')}>
        <p>{t('novie.lock.body')}</p>
        {first && <p className="nt-heard" data-novie-first="">{t('novie.lock.first')}</p>}
        <Button type="button" variant="brand" className="pointer-coarse:min-h-touch" data-novie-unlock="" disabled={state.unlocking} onClick={() => void tab.unlock()}>
          <KeyRound aria-hidden /> {t(state.unlocking ? 'novie.lock.waiting' : 'novie.lock.button')}
        </Button>
        <p role="alert" className="nt-why">{state.unlockWhy ? t(WHY[state.unlockWhy]) : ''}</p>
        {state.draft.trim() && <p className="nt-kept">{t('novie.lock.kept')}</p>}
        {state.card && <Ask key={state.card.request} card={state.card} state={state} tab={tab} locked />}
        {state.live?.run && <Button type="button" variant="secondary" className="pointer-coarse:min-h-touch" disabled={state.live.stopping} onClick={() => void tab.stop()}><Square aria-hidden className="fill-current" /> {t(state.live.stopping ? 'novie.stopping' : 'novie.stop')}</Button>}
      </Middle>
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
  const height = useRef<number | null>(null);
  const asked = useRef<string | null>(null);
  const followed = useRef(state.sent);
  const top = useRef(0);
  const { lines, live, card, waiting, sent } = state;
  const lastWaiting = waiting[waiting.length - 1]?.id;
  const days = useMemo(() => lines.map((_, i) => dayBefore(lines, i)), [lines]);
  const gone = useCallback((picture: string) => tab.pictureGone(picture), [tab]);
  const last = lines[lines.length - 1];
  const newest = last?.id;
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
  // Follows her words while he is at the end; never pulls him down when he has scrolled up, and never past a question to its end (it must be read there).
  useLayoutEffect(() => {
    const el = scroll.current;
    if (!el) return;
    if (height.current !== null) { el.scrollTop += el.scrollHeight - height.current; height.current = null; return; }
    if (card) { // once for each question: he may be reading its end
      const ask = asked.current === card.request ? null : el.querySelector<HTMLElement>('[data-novie-ask]');
      asked.current = card.request;
      followed.current = sent; // what he sends now waits below; he stays with her question
      if (ask && atEnd.current) { el.scrollTop = Math.min(ask.offsetTop - 24, el.scrollHeight); atEnd.current = false; }
      return;
    }
    const justSent = followed.current !== sent;
    followed.current = sent;
    if (atEnd.current || justSent) { el.scrollTop = el.scrollHeight; atEnd.current = true; }
  }, [newest, last, live, card, sent]);
  useLayoutEffect(lookBelow, [lookBelow, newest, live, card, lastWaiting]);
  const goBelow = () => {
    const el = scroll.current;
    if (!el) return;
    const ask = below === 'question' ? el.querySelector<HTMLElement>('[data-novie-ask]') : null;
    el.scrollTo({ top: ask ? ask.offsetTop - 24 : el.scrollHeight, behavior: window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
  };
  const older = () => { height.current = scroll.current?.scrollHeight ?? null; void tab.loadOlder(); };

  return (
    <>
      <div ref={scroll} className="nt-scroll" tabIndex={-1} onScroll={(e) => { const el = e.currentTarget; atEnd.current = stillBelow(el) < 48; lookBelow(); }}>
        <div className="nt-col">
          {state.older && <Button type="button" variant="ghost" size="sm" className="nt-older pointer-coarse:min-h-touch" disabled={state.loadingOlder} onClick={older}>{t('novie.older')}</Button>}
          {!lines.length && !live && <Hello name={name} />}
          {lines.map((l, i) => <Said key={l.id} line={l} day={days[i] ?? null} gone={gone} />)}
          {live && (
            <article className="nt-her" data-novie-live="" aria-busy="true">
              <Name />
              {live.aside && <p className="nt-aside">{live.aside}</p>}
              {live.text && <div dir="auto" className="break-words text-prose text-fg nv-streaming-prose"><MarkdownPreview text={live.text} autolink /></div>}
              <Doing state={state} />
            </article>
          )}
          {card && <Ask key={card.request} card={card} state={state} tab={tab} scroller={scroll} />}
          {state.more > 0 && <p className="nt-over nt-more-wait" data-novie-more-wait="">{t.plural('novie.waits.more', state.more)}</p>}
          {waiting.map((w, i) => <Waits key={w.id} it={w} first={i === 0 && !state.more} tab={tab} />)}
        </div>
      </div>
      <div className="nt-below">
        {below && <button type="button" data-novie-below={below} onClick={goBelow}><ArrowDown aria-hidden className="size-4" /> {t(below === 'question' ? 'novie.newQuestion' : 'novie.new')}</button>}
      </div>
      <Box state={state} tab={tab} />
    </>
  );
}

const Name = ({ at }: { at?: string }) => <p className="nt-name"><NoeviaMark className="size-4" /><b>Novie</b>{at && <time dateTime={at}>{formatClock(new Date(at))}</time>}</p>;

/** The first time, and whenever there is nothing here: her own hello. */
function Hello({ name }: { name: string }) {
  const t = useT();
  return (
    <article className="nt-her" data-novie-hello="">
      <Name />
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
    : live.asleepUntil ? t(live.began ? 'novie.goesOnAt' : live.began === null ? 'novie.foundAsleep' : 'novie.keptUntil', { time: formatClock(new Date(live.asleepUntil)) })
    : state.card ? t('novie.waitsForYou')
    : live.tool ? t('novie.uses', { name: live.tool.replaceAll('_', ' ') })
    : live.run && !live.attached ? t('novie.stillAnswering')
    : live.text ? '' : live.run ? t('novie.thinking') : t('novie.sending');
  return words ? <p className="nt-doing">{!live.asleepUntil && !live.lost && !state.card && <i aria-hidden />}{words}</p> : null;
}

/** A message of his that she hasn't read yet: which one comes next, and a way to take it back. */
function Waits({ it, first, tab }: { it: Waiting; first: boolean; tab: NovieTab }) {
  const t = useT();
  return (
    <div className="nt-waits" data-novie-waits={it.run ? 'there' : 'going'}>
      {it.text && <div dir="auto" className="msg-u forced-outline whitespace-pre-wrap break-words">{it.text}</div>}
      <Went files={it.files} previews={it.previews} />
      <p className="nt-over">
        <span>{t(it.taking ? 'novie.waits.taking' : !it.run ? 'novie.sending' : first ? 'novie.waits.next' : 'novie.waits.then')}</span>
        {it.cut && <span>{t('novie.cut')}</span>}
        {it.run && !it.cut && <button type="button" data-novie-take-back="" disabled={it.taking} aria-label={t('novie.waits.takeBackThis', { text: (it.text || it.files.join(', ')).slice(0, 60) })} onClick={() => void tab.takeBack(it.id)}>{t('novie.waits.takeBack')}</button>}
      </p>
    </div>
  );
}

const dayBefore = (lines: Line[], i: number): string | null => {
  const line = lines[i]!;
  if (line.kind !== 'said') return null;
  const at = new Date(line.at), day = formatDay(at), words = formatLongDay(at, at.getFullYear() !== new Date().getFullYear());
  for (let j = i - 1; j >= 0; j -= 1) { const l = lines[j]!; if (l.kind === 'said') return formatDay(new Date(l.at)) === day ? null : words; }
  return words;
};

/** What went with his message: names, and small pictures of his own until the history has the real ones. */
function Went({ files, previews }: { files: string[]; previews: string[] }) {
  const t = useT();
  if (!files.length && !previews.length) return null;
  return (
    <div className="nt-went" data-novie-went="">
      {previews.map((src, i) => <img key={i} src={src} alt={t('novie.picture.his')} />)}
      {files.map((name, i) => <span key={i} className="nt-file"><FileText aria-hidden className="size-4" /><bdi>{showDirectionControls(name)}</bdi></span>)}
    </div>
  );
}

/** Pictures by the id her door gave them, from this app's own address. One that can't be fetched is said to have been there. */
function Pictures({ shown, his = false, gone }: { shown: Shown[]; his?: boolean; gone: (picture: string) => void }) {
  if (!shown.length) return null;
  return <div className={his ? 'nt-went' : 'nt-pictures'}>{shown.map((p) => <OnePicture key={p.picture} picture={p.picture} his={his} gone={gone} />)}</div>;
}
function OnePicture({ picture, his, gone }: { picture: string; his: boolean; gone: (picture: string) => void }) {
  const t = useT();
  const [failed, setFailed] = useState(false);
  const src = `/api/novie-tab/picture?picture=${encodeURIComponent(picture)}`;
  if (failed) return <p className="nt-over" data-novie-picture="gone">{t('novie.picture.gone')}</p>;
  return (
    <a href={src} target="_blank" rel="noreferrer" data-novie-picture="">
      <img src={src} loading="lazy" decoding="async" alt={t(his ? 'novie.picture.his' : 'novie.picture.hers')} onError={() => { setFailed(true); gone(picture); }} />
    </a>
  );
}

/** Drawn once: a long talk is not drawn again for every letter he types or every piece of her answer. */
const Said = memo(function Said({ line, day, gone }: { line: Line; day: string | null; gone: (picture: string) => void }) {
  const t = useT();
  if (line.kind === 'answered') return <p className="nt-over" data-novie-answered={line.outcome}>{t(OUTCOME[line.outcome])}</p>;
  const unseen = line.pictures - line.shown.length;
  const more = [line.cut && t('novie.cut'), unseen > 0 && t.plural('novie.pictures', unseen)].filter(Boolean).join(' ');
  return (
    <>
      {day && <p className="nt-day">{day}</p>}
      {line.who === 'him'
        ? (
          <>
            {line.text && <div dir="auto" data-novie-him="" className="msg-u forced-outline whitespace-pre-wrap break-words">{line.text}</div>}
            <Went files={line.files} previews={line.previews ?? []} />
            <Pictures shown={line.shown} his gone={gone} />
          </>
        )
        : (
          <article className="nt-her" data-novie-said={line.result ?? 'completed'}>
            <Name at={line.at} />
            {line.text && <div dir="auto" className="break-words text-prose text-fg"><MarkdownPreview text={line.text} autolink /></div>}
            <Pictures shown={line.shown} gone={gone} />
            {line.result === 'stopped' && <p className="nt-over">{t('novie.stopped')}</p>}
            {line.result === 'failed' && <p className="nt-over" role="alert" data-novie-failed={line.why}>{t(FAILED[line.why ?? 'failed'])}</p>}
          </article>
        )}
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

/** The message box. While she answers there is Stop, and Send beside it as soon as he writes: what he sends then waits for her. */
function Box({ state, tab }: { state: NovieState; tab: NovieTab }) {
  const t = useT();
  const { sendKey } = useAccountPreferences();
  const { draft, live, note, files } = state;
  const picker = useRef<HTMLInputElement>(null);
  const [tooMany, setTooMany] = useState(false);
  const add = (chosen: File[]) => { if (chosen.length) setTooMany(!tab.files.add(chosen)); };
  const ready = files.every((f) => f.id !== null);
  const something = !!draft.trim() || files.length > 0;
  const minutes = note?.retryAfter ? Math.max(1, Math.ceil(note.retryAfter / 60)) : 0;
  return (
    <div className="nt-box">
      <p role="alert" className="nt-note" data-novie-note={note?.code}>{note && <>{t(WHY[note.code])} {minutes > 0 && note.code === 'too_many' && t.plural('novie.why.inMinutes', minutes)} {note.cameBack && t('novie.why.kept')}</>}</p>
      {state.takesFiles && files.length > 0 && (
        <ul className="nt-files" aria-label={t('novie.file.list')}>
          {files.map((f) => <OneFile key={f.key} file={f} tab={tab} />)}
        </ul>
      )}
      {tooMany && <p role="alert" className="nt-note">{t('novie.file.tooMany', { count: MOST_FILES })}</p>}
      <form className="composer forced-outline" onSubmit={(e) => { e.preventDefault(); void tab.send(); }}>
        {state.takesFiles && (
          <>
            <input ref={picker} type="file" multiple hidden data-novie-files="" aria-label={t('novie.file.add')} onChange={(e) => { const chosen = Array.from(e.target.files ?? []); e.target.value = ''; add(chosen); }} />
            <button type="button" className="nt-plus" data-novie-plus="" aria-label={t('novie.file.add')} disabled={files.length >= MOST_FILES} onClick={() => picker.current?.click()}><Plus aria-hidden className="size-5" /></button>
          </>
        )}
        <Textarea
          rows={1} autoComplete="off" value={draft} placeholder={t('novie.box.placeholder')} aria-label={t('novie.box.placeholder')} data-novie-box=""
          className="max-h-96 max-md:max-h-composer-mobile max-md:overflow-y-auto px-0.5"
          onChange={(e) => tab.type(e.target.value)}
          onPaste={(e) => { const pasted = Array.from(e.clipboardData?.files ?? []); if (state.takesFiles && pasted.length) { e.preventDefault(); add(pasted); } }}
          onKeyDown={(e) => {
            if (composerKeyAction({ key: e.key, shiftKey: e.shiftKey, metaKey: e.metaKey, ctrlKey: e.ctrlKey, isComposing: e.nativeEvent.isComposing }, sendKey) !== 'send') return;
            e.preventDefault();
            void tab.send();
          }}
        />
        <div className="comp-row">
          <span className="flex-1" />
          {live && !live.lost && <button type="button" className="send stop" data-novie-stop="" aria-label={t(live.stopping ? 'novie.stopping' : 'novie.stop')} disabled={!live.run || live.stopping} onClick={() => void tab.stop()}><Square className="i s fill-current" strokeWidth={2} /></button>}
          {(!live || live.lost || something) && <button type="submit" className="send" data-novie-send="" aria-label={t('common.send')} disabled={!something || !ready}><ArrowUp className="i s" /></button>}
        </div>
      </form>
    </div>
  );
}

/** One file on its way: how far it is, why it didn't go, and a way to leave it out. */
function OneFile({ file, tab }: { file: Attached; tab: NovieTab }) {
  const t = useT();
  const percent = Math.round(file.part * 100);
  return (
    <li className="nt-file" data-novie-file={file.why ?? (file.id ? 'there' : 'going')}>
      {file.preview ? <img src={file.preview} alt="" /> : <FileText aria-hidden className="size-5" />}
      <span className="nt-file-name"><bdi>{showDirectionControls(file.name)}</bdi>
        <small role={file.why ? 'alert' : undefined}>{file.why ? t(FILE_WHY[file.why]) : file.id ? t('novie.file.there') : t('novie.file.going', { percent })}</small>
        {!file.id && !file.why && <progress max={100} value={percent} aria-label={file.name} />}
      </span>
      {file.why && !['heic', 'empty', 'too_large', 'too_old'].includes(file.why) && <button type="button" aria-label={t('novie.file.retry', { name: file.name })} onClick={() => tab.files.retry(file.key)}><RotateCw aria-hidden className="size-4" /></button>}
      <button type="button" data-novie-file-remove="" aria-label={t('novie.file.remove', { name: file.name })} onClick={() => tab.files.remove(file.key)}><X aria-hidden className="size-4" /></button>
    </li>
  );
}
