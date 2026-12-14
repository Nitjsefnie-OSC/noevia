/** #3867: what the client tells the server about a chat turn's time: when it was sent (the browser's clock, ms since the epoch)
 *  and the user's IANA zone. The server checks the send time against its own clock (a missing or skewed one is ignored and the
 *  model is told so) and states the turn's times in this zone. */
export function browserTimeZone(): string | undefined {
  try { return Intl.DateTimeFormat().resolvedOptions().timeZone || undefined; } catch { return undefined; }
}

export function clientTimeFields(at: number | undefined, zone: string | undefined = browserTimeZone()): { clientSentAt: number; clientTimeZone?: string } {
  return { clientSentAt: typeof at === 'number' && at > 0 ? at : Date.now(), ...(zone ? { clientTimeZone: zone } : {}) };
}
