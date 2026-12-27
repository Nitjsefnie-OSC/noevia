import type { AnsweredBy } from '../../shared/answered-by';
import type { Message, Project } from '../../shared/types';
import type { ChatModelChoice } from './chat-model-choice';
import { cliName, isCliProviderId, isKnownCliRowId, programModelName } from './model-pick';

// A reply one of the person's own sign-ins (Claude, ChatGPT, Gemini) wrote: who that was, by the name its program gave. Pure, no React.

/** The sign-in that wrote a reply, or null. A reply saved before the server named it still says so when its stored model is the sign-in's own row. */
export function accountOfReply(m: Pick<Message, 'role' | 'answeredBy' | 'senderLabel'>): AnsweredBy | null {
  if (m.role !== 'assistant') return null;
  if (m.answeredBy?.kind === 'account') return m.answeredBy;
  const row = m.senderLabel;
  if (m.answeredBy || !row || !isKnownCliRowId(row)) return null;
  return { kind: 'account', label: cliName(row) ?? row, provider: row };
}

/** "claude-opus-5-5" reads "Claude Opus 5.5" (a date or a "[1m]" behind it is left out); null for any other form. */
function claudeModelName(id: string): string | null {
  const m = /^claude-([a-z]+)-(\d{1,2})(?:-(\d{1,2}))?(?:-\d{8})?(?:\[\w+\])?$/.exec(id);
  return m ? `Claude ${m[1][0].toUpperCase()}${m[1].slice(1)} ${m[2]}${m[3] ? `.${m[3]}` : ''}` : null;
}

/** The name a reply is signed with: the model as its program reported it, or only the account when it did not. Never a guess. */
export function accountReplyName(by: AnsweredBy): string {
  if (!by.model || isCliProviderId(by.model)) return by.label;
  const name = claudeModelName(by.model) ?? programModelName(by.model);
  return name.toLowerCase().startsWith(by.label.toLowerCase()) ? name : `${by.label} · ${name}`;
}

/** The sign-in the next message goes to, by its short name, or null: the chat's own pick, else its project's provider. */
export function pickedAccount(choice: ChatModelChoice | null, project: Pick<Project, 'provider'> | null | undefined): string | null {
  if (choice) return choice.routing === 'manual' && choice.source?.startsWith('cli:') ? cliName(choice.source.slice(4)) : null;
  return cliName(project?.provider);
}

/** Whether the home model's memory says nothing here: a sign-in is picked for the next message, or wrote the newest reply. */
export function answersElsewhere(messages: readonly Message[], choice: ChatModelChoice | null, project: Pick<Project, 'provider'> | null | undefined): boolean {
  if (pickedAccount(choice, project) !== null) return true;
  const newest = [...messages].reverse().find((m) => m.role === 'assistant');
  return !!newest && accountOfReply(newest) !== null;
}
