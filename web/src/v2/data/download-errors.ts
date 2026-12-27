import type { V2Key } from '../i18n';

/** Classify a raw model-manager download error string into a plain, localized sentence key.
 *  Checks disk-full and 404/429 BEFORE auth/token so paths like `tokenizer_config.json` are never misread as auth errors.
 *  Never show raw Python/Rust exceptions, stack traces, or filesystem paths to the user. */
export function downloadErrorKey(raw: string | null | undefined): V2Key {
  const s = (raw ?? '').trim();
  if (!s) return 'ai.dl.failed';
  if (/errno\s*28|no space left|enospc|disk full/i.test(s)) return 'ai.dl.errDiskFull';
  if (/\b404\b|not.?found|no such file/i.test(s)) return 'ai.dl.errNotFound';
  if (/\b429\b|rate.?limit|too many requests/i.test(s)) return 'ai.dl.errRateLimit';
  if (/\b(401|403)\b|unauthori[sz]ed|forbidden|gated|accept.*licen[cs]e|\b(?:hf[_-]?token|access token|auth token|invalid token|missing token|needs(?: a)?(?: hugging ?face)? token)\b/i.test(s)) return 'ai.dl.errAuth';
  if (/readtimeout|timed?\s*out|timeout/i.test(s)) return 'ai.dl.errTimeout';
  if (/connecterror|connection|network|dns|peer closed|remoteprotocol|reset by peer/i.test(s)) return 'ai.dl.errNetwork';
  if (/expected\s+\d+|without a declared size|size mismatch|discarded it|checksum|corrupt/i.test(s)) return 'ai.dl.errSize';
  if (/redirect/i.test(s)) return 'ai.dl.errRedirect';
  if (/outside the models folder|permissionerror|permission denied|errno\s*13/i.test(s)) return 'ai.dl.errWrite';
  return 'ai.dl.failed';
}
