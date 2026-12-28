// Live things on Novie's page (Release 1: tick list; FORMAT.md section 15).
//
// Security S1: EVERY string from a thing (title, label, item text, last changes) is rendered strictly as plain React
// text nodes. Never MarkdownPreview, never autolink, never HTML, never links or images.
import { Fragment, useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { Check, CheckSquare, Plus, RotateCcw, X } from 'lucide-react';
import { Button } from '../components/ui/button';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle } from '../components/ui/drawer';
import {
  countListProgress,
  isListPart,
  useActiveNovieThings,
  useNovieThings,
  validateNewItemText,
  type ListItem,
  type NovieThingsStore,
  type PendingOp,
  type ThingRef,
  type ThingSnapshot,
} from '../data/novie-things';
import { useT } from '../i18n';
import { formatTime } from '../i18n/format';
import '../i18n/common';
import '../i18n/novie';
import './novie-things.css';

const SIDE_MIN_WIDTH = 820;

/** Formats when a version was saved relative to now ("just now", "2 minutes ago", or clock time). */
function whenText(iso: string, t: ReturnType<typeof useT>): string {
  const ms = Date.parse(iso);
  if (Number.isNaN(ms)) return '';
  const diff = Math.max(0, Date.now() - ms);
  if (diff < 60_000) return t('novie.thing.justNow');
  const mins = Math.floor(diff / 60_000);
  if (mins < 60) return t.plural('novie.thing.minAgo', mins);
  return formatTime(new Date(ms));
}

const BDI_MARK = '\u0007BDI\u0007';

/** Renders a translated sentence with an interpolated thing value isolated inside `<bdi>` so RTL text cannot reorder LTR punctuation. */
function withBdi(translatedWithMark: string, inner: ReactNode): ReactNode {
  const parts = translatedWithMark.split(BDI_MARK);
  if (parts.length !== 2) return translatedWithMark;
  return <>{parts[0]}<bdi>{inner}</bdi>{parts[1]}</>;
}

/** Summarizes his unsaved ops from a conflict as plain text with each item text isolated in `<bdi>`. */
function describeOps(ops: PendingOp[], t: ReturnType<typeof useT>): ReactNode {
  return ops.map((op, idx) => {
    const piece = op.kind === 'back'
      ? t('novie.thing.opBack')
      : withBdi(
          t(op.kind === 'add' ? 'novie.thing.opAdd' : op.kind === 'tick' ? 'novie.thing.opTick' : 'novie.thing.opUntick', { text: BDI_MARK }),
          op.text,
        );
    return <Fragment key={`${op.kind}-${idx}`}>{idx > 0 ? ', ' : null}{piece}</Fragment>;
  });
}

/** Joins plain text items with commas, isolating each item inside `<bdi>`. */
function joinBdi(items: string[]): ReactNode {
  return items.map((text, idx) => <Fragment key={`${idx}-${text}`}>{idx > 0 ? ', ' : null}<bdi>{text}</bdi></Fragment>);
}

/** Computes per-item subtitle ONLY for items present in `last` (Section 15: never guess who changed older items). */
function itemLastNote(
  items: ListItem[],
  snap: ThingSnapshot,
  when: string,
  t: ReturnType<typeof useT>,
): Map<number, { label: string; freshHer: boolean }> {
  const result = new Map<number, { label: string; freshHer: boolean }>();
  const remaining = {
    added: [...snap.last.added],
    ticked: [...snap.last.ticked],
    unticked: [...snap.last.unticked],
  };
  const take = (arr: string[], text: string): boolean => {
    const idx = arr.indexOf(text);
    if (idx === -1) return false;
    arr.splice(idx, 1);
    return true;
  };
  // Match added from the end first (new items are appended at the end).
  for (let i = items.length - 1; i >= 0; i -= 1) {
    const it = items[i]!;
    if (take(remaining.added, it.text)) {
      result.set(i, {
        label: t(snap.by === 'her' ? 'novie.thing.addedHer' : 'novie.thing.addedHim', { when }),
        freshHer: snap.by === 'her',
      });
    }
  }
  for (let i = 0; i < items.length; i += 1) {
    if (result.has(i)) continue;
    const it = items[i]!;
    if (it.done && take(remaining.ticked, it.text)) {
      result.set(i, {
        label: t(snap.by === 'her' ? 'novie.thing.tickedHer' : 'novie.thing.tickedHim', { when }),
        freshHer: snap.by === 'her',
      });
    } else if (!it.done && take(remaining.unticked, it.text)) {
      result.set(i, {
        label: t(snap.by === 'her' ? 'novie.thing.untickedHer' : 'novie.thing.untickedHim', { when }),
        freshHer: snap.by === 'her',
      });
    }
  }
  return result;
}

