// A further device for Novie (data/novie-keys.ts): on the new one the number, on one that opens her the card that asks for it, everywhere the notice that a key was added,
// and the list of what opens her. What a device calls itself comes from one that isn't let in yet: plain text, set apart from the page's own words.
import { useEffect, useId, useRef, useState, useSyncExternalStore } from 'react';
import { KeyRound, Plus } from 'lucide-react';
import { ApprovalCard, ApproveButton, DenyButton } from '../components/ApprovalCard';
import { Button } from '../components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { Input } from '../components/ui/input';
import type { Asking, KeysState, KeyWhy, Mine, NovieKeys } from '../data/novie-keys';
import { showDirectionControls } from '../../shared/visible-controls';
import '../i18n/common';
import '../i18n/novie';
import { useT } from '../i18n';
import { formatDay } from '../i18n/format';

export const useKeys = (keys: NovieKeys): KeysState => useSyncExternalStore(keys.subscribe, keys.snapshot, keys.snapshot);
type T = ReturnType<typeof useT>;
const TOUCH = 'pointer-coarse:min-h-touch';

/** Why this device wasn't added. */
function whyMine({ code, minutes }: KeyWhy, t: T): string {
  const says = t(code === 'busy' ? 'novie.add.why.busy' : code === 'key_known' ? 'novie.add.why.known' : code === 'keys_full' ? 'novie.add.why.full' : code === 'too_many' ? 'novie.add.why.locked'
    : code === 'cancelled' ? 'novie.add.why.cancelled' : code === 'no_passkey' ? 'novie.add.why.cannot' : code === 'touch_refused' ? 'novie.why.refused' : code === 'challenge_over' ? 'novie.why.late'
    : code === 'away' ? 'novie.why.away' : code === 'lost' ? 'novie.why.lost' : code === 'update' ? 'novie.why.update' : 'novie.why.wrong');
  return minutes ? `${says} ${t.plural('novie.why.inMinutes', minutes)}` : says;
}
/** Why the card's number or touch added nothing. */
function whyCard({ code, minutes, left }: KeyWhy, t: T): string {
  if (code === 'wrong_number') return left ? t.plural('novie.new.wrong', left) : t('novie.new.six');
  if (code === 'cancelled') return t('novie.new.nothing');
  if (code === 'not_found') return t('novie.new.gone');
  if (code === 'no_passkey') return t('novie.why.noPasskey');
  return whyMine({ code, minutes, left }, t);
}

/** On the lock screen of a device that doesn't open her. `offered`: unlocking came to nothing. */
export function AddThisDevice({ keys, offered }: { keys: NovieKeys; offered: boolean }) {
  const t = useT();
  const { can, mine, mineWhy } = useKeys(keys);
  const able = typeof window.PublicKeyCredential === 'function';
  useEffect(() => { if (offered && able) void keys.look(); }, [offered, able, keys]);
  const button = (again: boolean) => <Button type="button" variant="secondary" className={TOUCH} data-novie-add="" onClick={() => void keys.add()}><Plus aria-hidden /> {t(again ? 'common.tryAgain' : 'novie.add.button')}</Button>;
  if (mine?.how === 'waiting') return <Number mine={mine} keys={keys} />;
  if (mine) {
    return (
      <div className="nt-key" data-novie-adding={mine.how}>
        <p role="status">{t(mine.how === 'making' ? 'novie.add.making' : mine.how === 'added' ? 'novie.add.added' : mine.how === 'refused' ? 'novie.add.refused' : 'novie.add.over')}</p>
        {(mine.how === 'refused' || mine.how === 'over') && button(true)}
      </div>
    );
  }
  if (!able || !can || !(offered || mineWhy)) return null;
  return (
    <div className="nt-key" data-novie-adding="offered">
      {mineWhy ? <p role="alert" className="nt-why">{whyMine(mineWhy, t)}</p> : <p>{t('novie.add.about')}</p>}
      {button(false)}
    </div>
  );
}

const inGroups = (number: string) => `${number.slice(0, 3)} ${number.slice(3)}`;
function useLeft(ends: number): string {
  const [left, setLeft] = useState(() => Math.max(0, ends - Date.now()));
  useEffect(() => {
    const tick = () => setLeft(Math.max(0, ends - Date.now()));
    tick();
    const timer = window.setInterval(tick, 500);
    return () => window.clearInterval(timer);
  }, [ends]);
  const s = Math.ceil(left / 1000);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}
/** The number, large enough to read from one device to the other. */
function Number({ mine, keys }: { mine: Extract<Mine, { how: 'waiting' }>; keys: NovieKeys }) {
  const t = useT();
  const time = useLeft(mine.ends), title = useId();
  return (
    <section className="nt-adding" data-novie-adding="waiting" aria-labelledby={title}>
      <h2 id={title}>{t('novie.add.title')}</h2>
      <p className="nt-number" data-novie-number="" aria-hidden>{inGroups(mine.number)}</p>
      <p role="status" className="sr-only">{t('novie.add.said', { number: [...mine.number].join(' ') })}</p>
      <p>{t('novie.add.where')}</p>
      <p className="nt-left" role="timer" aria-live="off">{t('novie.add.left', { time })}</p>
      <Button type="button" variant="secondary" className={TOUCH} data-novie-add-stop="" onClick={() => keys.leave()}>{t('common.cancel')}</Button>
    </section>
  );
}

