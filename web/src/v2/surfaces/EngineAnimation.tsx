import { useEffect, useMemo, useRef, useState } from 'react';
import { Maximize2, Pause, Play } from 'lucide-react';
import { cn } from '../lib/utils';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '../components/ui/dialog';
import { useT } from '../i18n';
import { formatFixed } from '../i18n/format';
import '../i18n/engine';
import { useReducedMotion } from './LayerStrip';
import { flowSpeed, isMoving, litCells, siliconFrame, type SiliconFrame } from '../data/engine-silicon';
import type { DevicesReading } from '../data/engine-devices-parse';
import { useBrain, type BrainGraph } from '../data/brain-activity';

// The live engine animation (owner order 2026-12-09, plan 2026-12-06-noevia-live-silicon-telemetry): the processor, each graphics card and the memory, with
// work flowing between them while a model is busy. It draws what GET /api/engine/devices says (the stream Engine Live already reads); the facts are also
// written as words under the picture, so the drawing is never the only way to read them. Moving parts are SVG elements held in refs and changed by one
// requestAnimationFrame loop: no React state changes per frame. The loop runs only while the server says a model is busy AND the reading is current, the tab
// is visible and motion is allowed; every other state is one still frame. A second tab, "Brain", shows the pages a chat reads and writes, once the server has them.

const CPU_CELLS = 8;
const DIE_CELLS = 16; // 4 x 4
const DOTS = 3;

const pctWords = (n: number | null) => (n == null ? null : Math.round(n));

interface Targets { cpu: number; ram: number; gpu: number[]; vram: number[] }
const targetsOf = (f: SiliconFrame): Targets => ({
  cpu: litCells(f.cpuPct, CPU_CELLS) / CPU_CELLS,
  ram: f.ramFrac ?? 0,
  gpu: f.gpus.map((g) => litCells(g.utilPct, DIE_CELLS) / DIE_CELLS),
  vram: f.gpus.map((g) => g.memFrac ?? 0),
});

