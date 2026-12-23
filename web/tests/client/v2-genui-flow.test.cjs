'use strict';
// The drawing of a diagram card (src/v2/genui/flow.ts): every box fits the card, no box covers another, no arrow crosses a box, every arrow ends at
// its box, every letter of a label is kept, at every width a card can have.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { loadModule } = require('./genui-schema-loader.cjs');
const { layoutFlow, wrapLabel, textWidth } = loadModule('flow.ts');

const named = (...ids) => ids.map((id) => ({ id, label: id }));
const e = (s) => s.split(' ').map((x) => { const [from, to, label] = x.split('>'); return { from, to, ...(label ? { label } : {}) }; });
const fixture = (f) => JSON.parse(fs.readFileSync(path.join(__dirname, '../fixtures/genui/spec-v1/valid', f), 'utf8')).spec.root;
const FLOWS = {
  chain: [named('a', 'b', 'c', 'd'), e('a>b b>c c>d')],
  circle: [named('a', 'b', 'c'), e('a>b b>c c>a>again')],
  wide: [named('r', 'a', 'b', 'c', 'd', 'e', 'f', 'g'), e('r>a r>b r>c r>d r>e r>f r>g a>g')],
  cross: [named('a', 'b', 'c', 'd'), e('a>d b>c')],
  labels: [named('a', 'b', 'c', 'd'), e('a>b>yes a>c>no a>d>perhaps b>d>later c>d>never')],
  skip: [named('a', 'b', 'c', 'd'), e('a>b b>c c>d a>d>straight d>a a>a')],
  alone: [named('a'), []],
  loose: [named('a', 'b', 'c', 'd', 'e'), []],
  circleFixture: [fixture('033-diagram-with-a-circle.json').nodes, fixture('033-diagram-with-a-circle.json').edges],
  caps: [fixture('035-diagram-at-every-cap.json').nodes, fixture('035-diagram-at-every-cap.json').edges],
};
/** The corner points of a path: the rounded corners (Q) count as their corner. */
const points = (d) => [...d.matchAll(/([MLQ])([-\d.]+) ([-\d.]+)/g)].map((m) => [Number(m[2]), Number(m[3])]);

for (const [name, [nodes, edges]] of Object.entries(FLOWS)) for (const room of [200, 258, 294, 326, 440, 640]) {
  test(`${name} at ${room} px`, () => {
    const f = layoutFlow(nodes, edges, room);
    assert.ok(f.w <= room, `the drawing is ${f.w} px wide`);
    assert.equal(f.boxes.length, nodes.length);
    assert.equal(f.arrows.length, edges.length);
    for (const b of f.boxes) {
      assert.ok(b.x >= 0 && b.x + b.w <= f.w && b.y >= 0 && b.y + b.h <= f.h, `box ${b.id} is inside`);
      const label = nodes.find((n) => n.id === b.id).label;
      assert.equal(b.lines.join('').replace(/\s/g, ''), label.replace(/\s/g, ''), 'every letter is kept');
      for (const l of b.lines) assert.ok(textWidth(l, 13) <= b.w - 16, `"${l}" fits its box`);
      for (const o of f.boxes) if (o !== b) assert.ok(b.x + b.w <= o.x || o.x + o.w <= b.x || b.y + b.h <= o.y || o.y + o.h <= b.y, `${b.id} covers ${o.id}`);
    }
    f.arrows.forEach((a, i) => {
      const p = points(a.d);
      const [from, to] = [edges[i].from, edges[i].to].map((id) => f.boxes.find((b) => b.id === id));
      assert.ok(p.flat().every(Number.isFinite), a.d);
      assert.ok(p[0][1] === from.y + from.h && p[0][0] > from.x && p[0][0] < from.x + from.w, 'it leaves its box');
      const end = p[p.length - 1];
      assert.ok(end[1] === to.y - 1 && end[0] > to.x && end[0] < to.x + to.w, 'it ends at its box');
      for (let k = 1; k < p.length; k++) {
        const [x1, x2] = [Math.min(p[k - 1][0], p[k][0]), Math.max(p[k - 1][0], p[k][0])];
        const [y1, y2] = [Math.min(p[k - 1][1], p[k][1]), Math.max(p[k - 1][1], p[k][1])];
        assert.ok(x1 >= 0 && x2 <= f.w && y1 >= 0 && y2 <= f.h, 'the arrow is inside');
        for (const b of f.boxes) assert.ok(x2 <= b.x || x1 >= b.x + b.w || y2 <= b.y || y1 >= b.y + b.h, `arrow ${edges[i].from}>${edges[i].to} crosses ${b.id}`);
      }
      if (edges[i].label) {
        assert.ok(a.label.x - a.label.w / 2 >= 0 && a.label.x + a.label.w / 2 <= f.w, 'the label is inside');
        for (const b of f.boxes) assert.ok(a.label.y + 8 <= b.y || a.label.y - 8 >= b.y + b.h, 'the label is on no box');
      } else assert.equal(a.label, undefined);
    });
    const labels = f.arrows.map((a) => a.label).filter(Boolean);
    labels.forEach((l, i) => labels.slice(i + 1).forEach((m) => assert.ok(Math.abs(l.y - m.y) >= 16 || Math.abs(l.x - m.x) >= (l.w + m.w) / 2, `"${l.text}" and "${m.text}" stay apart`)));
  });
}

test('it reads from top to bottom: a box stands under every box that points at it, and a circle starts at its first box', () => {
  const y = (f, id) => f.boxes.find((b) => b.id === id).y;
  const f = layoutFlow(...FLOWS.skip, 326);
  assert.ok(y(f, 'a') < y(f, 'b') && y(f, 'b') < y(f, 'c') && y(f, 'c') < y(f, 'd'));
  const c = layoutFlow(...FLOWS.circle, 326);
  assert.ok(y(c, 'a') < y(c, 'b') && y(c, 'b') < y(c, 'c'));
});
test('a long word is broken, not cut', () => {
  assert.equal(wrapLabel('x'.repeat(80), 100).join(''), 'x'.repeat(80));
  assert.deepEqual([...wrapLabel('', 100)], ['']);
});
