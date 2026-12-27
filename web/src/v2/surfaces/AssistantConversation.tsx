import { useEffect, useState } from 'react';
import { Button } from '../components/ui/button';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { fetchChatHistoryRevision } from '../../shared/api';
import type { Message } from '../../shared/types';
import { ThinkingPanel, ToolCalls } from './Chat';
import '../i18n/spaces';
import '../i18n/chat';
import '../i18n/common';
import { useT } from '../i18n';

/** How many of the newest messages are drawn before "Show earlier messages" is pressed, and how many more each press adds. */
export const CONVERSATION_STEP = 40;

type Saved = Pick<Message, 'role' | 'content' | 'reasoning' | 'reasoningMs' | 'toolCalls' | 'error' | 'failure' | 'stopped' | 'interrupted'>;

/** The saved messages before the run now on screen: its own question and reply are drawn live below, not twice. */
export function beforeRun(saved: Saved[], asked: string | null): Saved[] {
  if (asked === null) return saved;
  for (let i = saved.length - 1; i >= 0; i -= 1) {
    if (saved[i].role === 'user') return saved[i].content === asked.trim() ? saved.slice(0, i) : saved;
  }
  return saved;
}

function Entry({ m }: { m: Saved }) {
  const t = useT();
  if (m.role === 'user') return <li data-role="user" className="max-w-full self-end whitespace-pre-wrap break-words rounded-lg bg-elevated px-3 py-2 text-sm text-fg">{m.content}</li>;
  return (
    <li data-role="assistant" className="flex min-w-0 flex-col gap-2">
      {m.reasoning && <ThinkingPanel m={m} live={false} />}
      {!!m.toolCalls?.length && <ToolCalls calls={m.toolCalls} />}
      {m.error
        ? <p className="break-words rounded-md bg-danger/10 px-3 py-2 text-sm text-danger">{m.failure || m.content || t('chat.replyFailed')}</p>
        : m.content && <div dir="auto" className="break-words text-prose text-fg"><MarkdownPreview text={m.content} autolink /></div>}
      {m.stopped ? <p className="text-xs text-fg-muted">{t(m.content ? 'chat.stoppedByYou' : 'chat.stoppedBeforeAnswer')}</p>
        : m.interrupted && <p className="text-xs text-fg-muted">{t(m.content ? 'chat.interrupted.note' : 'chat.interrupted.noteEmpty')}</p>}
    </li>
  );
}

/** #4088: the assistant's one conversation, as the server saved it. Read again when a run changes. `asked`: the message of the run on screen. */
export function AssistantConversation({ chatId, runStatus, asked }: { chatId: string; runStatus: string; asked: string | null }) {
  const t = useT();
  const [saved, setSaved] = useState<Saved[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [shown, setShown] = useState(CONVERSATION_STEP);
  useEffect(() => {
    let live = true;
    fetchChatHistoryRevision(chatId)
      .then((r) => { if (live) { setSaved(r.history.filter((m) => m.role === 'user' || m.role === 'assistant') as Saved[]); setFailed(false); } })
      .catch(() => { if (live) setFailed(true); });
    return () => { live = false; };
  }, [chatId, runStatus, attempt]);

  if (failed && !saved) {
    return (
      <div className="flex flex-col items-start gap-2">
        <p role="alert" className="text-sm text-danger">{t('spaces.asst.conversationFailed')}</p>
        <Button size="sm" variant="secondary" onClick={() => setAttempt((n) => n + 1)}>{t('common.tryAgain')}</Button>
      </div>
    );
  }
  if (!saved) return <p role="status" className="text-xs text-fg-subtle">{t('common.loading')}</p>;
  const earlier = beforeRun(saved, asked);
  if (!earlier.length) return asked === null ? <p className="text-xs text-fg-subtle">{t('spaces.asst.noConversation')}</p> : null;
  const from = Math.max(0, earlier.length - shown);
  return (
    <div className="flex min-w-0 flex-col gap-3">
      {from > 0 && <div><Button size="sm" variant="ghost" onClick={() => setShown((n) => n + CONVERSATION_STEP)}>{t('spaces.asst.earlier')}</Button></div>}
      <ol aria-label={t('spaces.asst.conversation')} className="flex min-w-0 flex-col gap-3">
        {earlier.slice(from).map((m, i) => <Entry key={from + i} m={m} />)}
      </ol>
    </div>
  );
}
