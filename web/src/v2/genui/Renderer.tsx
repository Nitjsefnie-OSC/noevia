import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ArrowUp, Check, ChevronDown, Circle, CircleDashed, Loader2, MessageCircle, X } from 'lucide-react';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { cn } from '../lib/utils';
import { LIMITS, validateSpec, type ChartNode, type ChecklistNode, type ChoicesNode, type ConfirmNode, type DiagramNode, type FormNode, type KeyValueNode, type TableNode, type UiNode, type UiSpec } from './schema';
import { pickOf, type UiAnswer, type UiAnswerEvent, type UiPick } from '../../shared/genui-answer';
import { t } from '../i18n';
import { formatCount } from '../i18n/format';
import { FLOW_LABEL_H, FLOW_LINE, FLOW_TEXT, layoutFlow } from './flow';
import { savedTicks, saveTicks } from './ticks';
import { chartRange, dict, finiteOr, scaleY, withKey, type Dict } from './safe';
import '../i18n/chat';

// Renders a validated generative-UI card with the v2 design tokens (plan agents/plans/2026-12-01-web-generative-ui-in-chat.md §3, §6–§8).
// Everything is plain React text: no HTML, no links (an address stays inert text), no images. Model text keeps its own direction
// (dir="auto") and is never translated; only the card's own chrome is. A card never takes focus when it arrives. Choices, a confirm
// question and a form answer once: the card locks while the answer is sent, then folds to one line that says what was picked and opens again
// on tap (one that also shows data stays open); a failed send unlocks it. One frame per card: its parts are told apart by a thin rule, never by a box of their own.

/** What became of an answer the card handed over (see use-chat answerUi). */
export type AnswerResult = 'sent' | 'locked' | 'invalid' | 'failed';
type Submit = (nodeId: string, event: UiAnswerEvent, value: Record<string, unknown>) => void;
/** `locked`: answered, closed, waiting for its reply to finish (controls disabled). `busy`: the answer is on its way
 *  (controls ignore input but keep focus, so a failed send leaves focus where it was). */
interface Ctl { locked: boolean; busy: boolean; /** Answered or no longer answerable: nothing left to send. */ closed: boolean; /** Waiting because a tool approval in the same reply is not answered yet. */ held: boolean; answer?: UiAnswer; submit: Submit; /** The choices parts of a card that asks several things: they share one Send. */ group?: Group }
/** What is picked but not sent. `other` is null until "Something else…" is opened. */
interface Draft { selected: string[]; other: string | null }
interface Group { asked: ChoicesNode[]; draftOf: (id: string) => Draft; setDraft: (id: string, d: Draft) => void }
const NO_DRAFT: Draft = { selected: [], other: null };
/** A draft that can be sent: something picked, and no "Something else…" left blank. */
const ready = (d: Draft) => (d.other === null ? d.selected.length > 0 : d.other.trim() !== '');
const pickFrom = (d: Draft): UiPick => ({ selected: d.selected, ...(d.other !== null ? { other: d.other.trim() } : {}) });

const card = 'rounded-lg bg-surface p-4';
/** The rule between rows and parts: --border is made for the page and all but vanishes on a dark card. */
const rule = 'border-t border-selected';
const heading = 'mb-2 text-base font-medium text-fg';
/** The one button several answers share. It alone is in the accent colour: a tap that answers by itself never is. */
function SendButton({ label, ctl, off, shared, onClick }: { label?: string; ctl: Ctl; off?: boolean; shared: boolean; onClick?: () => void }) {
  return (
    <Button size="lg" variant={shared ? 'brand' : 'default'} type={onClick ? 'button' : 'submit'} className="self-end" disabled={ctl.locked || off} aria-disabled={ctl.busy || undefined} onClick={onClick}>
      <span dir="auto">{label || t('chat.genui.submit')}</span><ArrowUp aria-hidden />
    </Button>
  );
}
/** The hollow ring of an unpicked mark: a glyph 18 px across, never a row or a card (tests/client/v2-no-outlines.test.cjs lists it). */
const hollow = 'border border-border-strong';
/** A checkbox or radio button drawn as one quiet mark. The input itself is the control: only its look is ours. */
function Tick({ type = 'checkbox', ...props }: Omit<React.ComponentProps<'input'>, 'type'> & { type?: 'checkbox' | 'radio' }) {
  return (
    <span className="relative flex size-4.5 shrink-0">
      <input {...props} type={type} className={cn(hollow, 'peer m-0 size-full appearance-none outline-none checked:border-fg focus-visible:ring-2 focus-visible:ring-ring', type === 'radio' ? 'rounded-full' : 'rounded-sm checked:bg-fg')} />
      {type === 'radio'
        ? <span aria-hidden className="forced-outline pointer-events-none absolute inset-1 rounded-full bg-fg opacity-0 peer-checked:opacity-100" />
        : <Check aria-hidden strokeWidth={3} className="forced-mark pointer-events-none absolute inset-0 m-auto size-3 text-bg opacity-0 peer-checked:opacity-100" />}
    </span>
  );
}

const mineOf = (ctl: Ctl, id: string) => (ctl.answer?.nodeId === id ? ctl.answer : undefined);

function Radio({ on }: { on: boolean }) {
  return <span aria-hidden className={cn(hollow, 'flex size-4.5 shrink-0 items-center justify-center rounded-full', on ? 'border-fg' : 'group-enabled/row:group-hover/row:border-fg')}>{on && <span className="forced-outline size-2.5 rounded-full bg-fg" />}</span>;
}

const rowLook = (off: boolean) => cn('group/row -mx-4 flex min-h-12 items-stretch gap-3 px-4 text-left text-base outline-none transition-colors duration-fast', off ? 'cursor-default' : 'cursor-pointer hover:bg-hover');
const insetRing = 'focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring';