/** Small cards under one of Novie's messages. Pressing opens the thing beside the chat or as a phone sheet. */
export function NovieThingCards({ things, store, side = false }: { things: ThingRef[]; store: NovieThingsStore; side?: boolean }) {
  const t = useT();
  const state = useNovieThings(store);
  return (
    <div className="nt-things" data-novie-things="">
      {things.map((ref) => {
        const snap = state.items[ref.thing];
        const values = snap ? store.valuesFor(ref.thing) : null;
        const open = state.openId === ref.thing;
        const progress = snap && values ? countListProgress(snap, values) : null;
        const countLabel = progress && progress.total > 0 ? t('novie.thing.progress', { done: String(progress.done), total: String(progress.total) }) : null;
        const meta = open && side
          ? [countLabel, t('novie.thing.openBeside')].filter(Boolean).join(' · ')
          : countLabel ?? t('novie.thing.open');
        const title = snap?.look.title ?? ref.title;
        return (
          <button
            key={ref.thing}
            type="button"
            className="nt-thing-card"
            data-novie-thing-card={ref.thing}
            data-open={open ? '' : undefined}
            aria-expanded={open}
            onClick={() => (open ? store.closeThing() : store.openThing(ref.thing))}
          >
            <CheckSquare aria-hidden className="size-4 nt-thing-card-icon" strokeWidth={1.75} />
            <span className="nt-thing-card-text">
              <span className="nt-thing-card-title" dir="auto">{title}</span>
              <span className="nt-thing-card-meta">{meta}</span>
            </span>
          </button>
        );
      })}
    </div>
  );
}

/** Measures whether the chat area has room for a side-by-side thing pane (computer & wide iPad) or should use a sheet. */
export function useThingSideLayout(containerRef: React.RefObject<HTMLDivElement | null>): boolean {
  const [side, setSide] = useState(() => (typeof window !== 'undefined' ? window.innerWidth >= SIDE_MIN_WIDTH : false));
  useEffect(() => {
    const el = containerRef.current;
    const measure = () => {
      const w = el?.clientWidth || (typeof window !== 'undefined' ? window.innerWidth : 0);
      setSide(w >= SIDE_MIN_WIDTH);
    };
    measure();
    if (!el || typeof ResizeObserver === 'undefined') return undefined;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [containerRef]);
  return side;
}

/** Notice shown when Novie closes a thing that was open. */
export function NovieThingClosedNotice({ store }: { store: NovieThingsStore }) {
  const t = useT();
  const state = useNovieThings(store);
  if (!state.closedNotice) return null;
  return (
    <div role="status" className="nt-thing-closed-bar" data-novie-thing-closed="">
      <span>{withBdi(t('novie.thing.closed', { title: BDI_MARK }), state.closedNotice.title)}</span>
      <Button type="button" variant="ghost" size="sm" onClick={() => store.dismissClosedNotice()}>{t('novie.thing.dismiss')}</Button>
    </div>
  );
}

/** Renders the open thing beside the chat on wide screens or as a bottom sheet on phones / narrow screens. */
export function NovieThingHost({ store, side, top }: { store: NovieThingsStore; side: boolean; /** What must not wait behind the sheet: it covers the whole page. */ top?: ReactNode }) {
  const t = useT();
  const state = useNovieThings(store);
  const openId = state.openId;
  const openerRef = useRef<HTMLElement | null>(null);
  const paneRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (openId) {
      if (document.activeElement instanceof HTMLElement && document.activeElement !== document.body) {
        openerRef.current = document.activeElement;
      }
      if (side) paneRef.current?.focus({ preventScroll: true });
    } else if (openerRef.current?.isConnected) {
      const prev = openerRef.current;
      openerRef.current = null;
      if (!document.activeElement || document.activeElement === document.body) prev.focus({ preventScroll: true });
    }
  }, [openId, side]);

  const sheet = openId !== null && !side;
  useEffect(() => {
    const seen = window.visualViewport;
    if (!sheet || !seen) return undefined;
    // When the keyboard has gone, the drawer (vaul) nails the sheet to the height it had before. What has come onto it meanwhile would be cramped: it takes its own height again.
    const free = () => { if (window.innerHeight - (window.visualViewport ?? seen).height < 60) document.querySelector<HTMLElement>('[data-novie-thing-pane="sheet"]')?.style.removeProperty('height'); };
    seen.addEventListener('resize', free);
    return () => seen.removeEventListener('resize', free);
  }, [sheet]);

  if (!openId) return null;
  const snap = state.items[openId] ?? null;
  const title = snap?.look.title ?? t('novie.thing.loading');

  if (side) {
    const onKeyDown = (e: KeyboardEvent<HTMLElement>) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        store.closeThing();
      }
    };
    return (
      <aside
        ref={paneRef}
        tabIndex={-1}
        aria-label={title}
        className="nt-thing-side"
        data-novie-thing-pane="side"
        data-thing-id={openId}
        onKeyDown={onKeyDown}
      >
        <ThingBody thingId={openId} store={store} inSheet={false} />
      </aside>
    );
  }

  return (
    <Drawer open onOpenChange={(o) => { if (!o) store.closeThing(); }}>
      <DrawerContent className="nt-thing-sheet" data-novie-thing-pane="sheet" data-thing-id={openId}>
        <DrawerTitle className="sr-only">{title}</DrawerTitle>
        <DrawerDescription>{title}</DrawerDescription>
        {top}
        <ThingBody thingId={openId} store={store} inSheet />
      </DrawerContent>
    </Drawer>
  );
}

