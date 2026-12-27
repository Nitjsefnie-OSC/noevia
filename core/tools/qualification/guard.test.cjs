'use strict';
const test=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path');
test('isolated timing qualification cannot skip and keeps its thresholds',()=>{
 const source=fs.readFileSync(path.join(__dirname,'../../tests/server/code-actions-performance.qualification.cjs'),'utf8');
 assert.ok(!/skip\s*:|skipWasm/.test(source),'qualification cannot skip');
 assert.match(source,/required qualification WASM missing/);
 assert.match(source,/n <= 1000 \? 10 : 50/);assert.match(source,/ms < 50/);
});
