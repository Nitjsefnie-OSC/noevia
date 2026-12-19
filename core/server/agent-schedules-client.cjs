'use strict';
// L38 PR 6: core's side of the agent schedule tools. The schedules live in the Rust server (agents-schedules.json,
// the phrase parser, the time zone rules); this asks its private store route, one POST per tool call, with the
// signed-in account's id. Nothing here reads a time or keeps a schedule.
//
//   const ask = createScheduleClient({ port, token });
//   await ask({ userId, op: 'preview' | 'create', when, task, timeZone })   -> the route's JSON answer
//
// The route answers 200 with { ok, ... } for everything a person can fix (unclear phrase, no time zone, account not
// allowed); anything else (route down, bad token, unreadable answer) is a thrown error, which the tool shows the model.
const { readCappedJson } = require('./http.cjs');

const DEADLINE_MS = 10000;
const CAP = 64 * 1024;

function createScheduleClient({ port, token, fetchImpl = fetch } = {}) {
  return async function ask({ userId, op, when, task, timeZone }) {
    if (!Number.isInteger(Number(port)) || Number(port) < 1 || Number(port) > 65535 || typeof token !== 'string' || token.length < 32) {
      throw new Error('the schedules are not available on this server right now');
    }
    if (typeof userId !== 'string' || !userId) throw new Error('no signed-in account for this call');
    let response, value;
    try {
      response = await fetchImpl(`http://127.0.0.1:${Number(port)}/v1/agent-schedules`, {
        method: 'POST',
        headers: { 'content-type': 'application/json', 'x-noevia-store-token': token },
        body: JSON.stringify({ user: userId, op, when, ...(task ? { task } : {}), ...(timeZone ? { timeZone } : {}) }),
        signal: AbortSignal.timeout(DEADLINE_MS),
      });
      value = await readCappedJson(response, CAP);
    } catch {
      throw new Error('the schedules are not available on this server right now');
    }
    if (response.status !== 200 || !value || typeof value !== 'object' || typeof value.ok !== 'boolean') {
      throw new Error('the schedules are not available on this server right now');
    }
    return value;
  };
}

module.exports = { createScheduleClient };