/** Rows for all open things, rendered in the left rail and phone menu right under "Our talk". */
export function NovieThingsRailRows({ onNavigate }: { onNavigate: () => void }) {
  const t = useT();
  const { store, state } = useActiveNovieThings();
  if (!store || state.openIds.length === 0) return null;
  return (
    <div role="group" aria-label={t('novie.thing.railGroup')} data-novie-things-rail="">
      {state.openIds.map((id) => {
        const snap = state.items[id];
        if (!snap) return null;
        const { done, total } = countListProgress(snap, store.valuesFor(id));
        const progress = total > 0 ? t('novie.thing.progress', { done: String(done), total: String(total) }) : t('novie.thing.empty');
        const active = state.openId === id;
        return (
          <button
            key={id}
            type="button"
            className="nt-thing-rail-row"
            data-novie-thing-row={id}
            data-active={active ? '' : undefined}
            aria-expanded={active}
            onClick={() => {
              store.openThing(id);
              onNavigate();
            }}
          >
            <CheckSquare aria-hidden className="size-4 shrink-0 nt-thing-rail-icon" strokeWidth={1.6} />
            <span className="nt-thing-rail-text">
              <span className="nt-thing-rail-title" dir="auto">{snap.look.title}</span>
              <span className="nt-thing-rail-meta">{progress}</span>
            </span>
          </button>
        );
      })}
    </div>
  );
}

