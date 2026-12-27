import type { Message } from '../../shared/types';
import '../i18n/chat';
import type { Translate } from '../i18n';
import { accountOfReply, accountReplyName } from './account-reply';
import { senderLabelText } from './sender-label';

/** An answer as text: its words, then its card in the text form the server wrote for it, where the page draws the card. A failed reply shows no card. */
export function answerCopy(m: Message): string {
  return [m.content, m.role === 'assistant' && !m.error ? m.ui?.fallback : ''].filter((x) => x?.trim()).join('\n\n');
}

/** Copy chat: who said what, which files went with a message, and that an answer was stopped, as the page shows it. */
export function transcriptCopy(t: Translate, messages: readonly Message[]): string {
  return messages.map((m) => {
    const mine = m.role === 'user';
    const account = accountOfReply(m);
    const who = mine ? t('chat.transcriptYou') : account ? accountReplyName(account) : `Noevia${m.senderLabel ? ` (${senderLabelText(t, m.senderLabel)})` : ''}`;
    const files = mine && m.files?.length ? `${t('chat.attach.attachedFiles')}: ${m.files.join(', ')}` : '';
    const said = mine ? m.content : answerCopy(m);
    const stopped = !mine && m.stopped ? t(said ? 'chat.stoppedByYou' : 'chat.stoppedBeforeAnswer') : '';
    return [`**${who}**`, files, said, stopped && `*${stopped}*`].filter(Boolean).join('\n\n');
  }).join('\n\n');
}
