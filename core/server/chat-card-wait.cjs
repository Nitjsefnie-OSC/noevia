'use strict';
// sbstndalton/noevia#2952 (the Node turn's half of #2936 / #2490; the native executor's is noevia-rs
// chat_native.rs `wait_after_leaving`, `TurnMark` and `ends_with_user`).
//
// A turn waiting on an open approval card used to withdraw the card the moment its client went away
// (#679), so a reload lost it. Now the turn waits on for the question's own timeout (five minutes, kept by
// the approval registry), and a reloaded or second tab can answer the card:
//   - approved, while this turn is still the chat's newest and the transcript still ends with this turn's
//     user message at the length it had when the card opened: the turn runs that ONE call and then ends as
//     a turn its client left (the reply is kept with the call's result; the model is asked nothing more).
//     Both conditions are checked when the answer arrives and once more right before the call is dispatched
//     (confirm(), after the caller's own target and permission re-checks);
//   - declined, unanswered, the chat deleted, a newer turn in the chat, or the transcript moved on: the
//     turn ends as stopped and the call is not run, the same kept outcome as before.
// Only while a card is open. A client that leaves at any other moment stops the turn at once, as before,
// and so does one that leaves a turn which keeps no record (no chat id, a Diary-space turn): there is no
// transcript to check a late answer against, so its card is withdrawn as before. The same goes for a card
// the approval registry did not keep the content of (a front from before it read `card` on the open, or a
// card over its caps): no other tab could show it, so waiting on would only delay the stopped turn.
//
// Stop pressed in the tab arrives here exactly as a closed tab does (the request is dropped), so the card
// stays open after it as well; that tab then saves its own stopped reply past the user message, and an
// answer given later is stale and runs nothing.

// How often a card that waits after its client left is checked for a deleted chat or a newer turn.
const WATCH_MS = 2000;

/** The newest turn per (account, chat) in this process. Every POST /api/chat passes through chat.cjs, the
 *  turns the front's executor then runs as well, so a retry, regenerate, edit or resend in a chat makes an
 *  older turn there stale whatever its text. In memory, as the open cards are; an entry lives while its
 *  turn does. A newer turn that ended removes its entry: the older mark stays stale. */
function createTurnMarks() {
  const newest = new Map();
  let next = 1;
  return {
    start(userId, chatId) {
      if (typeof userId !== 'string' || !userId || typeof chatId !== 'string' || !chatId) return null;
      const key = JSON.stringify([userId, chatId]);
      const turn = next++;
      newest.set(key, turn);
      return {
        latest: () => newest.get(key) === turn,
        end: () => { if (newest.get(key) === turn) newest.delete(key); },
      };
    },
    size: () => newest.size,
  };
}

/** The transcript's length when its last entry is the user message `message`, else null (a newer entry,
 *  even one with the same text, makes the transcript longer). Null as well when it cannot be read. */
async function endsWithUser(transcripts, chatId, message) {
  if (typeof transcripts?.read !== 'function' || !chatId || typeof message !== 'string') return null;
  try {
    const { history } = await transcripts.read(chatId);
    if (!Array.isArray(history) || !history.length) return null;
    const last = history[history.length - 1];
    return last && last.role === 'user' && last.content === message ? history.length : null;
  } catch {
    return null;
  }
}

/**
 * One turn's client-leave handling.
 * @param {object} o
 * @param {AbortController} o.turn  the turn's own controller (chat.cjs chatSignal): aborted = the turn stops
 * @param {number} [o.watchMs]
 */