function ThingBody({ thingId, store, inSheet }: { thingId: string; store: NovieThingsStore; inSheet: boolean }) {
  const t = useT();
  const state = useNovieThings(store);
  const snap = state.items[thingId];
  const loading = !!state.loading[thingId];
  const saving = !!state.saving[thingId];
  const conflict = state.conflicts[thingId];
  const notice = state.notices[thingId];
  const ownBack = !!snap && state.ownBackRev[thingId] === snap.rev;
  const values = snap ? store.valuesFor(thingId) : {};
  const listParts = snap ? snap.look.parts.filter(isListPart) : [];
  const singleList = listParts.length === 1 ? listParts[0]! : null;

  const progress = snap ? countListProgress(snap, values) : null;
  const when = snap ? whenText(snap.at, t) : '';
  const lastWho = snap ? t(snap.by === 'her' ? 'novie.thing.byHer' : 'novie.thing.byHim', { when }) : '';
  const subtitle = snap
    ? [progress && progress.total > 0 ? t('novie.thing.progress', { done: String(progress.done), total: String(progress.total) }) : null, lastWho].filter(Boolean).join(' · ')
    : '';

  const scrollRef = useRef<HTMLDivElement | null>(null);
  const lastSeenRev = useRef<number | null>(null);
  useEffect(() => {
    if (!snap || lastSeenRev.current === snap.rev) return;
    const prev = lastSeenRev.current;
    lastSeenRev.current = snap.rev;
    if (prev !== null && !conflict && snap.by === 'her' && snap.last.added.length > 0) {
      scrollRef.current?.querySelector<HTMLElement>('[data-fresh="her"]')?.scrollIntoView({ block: 'nearest' });
    }
  }, [snap, conflict]);

  return (
    <>
      <header className="nt-thing-head">
        <div className="nt-thing-head-text">
          <h2 className="nt-thing-title" dir="auto" data-novie-thing-title="">{snap ? snap.look.title : t('novie.thing.loading')}</h2>
          {subtitle && <p className="nt-thing-sub" data-novie-thing-sub="">{subtitle}</p>}
        </div>
        <button
          type="button"
          className="nt-thing-close"
          data-novie-thing-close=""
          aria-label={t('common.close')}
          onClick={() => store.closeThing()}
        >
          <X aria-hidden className="size-4" />
        </button>
      </header>

      {(conflict || notice) && (
        <div className="nt-thing-status">
          {conflict && (
            <div role="status" className="nt-thing-banner" data-novie-thing-conflict={conflict.kind}>
              {conflict.ambiguous && !conflict.canRepeat ? (
                <p>{t('novie.thing.ambiguous')}</p>
              ) : conflict.missing?.length && !conflict.canRepeat ? (
                <p>{withBdi(t('novie.thing.itemGone', { items: BDI_MARK }), joinBdi(conflict.missing))}</p>
              ) : conflict.full && !conflict.canRepeat ? (
                <p>{t('novie.thing.listFull')}</p>
              ) : (
                <>
                  <p>
                    {withBdi(
                      t(
                        conflict.kind === 'uncertain'
                          ? 'novie.thing.uncertain'
                          : conflict.by === 'him'
                            ? 'novie.thing.changedHim'
                            : 'novie.thing.changed',
                        { change: BDI_MARK },
                      ),
                      describeOps(conflict.ops, t),
                    )}
                  </p>
                  {conflict.ambiguous && <p>{t('novie.thing.ambiguous')}</p>}
                  {conflict.missing && conflict.missing.length > 0 && (
                    <p>{withBdi(t('novie.thing.itemGone', { items: BDI_MARK }), joinBdi(conflict.missing))}</p>
                  )}
                  {conflict.full && <p>{t('novie.thing.listFull')}</p>}
                </>
              )}
              <div className="nt-thing-banner-acts">
                {conflict.canRepeat && (
                  <Button type="button" variant="secondary" size="sm" data-novie-thing-repeat="" onClick={() => store.repeatConflict(thingId)}>
                    {t('novie.thing.repeat')}
                  </Button>
                )}
                <Button type="button" variant="ghost" size="sm" data-novie-thing-dismiss="" onClick={() => store.dismissConflict(thingId)}>
                  {t('novie.thing.dismiss')}
                </Button>
              </div>
            </div>
          )}

          {notice && (
            <p role="alert" className="nt-thing-alert" data-novie-thing-notice={notice}>
              {t(notice === 'bad_thing' ? 'novie.thing.badThing' : notice === 'lost' ? 'novie.why.lost' : 'novie.thing.loadFailed')}
            </p>
          )}
        </div>
      )}

      <div ref={scrollRef} className="nt-thing-scroll">

        {loading && !snap && <p role="status" className="nt-thing-empty">{t('novie.thing.loading')}</p>}

        {snap && snap.look.parts.map((part, idx) => {
          if (!isListPart(part)) {
            return <p key={`u-${idx}`} className="nt-thing-unknown" data-novie-thing-unknown="">{t('novie.thing.unknownPart')}</p>;
          }
          const name = part.name;
          const items = values[name] ?? [];
          const notes = itemLastNote(items, snap, when, t);
          return (
            <section key={name} className="nt-thing-part" aria-label={typeof part.label === 'string' ? part.label : snap.look.title}>
              {typeof part.label === 'string' && <h3 className="nt-thing-part-label" dir="auto">{part.label}</h3>}
              {items.length === 0 ? (
                <p className="nt-thing-empty">{t('novie.thing.empty')}</p>
              ) : (
                <ul className="nt-thing-list" data-novie-thing-list={name}>
                  {items.map((item, i) => {
                    const note = notes.get(i);
                    return (
                      <li key={`${name}-${i}`}>
                        <button
                          type="button"
                          role="checkbox"
                          aria-checked={item.done}
                          className="nt-thing-row"
                          data-novie-thing-item={String(i)}
                          data-fresh={note?.freshHer ? 'her' : undefined}
                          onClick={() => store.toggle(thingId, name, i)}
                        >
                          <span aria-hidden className="nt-thing-box">
                            {item.done && <Check className="size-3.5" strokeWidth={2.5} />}
                          </span>
                          <span className="nt-thing-item-body">
                            <span className="nt-thing-item-text" dir="auto">{item.text}</span>
                            {note && <span className="nt-thing-item-meta" data-novie-thing-item-meta="">{note.label}</span>}
                          </span>
                        </button>
                      </li>
                    );
                  })}
                </ul>
              )}
              {!singleList && (
                <AddForm
                  thingId={thingId}
                  partName={name}
                  count={items.length}
                  value={state.inputs[thingId]?.[name] ?? ''}
                  store={store}
                />
              )}
            </section>
          );
        })}

        {snap && snap.last.removed.length > 0 && (
          <p className="nt-thing-removed" data-novie-thing-removed="">
            {withBdi(t(snap.by === 'her' ? 'novie.thing.removedHer' : 'novie.thing.removedHim', { items: BDI_MARK }), joinBdi(snap.last.removed))}
          </p>
        )}
      </div>

      {snap && (
        <footer className="nt-thing-foot" data-sheet={inSheet ? '' : undefined}>
          {singleList && (
            <AddForm
              thingId={thingId}
              partName={singleList.name}
              count={(values[singleList.name] ?? []).length}
              value={state.inputs[thingId]?.[singleList.name] ?? ''}
              store={store}
            />
          )}
          <div className="nt-thing-foot-row">
            <p className="nt-thing-note" data-novie-thing-note="">{t('novie.thing.nextMessage')}</p>
            {snap.back && (
              <Button
                type="button"
                variant="secondary"
                size="sm"
                className="nt-thing-back"
                data-novie-thing-back={ownBack ? 'forward' : 'back'}
                disabled={saving}
                onClick={() => void store.stepBack(thingId)}
              >
                <RotateCcw aria-hidden className="size-3.5" /> {t(ownBack ? 'novie.thing.forward' : 'novie.thing.back')}
              </Button>
            )}
          </div>
        </footer>
      )}
    </>
  );
}