/** What a device calls itself. */
const Name = ({ name }: { name: string | null }) => { const t = useT(); return name ? <bdi className="nt-name">{showDirectionControls(name)}</bdi> : <>{t('novie.keys.noName')}</>; };

/** On a device that opens her, above the talk: a new one asks, how that ended, and that a key was added. */
export function NewDevice({ keys }: { keys: NovieKeys }) {
  const t = useT();
  const { asking, why, keys: held } = useKeys(keys), news = held?.list.filter((k) => !k.noted) ?? [];
  if (!asking && !why && !news.length) return null;
  return (
    <div className="nt-new-key">
      {asking ? <Card key={asking.ask} asking={asking} keys={keys} />
        : why && <section className="nt-told" data-novie-new-over=""><p role="alert">{whyCard(why, t)}</p><Button type="button" size="sm" variant="secondary" className={TOUCH} onClick={() => keys.leaveCard()}>{t('common.close')}</Button></section>}
      {news.length > 0 && (
        <section className="nt-told" data-novie-key-added="" role="status">
          <div>
            <p className="font-semibold">{t('novie.keys.added')}</p>
            {news.map((k) => <p key={k.ask}><Name name={k.name} />{k.at && <> · <time dateTime={k.at}>{formatDay(new Date(k.at))}</time></>}</p>)}
            <p className="nt-left">{t('novie.keys.notYou')}</p>
          </div>
          <Button type="button" size="sm" variant="secondary" className={TOUCH} data-novie-key-read="" onClick={() => void keys.noted()}>{t('novie.keys.read')}</Button>
        </section>
      )}
    </div>
  );
}

/** He types what the new device shows; nothing fills it in, and "No" is always one press. */
function Card({ asking, keys }: { asking: Asking; keys: NovieKeys }) {
  const t = useT();
  const { busy, why, typed } = useKeys(keys);
  // The device's own word for itself stands in the sentence as an element of its own, so it can't run on into it.
  const [before, after] = t('novie.new.key', { name: '\n' }).split('\n');
  const box = useRef<HTMLInputElement>(null), id = useId(), says = useId();
  // After a wrong number the box is ready for the next one. Not when the card has only moved: that would bring a phone's keyboard up again.
  const met = useRef(why);
  useEffect(() => { if (why !== met.current && why?.code === 'wrong_number' && why.left) box.current?.focus(); met.current = why; }, [why]);
  return (
    <ApprovalCard as="section" asks={asking.ask} data-novie-new-device="" aria-label={t('novie.new.title')} title={t('novie.new.title')}
      actions={(
        <>
          <ApproveButton data-novie-new-yes="" disabled={busy} onClick={() => void keys.confirm()}><KeyRound aria-hidden /> {t('novie.add.button')}</ApproveButton>
          <DenyButton data-novie-new-no="" disabled={busy} onClick={() => void keys.refuse()}>{t('novie.new.no')}</DenyButton>
        </>
      )}>
      <p data-novie-new-key="">{before}<Name name={asking.name} />{after} {t('novie.new.hand')}</p>
      <p data-novie-new-only="">{t('novie.new.only')}</p>
      {/* The button is there before a number is: one that came to life with the first digit would let a quick Enter after the last one go by, without a word (use-armed.ts).
          Enter presses the button itself, so its rules hold for it too: the end of the card was in view, and it stood still. */}
      <form className="nt-type" onSubmit={(e) => { e.preventDefault(); e.currentTarget.closest('[data-novie-new-device]')?.querySelector<HTMLButtonElement>('[data-novie-new-yes]')?.click(); }}>
        <label htmlFor={id}>{t('novie.new.number')}</label>
        <Input id={id} ref={box} value={typed} inputMode="numeric" autoComplete="off" autoCorrect="off" spellCheck={false} maxLength={9} data-novie-new-number="" className="nt-digits" aria-describedby={why ? says : undefined} aria-invalid={why?.code === 'wrong_number' || undefined}
          disabled={busy} onChange={(e) => keys.type(e.target.value)} />
        <p id={says} role="alert" className="nt-why">{why ? whyCard(why, t) : ''}</p>
      </form>
    </ApprovalCard>
  );
}

/** Everything that opens her, opened from her menu. */
export function HerKeys({ keys }: { keys: NovieKeys }) {
  const t = useT();
  const { keys: held, listed } = useKeys(keys);
  return (
    <Dialog open={listed && !!held} onOpenChange={keys.show}>
      {held && (
        <DialogContent data-novie-keys="">
          <DialogHeader>
            <DialogTitle>{t('novie.keys.title')}</DialogTitle>
            <DialogDescription>{t.plural('novie.keys.count', held.list.length)} {t('novie.keys.most', { most: held.most })}</DialogDescription>
          </DialogHeader>
          <ul className="nt-keys">
            {held.list.map((k, i) => (
              <li key={k.ask ?? i}>
                <KeyRound aria-hidden className="size-4" />
                <div><p>{k.ask ? <Name name={k.name} /> : t('novie.keys.byHand')}</p><p className="nt-left">{k.at ? t('novie.keys.since', { day: formatDay(new Date(k.at)) }) : t('novie.keys.noDay')}</p></div>
              </li>
            ))}
          </ul>
          <p className="nt-left">{t('novie.keys.remove')}</p>
        </DialogContent>
      )}
    </Dialog>
  );
}