/** What a row says: its label, a smaller line under it, and the word "Recommended" at the far end. */
function RowText({ label, description, recommended, first, faded }: { label: string; description?: string; recommended?: boolean; first: boolean; faded: boolean }) {
  return (
    <span className={cn('flex min-w-0 flex-1 items-center gap-3 py-3', first ? '' : rule)}>
      <span className="min-w-0 flex-1">
        <span dir="auto" className={cn('block break-words', faded ? 'text-fg-muted' : 'text-fg')}>{label}</span>
        {description && <span dir="auto" className="block break-words text-sm text-fg-muted">{description}</span>}
      </span>
      {recommended && <span className="shrink-0 text-sm text-fg-muted">{t('chat.genui.recommended')}</span>}
    </span>
  );
}

/** A row that answers on tap: a single choice, and the yes and no of a question. */
function TapRow({ on, ctl, onTap, ...text }: { on: boolean; ctl: Ctl; onTap: () => void } & Omit<React.ComponentProps<typeof RowText>, 'faded'>) {
  const off = ctl.locked || ctl.busy;
  return (
    <button type="button" className={cn(rowLook(off), insetRing)} aria-pressed={on} disabled={ctl.locked} aria-disabled={ctl.busy || undefined} onClick={() => { if (!off) onTap(); }}>
      <span className="flex items-center"><Radio on={on} /></span><RowText {...text} faded={ctl.locked && !on} />
    </button>
  );
}

/** The option rows of one question. A single choice that stands alone sends on tap; in every other case the rows only mark, and one Send follows.
 *  The recommended option is shown first: that is the order on screen only, the ids and the saved card stay as sent. */
function Choices({ n, ctl }: { n: ChoicesNode; ctl: Ctl }) {
  const name = useId();
  const [own, setOwn] = useState<Draft>(NO_DRAFT);
  const group = ctl.group?.asked.includes(n) ? ctl.group : undefined;
  const mine = pickOf(ctl.answer, n.id);
  const draft: Draft = mine ? { selected: mine.selected, other: mine.other ?? null } : group ? group.draftOf(n.id) : own;
  const set = (d: Draft) => { if (group) group.setDraft(n.id, d); else setOwn(d); };
  const off = ctl.locked || ctl.busy;
  const onTap = n.mode === 'single' && !group;
  const send = (d: Draft) => { if (!off && ready(d)) ctl.submit(n.id, 'choice', { ...pickFrom(d) }); };
  const byPointer = useRef(false);
  const backToRow = useRef(false);
  const shown = useMemo(() => [...n.options].sort((a, b) => Number(b.recommended === true) - Number(a.recommended === true)), [n]);
  const row = rowLook(off);
  const mark = (on: boolean, change: () => void, label?: string) => (
    <span className="flex items-center"><Tick type={n.mode === 'single' ? 'radio' : 'checkbox'} name={n.mode === 'single' ? name : undefined} aria-label={label} checked={on} disabled={ctl.locked} aria-disabled={ctl.busy || undefined} onChange={() => { if (!off) change(); }} /></span>
  );
  const words = cn('flex min-w-0 flex-1 flex-col justify-center py-3', rule);
  const ownLabel = n.prompt ? t('chat.genui.otherFor', { question: n.prompt }) : t('chat.genui.otherLabel');
  const ownField = draft.other !== null && (
    <Input dir="auto" autoComplete="off" maxLength={LIMITS.otherLength} aria-label={ownLabel} placeholder={t('chat.genui.somethingElse')} disabled={ctl.locked} readOnly={ctl.busy} className="min-h-11 min-w-0 flex-1 text-base"
      autoFocus={!mine && (onTap || byPointer.current)} value={draft.other} onChange={(e) => { if (!off) set({ ...draft, other: e.target.value }); }}
      onKeyDown={(e) => { if (e.key === 'Escape' && onTap && !off) { e.stopPropagation(); backToRow.current = true; set(NO_DRAFT); } }} />
  );
  return (
    <fieldset className={cn('flex min-w-0 flex-col', (ctl.closed || (n.mode === 'single' && draft.other === null)) && '-mb-2')}>
      {n.prompt && <legend dir="auto" className={cn(heading, 'mb-1')}>{n.prompt}</legend>}
      {shown.map((o, i) => {
        const on = draft.selected.includes(o.id);
        const text = { label: o.label, description: o.description, recommended: o.recommended, first: i === 0 };
        return onTap ? <TapRow key={o.id} on={on} ctl={ctl} onTap={() => { const d = { selected: [o.id], other: null }; set(d); send(d); }} {...text} /> : (
          <label key={o.id} className={row}>
            {mark(on, () => set(n.mode === 'single' ? { selected: [o.id], other: null } : { ...draft, selected: on ? draft.selected.filter((x) => x !== o.id) : [...draft.selected, o.id] }))}
            <RowText {...text} faded={ctl.locked && !on} />
          </label>
        );
      })}
      {n.other && ctl.closed && draft.other ? (
        <div data-genui-other className="flex min-h-12 items-stretch gap-3">
          <span className="flex items-center">{n.mode === 'single' ? <Radio on /> : <Tick checked readOnly disabled aria-label={ownLabel} />}</span>
          <span className={words}><span className="sr-only">{ownLabel}</span><span dir="auto" className="block break-words text-fg">{draft.other}</span></span>
        </div>
      ) : n.other && (onTap ? (draft.other === null ? (
        <button type="button" data-genui-other className={cn(row, insetRing)} disabled={ctl.locked} aria-disabled={ctl.busy || undefined}
          ref={(e) => { if (e && backToRow.current) { backToRow.current = false; e.focus(); } }} onClick={() => { if (!off) set({ selected: [], other: '' }); }}>
          <span className="flex items-center"><Radio on={false} /></span><span className={cn(words, 'text-fg-muted')}>{t('chat.genui.somethingElse')}</span>
        </button>
      ) : (
        <form data-genui-other className="flex min-h-12 items-stretch gap-3" onSubmit={(e) => { e.preventDefault(); send(draft); }}>
          <span className="flex items-center pt-2"><Radio on /></span>
          <span className={cn('flex min-w-0 flex-1 items-center gap-2 pt-2', rule)}>{ownField}<SendButton shared={false} ctl={ctl} off={!ready(draft)} /></span>
        </form>
      )) : (
        <div data-genui-other className="flex min-h-12 items-stretch gap-3">
          <label className={cn('flex items-stretch gap-3', draft.other === null ? cn(row, 'flex-1') : '-mr-3 -ml-4 pr-3 pl-4 pt-2')} onPointerDown={() => { byPointer.current = true; }}>
            {mark(draft.other !== null, () => set(draft.other !== null ? { ...draft, other: null } : { selected: n.mode === 'single' ? [] : draft.selected, other: '' }), draft.other !== null ? t('chat.genui.somethingElse') : undefined)}
            {draft.other === null && <span className={cn(words, 'text-fg-muted')}>{t('chat.genui.somethingElse')}</span>}
          </label>
          {ownField && <span className={cn('flex min-w-0 flex-1 items-center pt-2', rule)}>{ownField}</span>}
        </div>
      ))}
      {n.mode === 'multi' && !group && !ctl.closed && (
        <div className="mt-3 flex justify-end"><SendButton shared label={n.submitLabel} ctl={ctl} off={!ready(draft)} onClick={() => send(draft)} /></div>
      )}
    </fieldset>
  );
}

