/** A server error message is shown only when it reads like a sentence for a person; route names, status lines and
 *  stack-like text fall back to the plain wording. */
export function plainError(e: unknown, fallback: string): string {
  const m = e instanceof Error ? e.message.trim() : '';
  if (!m || m.length > 160 || /^NetworkError\b|\/api\/|^stub:|^HTTP \d|^\w*Error:|\bat \S+:\d+|\bfailed: \d{3}\b/i.test(m)) return fallback;
  // A bare word ("boom", "error", "fail") is a code, not a message for a person: a sentence has a few words and ends like one.
  if (!/^[A-Z][^\n]*\s[^\n]*\s[^\n]*[.!?]$/.test(m)) return fallback;
  return m;
}

