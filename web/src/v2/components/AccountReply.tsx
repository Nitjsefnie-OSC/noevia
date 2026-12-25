import type { AnsweredBy } from '../../shared/answered-by';
import '../i18n/chat';
import { useT } from '../i18n';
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

/** Under the newest of them: what the account does not know when the next message is written. */
export function AccountFreshNote({ by }: { by: AnsweredBy }) {
  const t = useT();
  return <p role="note" data-account-fresh className="text-xs text-fg-muted">{t('chat.answeredBy.fresh', { name: by.label })}</p>;
}