/** The engine picture. `frame` is the whole truth: the component keeps no readings of its own. */
export function SiliconCanvas({ frame, reduced }: { frame: SiliconFrame; reduced: boolean }) {
  const cpuCells = useRef<(SVGRectElement | null)[]>([]);
  const dieCells = useRef<(SVGRectElement | null)[][]>([]);
  const dots = useRef<(SVGCircleElement | null)[]>([]);
  const vramBars = useRef<(SVGRectElement | null)[]>([]);
  const ramBar = useRef<SVGRectElement | null>(null);
  const shown = useRef<Targets | null>(null);
  const frameRef = useRef(frame);
  frameRef.current = frame;
  const n = frame.gpus.length;
  const moving = !reduced && isMoving(frame);
  const unknown = frame.state === 'unknown' || frame.state === 'none';

  useEffect(() => {
    let raf = 0;
    let last = 0;
    const paint = (time: number, ease: boolean) => {
      const f = frameRef.current;
      const want = targetsOf(f);
      const was = shown.current;
      // The values shown glide to the new targets (a reading arrives every two seconds); a still frame, a new card count or the first frame jump straight there.
      const glide = (a: number | undefined, b: number) => (ease && a != null ? a + (b - a) * 0.12 : b);
      const next: Targets = {
        cpu: glide(was?.cpu, want.cpu), ram: glide(was?.ram, want.ram),
        gpu: want.gpu.map((b, i) => glide(was?.gpu[i], b)), vram: want.vram.map((b, i) => glide(was?.vram[i], b)),
      };
      shown.current = next;
      const run = isMoving(f) && !reduced;
      const t = time / 1000;
      const shimmer = (i: number, rate: number) => 0.78 + 0.22 * Math.sin(t * rate + i * 1.7);
      cpuCells.current.forEach((el, i) => {
        if (!el) return;
        const lit = i < Math.round(next.cpu * CPU_CELLS);
        el.setAttribute('opacity', String(lit ? (run ? shimmer(i, 5) : 1) : 0.2));
      });
      next.gpu.forEach((g, gi) => {
        const cells = dieCells.current[gi] ?? [];
        const lit = Math.round(g * DIE_CELLS);
        cells.forEach((el, i) => {
          if (!el) return;
          const on = i < lit;
          el.setAttribute('opacity', String(on ? (run ? shimmer(i + gi * 5, 6 + (i % 3)) : 1) : 0.2));
        });
        const bar = vramBars.current[gi];
        if (bar) bar.setAttribute('width', String(Math.round(next.vram[gi] * 1000) / 10));
      });
      if (ramBar.current) ramBar.current.setAttribute('width', String(Math.round(next.ram * 2000) / 10));
      const speed = flowSpeed(f.tokensPerSecond);
      dots.current.forEach((el, i) => {
        if (!el) return;
        if (!run) { el.setAttribute('opacity', '0'); return; }
        const p = (t * speed + i / DOTS) % 1;
        el.setAttribute('transform', `translate(0 ${Math.round(p * 56 * 10) / 10})`);
        el.setAttribute('opacity', String(Math.sin(p * Math.PI)));
      });
    };
    const loop = (time: number) => {
      // About 30 frames a second is plenty for this size of drawing.
      if (time - last >= 33) { last = time; paint(time, true); }
      raf = requestAnimationFrame(loop);
    };
    if (moving) {
      raf = requestAnimationFrame(loop);
    } else {
      paint(0, false);
    }
    const onVisible = () => { if (document.visibilityState === 'hidden') cancelAnimationFrame(raf); else if (moving) raf = requestAnimationFrame(loop); };
    document.addEventListener('visibilitychange', onVisible);
    return () => { cancelAnimationFrame(raf); document.removeEventListener('visibilitychange', onVisible); };
    // A new frame changes what is drawn; the loop itself only restarts when moving starts or stops, or the number of cards changes.
  }, [moving, reduced, n, frame]);

  const dieW = n > 0 ? 200 / n - (n > 1 ? 6 : 0) : 0;
  const cell = Math.min(10, (dieW - 8) / 4);
  const line = unknown ? '4 3' : undefined;
  return (
    <svg data-silicon={frame.state} data-silicon-motion={moving ? 'moving' : 'still'} viewBox="0 0 240 200" aria-hidden focusable="false" className="h-auto w-full text-fg-muted">
      {/* The processor: eight cells lit by how busy it is. */}
      <rect x="20" y="6" width="200" height="30" rx="6" className="fill-none stroke-border" strokeDasharray={line} />
      {Array.from({ length: CPU_CELLS }, (_, i) => (
        <rect key={i} ref={(el) => { cpuCells.current[i] = el; }} x={26 + i * 24.5} y="13" width="20" height="16" rx="3" className={unknown || frame.cpuPct == null ? 'fill-seg-track' : 'fill-seg-kv'} opacity="0.2" />
      ))}
      {/* Work flowing from the processor down to the cards. */}
      <line x1="120" y1="40" x2="120" y2="100" className="stroke-border" strokeDasharray="2 3" />
      <g transform="translate(0 40)">
        {Array.from({ length: DOTS }, (_, i) => (
          <circle key={i} ref={(el) => { dots.current[i] = el; }} cx="120" cy="0" r="3.5" className="fill-seg-kv" opacity="0" />
        ))}
      </g>
      {/* Each graphics card: a die of 16 cells lit by its busy share, and a bar for the memory in use. */}
      {frame.gpus.map((g, gi) => {
        const x = 20 + gi * (dieW + 6);
        return (
          <g key={g.id} data-gpu={g.id}>
            <rect x={x} y="104" width={dieW} height="66" rx="6" className="fill-none stroke-border" strokeDasharray={line} />
            {Array.from({ length: DIE_CELLS }, (_, i) => (
              <rect
                key={i}
                ref={(el) => { (dieCells.current[gi] ??= [])[i] = el; }}
                x={x + 4 + (i % 4) * ((dieW - 8) / 4) + ((dieW - 8) / 4 - cell) / 2}
                y={110 + Math.floor(i / 4) * 14.5}
                width={cell} height="11" rx="2" className={g.utilPct == null ? 'fill-seg-track' : 'fill-seg-model'} opacity="0.2"
              />
            ))}
            <rect x={x} y="176" width={dieW} height="6" rx="3" className={cn('fill-seg-track', g.memFrac == null && 'stroke-border')} strokeDasharray={g.memFrac == null ? '3 2' : undefined} />
            <svg x={x} y="176" width={dieW} height="6" viewBox="0 0 100 6" preserveAspectRatio="none">
              <rect ref={(el) => { vramBars.current[gi] = el; }} x="0" y="0" width="0" height="6" rx="3" className="fill-seg-kv" />
            </svg>
          </g>
        );
      })}
      {/* The computer's own memory. */}
      <rect x="20" y="190" width="200" height="6" rx="3" className={cn('fill-seg-track', frame.ramFrac == null && 'stroke-border')} strokeDasharray={frame.ramFrac == null ? '3 2' : undefined} />
      <svg x="20" y="190" width="200" height="6" viewBox="0 0 200 6" preserveAspectRatio="none">
        <rect ref={ramBar} x="0" y="0" width="0" height="6" rx="3" className="fill-seg-model" />
      </svg>
    </svg>
  );
}