/** The one Send of a card that asks several things, with how many are answered so far. */
function GroupSend({ group, ctl }: { group: Group; ctl: Ctl }) {
  const done = group.asked.filter((q) => ready(group.draftOf(q.id))).length;
  const all = done === group.asked.length;
  return (
    <div className={cn('mt-4 flex items-center justify-between gap-3 pt-4', rule)}>
      <span data-genui-count className="text-sm text-fg-muted">{t('chat.genui.answeredCount', { done, total: group.asked.length })}</span>
      <SendButton shared label={group.asked.find((q) => q.submitLabel)?.submitLabel} ctl={ctl} off={!all}
        onClick={() => { if (all && !ctl.busy && !ctl.locked) ctl.submit(group.asked[0].id, 'choices', Object.fromEntries(group.asked.map((q) => [q.id, pickFrom(group.draftOf(q.id))]))); }} />
    </div>
  );
}

function Form({ n, ctl }: { n: FormNode; ctl: Ctl }) {
  const uid = useId();
  const [vals, setVals] = useState<Dict<string | boolean>>(() => dict(n.fields.map((f) => [f.id, f.kind === 'checkbox' ? false : ''] as const)));
  const [errs, setErrs] = useState<Dict<string>>(() => dict());
  const mine = mineOf(ctl, n.id);
  const shown = (mine?.value as Record<string, string | boolean | number> | undefined) ?? vals;
  const off = ctl.locked || ctl.busy;
  const set = (id: string, v: string | boolean) => { if (!off) setVals((p) => withKey<string | boolean>(p, id, v)); };
  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (off) return;
    const out = dict<string | number | boolean>(); const bad = dict<string>();
    for (const f of n.fields) {
      const v = vals[f.id];
      if (f.kind === 'checkbox') { out[f.id] = v === true; if (f.required && v !== true) bad[f.id] = t('chat.genui.required'); continue; }
      const s = String(v).trim();
      if (!s) { if (f.required) bad[f.id] = t('chat.genui.required'); continue; }
      if (f.kind === 'number') {
        const x = Number(s);
        if (!Number.isFinite(x)) bad[f.id] = t('chat.genui.enterNumber'); else if (f.min !== undefined && x < f.min) bad[f.id] = t('chat.genui.atLeast', { n: f.min }); else if (f.max !== undefined && x > f.max) bad[f.id] = t('chat.genui.atMost', { n: f.max }); else out[f.id] = x;
      } else out[f.id] = s;
    }
    setErrs(bad);
    if (Object.keys(bad).length === 0) ctl.submit(n.id, 'submit', { ...out });
  };
  return (
    <form className="flex flex-col gap-3" onSubmit={submit} noValidate autoComplete="off" aria-label={n.title || t('chat.genui.form')}>
      {n.title && <h3 dir="auto" className={cn(heading, 'mb-0')}>{n.title}</h3>}
      <p className="m-0 text-xs text-fg-muted">{t('chat.genui.formSecretNote')}</p>
      {n.fields.map((f) => {
        const fid = `${uid}-${f.id}`; const err = errs[f.id];
        const common = { id: fid, disabled: ctl.locked, 'aria-invalid': err ? true : undefined, 'aria-describedby': err ? `${fid}-err` : undefined, 'aria-required': f.required || undefined } as const;
        return (
          <div key={f.id} className="flex flex-col gap-1">
            {f.kind === 'checkbox' ? (
              <label className="flex min-h-11 items-center gap-3 text-base text-fg"><Tick {...common} checked={shown[f.id] === true} onChange={(e) => set(f.id, e.target.checked)} /><span dir="auto">{f.label}</span>{f.required && <span aria-hidden className="text-fg-subtle">*</span>}</label>
            ) : (
              <>
                <label htmlFor={fid} className="text-sm text-fg-muted"><span dir="auto">{f.label}</span>{f.required && <span aria-hidden> *</span>}</label>
                {f.kind === 'select' ? (
                  <select {...common} autoComplete="off" className="h-11 w-full rounded-md bg-field px-3 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand" value={String(shown[f.id] ?? '')} onChange={(e) => set(f.id, e.target.value)}>
                    <option value="">{t('chat.genui.select')}</option>
                    {f.options!.map((o) => <option key={o.id} value={o.id}>{o.label}</option>)}
                  </select>
                ) : f.kind === 'longtext' ? (
                  <textarea {...common} dir="auto" rows={4} autoComplete="off" maxLength={f.maxLength ?? LIMITS.longtextLength} placeholder={f.placeholder} className="min-h-24 w-full rounded-md bg-field px-3 py-2 text-sm text-fg outline-none placeholder:text-fg-subtle focus-visible:ring-2 focus-visible:ring-brand" value={String(shown[f.id] ?? '')} onChange={(e) => set(f.id, e.target.value)} />
                ) : (
                  <Input {...common} dir="auto" className="min-h-11" type={f.kind === 'date' ? 'date' : 'text'} autoComplete="off" maxLength={f.kind === 'text' ? (f.maxLength ?? LIMITS.textLength) : undefined} placeholder={f.placeholder} inputMode={f.kind === 'number' ? 'decimal' : undefined} value={String(shown[f.id] ?? '')} onChange={(e) => set(f.id, e.target.value)} />
                )}
              </>
            )}
            {err && <p id={`${fid}-err`} role="alert" className="text-xs text-danger">{err}</p>}
          </div>
        );
      })}
      {!ctl.closed && <SendButton shared={n.fields.length > 1} label={n.submitLabel} ctl={ctl} />}
    </form>
  );
}

