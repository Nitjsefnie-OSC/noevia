import { useEffect, useId, useMemo, useRef, useState } from 'react';
import { ArrowUp, Check, ChevronDown, Circle, CircleDashed, Loader2, MessageCircle, X } from 'lucide-react';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { cn } from '../lib/utils';
import { LIMITS, validateSpec, type ChartNode, type ChecklistNode, type ChoicesNode, type ConfirmNode, type DiagramNode, type FormNode, type KeyValueNode, type TableNode, type UiNode, type UiSpec } from './schema';
import type { UiAnswer, UiAnswerEvent } from '../../shared/genui-answer';
import { t } from '../i18n';
import { formatCount } from '../i18n/format';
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
interface Ctl { locked: boolean; busy: boolean; /** Answered or no longer answerable: nothing left to send. */ closed: boolean; answer?: UiAnswer; submit: Submit }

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
/** A checkbox drawn like the choice rows' round marks. The input itself is the control: only its look is ours. */
function Tick(props: React.ComponentProps<'input'>) {
  return (
    <span className="relative flex size-4.5 shrink-0">
      <input {...props} type="checkbox" className={cn(hollow, 'peer m-0 size-full appearance-none rounded-sm outline-none checked:border-fg checked:bg-fg focus-visible:ring-2 focus-visible:ring-ring')} />
      <Check aria-hidden strokeWidth={3} className="forced-mark pointer-events-none absolute inset-0 m-auto size-3 text-bg opacity-0 peer-checked:opacity-100" />
    </span>
  );
}

const selectedOf = (a: UiAnswer | undefined): string[] => (Array.isArray(a?.value.selected) ? (a!.value.selected as unknown[]).filter((x): x is string => typeof x === 'string') : []);
const mineOf = (ctl: Ctl, id: string) => (ctl.answer?.nodeId === id ? ctl.answer : undefined);

function Radio({ on }: { on: boolean }) {
  return <span aria-hidden className={cn(hollow, 'flex size-4.5 shrink-0 items-center justify-center rounded-full', on ? 'border-fg' : 'group-enabled/row:group-hover/row:border-fg')}>{on && <span className="forced-outline size-2.5 rounded-full bg-fg" />}</span>;
}