function createCardWait({ turn, watchMs = WATCH_MS }) {
  let left = false;
  let open = null; // the card being waited for
  let held = false; // a call approved after the client left is running
  let heldCard = null; // that call's own checks ({ at, keep }), for confirm()

  /** The client went away (the response closed before it ended). */
  function clientLeft() {
    if (left) return;
    left = true;
    if (open) open.left();
    else if (!held) turn.abort();
  }

  /**
   * Waits for a card's answer. `ask(signal)` is the registry wait (aborting `signal` withdraws the question).
   * `keep` is null for a turn that cannot wait on after its client left, else:
   *   position(): Promise<number|null>  the transcript's length while it ends with this turn's user message
   *   withdrawn(): boolean              the chat is deleted, or a newer turn started in it
   *   waiting(): void                   called once, when the wait goes on without the client
   * Resolves to the registry's decision, or 'aborted' when the turn stopped (nothing is run then).
   */
  async function decide({ ask, keep = null }) {
    // A card asked once the client is gone is not waited for (also one after a call approved without the client).
    if (left) { held = false; heldCard = null; if (!turn.signal.aborted) turn.abort(); }
    if (turn.signal.aborted) return ask(turn.signal);
    const card = new AbortController();
    let after = false, watch = null;
    // Where the transcript stands as the card opens (read beside the wait, never before the card shows).
    const before = keep ? Promise.resolve().then(() => keep.position()).catch(() => null) : null;
    open = { left() {
      if (!keep) { turn.abort(); card.abort(); return; }
      after = true;
      try { keep.waiting?.(); } catch { /* a notice only */ }
      let watching = false;
      watch = setInterval(() => {
        if (watching || card.signal.aborted) return;
        let check;
        try { check = keep.withdrawn(); } catch { card.abort(); return; }
        if (check && typeof check.then === 'function') {
          watching = true;
          check.then((isGone) => { if (isGone === true) card.abort(); }, () => { card.abort(); })
            .finally(() => { watching = false; });
          return;
        }
        if (check === true) card.abort();
      }, watchMs);
      watch.unref?.();
    } };
    let decision;
    try { decision = await ask(card.signal); }
    finally { open = null; clearInterval(watch); }
    if (!after) return decision;
    // Answered after the client left: only an approval at the turn's own, unchanged position runs its call.
    if (decision === 'approve') {
      let at = null, now = null, gone = true;
      try {
        at = await before;
        now = at === null ? null : await keep.position();
        gone = (await keep.withdrawn({ fresh: true })) === true;
      } catch { now = null; }
      if (at !== null && now === at && !gone) { held = true; heldCard = { at, keep }; return 'approve'; }
    }
    turn.abort();
    return 'aborted';
  }

  /**
   * The last check before a call approved after the client left is dispatched. The approval was accepted
   * before the caller's own awaits (target and permission re-checks), and the card's watcher ended with the
   * answer, so a newer turn, a deleted chat or a transcript that moved on during those awaits is only seen
   * here. True: run the call (also for every call that was not approved after leaving). False: the turn is
   * stopped and the call must not run. The newest-turn and deleted-chat checks are the last thing done,
   * with no await after them.
   */
  async function confirm() {
    if (!held) return !turn.signal.aborted;
    const { at, keep } = heldCard;
    let now = null, gone = true;
    try {
      now = await keep.position();
      gone = (await keep.withdrawn({ fresh: true })) === true;
    } catch { now = null; }
    if (now === at && !gone && !turn.signal.aborted) return true;
    held = false;
    heldCard = null;
    turn.abort();
    return false;
  }

  /** A tool call has returned: the one call approved after the client left was the turn's last act. */
  function callDone() {
    if (!held) return;
    held = false;
    heldCard = null;
    turn.abort();
  }

  return { clientLeft, decide, confirm, callDone, left: () => left, holding: () => held || (left && !!open) };
}

/** What the approval registry keeps of a card (noevia-rs approval_registry.rs CARD_FIELDS, MAX_CARD_TEXT, MAX_CARD):
 *  the `tool_pending` event's own fields, never the binding. Null when there is nothing to keep or it is too large. */
const CARD_FIELDS = Object.freeze(['id', 'index', 'name', 'args', 'target', 'targetKind', 'server', 'repeatOf', 'once', 'provenance']);
const MAX_CARD_TEXT = 256 * 1024;
const MAX_CARD = 300 * 1024;
function cardOf(event) {
  if (!event || typeof event !== 'object' || Array.isArray(event)) return null;
  const card = {};
  for (const key of CARD_FIELDS) {
    const value = event[key];
    if (value === undefined) continue;
    if (typeof value === 'string' && Buffer.byteLength(value, 'utf8') > MAX_CARD_TEXT) return null;
    card[key] = value;
  }
  if (typeof card.id !== 'string' || !card.id) return null;
  try { return Buffer.byteLength(JSON.stringify(card), 'utf8') <= MAX_CARD ? card : null; } catch { return null; }
}

module.exports = { createCardWait, createTurnMarks, endsWithUser, cardOf, CARD_FIELDS, MAX_CARD_TEXT, MAX_CARD, WATCH_MS };