/** A list to tick off. It asks nothing and sends nothing: the ticks are the person's own, stay on this device, and work on an old card too. */
function Checklist({ n, card }: { n: ChecklistNode; card: string }) {
  const [on, setOn] = useState<boolean[]>(() => savedTicks(card, n.items.length) ?? n.items.map((i) => i.checked === true));
  const tick = (at: number, v: boolean) => { const next = on.map((x, i) => (i === at ? v : x)); setOn(next); saveTicks(card, next); };
  return (
    <fieldset className="-mb-2 flex min-w-0 flex-col">
      {n.title && <legend dir="auto" className={cn(heading, 'mb-1')}>{n.title}</legend>}
      {n.items.map((it, i) => (
        <label key={it.id} className={rowLook(false)}>
          <span className="flex items-center"><Tick checked={on[i]} onChange={(e) => tick(i, e.target.checked)} /></span>
          <span className={cn('flex min-w-0 flex-1 items-center py-3', i > 0 && rule)}><span dir="auto" className={cn('min-w-0 break-words', on[i] ? 'text-fg-muted line-through' : 'text-fg')}>{it.label}</span></span>
        </label>
      ))}
    </fieldset>
  );
}

/** A table sits straight on the card and scrolls sideways inside it: rules between rows, no box. */
const tableBox = 'max-w-full overflow-x-auto rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-ring';
const cell = 'py-2 pe-4 last:pe-0';
const alignClass = { left: 'text-left', right: 'text-right', center: 'text-center' } as const;
function Table({ n }: { n: TableNode }) {
  return (
    <div className={tableBox} tabIndex={0} role="region" aria-label={n.title || t('chat.genui.table')}>
      <table className="w-full border-collapse text-left text-sm">
        {n.title && <caption dir="auto" className={cn(heading, 'text-left')}>{n.title}</caption>}
        <thead className="text-fg-muted"><tr>{n.columns.map((c) => <th key={c.id} scope="col" dir="auto" className={cn(cell, 'whitespace-nowrap font-medium', alignClass[c.align ?? 'left'])}>{c.label}</th>)}</tr></thead>
        <tbody>{n.rows.map((r, i) => <tr key={i} className={rule}>{r.map((c, j) => <td key={j} dir="auto" className={cn(cell, 'align-top text-fg', alignClass[n.columns[j].align ?? 'left'])}>{c}</td>)}</tr>)}</tbody>
      </table>
    </div>
  );
}