function Choices({ n, ctl }: { n: ChoicesNode; ctl: Ctl }) {
  const [picked, setPicked] = useState<string[]>([]);
  const mine = mineOf(ctl, n.id);
  const chosen = mine ? selectedOf(mine) : picked;
  const off = ctl.locked || ctl.busy;
  const toggle = (i: string) => { if (!off) setPicked((p) => (p.includes(i) ? p.filter((x) => x !== i) : [...p, i])); };
  return (
    <fieldset className={cn('flex min-w-0 flex-col', (n.mode === 'single' || ctl.closed) && '-mb-2')}>
      {n.prompt && <legend dir="auto" className={cn(heading, 'mb-1')}>{n.prompt}</legend>}
      {n.options.map((o, i) => {
        const on = chosen.includes(o.id);
        const passedOver = ctl.locked && !on;
        const row = cn('group/row -mx-4 flex min-h-12 items-stretch gap-3 px-4 text-left text-base outline-none transition-colors duration-fast', off ? 'cursor-default' : 'cursor-pointer hover:bg-hover');
        const text = (
          <span className={cn('flex min-w-0 flex-1 flex-col justify-center py-3', i > 0 && rule)}>
            <span dir="auto" className={cn('block break-words', passedOver ? 'text-fg-muted' : 'text-fg')}>{o.label}</span>
            {o.description && <span dir="auto" className="block break-words text-sm text-fg-muted">{o.description}</span>}
          </span>
        );
        return n.mode === 'single' ? (
          <button key={o.id} type="button" className={cn(row, 'focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring')} aria-pressed={on} disabled={ctl.locked} aria-disabled={ctl.busy || undefined}
            onClick={() => { if (off) return; setPicked([o.id]); ctl.submit(n.id, 'choice', { selected: [o.id] }); }}>
            <span className="flex items-center"><Radio on={on} /></span>{text}
          </button>
        ) : (
          <label key={o.id} className={row}>
            <span className="flex items-center"><Tick checked={on} disabled={ctl.locked} aria-disabled={ctl.busy || undefined} onChange={() => toggle(o.id)} /></span>{text}
          </label>
        );
      })}
      {n.mode === 'multi' && !mine && !ctl.closed && (
        <div className="mt-3 flex justify-end"><SendButton shared label={n.submitLabel} ctl={ctl} off={picked.length === 0} onClick={() => { if (!off && picked.length) ctl.submit(n.id, 'choice', { selected: picked }); }} /></div>
      )}
    </fieldset>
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

// Experimental (Show unfinished only): ticks stay on this page and are never sent.
function Checklist({ n, ctl }: { n: ChecklistNode; ctl: Ctl }) {
  const [on, setOn] = useState<Dict<boolean>>(() => dict(n.items.map((i) => [i.id, i.checked === true] as const)));
  return (
    <fieldset className="flex flex-col">
      {n.title && <legend dir="auto" className={heading}>{n.title}</legend>}
      {n.items.map((i) => (
        <label key={i.id} className="flex min-h-11 cursor-pointer items-center gap-3 text-base text-fg">
          <Tick checked={on[i.id]} disabled={ctl.locked} onChange={(e) => setOn((p) => withKey(p, i.id, e.target.checked))} />
          <span dir="auto" className={cn('break-words', on[i.id] && 'text-fg-muted line-through')}>{i.label}</span>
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

function Diagram({ n }: { n: DiagramNode }) {
  const layout = useMemo(() => {
    const depth = new Map(n.nodes.map((v) => [v.id, 0]));
    for (let pass = 0; pass < n.nodes.length; pass++) for (const e of n.edges) if (e.from !== e.to && (depth.get(e.to) ?? 0) <= (depth.get(e.from) ?? 0) && (depth.get(e.from) ?? 0) < n.nodes.length - 1) depth.set(e.to, (depth.get(e.from) ?? 0) + 1);
    const layers: string[][] = [];
    for (const v of n.nodes) (layers[depth.get(v.id)!] ||= []).push(v.id);
    const rows: string[][] = [];
    for (const l of layers) if (l) for (let i = 0; i < l.length; i += 3) rows.push(l.slice(i, i + 3));
    const pos = new Map<string, { x: number; y: number }>();
    rows.forEach((r, ri) => r.forEach((id, ci) => pos.set(id, { x: 250 + (ci - (r.length - 1) / 2) * 160, y: 30 + ri * 80 })));
    return { pos, h: Math.max(1, rows.length - 1) * 80 + 60 };
  }, [n]);
  const lines = (s: string) => { const w = s.split(/\s+/); const out: string[] = ['']; for (const x of w) { if ((out[out.length - 1] + ' ' + x).trim().length > 18 && out[out.length - 1]) out.push(x); else out[out.length - 1] = (out[out.length - 1] + ' ' + x).trim(); } return out.slice(0, 2).map((l, i, a) => (i === 1 && out.length > 2 ? `${l.slice(0, 16)}…` : l.length > 20 ? `${l.slice(0, 19)}…` : l) && a[i].length > 20 ? `${a[i].slice(0, 19)}…` : a[i]); };
  const summary = n.summary || t('chat.genui.flowSummary', { count: n.nodes.length, list: n.nodes.map((v) => v.label).join(', ') });
  const mid = useId();
  return (
    <figure className="m-0 flex flex-col gap-2">
      {n.title && <figcaption dir="auto" className={cn(heading, 'mb-0')}>{n.title}</figcaption>}
      <div className="max-w-full overflow-x-auto" tabIndex={0} role="group" aria-label={t('chat.genui.scrolls', { title: n.title || t('chat.genui.diagram') })}>
      <svg viewBox={`0 0 500 ${layout.h}`} role="img" aria-label={summary} className="h-auto w-full min-w-diagram max-w-xl text-fg">
        <defs><marker id={mid} viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0 0L10 5L0 10z" fill="var(--border-strong)" /></marker></defs>
        {n.edges.map((e, i) => { const a = layout.pos.get(e.from)!, b = layout.pos.get(e.to)!; if (e.from === e.to) return null; const down = b.y > a.y; const sx = a.x, sy = down ? a.y + 22 : b.y > a.y - 1 ? a.y : a.y - 22; const ex = b.x, ey = down ? b.y - 22 : b.y + 22; const same = b.y === a.y; return <g key={i}><path d={same ? `M${a.x + (b.x > a.x ? 70 : -70)} ${a.y}L${b.x + (b.x > a.x ? -70 : 70)} ${b.y}` : `M${sx} ${sy}L${ex} ${ey}`} stroke="var(--border-strong)" strokeWidth="1.5" fill="none" markerEnd={`url(#${mid})`} />{e.label && <text x={(sx + ex) / 2 + 4} y={(sy + ey) / 2 - 4} fontSize="12" fill="var(--text-muted)">{e.label.slice(0, 18)}</text>}</g>; })}
        {n.nodes.map((v) => { const p = layout.pos.get(v.id)!; const ls = lines(v.label); return <g key={v.id}><rect x={p.x - 70} y={p.y - 22} width="140" height="44" rx="8" fill="var(--elevated)" stroke="var(--border-strong)" />{ls.map((l, i) => <text key={i} x={p.x} y={p.y + 4 + (i - (ls.length - 1) / 2) * 14} textAnchor="middle" fontSize="12" fill="currentColor">{l}</text>)}</g>; })}
      </svg>
      </div>
      <p dir="auto" className="text-xs text-fg-muted">{summary}</p>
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

// A question in the chat. It is NOT a tool approval: neutral tone, two plain buttons, a fixed header and footer the
// model cannot change, and no link to /api/tool-approvals. Answering grants nothing (plan §6).
function Confirm({ n, ctl }: { n: ConfirmNode; ctl: Ctl }) {
  const qid = useId();
  const picked = mineOf(ctl, n.id)?.event;
  const off = ctl.locked || ctl.busy;
  const answer = (e: 'yes' | 'no') => { if (!off) ctl.submit(n.id, e, {}); };
  return (
    <section data-testid="genui-confirm" aria-labelledby={qid} className="flex flex-col gap-3">
      <p className="m-0 text-xs font-medium text-fg-muted">{t('chat.genui.confirmHeader')}</p>
      <p id={qid} dir="auto" className="m-0 break-words text-base font-medium text-fg">{n.question}</p>
      {n.rows && <Pairs rows={n.rows} />}
      <div className="flex flex-wrap gap-2">
        <Button size="lg" variant="secondary" aria-pressed={picked === 'yes'} disabled={ctl.locked} aria-disabled={ctl.busy || undefined} onClick={() => answer('yes')}><span dir="auto">{n.yesLabel || t('chat.genui.yes')}</span></Button>
        <Button size="lg" variant="secondary" aria-pressed={picked === 'no'} disabled={ctl.locked} aria-disabled={ctl.busy || undefined} onClick={() => answer('no')}><span dir="auto">{n.noLabel || t('chat.genui.no')}</span></Button>
      </div>
      <p className="m-0 text-xs text-fg-muted">{t('chat.genui.confirmFooter')}</p>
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

function Node({ n, ctl }: { n: UiNode; ctl: Ctl }) {
  switch (n.type) {
    case 'choices': return <Choices n={n} ctl={ctl} />;
    case 'form': return <Form n={n} ctl={ctl} />;
    case 'checklist': return <Checklist n={n} ctl={ctl} />;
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

/** An answer in words: the labels picked, the yes or no label, or a form's "Label: value" lines. Model labels are quoted as written. */
function answerParts(node: ChoicesNode | ConfirmNode | FormNode, a: UiAnswer): string[] {
  if (node.type === 'choices') { const sel = selectedOf(a); return node.options.filter((o) => sel.includes(o.id)).map((o) => o.label); }
  if (node.type === 'confirm') return [a.event === 'yes' ? node.yesLabel || t('chat.genui.yes') : node.noLabel || t('chat.genui.no')];
  const parts: string[] = [];
  for (const f of node.fields) {
    const v = a.value[f.id];
    if (v === undefined || v === '') continue;
    const shown = f.kind === 'checkbox' ? t(v === true ? 'chat.genui.yes' : 'chat.genui.no') : f.kind === 'select' ? f.options?.find((o) => o.id === v)?.label ?? String(v) : String(v);
    parts.push(t('chat.genui.answerForm', { label: f.label, value: shown }));
  }
  return parts;
}

/** The readable line an answer is sent as: the user's own bubble ("Picked: …", "Answered: yes", or the form's lines). */
export function answerLine(spec: UiSpec, a: UiAnswer): string {
  const node = answerNode(spec, a.nodeId);
  if (!node) return '';
  const parts = answerParts(node, a);
  if (node.type === 'choices') return t('chat.genui.answerPicked', { choices: parts.join(', ') });
  if (node.type === 'confirm') return t(a.event === 'yes' ? 'chat.genui.answerYes' : 'chat.genui.answerNo');
  return parts.length ? parts.join('\n') : t('chat.genui.answerFormEmpty');
}

/** The folded line of an answered card: what was picked, or a form's values. A ticked box is named, an unticked one is left out; the opened card has it all. */
function foldedText(spec: UiSpec, a: UiAnswer): string {
  const node = answerNode(spec, a.nodeId);
  if (!node) return t('chat.genui.answerFormEmpty');
  if (node.type === 'choices') return t('chat.genui.picked', { answer: answerParts(node, a).join(' · ') });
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
  /** Sends the answer (use-chat answerUi). Without it the card is open but sends nothing. */
  onAnswer?: (answer: UiAnswer, line: string) => Promise<AnswerResult>;
}

type Phase = 'idle' | 'sending' | 'failed' | 'invalid' | 'refused';

/** A `ui` message part. An invalid spec renders the plain-text fallback instead (never throws). */
export function GenUi({ uiId, spec, fallback, untrusted, answer, answerPending = false, closed = false, waiting = false, onAnswer }: GenUiProps) {
  const result = useMemo(() => validateSpec(spec), [spec]);
  const [phase, setPhase] = useState<Phase>('idle');
  const busyRef = useRef(false);
  const asked = useRef(false);
  const foldRef = useRef<HTMLButtonElement>(null);
  const [opened, setOpened] = useState<boolean | null>(null);
  const bodyId = useId();
  const answered = !!answer && !answerPending;
  const shut = closed || phase === 'refused';
  // After an answer (taken, or refused as no longer answerable) focus moves to the folded line. Never on arrival or reload.
  useEffect(() => {
    if (asked.current && (answered || shut)) { asked.current = false; foldRef.current?.focus(); }
  }, [answered, shut]);
  if (!result.ok) {
    return fallback ? <div data-genui="fallback" dir="auto" className="whitespace-pre-wrap break-words text-sm text-fg-muted">{fallback}</div> : null;
  }
  const s: UiSpec = result.spec;
  const sending = !answered && (answerPending || phase === 'sending');
  const submit: Submit = (nodeId, event, value) => {
    if (busyRef.current || !onAnswer) return; // a second click while the first is on its way is ignored
    busyRef.current = true;
    asked.current = true;
    setPhase('sending');
    const a: UiAnswer = { uiId, nodeId, event, value };
    void onAnswer(a, answerLine(s, a)).then((r) => {
      if (r === 'sent') return; // the user turn now pairs with this card (answer prop)
      busyRef.current = false;
      setPhase(r === 'locked' ? 'refused' : r === 'invalid' ? 'invalid' : 'failed');
      if (r !== 'locked') asked.current = false; // focus stays on the control that sent it
    }, () => { busyRef.current = false; asked.current = false; setPhase('failed'); });
  };
  const done = !waiting && (answered || shut);
  const ctl: Ctl = { locked: waiting || answered || shut, busy: sending, closed: answered || shut, answer: answered ? answer : undefined, submit };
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
          {s.nodes.map((n, i) => <div key={i} className={cn('min-w-0', i > 0 && cn(rule, 'pt-4'))}><Node n={n} ctl={ctl} /></div>)}
          {sending && <p role="status" data-genui-status className="m-0 text-sm text-fg-muted">{t('chat.genui.sending')}</p>}
          {problem && <p role="alert" data-genui-error className="m-0 text-sm text-danger">{problem}</p>}
        </div>
      )}
    </div>
  );
}
