// Where the boxes and arrows of a diagram card go. Pure numbers, no imports, so a test can load this file on its own.
// Boxes sit in rows from top to bottom. Arrows run at right angles through the space between the rows, and round the side when they skip a row or
// go back, so no arrow ever crosses a box. The drawing is made for the width it gets: it is never scaled down to small letters.

export interface FlowNode { id: string; label: string }
export interface FlowEdge { from: string; to: string; label?: string }
export interface FlowBox { id: string; x: number; y: number; w: number; h: number; lines: string[] }
export interface FlowArrow { d: string; label?: { x: number; y: number; w: number; text: string } }
export interface Flow { w: number; h: number; boxes: FlowBox[]; arrows: FlowArrow[] }

export const FLOW_TEXT = 13;
export const FLOW_LINE = 17;
const BETWEEN = 20, LANE = 10, LANES = 6, PAD = 10, LABEL_H = 16;

/** About how wide a text is, a little on the wide side: letters are not measured, so the drawing is the same everywhere. */
export function textWidth(s: string, size: number): number {
  let n = 0;
  for (const ch of s) n += (ch.codePointAt(0) as number) >= 0x1100 && !/[\u1e00-\u2bff]/.test(ch) ? 1.05 : /[A-ZMWmw@%]/.test(ch) ? 0.74 : /[ iljtfr.,:;'!|()]/.test(ch) ? 0.36 : 0.58;
  return n * size;
}

/** The label in lines of at most `max` px. Every letter is kept: a word too long for a line is broken. */
export function wrapLabel(label: string, max: number): string[] {
  const out: string[] = [];
  let line = '';
  for (const word of label.split(/\s+/).filter(Boolean)) {
    const joined = line ? `${line} ${word}` : word;
    if (textWidth(joined, FLOW_TEXT) <= max) { line = joined; continue; }
    if (line) out.push(line);
    line = '';
    for (const ch of word) {
      if (line && textWidth(line + ch, FLOW_TEXT) > max) { out.push(line); line = ''; }
      line += ch;
    }
  }
  if (line) out.push(line);
  return out.length ? out : [''];
}

function clip(text: string, max: number): string {
  if (textWidth(text, 12) <= max) return text;
  let s = '';
  for (const ch of text) { if (textWidth(`${s}${ch}…`, 12) > max) break; s += ch; }
  return `${s}…`;
}

/** Which row each node is in, counted along the arrows. An arrow that closes a circle does not count, so a circle reads from its first box down. */
function layersOf(nodes: readonly FlowNode[], edges: readonly FlowEdge[]): string[][] {
  const next = new Map<string, string[]>(nodes.map((n) => [n.id, []]));
  const entered = new Set<string>();
  for (const e of edges) if (e.from !== e.to) { next.get(e.from)?.push(e.to); entered.add(e.to); }
  const state = new Map<string, 1 | 2>();
  const forward: [string, string][] = [];
  const walk = (id: string) => {
    state.set(id, 1);
    for (const to of next.get(id) ?? []) {
      if (state.get(to) === 1) continue; // back into the path that is still open: a circle
      forward.push([id, to]);
      if (!state.has(to)) walk(to);
    }
    state.set(id, 2);
  };
  for (const n of [...nodes.filter((x) => !entered.has(x.id)), ...nodes]) if (!state.has(n.id)) walk(n.id);
  const depth = new Map(nodes.map((n) => [n.id, 0]));
  for (let i = 0; i < nodes.length; i++) for (const [a, b] of forward) depth.set(b, Math.max(depth.get(b)!, depth.get(a)! + 1));
  const layers: string[][] = [];
  for (const n of nodes) (layers[depth.get(n.id)!] ??= []).push(n.id);
  // Under its parents: the mean place of the boxes that point at it, else its own.
  const place = new Map<string, number>();
  layers.forEach((l) => {
    const at = new Map(l.map((id, i) => {
      const from = forward.filter(([, b]) => b === id).map(([a]) => place.get(a)!);
      return [id, from.length ? from.reduce((x, y) => x + y, 0) / from.length : (i + 0.5) / l.length];
    }));
    l.sort((a, b) => at.get(a)! - at.get(b)!);
    l.forEach((id, i) => place.set(id, (i + 0.5) / l.length));
  });
  return layers;
}

/** A line through the points, with small round corners. */
function path(points: [number, number][]): string {
  const p = points.filter((q, i) => i === 0 || q[0] !== points[i - 1][0] || q[1] !== points[i - 1][1]);
  let d = `M${p[0][0]} ${p[0][1]}`;
  for (let i = 1; i < p.length; i++) {
    const [x, y] = p[i];
    if (i === p.length - 1) { d += `L${x} ${y}`; break; }
    const [px, py] = p[i - 1], [nx, ny] = p[i + 1];
    const r = Math.min(6, Math.hypot(x - px, y - py) / 2, Math.hypot(nx - x, ny - y) / 2);
    d += `L${x + Math.sign(px - x) * r} ${y + Math.sign(py - y) * r}Q${x} ${y} ${x + Math.sign(nx - x) * r} ${y + Math.sign(ny - y) * r}`;
  }
  return d;
}

/** A piece of an arrow that runs along a gap between two rows. */
interface Run { e: number; from: string; to: string; x1: number; x2: number; label?: string; lx: number; lw: number; track: number }

export function layoutFlow(nodes: readonly FlowNode[], edges: readonly FlowEdge[], room: number): Flow {
  const width = Math.max(200, Math.floor(room));
  const cols = width >= 440 ? 3 : width >= 260 ? 2 : 1;
  const rows: string[][] = [];
  for (const l of layersOf(nodes, edges)) if (l) for (let i = 0; i < l.length; i += cols) rows.push(l.slice(i, i + cols));
  const rowOf = new Map<string, number>();
  rows.forEach((r, i) => r.forEach((id) => rowOf.set(id, i)));

  // Arrows that skip a row, stay in it or go back run down the side, each in a lane of its own while there are lanes.
  const direct = edges.map((e) => rowOf.get(e.to)! === rowOf.get(e.from)! + 1);
  const lanes: [number, number][][] = [];
  const laneOf = edges.map((e, i) => {
    if (direct[i]) return -1;
    const a = rowOf.get(e.from)! + 1, b = rowOf.get(e.to)!;
    const span: [number, number] = [Math.min(a, b), Math.max(a, b)];
    let k = lanes.findIndex((l) => l.every(([lo, hi]) => span[1] < lo || span[0] > hi));
    if (k < 0) k = lanes.length < LANES ? lanes.push([]) - 1 : i % LANES;
    lanes[k].push(span);
    return k;
  });
  const side = lanes.length ? lanes.length * LANE + 6 : 0;

  const most = Math.max(...rows.map((r) => r.length));
  const even = (v: number) => 2 * Math.floor(v / 2); // so every middle is a whole number
  const boxW = Math.min(most === 1 ? 260 : 200, even((width - side - (most - 1) * BETWEEN) / most));
  const inner = Math.max(most * boxW + (most - 1) * BETWEEN, even(Math.min(width - side, 240)));
  const label = new Map(nodes.map((n) => [n.id, n.label]));
  const cx = new Map<string, number>();
  const lines = new Map<string, string[]>();
  for (const r of rows) r.forEach((id, i) => {
    cx.set(id, inner / 2 + (i - (r.length - 1) / 2) * (boxW + BETWEEN));
    lines.set(id, wrapLabel(label.get(id)!, boxW - 2 * PAD));
  });
  const laneX = (k: number) => inner + 6 + k * LANE;

  // Gap g lies above row g; the last one lies under the last row.
  const gaps: Run[][] = Array.from({ length: rows.length + 1 }, () => []);
  const add = (g: number, e: number, x1: number, x2: number, text?: string) => {
    const shown = text ? clip(text, inner - 8) : undefined;
    const lw = shown ? Math.ceil(textWidth(shown, 12)) + 8 : 0;
    const lx = Math.max(lw / 2, Math.min(inner - lw / 2, (x1 + Math.min(x2, inner)) / 2));
    const run: Run = { e, from: edges[e].from, to: edges[e].to, x1, x2, label: shown, lx, lw, track: -1 };
    gaps[g].push(run);
    return run;
  };
  // An arrow leaves on the side it goes to and arrives on the side it comes from, so two arrows at one box stay apart.
  const lean = (at: number, other: number, by: number) => (other === at ? at : at + Math.sign(other - at) * by);
  const runs = edges.map((e, i) => {
    const a = cx.get(e.from)!, b = cx.get(e.to)!;
    if (direct[i]) return [add(rowOf.get(e.to)!, i, lean(a, b, 20), lean(b, a, 10), e.label)];
    const x = laneX(laneOf[i]);
    return [add(rowOf.get(e.from)! + 1, i, a + 20, x, e.label), add(rowOf.get(e.to)!, i, x, b + 10)];
  });

  const extent = (r: Run): [number, number] => [Math.min(r.x1, r.x2, r.label ? r.lx - r.lw / 2 : Infinity) - 4, Math.max(r.x1, r.x2, r.label ? r.lx + r.lw / 2 : -Infinity) + 4];
  const clash = (p: Run, q: Run) => {
    if (!p.label && !q.label && (p.from === q.from || p.to === q.to)) return false; // arrows of one box may share a line
    const [a, b] = extent(p), [c, d] = extent(q);
    return a < d && c < b;
  };
  const step = gaps.map((g) => (g.some((r) => r.label) ? 20 : 10));
  const heights = gaps.map((g, gi) => {
    const tracks: Run[][] = [];
    for (const r of g) {
      if (r.x1 === r.x2 && !r.label) { r.track = 0; continue; } // straight down
      let k = tracks.findIndex((tr) => tr.every((q) => !clash(q, r)));
      if (k < 0) k = tracks.push([]) - 1;
      tracks[k].push(r);
      r.track = k;
    }
    const edge = gi === 0 || gi === rows.length;
    return tracks.length ? 24 + tracks.length * step[gi] : edge ? (g.length ? 24 : 0) : 32;
  });

  const top: number[] = [];
  const gapTop: number[] = [];
  let y = 1;
  const boxes: FlowBox[] = [];
  rows.forEach((r, i) => {
    gapTop[i] = y;
    y += heights[i];
    top[i] = y;
    const h = Math.max(...r.map((id) => lines.get(id)!.length)) * FLOW_LINE + 2 * PAD;
    for (const id of r) boxes.push({ id, x: cx.get(id)! - boxW / 2, y, w: boxW, h, lines: lines.get(id)! });
    y += h;
  });
  gapTop[rows.length] = y;
  y += heights[rows.length];

  const boxOf = new Map(boxes.map((b) => [b.id, b]));
  const trackY = (g: number, r: Run) => gapTop[g] + 10 + (r.track + 0.5) * step[g];
  const arrows = edges.map((e, i): FlowArrow => {
    const [first, second] = runs[i];
    const a = boxOf.get(e.from)!, end = boxOf.get(e.to)!.y - 1;
    const g = direct[i] ? rowOf.get(e.to)! : rowOf.get(e.from)! + 1;
    const y1 = trackY(g, first);
    const text = first.label ? { x: first.lx, y: y1, w: first.lw, text: first.label } : undefined;
    const d = second === undefined
      ? path(first.x1 === first.x2 ? [[first.x1, a.y + a.h], [first.x1, end]] : [[first.x1, a.y + a.h], [first.x1, y1], [first.x2, y1], [first.x2, end]])
      : path([[first.x1, a.y + a.h], [first.x1, y1], [first.x2, y1], [first.x2, trackY(rowOf.get(e.to)!, second)], [second.x2, trackY(rowOf.get(e.to)!, second)], [second.x2, end]]);
    return { d, ...(text ? { label: text } : {}) };
  });
  return { w: inner + side, h: y + 1, boxes, arrows };
}
export const FLOW_LABEL_H = LABEL_H;