const fmt = (v: number) => (Math.abs(v) >= 1000 ? formatCount(v, undefined, 1) : String(Math.round(v * 100) / 100));
function Chart({ n }: { n: ChartNode }) {
  const [asTable, setAsTable] = useState(false);
  const W = 480, H = 240, L = 52, B = 56, T = 12, R = 12;
  const vals = n.points.map((p) => finiteOr(p.value)); // the validator already refuses NaN, infinities and |value| > 1e15; this keeps the drawing finite whatever arrives
  const { lo, hi } = chartRange(vals);
  const y = (v: number) => scaleY(v, lo, hi, T, H - T - B);
  const step = (W - L - R) / n.points.length;
  const x = (i: number) => L + step * (i + 0.5);
  const every = Math.ceil(n.points.length / 8);
  const ticks = [lo, lo + (hi - lo) / 2, hi];
  const summary = n.summary || t(n.kind === 'bar' ? 'chat.genui.barSummary' : 'chat.genui.lineSummary', { y: n.yLabel, x: n.xLabel, count: n.points.length, min: fmt(Math.min(...vals)), max: fmt(Math.max(...vals)) });
  const tableId = useId();
  return (
    <figure className="m-0 flex flex-col gap-2">
      {n.title && <figcaption dir="auto" className={cn(heading, 'mb-0')}>{n.title}</figcaption>}
      <div className="max-w-full overflow-x-auto" tabIndex={0} role="group" aria-label={t('chat.genui.scrolls', { title: n.title || t('chat.genui.chart') })}>
      <svg viewBox={`0 0 ${W} ${H}`} role="img" aria-label={summary} className="h-auto w-full min-w-chart max-w-xl text-fg-muted">
        {ticks.map((tk) => <g key={tk}><line x1={L} x2={W - R} y1={y(tk)} y2={y(tk)} stroke="var(--border)" /><text x={L - 6} y={y(tk) + 4} textAnchor="end" fontSize="12" fill="currentColor">{fmt(tk)}</text></g>)}
        <line x1={L} x2={L} y1={T} y2={H - B} stroke="var(--border-strong)" /><line x1={L} x2={W - R} y1={y(Math.max(lo, 0))} y2={y(Math.max(lo, 0))} stroke="var(--border-strong)" />
        {n.kind === 'bar' ? n.points.map((p, i) => <rect key={i} x={x(i) - Math.max(2, step * 0.3)} width={Math.max(4, step * 0.6)} y={Math.min(y(p.value), y(0))} height={Math.max(1, Math.abs(y(p.value) - y(0)))} rx="2" fill="var(--accent)" />)
          : <><polyline fill="none" stroke="var(--accent)" strokeWidth="2" points={n.points.map((p, i) => `${x(i)},${y(p.value)}`).join(' ')} />{n.points.map((p, i) => <circle key={i} cx={x(i)} cy={y(p.value)} r="3" fill="var(--accent)" />)}</>}
        {n.points.map((p, i) => i % every === 0 && <text key={i} x={x(i)} y={H - B + 14} textAnchor="middle" fontSize="12" fill="currentColor">{p.label.length > 10 ? `${p.label.slice(0, 9)}…` : p.label}</text>)}
        <text x={(L + W - R) / 2} y={H - 8} textAnchor="middle" fontSize="12" fill="currentColor">{n.xLabel}</text>
        <text transform={`translate(12 ${(T + H - B) / 2}) rotate(-90)`} textAnchor="middle" fontSize="12" fill="currentColor">{n.yLabel}</text>
      </svg>
      </div>
      <p dir="auto" className="m-0 text-xs text-fg-muted">{summary}</p>
      <Button variant="ghost" size="lg" className="-mx-3 self-start px-3" aria-expanded={asTable} aria-controls={asTable ? tableId : undefined} onClick={() => setAsTable((v) => !v)}>
        {t(asTable ? 'chat.genui.hideTable' : 'chat.genui.showTable')}
      </Button>
      {asTable && (
        <div id={tableId} className={tableBox} tabIndex={0} role="region" aria-label={n.title || t('chat.genui.chart')}>
          <table className="w-full border-collapse text-left text-sm">
            <thead className="text-fg-muted"><tr><th scope="col" dir="auto" className={cn(cell, 'font-medium')}>{n.xLabel}</th><th scope="col" dir="auto" className={cn(cell, 'text-right font-medium')}>{n.yLabel}</th></tr></thead>
            <tbody>{n.points.map((p, i) => <tr key={i} className={rule}><td dir="auto" className={cn(cell, 'text-fg')}>{p.label}</td><td className={cn(cell, 'text-right tabular-nums text-fg')}>{fmt(finiteOr(p.value))}{n.unit ? <span dir="auto"> {n.unit}</span> : null}</td></tr>)}</tbody>
          </table>
        </div>
      )}
    </figure>
  );
}

/** Boxes and arrows, laid out for the width of the card (flow.ts) and grown with the person's text size. */
function Diagram({ n }: { n: DiagramNode }) {
  const frame = useRef<HTMLDivElement>(null);
  const [room, setRoom] = useState({ width: 320, scale: 1 });
  useLayoutEffect(() => {
    const el = frame.current;
    if (!el) return;
    const measure = () => {
      const scale = Math.max(1, (parseFloat(getComputedStyle(document.documentElement).fontSize) || 16) / 16);
      if (el.clientWidth > 0) setRoom((r) => (r.width === el.clientWidth && r.scale === scale ? r : { width: el.clientWidth, scale }));
    };
    measure();
    const watch = typeof ResizeObserver === 'function' ? new ResizeObserver(measure) : null;
    watch?.observe(el);
    return () => watch?.disconnect();
  }, []);
  const flow = useMemo(() => layoutFlow(n.nodes, n.edges, Math.min(640, room.width / room.scale)), [n, room]);
  const labelOf = (id: string) => n.nodes.find((v) => v.id === id)?.label ?? '';
  const summary = n.summary || t('chat.genui.flowSummary', { count: n.nodes.length, list: n.nodes.map((v) => v.label).join(', ') });
  const head = useId();
  return (
    <figure className="m-0 flex min-w-0 flex-col gap-3">
      {n.title && <figcaption dir="auto" className={cn(heading, 'mb-0')}>{n.title}</figcaption>}
      <div ref={frame} className="min-w-0 max-w-full overflow-x-auto">
        <svg data-genui-flow width={flow.w * room.scale} height={flow.h * room.scale} viewBox={`0 0 ${flow.w} ${flow.h}`} role="img" aria-label={summary} className="block text-fg">
          <defs><marker id={head} viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto"><path d="M0 0L10 5L0 10z" fill="var(--text-subtle)" /></marker></defs>
          {flow.arrows.map((a, i) => <path key={i} d={a.d} fill="none" stroke="var(--text-subtle)" strokeWidth="1.5" markerEnd={`url(#${head})`} />)}
          {flow.arrows.map((a, i) => a.label && (
            <g key={i}>
              <rect x={a.label.x - a.label.w / 2} y={a.label.y - FLOW_LABEL_H / 2} width={a.label.w} height={FLOW_LABEL_H} fill="var(--surface)" />
              <text x={a.label.x} y={a.label.y + 4} textAnchor="middle" fontSize="12" fill="var(--text-muted)">{a.label.text}</text>
            </g>
          ))}
          {flow.boxes.map((b) => (
            <g key={b.id}>
              <rect x={b.x} y={b.y} width={b.w} height={b.h} rx="8" fill="var(--selected)" />
              {b.lines.map((l, i) => <text key={i} x={b.x + b.w / 2} y={b.y + b.h / 2 + 4.5 + (i - (b.lines.length - 1) / 2) * FLOW_LINE} textAnchor="middle" fontSize={FLOW_TEXT} fill="currentColor">{l}</text>)}
            </g>
          ))}
        </svg>
      </div>
      {/* The arrows in words, for a screen reader: the picture alone would only name the boxes. */}
      {n.edges.length > 0 && <ul className="sr-only">{n.edges.map((e, i) => <li key={i} dir="auto">{`${labelOf(e.from)} → ${labelOf(e.to)}${e.label ? `: ${e.label}` : ''}`}</li>)}</ul>}
      {n.summary && <p dir="auto" className="m-0 break-words text-sm text-fg-muted">{n.summary}</p>}
    </figure>
  );
}

