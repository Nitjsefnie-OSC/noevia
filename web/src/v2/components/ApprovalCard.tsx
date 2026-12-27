import { createContext, useCallback, useContext, useId, useLayoutEffect, useRef, useState, type ComponentProps, type ElementType, type ReactNode, type RefObject } from 'react';
import { ShieldAlert } from 'lucide-react';
import { cn } from '../lib/utils';
import { showDirectionControls } from '../../shared/visible-controls';
import '../i18n/common';
import { useT } from '../i18n';
import { Button } from './ui/button';
import { useArmed } from './use-armed';
import { showEnd, showStart, useSeen } from './use-seen';

// The one look for "the app is asking you before it acts": amber edge, amber shield, the full action, then Approve and Deny. Only the app draws
// it. A card written by the model (src/v2/genui) must never import this file or use `nv-approval`, and the colours are fixed in tokens.css so a
// theme, a mod or Theme Studio cannot soften them (tests/client/v2-approval-card.test.cjs).

/** Text on the card that is cut short with "Show all" under it. While there is any, nothing on this card allows: he has not been shown all of it (#4465 said so, and still let him). */
const Folding = createContext<(by: 1 | -1) => void>(() => undefined);
const Folded = createContext(false);
/** A card that says which question it is (`asks`): whether the end of its request was in view, and the line that leads there. null: a card with a rule of its own. */
const Reading = createContext<{ seen: boolean; way?: string } | null>(null);
/** Which question the buttons answer. */
const Asked = createContext('');

type CardProps = {
  as?: ElementType;
  /** The action, in full. It wraps and is never cut. */
  title: ReactNode;
  /** false once it is answered: the card goes quiet, because nothing is being asked any more. */
  open?: boolean;
  /** The id of the question. What allows on this card then works only after the end of the request was in view (use-seen.ts); a card without it has that rule itself. */
  asks?: string;
  /** The id of the question for a card with a rule of its own, so that the next question's buttons are new ones (use-armed.ts). */
  which?: string;
  /** The same card's own mark of where the question begins, for its own useSeen. */
  start?: RefObject<HTMLSpanElement | null>;
  /** Who asks, why, what it touches. */
  children?: ReactNode;
  /** The buttons, in one order everywhere: Approve, Deny, then the wider permission. */
  actions?: ReactNode;
  /** A folded part was opened: the card got longer, and its end must be seen anew. */
  onOpened?: () => void;
  /** A short line under the buttons. */
  note?: ReactNode;
  className?: string;
} & Omit<ComponentProps<'div'>, 'title' | 'children'>;

