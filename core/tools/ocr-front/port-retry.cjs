'use strict';
// sbstndalton/noevia#2491: closing an ephemeral probe port leaves a brief window before the child
// binds it. Retry only explicit address-in-use bind errors with fresh ports; fail every other error
// on the first attempt.
function isAddrInUse(error) {
  const text = `${error?.code || ''} ${error?.message || error || ''}`;
  return /\bEADDRINUSE\b|address already in use/i.test(text);
}

async function withPortRetry(label, fn, { attempts = 4 } = {}) {
  for (let attempt = 1; ; attempt++) {
    try {
      return await fn(attempt);
    } catch (error) {
      if (attempt >= attempts || !isAddrInUse(error)) throw error;
      console.warn(`RETRY(${attempt}/${attempts - 1}): ${label} hit EADDRINUSE; picking fresh port(s)`);
    }
  }
}

module.exports = { isAddrInUse, withPortRetry };