function Code({ title, text, diff }: { title?: string; text: string; diff?: boolean }) {
  return (
    <figure className="m-0 min-w-0">
      {title && <figcaption dir="auto" className={heading}>{title}</figcaption>}
      <pre tabIndex={0} aria-label={title || (diff ? t('chat.genui.diff') : t('chat.genui.code'))} className="max-w-full overflow-x-auto rounded-sm font-mono text-xs leading-relaxed text-fg outline-none focus-visible:ring-2 focus-visible:ring-ring">
        {diff ? text.split('\n').map((l, i) => <div key={i} className={cn('whitespace-pre', l.startsWith('+') && 'bg-success/15 text-success', l.startsWith('-') && 'bg-danger/15 text-danger')}>{l || ' '}</div>) : <code>{text}</code>}
      </pre>
    </figure>
  );
}

// A question in the chat. It is NOT a tool approval: neutral tone, yes and no as the same rows every choice has (buttons side by side
// are the approval's shape), a fixed header and footer the model cannot change, and no link to /api/tool-approvals. Answering grants nothing (plan §6).
function Confirm({ n, ctl }: { n: ConfirmNode; ctl: Ctl }) {
  const qid = useId();
  const picked = mineOf(ctl, n.id)?.event;
  return (
    <section data-testid="genui-confirm" aria-labelledby={qid} className="flex flex-col gap-3">
      <p className="m-0 text-xs font-medium text-fg-muted">{t('chat.genui.confirmHeader')}</p>
      <p id={qid} dir="auto" className="m-0 break-words text-base font-medium text-fg">{n.question}</p>
      {n.rows && <Pairs rows={n.rows} />}
      <div className="-my-1 flex flex-col">
        <TapRow first on={picked === 'yes'} ctl={ctl} label={n.yesLabel || t('chat.genui.yes')} onTap={() => ctl.submit(n.id, 'yes', {})} />
        <TapRow first={false} on={picked === 'no'} ctl={ctl} label={n.noLabel || t('chat.genui.no')} onTap={() => ctl.submit(n.id, 'no', {})} />
      </div>
      <p role="status" data-genui-note className="m-0 text-xs text-fg-muted">{ctl.held ? `${t('chat.genui.heldFirst')} ${t('chat.genui.confirmFooter')}` : t('chat.genui.confirmFooter')}</p>
    </section>
  );
}

// Key-value rows: two columns from the small breakpoint up; on a phone each value sits under its key.
function Pairs({ rows }: { rows: { key: string; value: string }[] }) {
  return (
    <dl className="m-0 grid grid-cols-1 gap-y-1 text-sm sm:grid-cols-label-value sm:gap-x-4">
      {rows.map((r, i) => <div key={i} className="contents"><dt dir="auto" className="break-words text-fg-muted">{r.key}</dt><dd dir="auto" className="m-0 break-words text-fg max-sm:mb-1">{r.value}</dd></div>)}
    </dl>
  );
}

function KeyValue({ n }: { n: KeyValueNode }) {
  return (
    <div>
      {n.title && <h3 dir="auto" className={heading}>{n.title}</h3>}
      <Pairs rows={n.rows} />
    </div>
  );
}

function Progress({ n }: { n: Extract<UiNode, { type: 'progress' }> }) {
  const doneN = n.steps.filter((s) => s.state === 'done').length;
  return (
    <div>
      {n.title && <h3 dir="auto" className={heading}>{n.title}</h3>}
      <p className="sr-only">{t('chat.genui.stepsDone', { done: doneN, total: n.steps.length })}</p>
      <ol className="m-0 flex list-none flex-col gap-2 p-0">
        {n.steps.map((s, i) => (
          <li key={i} className="flex items-start gap-2 text-sm" aria-current={s.state === 'active' ? 'step' : undefined}>
            {/* The spinner turns only when motion is welcome; with reduced motion it is a still icon. */}
            <span aria-hidden className="mt-0.5">{s.state === 'done' ? <Check className="size-4 text-success" /> : s.state === 'failed' ? <X className="size-4 text-danger" /> : s.state === 'active' ? <Loader2 className="size-4 text-brand motion-safe:animate-spin" /> : <CircleDashed className="size-4 text-fg-subtle" />}</span>
            <span className={cn('break-words', s.state === 'pending' ? 'text-fg-subtle' : 'text-fg')}><span dir="auto">{s.label}</span><span className="sr-only"> ({t(({ done: 'chat.genui.stDone', active: 'chat.genui.stActive', failed: 'chat.genui.stFailed', pending: 'chat.genui.stPending' } as const)[s.state])})</span></span>
          </li>
        ))}
      </ol>
    </div>
  );
}