export function ApprovalCard({ as: Tag = 'div', title, open = true, asks = '', which = asks, start, children, actions, onOpened, note, className, ...rest }: CardProps) {
  const t = useT();
  const [folded, setFolded] = useState(0);
  /** How many folded parts he opened: each makes the card longer, and its end another one. */
  const [times, setTimes] = useState(0);
  const opened = useRef(onOpened);
  opened.current = onOpened;
  const count = useCallback((by: 1 | -1) => { setFolded((n) => n + by); if (by < 0) { setTimes((n) => n + 1); opened.current?.(); } }, []);
  const end = useRef<HTMLSpanElement>(null);
  const own = useRef<HTMLSpanElement>(null);
  const way = useId();
  const reads = !!asks && open && !!actions;
  const seen = useSeen(reads && folded === 0 ? `${asks} ${times}` : '', end, false, own);
  const goesOn = reads && folded === 0 && (seen === 'below' || seen === 'above');
  return (
    <Asked.Provider value={which}><Folding.Provider value={count}><Folded.Provider value={folded > 0}><Reading.Provider value={reads ? { seen: seen === 'seen', way: goesOn ? way : undefined } : null}>
    <Tag {...rest} {...(reads ? { tabIndex: -1 } : {})} data-approval={open ? 'open' : 'answered'} className={cn('flex min-w-0 flex-col gap-3 p-4 text-sm', open ? 'nv-approval' : 'rounded-lg bg-surface text-fg', className)} data-asks={open && which ? which : undefined}>
      {(reads || start) && <span ref={start ?? own} data-request-start="" aria-hidden="true" className="-mb-3 block h-px" />}
      <div className="flex min-w-0 flex-col gap-2">
        {open && <p className="flex items-center gap-2 font-semibold text-warning"><ShieldAlert className="size-4 shrink-0" strokeWidth={1.75} aria-hidden /><span>{t('common.approvalNeeded')}</span></p>}
        <div className="min-w-0 break-words text-base leading-snug text-fg">{title}</div>
      </div>
      {children}
      {reads && <span ref={end} data-request-end="" aria-hidden="true" className="-mt-3 block h-px" />}
      {/* The way there goes away once the end was seen: the focus stays with the card, not nowhere. */}
      {goesOn && <Button type="button" size="sm" variant="ghost" id={way} data-question-more="" className={cn(TOUCH, 'self-start')} onClick={(e) => { e.currentTarget.closest<HTMLElement>('[data-approval]')?.focus({ preventScroll: true }); if (seen === 'above') showStart(own.current, end.current); else showEnd(end.current, own.current); }}>{t(seen === 'above' ? 'common.beginsAbove' : 'common.goesOnBelow')}</Button>}
      {actions && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
      {open && folded > 0 && <p data-approval-folded="" className="text-xs text-fg-muted">{t('common.foldedFirst')}</p>}
      {note && <p className="text-xs text-fg-muted">{note}</p>}
    </Tag>
    </Reading.Provider></Folded.Provider></Folding.Provider></Asked.Provider>
  );
}

type Press = Omit<ComponentProps<typeof Button>, 'variant' | 'size'>;
// A finger gets 44 px on any screen, also a phone on its side, which is wide enough for the desktop layout.
const TOUCH = 'pointer-coarse:min-h-touch';
/** Why what allows is off: a part is folded, or the end of the request wasn't in view yet. */
function useShut(): { shut: boolean; way?: string } {
  const folded = useContext(Folded);
  const reading = useContext(Reading);
  return { shut: folded || reading?.seen === false, way: reading?.way };
}
/** The buttons. A press counts only after they stood still for a moment. */
export function ApproveButton({ onClick, ...props }: Press) {
  const { shut, way } = useShut();
  const armed = useArmed('once', useContext(Asked), onClick);
  return <Button type="button" size="sm" aria-describedby={way} {...props} {...armed} disabled={shut || props.disabled} className={cn(TOUCH, props.className)} variant="brand" />;
}
export function DenyButton({ onClick, ...props }: Press) {
  const armed = useArmed('decline', useContext(Asked), onClick);
  return <Button type="button" size="sm" {...props} {...armed} className={cn(TOUCH, props.className)} variant="secondary" />;
}
/** The wider permission ("Allow for this chat"): there when it applies, never the loudest. */
export function AllowMoreButton({ onClick, ...props }: Press) {
  const { shut, way } = useShut();
  const armed = useArmed('always', useContext(Asked), onClick);
  return <Button type="button" size="sm" aria-describedby={way} {...props} {...armed} disabled={shut || props.disabled} className={cn(TOUCH, props.className)} variant="ghost" />;
}

const MAX_LINES = 80;
const MAX_CHARS = 6000;
/** The part of a long text that is shown first, or null when all of it is. */
export function firstPart(text: string): string | null {
  const lines = text.split('\n');
  if (lines.length <= MAX_LINES && text.length <= MAX_CHARS) return null;
  return lines.slice(0, MAX_LINES).join('\n').slice(0, MAX_CHARS);
}

/** Text a person must be able to read before answering. It never ends out of sight without saying so: no scroll box, and where a very long text is cut, a line
 *  in the warning colour says so and shows the rest. Hidden direction marks are shown. */
export function WholeText({ text, label, className, plain = false }: { text: string; label?: string; className?: string; plain?: boolean }) {
  const [all, setAll] = useState(false);
  const part = all ? null : firstPart(text);
  const Tag = plain ? 'div' : 'pre';
  return (
    <div data-approval-text={part === null ? 'whole' : 'part'} className={cn('min-w-0', plain ? undefined : 'rounded-md bg-bg px-3 py-2', className)}>
      <Tag aria-label={plain ? undefined : label} className={cn('whitespace-pre-wrap break-words text-xs text-fg', plain ? undefined : 'font-mono')}>{showDirectionControls(part ?? text)}</Tag>
      {part !== null && <ShowRest onAll={() => setAll(true)} />}
    </div>
  );
}

function ShowRest({ onAll }: { onAll: () => void }) {
  const t = useT();
  const count = useContext(Folding);
  useLayoutEffect(() => { count(1); return () => count(-1); }, [count]);
  return (
    <p className="mt-2 flex flex-wrap items-center gap-2 border-t border-border pt-2 text-sm font-medium text-warning">
      <span>{t('common.restNotShown')}</span>
      <Button type="button" size="sm" variant="secondary" className={TOUCH} data-approval-show-all="" onClick={onAll}>{t('common.showAll')}</Button>
    </p>
  );
}

export interface DiffLine { kind: 'same' | 'add' | 'del'; text: string }
const SIGN = { same: ' ', add: '+', del: '−' } as const;
/** The lines somebody wants to change, under the same rule as WholeText: every line wraps, nothing scrolls, and a cut says so (#4465). */
export function WholeDiff({ file, lines }: { file: string; lines: readonly DiffLine[] }) {
  const [all, setAll] = useState(false);
  const part = all ? null : firstPart(lines.map((l) => l.text).join('\n'));
  // The cut falls between lines. A single line longer than the limit is still shown whole.
  let room = MAX_CHARS;
  const shown = part === null ? lines : lines.slice(0, MAX_LINES).filter((l, i) => { const fits = i === 0 || room > 0; room -= l.text.length + 1; return fits; });
  const cut = shown.length < lines.length;
  return (
    <figure data-approval-diff={cut ? 'part' : 'whole'} className="m-0 min-w-0 rounded-md bg-bg px-3 py-2">
      <figcaption className="break-words text-xs font-semibold text-fg-muted">{showDirectionControls(file)}</figcaption>
      <pre aria-label={file} className="mt-1 whitespace-pre-wrap break-words font-mono text-xs leading-relaxed text-fg-muted">
        {shown.map((l, i) => (
          <span key={i} className={cn('flex gap-2', l.kind === 'add' && 'text-success', l.kind === 'del' && 'text-danger')}>
            <span className="shrink-0">{SIGN[l.kind]}</span><span className="min-w-0 flex-1">{showDirectionControls(l.text)}{'\n'}</span>
          </span>
        ))}
      </pre>
      {cut && <ShowRest onAll={() => setAll(true)} />}
    </figure>
  );
}

const readsAsJson = (s: string): boolean => { try { JSON.parse(s); return true; } catch { return false; } };
/** A value as it is. Words that could be taken for something else are quoted: an empty text, one with spaces around it, and one that reads like a number, true, null
 *  or a list. So the text "true" and the value true never look the same. */
const shown = (x: unknown): string => (typeof x === 'string' ? (x === '' || x !== x.trim() || readsAsJson(x) ? JSON.stringify(x) : x) : JSON.stringify(x, null, 2));

/** A call's arguments as name and value rows. Anything the rows could not show exactly (not an object, not valid, a name used twice) stays as the
 *  raw text, so what is approved is what is read. */
export function argRows(args: string | undefined): [string, string][] | null {
  if (!args) return null;
  try {
    const v: unknown = JSON.parse(args);
    if (!v || typeof v !== 'object' || Array.isArray(v)) return null;
    if (JSON.stringify(v) !== args.trim() && JSON.stringify(v, null, 2) !== args.trim()) return null;
    return Object.entries(v).map(([k, x]) => [k, shown(x)]);
  } catch { return null; }
}

export function CallArguments({ args }: { args: string | undefined }) {
  const t = useT();
  if (!args || args.trim() === '{}') return null;
  const rows = argRows(args);
  if (!rows) return <div data-approval-call><WholeText text={args} label={t('common.details')} /></div>;
  return (
    // Names sit at the edge in bold, values are set in under them: a line inside a value can't pass for another row.
    <dl aria-label={t('common.details')} data-approval-call className="flex flex-col divide-y divide-border rounded-md bg-bg px-3 text-xs">
      {rows.map(([k, v]) => (
        <div key={k} className="min-w-0 py-2">
          <dt className="break-words font-semibold text-fg-muted">{showDirectionControls(k)}</dt>
          <dd className="mt-0.5 border-l border-border pl-3"><WholeText plain text={v} /></dd>
        </div>
      ))}
    </dl>
  );
}
