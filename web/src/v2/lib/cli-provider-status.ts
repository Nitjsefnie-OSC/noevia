// How a subscription sign-in row reads (contract §2 `state` → T3's status words) and the ordered input sender for the sign-in terminal.
import { chunkCliInput, type CliApiError, type CliName, type CliProvider } from '../../shared/cli-providers-api';
import type { V2Key } from '../i18n';

export const CLI_TITLE_KEY: Record<CliName, V2Key> = { claude: 'ai.cli.title.claude', agy: 'ai.cli.title.agy', freebuff: 'ai.cli.title.freebuff', codex: 'ai.cli.title.codex' };
export const CLI_VIA_KEY: Record<CliName, V2Key> = { claude: 'ai.cli.via.claude', agy: 'ai.cli.via.agy', freebuff: 'ai.cli.via.freebuff', codex: 'ai.cli.via.codex' };
/** The account a sign-in is for, named in the "your own account" sentence. Freebuff has no sign-in here. */
export const CLI_ACCOUNT_KEY: Partial<Record<CliName, V2Key>> = { claude: 'ai.cli.accountName.claude', agy: 'ai.cli.accountName.agy', codex: 'ai.cli.accountName.codex' };

export interface CliStatusLine {
  key: V2Key;
  params?: Record<string, string>;
  dot: 'warning' | 'error' | null;
}

export function cliStatusLine(p: Pick<CliProvider, 'cli' | 'state' | 'plan'>): CliStatusLine {
  switch (p.state) {
    case 'checking': return { key: 'ai.cli.status.checking', dot: null };
    case 'not_installed': return { key: 'ai.cli.status.notInstalled', dot: null };
    case 'signed_out': return { key: 'ai.cli.status.signedOut', dot: null };
    // agy never reports a plan (§2): its row reads "Signed in" even if a server sends one.
    case 'signed_in': return p.plan && p.cli !== 'agy' ? { key: 'ai.cli.status.signedInPlan', params: { plan: p.plan }, dot: null } : { key: 'ai.cli.status.signedIn', dot: null };
    case 'needs_attention': return { key: 'ai.cli.status.needsAttention', dot: 'warning' };
    case 'unknown': return { key: 'ai.cli.status.unknown', dot: null };
    case 'unavailable':
    default: return { key: 'ai.cli.status.unavailable', dot: 'error' };
  }
}

/** Whether the row offers Sign in: the server says it can, and the account is not already signed in. */
export const canStartSignIn = (p: CliProvider) => p.canSignIn && p.state !== 'signed_in' && p.state !== 'checking';
/** Whether the row offers Sign out: a program that is installed and may hold a sign-in
 *  (agy's `unknown` after a check, `checkedAt != null`, can mean checked but unreadable and must
 *  keep the user's Sign out / wipe path; an unchecked `unknown` with `checkedAt == null` has never
 *  been checked and must not offer Sign out). */
export const canSignOut = (p: CliProvider) =>
  p.cli !== 'freebuff' &&
  p.installed &&
  (p.state === 'signed_in' || p.state === 'needs_attention' || (p.state === 'unknown' && p.checkedAt != null));

/** No account behind it yet: nothing to switch on or off, and no plan of this sign-in to measure. `unknown` is not that (Gemini's program often cannot say). */
export const beforeSignIn = (p: Pick<CliProvider, 'state'>) => p.state === 'signed_out' || p.state === 'not_installed';

/** "9:05" for the time left before a sign-in times out. */
export function formatTimeLeft(ms: number): string {
  const s = Math.max(0, Math.ceil(ms / 1000));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

/** Sends terminal input in order, one POST at a time, each at most 4 KiB; what is typed while a POST is out joins the next one.
 *  The text lives only in this queue until it is sent. A 409 `login_ended` stops the pump; another failure is reported and the rest of what was waiting is dropped with it (typing goes on after). */
export class CliInputPump {
  private pending = '';
  private running = false;
  private stopped = false;
  constructor(private readonly send: (d: string) => Promise<void>, private readonly onFailure: (err: CliApiError) => void) {}

  push(data: string): void {
    if (this.stopped || !data) return;
    this.pending += data;
    if (!this.running) void this.drain();
  }

  stop(): void {
    this.stopped = true;
    this.pending = '';
  }

  private async drain(): Promise<void> {
    this.running = true;
    try {
      while (this.pending && !this.stopped) {
        const [first] = chunkCliInput(this.pending);
        this.pending = this.pending.slice(first!.length);
        try {
          await this.send(first!);
        } catch (err: unknown) {
          const e = err as CliApiError;
          if (e?.code === 'login_ended') this.stop();
          else { this.pending = ''; this.onFailure(e); } // the rest of this paste is dropped, so a code never arrives with a gap in it
        }
      }
    } finally {
      this.running = false;
    }
  }
}