/** The facts under the picture, in words. */
function Facts({ frame, live }: { frame: SiliconFrame; live: boolean }) {
  const t = useT();
  const state = frame.state === 'busy' ? t('engine.now.busy') : frame.state === 'loading' ? t('engine.now.loading') : frame.state === 'idle' ? t('engine.now.idle') : t('engine.live.notMeasured');
  const speed = frame.tokensPerSecond != null ? t('engine.tune.tokS', { n: formatFixed(frame.tokensPerSecond, 1) }) : null;
  const unmeasured = <span className="text-fg-muted">{t('engine.live.notMeasured')}</span>;
  return (
    <>
      <p data-anim-state={frame.state} className="flex flex-wrap items-baseline justify-between gap-x-3 text-sm">
        <span className="font-medium text-fg">{state}</span>
        {speed && live && <span className="tabular-nums text-fg-muted">{speed}</span>}
      </p>
      {!live && <p data-anim-old className="text-xs text-fg-muted">{t('engine.now.old')}</p>}
      <dl className="grid grid-cols-fact gap-x-3 gap-y-1 text-xs">
        <dt className="text-fg-muted">{t('engine.anim.cpu')}</dt>
        <dd className="text-right tabular-nums text-fg">{frame.cpuPct == null ? unmeasured : t('engine.anim.busyPct', { pct: String(pctWords(frame.cpuPct)) })}</dd>
        {frame.gpus.map((g, i) => (
          <div key={g.id} className="contents">
            <dt className="min-w-0 truncate text-fg-muted" title={g.name ?? undefined}>{g.name ?? t('engine.anim.gpu', { n: String(i + 1) })}</dt>
            <dd className="text-right tabular-nums text-fg">
              {g.utilPct == null ? unmeasured : t('engine.anim.busyPct', { pct: String(pctWords(g.utilPct)) })}
              {g.memFrac != null && <span className="text-fg-muted"> · {t('engine.anim.memPct', { pct: String(Math.round(g.memFrac * 100)) })}</span>}
            </dd>
          </div>
        ))}
        <dt className="text-fg-muted">{t('engine.anim.ram')}</dt>
        <dd className="text-right tabular-nums text-fg">{frame.ramFrac == null ? unmeasured : `${Math.round(frame.ramFrac * 100)}%`}</dd>
      </dl>
    </>
  );
}

const RECENT_MS = 6000;
const COLS = 5;