function AddForm({ thingId, partName, count, value, store }: { thingId: string; partName: string; count: number; value: string; store: NovieThingsStore }) {
  const t = useT();
  const full = count >= 200;
  const check = validateNewItemText(value);
  const valid = !full && check.ok;
  const errReason = !full && value.length > 0 && !check.ok && check.reason !== 'empty' ? check.reason : null;
  if (full) return <p className="nt-thing-note">{t('novie.thing.listFull')}</p>;
  return (
    <div className="nt-thing-add-wrap">
      <form
        className="nt-thing-add"
        onSubmit={(e) => {
          e.preventDefault();
          store.addItem(thingId, partName, value);
        }}
      >
        <input
          type="text"
          autoComplete="off"
          value={value}
          placeholder={t('novie.thing.addPlaceholder')}
          aria-label={t('novie.thing.addPlaceholder')}
          aria-invalid={errReason ? true : undefined}
          data-novie-thing-add={partName}
          onChange={(e) => store.setInput(thingId, partName, e.target.value)}
        />
        {valid && (
          <Button type="submit" variant="secondary" size="sm" data-novie-thing-add-submit={partName}>
            <Plus aria-hidden className="size-4" /> {t('novie.thing.addButton')}
          </Button>
        )}
      </form>
      {errReason && (
        <p role="alert" className="nt-thing-input-err" data-novie-thing-input-error={errReason}>
          {t(errReason === 'too_long' ? 'novie.thing.tooLong' : 'novie.thing.badChars')}
        </p>
      )}
    </div>
  );
}
