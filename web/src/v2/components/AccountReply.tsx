import type { AnsweredBy } from '../../shared/answered-by';
import '../i18n/chat';
import { useFeature } from '../data/features';
import { useT } from '../i18n';
import { formatCount } from '../i18n/format';
import { accountReplyName } from '../lib/account-reply';
import { monogramFor } from '../lib/model-picker-state';

/** Who wrote a reply that came from one of the person's own sign-ins, in place of the app's own name. On a phone too: it is the only place that says it. */
export function AccountBy({ by }: { by: AnsweredBy }) {
  return (
    <div className="msg-by" data-account-reply={by.provider}>
      <span aria-hidden className="model-picker-monogram is-sub is-compact shrink-0">{monogramFor(by.label)}</span>
      <span className="min-w-0 break-words">{accountReplyName(by)}</span>
    </div>
  );
}

/** Under the newest of them: what of the chat the account did not know. A server that says what went along is quoted; else each message went alone. */
export function AccountFreshNote({ by }: { by: AnsweredBy }) {
  const t = useT();
  const along = by.earlier;
  const history = useFeature('signInHistory');
  const alwaysAlone = history.known && !history.failed && !history.on;
  // The whole chat went along, or there was nothing before: nothing to say.
  if (along && along.sent === along.total && along.state === 'ok') return null;
  const n = (v: number) => formatCount(v, undefined, 0);
  // Without numbers this reply saw only its message; that every message goes alone is said only while the switch is off.
  const words = !along ? t(alwaysAlone ? 'chat.answeredBy.fresh' : 'chat.earlier.readNone', { name: by.label })
    : along.sent > 0 ? t('chat.earlier.read', { name: by.label, sent: n(along.sent), total: n(along.total) }) : t('chat.earlier.readNone', { name: by.label });
  return <p role="note" data-account-fresh className="text-xs text-fg-muted">{words}</p>;
}
