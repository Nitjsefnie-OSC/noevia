'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { isChatGenerationModel, nonChatAliases } = require('./chat-model-kind.cjs');
const modelSystem = require('./model-system.cjs');

// The system-one model is marked by its role, never by its name (owner order 2026-12-01).
test.beforeEach(() => { modelSystem.useRolesBeside(null); modelSystem.rememberSectionRoles(JSON.stringify({ 'syn-system-one': 'system-routing' })); });
test.afterEach(() => { modelSystem.useRolesBeside(null); modelSystem.rememberSectionRoles(''); });

test('chat models pass; embedding, reranking and routing models do not (#206)', () => {
  assert.equal(isChatGenerationModel('synthetic-chat-7b', []), true);
  assert.equal(isChatGenerationModel('synthetic-chat-7b', ['vision']), true);
  assert.equal(isChatGenerationModel('synthetic-a', ['embeddings']), false, 'by label');
  assert.equal(isChatGenerationModel('synthetic-b', ['reranking']), false, 'by label');
  assert.equal(isChatGenerationModel('nomic-embed-text-v1', []), false, 'by name');
  assert.equal(isChatGenerationModel('qwen3-reranker-0.6b-q8_0', []), false, 'by name');
  assert.equal(isChatGenerationModel('syn-system-one', []), false, 'the model with the system routing role');
  assert.equal(isChatGenerationModel('laya_multilingual_f16', []), true, 'a name alone never makes a system model');
  assert.equal(isChatGenerationModel('', []), false);
  assert.equal(isChatGenerationModel('dspark-Inkling-2-Mini-Q8_0', [], false), false, 'by chatCapable=false without labels (#3571)');
  assert.equal(isChatGenerationModel('synthetic-chat-7b', [], true), true, 'by chatCapable=true');
  assert.equal(isChatGenerationModel('synthetic-chat-7b', [], undefined), true, 'absent chatCapable keeps default');
  // #3560 F4: when the structural classifier explicitly reports chatCapable=true, labels and
  // explicit system roles decide — never the name. Absent chatCapable keeps the name fallback.
  assert.equal(isChatGenerationModel('x-embed', [], true), true, 'chatCapable=true overrides embed name (#3560)');
  assert.equal(isChatGenerationModel('x-rerank', [], true), true, 'chatCapable=true overrides rerank name (#3560)');
  assert.equal(isChatGenerationModel('x-embed', ['embeddings'], true), false, 'label still refuses even with chatCapable=true');
  assert.equal(isChatGenerationModel('x-embed', [], false), false, 'chatCapable=false refuses (#3571)');
  assert.equal(isChatGenerationModel('x-embed', [], undefined), false, 'absent chatCapable keeps name fallback');
});

test('nonChatAliases uses catalogue labels and falls back to names when the catalogue is unreadable', () => {
  const cat = [
    { name: 'chat-x', labels: [], chatCapable: true },
    { name: 'x-embed', labels: [], chatCapable: true },
    { name: 'vec-y', labels: ['embedding'] },
    { name: 'dspark-draft', labels: [], chatCapable: false },
  ];
  assert.deepEqual(nonChatAliases(['chat-x', 'x-embed', 'vec-y', 'dspark-draft', 'syn-system-one'], cat), ['vec-y', 'dspark-draft', 'syn-system-one']);
  assert.deepEqual(nonChatAliases(['chat-x', 'nomic-embed-text-v1'], null), ['nomic-embed-text-v1']);
  assert.deepEqual(nonChatAliases(undefined, cat), []);
});

// #343 review follow-up: servedCatalogue() returns null on an unreachable engine, but callers
// should never have to know that specifically — any non-array (undefined, or a stray non-array
// value) must degrade to the same name-only fallback rather than throwing.
test('nonChatAliases never throws when catalogue is not an array, for any non-array value', () => {
  for (const catalogue of [undefined, {}, 'not-an-array', 0, false]) {
    assert.doesNotThrow(() => nonChatAliases(['chat-x', 'nomic-embed-text-v1'], catalogue));
    assert.deepEqual(nonChatAliases(['chat-x', 'nomic-embed-text-v1'], catalogue), ['nomic-embed-text-v1']);
  }
});