/** `card` names this part of this card on this device (the checklist's ticks). */
function Node({ n, ctl, card }: { n: UiNode; ctl: Ctl; card: string }) {
  switch (n.type) {
    case 'choices': return <Choices n={n} ctl={ctl} />;
    case 'form': return <Form n={n} ctl={ctl} />;
    case 'checklist': return <Checklist n={n} card={card} />;
    case 'table': return <Table n={n} />;
    case 'chart': return <Chart n={n} />;
    case 'diagram': return <Diagram n={n} />;
    case 'code': return <Code title={n.title} text={n.text} />;
    case 'diff': return <Code title={n.title} text={n.text} diff />;
    case 'confirm': return <Confirm n={n} ctl={ctl} />;
    case 'keyvalue': return <KeyValue n={n} />;
    case 'progress': return <Progress n={n} />;
    case 'explainer': return (
      <div className="flex flex-col gap-2">
        <h3 dir="auto" className={cn(heading, 'mb-0')}>{n.heading}</h3>
        {n.blocks.map((b, i) => <p key={i} dir="auto" className="m-0 break-words text-base text-fg">{b}</p>)}
        {n.tryIt && <div className="mt-1"><Choices n={n.tryIt} ctl={ctl} /></div>}
      </div>
    );
  }
}

/** The answerable node an answer belongs to (choices, confirm, form, or an explainer's choices). */
function answerNode(spec: UiSpec, nodeId: string): ChoicesNode | ConfirmNode | FormNode | undefined {
  for (const n of spec.nodes) {
    if ((n.type === 'choices' || n.type === 'confirm' || n.type === 'form') && n.id === nodeId) return n;
    if (n.type === 'explainer' && n.tryIt?.id === nodeId) return n.tryIt;
  }
  return undefined;
}

/** The choices parts of a card, in its order. Two or more are answered together. */
const asked = (spec: UiSpec): ChoicesNode[] => spec.nodes.filter((n): n is ChoicesNode => n.type === 'choices');