/** The Brain tab: the pages a chat read or wrote, as nodes in a ring with an edge from the chat's own page. A node lights when an event arrives and fades. */
export function BrainCanvas({ graph, reduced }: { graph: BrainGraph; reduced: boolean }) {
  const t = useT();
  const nodes = useRef<Map<string, SVGCircleElement | null>>(new Map());
  const graphRef = useRef(graph);
  graphRef.current = graph;
  const names = graph.nodes;
  const where = (i: number, total: number) => {
    if (i === 0) return { x: 120, y: 100 };
    const a = ((i - 1) / Math.max(1, total - 1)) * Math.PI * 2 - Math.PI / 2;
    return { x: 120 + 82 * Math.cos(a), y: 100 + 74 * Math.sin(a) };
  };
  const pos = new Map(names.map((p, i) => [p.name, where(i, names.length)]));
  useEffect(() => {
    let raf = 0;
    const paint = () => {
      const now = performance.now();
      let any = false;
      for (const p of graphRef.current.nodes) {
        const el = nodes.current.get(p.name);
        if (!el) continue;
        const age = now - p.litAt;
        const k = p.litAt > 0 && age < RECENT_MS ? 1 - age / RECENT_MS : 0;
        if (k > 0) any = true;
        el.setAttribute('opacity', String(0.35 + 0.65 * k));
        el.setAttribute('r', String(reduced ? 7 : 5 + 4 * k));
      }
      if (any && !reduced) raf = requestAnimationFrame(paint);
    };
    paint();
    return () => cancelAnimationFrame(raf);
  }, [graph, reduced]);
  return (
    <svg data-brain-graph viewBox="0 0 240 200" role="img" aria-label={t('engine.anim.brainAria')} focusable="false" className="h-auto w-full text-fg-muted">
      {graph.edges.map((e) => {
        const a = pos.get(e.from); const b = pos.get(e.to);
        return a && b ? <line key={`${e.from}>${e.to}`} x1={a.x} y1={a.y} x2={b.x} y2={b.y} className="stroke-border" /> : null;
      })}
      {names.map((p) => {
        const c = pos.get(p.name)!;
        return (
          <g key={p.name} data-brain-page={p.name}>
            <circle ref={(el) => { nodes.current.set(p.name, el); }} cx={c.x} cy={c.y} r="5" className={p.kind === 'write' ? 'fill-seg-kv stroke-fg' : 'fill-seg-model'} opacity="0.35" />
            <title>{p.name}</title>
          </g>
        );
      })}
    </svg>
  );
}

function BrainView({ graph, reduced }: { graph: BrainGraph; reduced: boolean }) {
  const t = useT();
  return (
    <div data-brain className="flex flex-col gap-2">
      <BrainCanvas graph={graph} reduced={reduced} />
      {graph.nodes.length === 0
        ? <p data-brain-empty className="text-sm text-fg-muted">{t('engine.anim.brainEmpty')}</p>
        : (
          <ul className="flex flex-col gap-0.5 text-xs">
            {graph.nodes.slice(0, 12).map((p) => (
              <li key={p.name} className="flex min-w-0 items-baseline justify-between gap-2">
                <span className="min-w-0 truncate text-fg">{p.name}</span>
                <span className="shrink-0 text-fg-muted">{p.kind === 'write' ? t('engine.anim.brainWrite') : t('engine.anim.brainRead')}</span>
              </li>
            ))}
          </ul>
        )}
    </div>
  );
}

type AnimTab = 'engine' | 'brain' | 'facts';

/** The panel: the engine picture and facts, a Facts-only tab, plus a Brain tab that appears only once the server answers for it, with pause and full-screen controls.
 *  `reading` comes from the caller (the side panel's shared stream, or Engine Live's own reading) so a page never asks twice. */
