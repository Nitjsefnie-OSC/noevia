// What is left of the old Chat / Code task session modes (#236): a chat that already holds a task still shows
// its task card, and the card stops polling at a final state.

/** Terminal task states: polling stops and the card shows its final state. */
export const TASK_FINAL = new Set(['completed', 'failed', 'cancelled', 'interrupted']);