/** A form's label is the model's text inside the person's own message, so it stands in quotes there and can't close them (#4471). */
const inQuotes = (label: string) => label.replace(/["“”„‟«»]/g, "'");
/** An answer in words: the labels picked, the yes or no label, or a form's lines, each a quoted label and the value entered. */
function answerParts(node: ChoicesNode | ConfirmNode | FormNode, a: UiAnswer): string[] {
  if (node.type === 'choices') { const pick = pickOf(a, node.id); return [...node.options.filter((o) => pick?.selected.includes(o.id)).map((o) => o.label), ...(pick?.other ? [pick.other] : [])]; }
  if (node.type === 'confirm') return [a.event === 'yes' ? node.yesLabel || t('chat.genui.yes') : node.noLabel || t('chat.genui.no')];
  const parts: string[] = [];
  for (const f of node.fields) {
    const v = a.value[f.id];
    if (v === undefined || v === '') continue;
    const shown = f.kind === 'checkbox' ? t(v === true ? 'chat.genui.yes' : 'chat.genui.no') : f.kind === 'select' ? f.options?.find((o) => o.id === v)?.label ?? String(v) : String(v);
    parts.push(t('chat.genui.answerForm', { label: inQuotes(f.label), value: shown }));
  }
  return parts;
}

/** The readable line an answer is sent as: the user's own bubble: the labels picked, the yes or no label, or the form's lines. The folded card
 *  above it already says "You picked …", so the bubble holds the answer alone. */
export function answerLine(spec: UiSpec, a: UiAnswer): string {
  const node = answerNode(spec, a.nodeId);
  if (!node) return '';
  const parts = answerParts(node, a);
  // Several questions: one line each, the answers alone. A question is the model's text, may hold line breaks, and this line is kept and sent as the
  // person's own words.
  if (a.event === 'choices') return asked(spec).map((q) => answerParts(q, a).join(', ')).join('\n');
  if (node.type !== 'form') return parts.join(', ');
  return parts.length ? parts.join('\n') : t('chat.genui.answerFormEmpty');
}

/** The folded line of an answered card: what was picked, or a form's values. A ticked box is named, an unticked one is left out; the opened card has it all. */
function foldedText(spec: UiSpec, a: UiAnswer): string {
  const node = answerNode(spec, a.nodeId);
  if (!node) return t('chat.genui.answerFormEmpty');
  if (node.type === 'choices') return t('chat.genui.picked', { answer: (a.event === 'choices' ? asked(spec) : [node]).flatMap((q) => answerParts(q, a)).join(' · ') });
  if (node.type === 'confirm') return t('chat.genui.answered', { answer: answerParts(node, a)[0] });
  const said = node.fields.flatMap((f) => {
    const v = a.value[f.id];
    if (v === undefined || v === '' || v === false) return [];
    return [f.kind === 'checkbox' ? f.label : f.kind === 'select' ? f.options?.find((o) => o.id === v)?.label ?? String(v) : String(v)];
  });
  return said.length ? t('chat.genui.answered', { answer: said.join(' · ') }) : t('chat.genui.answerFormEmpty');
}
const QUESTIONS: readonly UiNode['type'][] = ['choices', 'confirm', 'form'];

export interface GenUiProps {
  uiId: string;
  spec: unknown;
  /** The plain text the server wrote for the card: shown instead when the card cannot be drawn. */
  fallback?: string;
  /** The reply read outside content (web, mail, files) before this card. */
  untrusted?: boolean;
  /** The answer the user turn after this reply gave (and whether it is still on its way). */
  answer?: UiAnswer;
  answerPending?: boolean;
  /** The card can no longer be answered: another turn followed, or the server refused an answer. Shown as "Not answered". */
  closed?: boolean;
  /** The reply is still streaming: the controls wait for it to finish. */
  waiting?: boolean;
  /** Why it waits: a tool approval in the same reply is still open. The card says so in one line. */
  held?: boolean;
  /** Sends the answer (use-chat answerUi). Without it the card is open but sends nothing. */
  onAnswer?: (answer: UiAnswer, line: string) => Promise<AnswerResult>;
}

type Phase = 'idle' | 'sending' | 'failed' | 'invalid' | 'refused';

/** A `ui` message part. An invalid spec renders the plain-text fallback instead (never throws). */
export function GenUi({ uiId, spec, fallback, untrusted, answer, answerPending = false, closed = false, waiting = false, held = false, onAnswer }: GenUiProps) {
  const result = useMemo(() => validateSpec(spec), [spec]);
  const [phase, setPhase] = useState<Phase>('idle');
  const busyRef = useRef(false);
  const sentHere = useRef(false);
  const foldRef = useRef<HTMLButtonElement>(null);
  const [opened, setOpened] = useState<boolean | null>(null);
  const bodyId = useId();
  const [drafts, setDrafts] = useState<Dict<Draft>>(() => dict());
  const answered = !!answer && !answerPending;
  const shut = closed || phase === 'refused';
  // After an answer (taken, or refused as no longer answerable) focus moves to the folded line. Never on arrival or reload.
  useEffect(() => {
    if (sentHere.current && (answered || shut)) { sentHere.current = false; foldRef.current?.focus(); }
  }, [answered, shut]);
  if (!result.ok) {
    return fallback ? <div data-genui="fallback" dir="auto" className="whitespace-pre-wrap break-words text-sm text-fg-muted">{fallback}</div> : null;
  }
  const s: UiSpec = result.spec;
  const sending = !answered && (answerPending || phase === 'sending');
  const submit: Submit = (nodeId, event, value) => {
    if (busyRef.current || !onAnswer) return; // a second click while the first is on its way is ignored
    busyRef.current = true;
    sentHere.current = true;
    setPhase('sending');
    const a: UiAnswer = { uiId, nodeId, event, value };
    void onAnswer(a, answerLine(s, a)).then((r) => {
      if (r === 'sent') return; // the user turn now pairs with this card (answer prop)
      busyRef.current = false;
      setPhase(r === 'locked' ? 'refused' : r === 'invalid' ? 'invalid' : 'failed');
      if (r !== 'locked') sentHere.current = false; // focus stays on the control that sent it
    }, () => { busyRef.current = false; sentHere.current = false; setPhase('failed'); });
  };
  // A card that only shows something was never a question: it never reads "Not answered".
  const asks = s.nodes.some((n) => QUESTIONS.includes(n.type) || (n.type === 'explainer' && !!n.tryIt));
  const done = asks && !waiting && (answered || shut);
  const questions = asked(s);
  const group: Group | undefined = questions.length > 1 ? { asked: questions, draftOf: (k) => drafts[k] ?? NO_DRAFT, setDraft: (k, d) => setDrafts((p) => withKey(p, k, d)) } : undefined;
  const ctl: Ctl = { group, locked: waiting || answered || shut, busy: sending, closed: answered || shut, held: waiting && held, answer: answered ? answer : undefined, submit };
  const problem = answered || sending || shut ? '' : phase === 'failed' ? t('chat.genui.sendFailed') : phase === 'invalid' ? t('chat.genui.answerInvalid') : '';
  // A card that also shows data (a table, a chart) stays open, answered or not: neither answering nor moving on may take the data away.
  const open = !done || (opened ?? s.nodes.some((n) => !QUESTIONS.includes(n.type)));
  const asksPlainly = s.nodes.some((n) => n.type === 'confirm' && n.id === answer?.nodeId);
  const Mark = !answered ? Circle : asksPlainly ? MessageCircle : Check;
  return (
    <div data-genui={uiId} className="flex min-w-0 max-w-full flex-col">
      {done && (
        <button ref={foldRef} type="button" data-genui-fold aria-expanded={open} aria-controls={open ? bodyId : undefined} onClick={() => setOpened(!open)}
          className="-mx-2 flex min-h-12 items-center gap-2 rounded-md px-2 text-left text-sm text-fg-subtle outline-none transition-colors duration-fast hover:text-fg-muted focus-visible:ring-2 focus-visible:ring-ring">
          <Mark aria-hidden className="size-4 shrink-0" />
          <span data-genui-status className="min-w-0 truncate">{answered ? foldedText(s, answer!) : t('chat.genui.notAnswered')}</span>
          <ChevronDown aria-hidden className={cn('ms-auto size-4 shrink-0 transition-transform duration-sm ease-standard motion-reduce:transition-none', open && 'rotate-180')} />
        </button>
      )}
      {open && (
        <div id={bodyId} className={cn(card, 'flex min-w-0 max-w-full flex-col gap-4')}>
          {untrusted && <p role="note" data-genui-untrusted className="m-0 text-xs text-fg-muted">{t('chat.genui.untrustedNote')}</p>}
          {s.nodes.map((n, i) => <div key={i} className={cn('min-w-0', i > 0 && cn(rule, 'pt-4'))}><Node n={n} ctl={ctl} card={`${uiId}:${i}`} />{group && !ctl.closed && n === questions[questions.length - 1] && <GroupSend group={group} ctl={ctl} />}</div>)}
          {/* Always there while the card can be answered, so a screen reader hears the line come. A confirm question has it as its own last line. */}
          {!ctl.closed && s.nodes.some((n) => n.type === 'choices' || n.type === 'form') && !s.nodes.some((n) => n.type === 'confirm') && <p role="status" data-genui-note className={ctl.held ? 'm-0 text-xs text-fg-muted' : 'sr-only'}>{ctl.held ? t('chat.genui.heldFirst') : ''}</p>}
          {sending && <p role="status" data-genui-status className="m-0 text-sm text-fg-muted">{t('chat.genui.sending')}</p>}
          {problem && <p role="alert" data-genui-error className="m-0 text-sm text-danger">{problem}</p>}
        </div>
      )}
    </div>
  );
}
