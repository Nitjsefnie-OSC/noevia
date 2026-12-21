'use strict';
// sbstndalton/noevia#2491: ephemeral port bind collisions retry with fresh ports without masking
// any other failure.
const test = require('node:test');
const assert = require('node:assert/strict');
const { isAddrInUse, withPortRetry } = require('./port-retry.cjs');

test('isAddrInUse matches only explicit address-in-use errors', () => {
  assert.equal(isAddrInUse(Object.assign(new Error('listen failed'), { code: 'EADDRINUSE' })), true);
  assert.equal(isAddrInUse(new Error('process exited: Error: listen EADDRINUSE: address already in use 127.0.0.1:38269')), true);
  assert.equal(isAddrInUse(new Error('Address already in use (os error 98)')), true);
  assert.equal(isAddrInUse(new Error('process exited: permission denied')), false);
  assert.equal(isAddrInUse(new Error('readiness failed: timeout')), false);
});

test('withPortRetry retries EADDRINUSE and succeeds on a later fresh port', async () => {
  let seen = 0;
  const result = await withPortRetry('synthetic', async attempt => {
    seen = attempt;
    if (attempt < 3) throw new Error('process exited: EADDRINUSE 127.0.0.1:38269');
    return 'ok';
  }, { attempts: 4 });
  assert.equal(result, 'ok');
  assert.equal(seen, 3);
});

test('withPortRetry stops on non-port errors and after the attempt cap', async () => {
  let nonPort = 0;
  await assert.rejects(
    withPortRetry('synthetic', async () => { nonPort++; throw new Error('boom'); }, { attempts: 4 }),
    /boom/
  );
  assert.equal(nonPort, 1);

  let exhausted = 0;
  await assert.rejects(
    withPortRetry('synthetic', async () => { exhausted++; throw new Error('Address already in use'); }, { attempts: 3 }),
    /Address already in use/
  );
  assert.equal(exhausted, 3);
});
