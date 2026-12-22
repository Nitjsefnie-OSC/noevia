import type { ApprovalState } from '../data/agents-api';
import '../i18n/agents';
import '../i18n/projects';
import { useT } from '../i18n';
import { Badge } from './ui/badge';
import { showDirectionControls } from '../../shared/visible-controls';

/** What an agent's request ended as, once nobody can answer it any more. */
export function ApprovalOutcome({ state }: { state: ApprovalState }) {
  const t = useT();
  if (state === 'open') return null; // nobody has answered: there is no outcome to name
  return (
    <Badge data-agent-row-end="" variant={state === 'approved' ? 'success' : state === 'rejected' ? 'destructive' : 'outline'}>
      {state === 'approved' ? t('agents.approved') : state === 'rejected' ? t('agents.rejected') : t('agents.expired')}
    </Badge>
  );
}

/**
 * Splits an approval feed item's `detail` and optional structured `arguments` field into a short
 * reason summary and the full pretty-printed JSON argument payload. Handles both the structured
 * `arguments` field emitted by the server and legacy `"{reason}\n\n{prettyJson}"` `detail` strings.
 */
export function splitApprovalDetail(
  detail?: string,
  args?: string,
): { reason: string; args: string | null } {
  const rawDetail = (detail ?? '').trim();
  const explicitArgs = typeof args === 'string' && args.trim().length > 0 ? args : null;
  if (explicitArgs) {
    if (!rawDetail) return { reason: '', args: explicitArgs };
    const suffix = `\n\n${explicitArgs.trim()}`;
    if (rawDetail.endsWith(suffix)) {
      return { reason: rawDetail.slice(0, rawDetail.length - suffix.length).trim(), args: explicitArgs };
    }
    if (rawDetail === explicitArgs.trim()) {
      return { reason: '', args: explicitArgs };
    }
    return { reason: rawDetail, args: explicitArgs };
  }
  const sep = rawDetail.indexOf('\n\n');
  if (sep !== -1) {
    const tail = rawDetail.slice(sep + 2).trim();
    if (tail.startsWith('{') || tail.startsWith('[')) {
      return { reason: rawDetail.slice(0, sep).trim(), args: tail };
    }
  }
  return { reason: rawDetail, args: null };
}

/**
 * Renders the full approval call arguments in an unclamped, wrapping `<pre>` block next to every
 * Approve/Deny control (noevia#4238 / #4245). Never clamps, hides, or ellipsizes argument text.
 */
export function AgentApprovalArgs({ args }: { args: string | null | undefined }) {
  const t = useT();
  if (!args) return null;
  return (
    <pre
      data-approval-args=""
      aria-label={t('projects.approval.details')}
      className="approval-args"
    >
      {showDirectionControls(args)}
    </pre>
  );
}