export function EngineAnimation({ available, reading, live, className }: { available: boolean | null; reading: DevicesReading | null; live: boolean; className?: string }) {
  const t = useT();
  const reduced = useReducedMotion();
  const [tab, setTab] = useState<AnimTab>('engine');
  const [paused, setPaused] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const brain = useBrain(true, tab === 'brain');
  const frame = useMemo(() => siliconFrame(reading, live), [reading, live]);
  const brainOn = brain.shown;
  const active: AnimTab = tab === 'brain' && !brainOn ? 'engine' : tab;
  const tabs: readonly AnimTab[] = brainOn ? ['engine', 'brain', 'facts'] : ['engine', 'facts'];
  const still = reduced || paused;

  const tabLabel = (id: AnimTab) => (
    id === 'engine' ? t('engine.anim.tabEngine')
      : id === 'brain' ? t('engine.anim.tabBrain')
        : t('engine.anim.tabFacts')
  );

  const controls = (inDialog: boolean) => (
    <div className="flex flex-wrap items-center gap-1.5">
      <div role="group" aria-label={t('engine.anim.title')} className="flex gap-0.5 rounded-md bg-seg-track p-0.5 text-xs">
        {tabs.map((id) => (
          <button
            key={id}
            type="button"
            data-anim-tab={id}
            aria-pressed={active === id}
            onClick={() => setTab(id)}
            className={cn('rounded px-2 py-1 outline-none focus-visible:ring-2 focus-visible:ring-ring', active === id ? 'bg-surface font-medium text-fg' : 'text-fg-muted hover:text-fg')}
          >
            {tabLabel(id)}
          </button>
        ))}
      </div>
      {active !== 'facts' && (
        <button
          type="button"
          data-inf-pause
          aria-pressed={paused}
          aria-label={paused ? t('engine.anim.resume') : t('engine.anim.pause')}
          title={paused ? t('engine.anim.resume') : t('engine.anim.pause')}
          onClick={() => setPaused((p) => !p)}
          className={cn(
            'inline-flex h-7 w-7 items-center justify-center rounded-md text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring',
            paused ? 'bg-brand-soft text-brand' : 'bg-seg-track text-fg-muted hover:text-fg',
          )}
        >
          {paused ? <Play className="h-3.5 w-3.5" aria-hidden /> : <Pause className="h-3.5 w-3.5" aria-hidden />}
        </button>
      )}
      {!inDialog && (
        <button
          type="button"
          data-inf-full
          aria-label={t('engine.anim.expand')}
          title={t('engine.anim.expand')}
          onClick={() => setExpanded(true)}
          className="inline-flex h-7 w-7 items-center justify-center rounded-md bg-seg-track text-fg-muted outline-none hover:text-fg focus-visible:ring-2 focus-visible:ring-ring"
        >
          <Maximize2 className="h-3.5 w-3.5" aria-hidden />
        </button>
      )}
    </div>
  );

  const body = (
    active === 'brain' ? <BrainView graph={brain.graph} reduced={still} />
      : available === false ? <p data-anim-note="unavailable" className="text-sm text-fg-muted">{t('engine.now.unavailable')}</p>
      : available == null || !reading ? <p data-anim-note="reading" className="text-sm text-fg-muted">{t('engine.tel.reading')}</p>
      : frame.state === 'none' ? <p data-anim-note="none" className="text-sm text-fg-muted">{t('engine.now.nothing')}</p>
      : active === 'facts' ? (
        <div data-anim-facts-tab className="flex flex-col gap-2">
          <Facts frame={frame} live={live} />
        </div>
      ) : (
        <>
          <SiliconCanvas frame={frame} reduced={still} />
          {paused && <p data-anim-paused className="text-xs text-fg-muted">{t('engine.anim.paused')}</p>}
          <Facts frame={frame} live={live} />
        </>
      )
  );

  return (
    <section aria-labelledby="v2-anim-title" data-engine-animation className={cn('flex min-w-0 flex-col gap-2', className)}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id="v2-anim-title" className="text-sm font-medium text-fg">{t('engine.anim.title')}</h2>
        {controls(false)}
      </div>
      {body}
      <Dialog open={expanded} onOpenChange={setExpanded}>
        <DialogContent data-inf-dialog className="max-w-2xl bg-surface p-5">
          <div className="flex flex-wrap items-center justify-between gap-3 pr-8">
            <DialogTitle className="text-base font-medium text-fg">{t('engine.anim.title')}</DialogTitle>
            {controls(true)}
          </div>
          <DialogDescription className="sr-only">{t('engine.anim.dialogDesc')}</DialogDescription>
          <div className="mt-2 flex flex-col gap-3">{body}</div>
        </DialogContent>
      </Dialog>
    </section>
  );
}

export { COLS as ANIM_COLS };
