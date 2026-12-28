import type { WireCodeTaskMode } from './legacy-wire-names';
import type { AnsweredBy, OverflowNotice } from './answered-by';
import type { ReplyUi, UiAnswer } from './genui-answer';
import type { LoopAdapter } from './loop-adapter';
export type Role = 'user' | 'assistant';

export interface RoutingDecision {
  offered: { id: string; label: string }[];
  scores: Record<string, number>;
  selectedRole: string | null;
  effectiveRole: string;
  backend: 'decision-service' | 'llama-logit' | 'legacy';
  /** The decision model the server named, as it sent it; display only. */
  model: string | null;
  calibrated: false;
  latencyMs: number | null;
  status: 'accepted' | 'fallback';
  fallbackReason: string | null;
  /** #1070: the text-free cause behind a fallback (http-503, deadline, ...); absent on older records. */
  fallbackCause?: string | null;
  /** #3505: the roles whose saved model was gone and which model answered instead. Read with parseFallbacks (route-fallbacks.ts), never trusted as typed. */
  fallbacks?: unknown;
}

/** #3505: one Automatic role that answered with another model because its saved model is gone. `why` is the server's stable code ('model_gone'), '' when it sent none. */
export interface RouteFallback { role: 'fast' | 'smart' | 'code' | 'creative' | 'vision' | 'chat'; was: string; now: string; why: string }

/** #778: where a reply was sent and why (codes only). */
export type RouteName = 'local' | 'cloud';
export type RouteReason = 'mode' | 'user-choice' | 'force-local' | 'sensitive-rule' | 'fail-closed' | 'check-unavailable' | 'remembered';
export type RouteFlag = 'diary' | 'secret' | 'iban' | 'card' | 'health' | 'router' | 'unavailable';
/** `detail` (#1421): why the sensitivity check could not answer, a short code, only with 'check-unavailable'. */
export interface RouteTarget { route: RouteName; reason: RouteReason; detail?: string }

/** The context meter (#608, #1551): what the server counts in the next request, and its limit. */
export interface ContextMeter {
  historyCount: number; model: string; limit: number; limitSource: string; used: number; reserve: number; safety: number; threshold: number;
  parts: { name: string; tokens: number }[]; compactedAt: number | null; covered: number; updatedAt?: number;
}

export interface Message {
  id: string;
  role: Role;
  /** #3867: when the message was sent (ms since the epoch, the client's clock); the model's replay states it as a compact stamp. */
  at?: number;
  /** User turns: the mark of this message, by which two copies of a chat know it (transcript-merge.ts). Regenerate and Retry keep it, an edit makes a new one. */
  mid?: string;
  senderLabel?: string;
  routingDecision?: RoutingDecision;
  /** #3505: the roles that answered with another model on this reply; kept also when the turn has no routing decision. */
  routeFallbacks?: RouteFallback[];
  /** #778: the local/cloud badge. */
  routeTarget?: RouteTarget;
  /** Plan 2026-12-03 §2.3 step 4: who answered when the turn overflowed; `kind: 'cloud'` shows the "Answered by cloud" chip. */
  answeredBy?: AnsweredBy;
  /** §2.3 step 5: the usual slot was busy, so another answered; shown as a "busy, using …" notice. */
  overflow?: OverflowNotice;
  /** #778: a sensitive-looking turn waiting for Send to cloud / Keep local. Never persisted. */
  routePending?: { id: string; flag: RouteFlag; busy?: boolean };
  /** #1551: on the reply of the current turn: the context meter the server measured for it, and how many
   *  characters of its prose that measurement already counted. Kept in this session; never saved. */
  contextMeter?: { meter: ContextMeter; replyBytes: number };
  /** C16: what the stream reported about speed beyond the token counts (seconds to the first word, how many of the model's speed-up guesses were right). Saved
   *  with the reply as figures of its `stats` (noevia#4498, #4713). */
  replyExtras?: { firstTokenSeconds: number | null; mtpRate: number | null; contextUsed?: number | null; contextSize?: number | null };
  content: string;
  /** Generative UI (render_ui), assistant turns: the card the reply carries. Its spec is untrusted and checked again before it is drawn. */
  ui?: ReplyUi;
  /** User turns: the card answer this turn sends (its text is the readable line). */
  uiAnswer?: UiAnswer;
  /** This session only: on a user turn, its card answer is on its way (the server has not taken it yet); on a reply, the answer to its card is. */
  uiAnswerPending?: boolean;
  /** This session only, assistant turns: the answer the next user turn gave this card (withUiAnswers). */
  uiAnswered?: UiAnswer;
  /** This session only, assistant turns: the server refused an answer to this card as used, stale or not this account's. */
  uiClosed?: boolean;
  /** This session only, assistant turns: the card arrived on this page's own stream (announced once). */
  uiLive?: boolean;
  reasoningMode?: string;
  reasoningEffort?: string;
  reasoning?: string;
  /** How long the model thought before its answer began, measured on this client. */
  reasoningMs?: number;
  toolCalls?: ToolCallView[];
  /** What this reply did, in order and with times, as its stream showed it (the live line). This session only, never saved. */
  steps?: StepMark[];
  /** What the engine does for this reply, or how it ended, from the stream's `engine` events. This session only, never saved. */
  engine?: EngineView;
  error?: boolean;
  /** #1547: the failure sentence for a reply that failed. Set beside `content`, which then holds only the
   *  text that had streamed in before the failure (shown as incomplete); absent on older error replies,
   *  where `content` is the sentence itself. */
  failure?: string;
  /** #3505: a button the failure card offers beside Retry: 'auto-roles' opens Settings where the Automatic roles are chosen; 'chat-model' (#223) takes this chat's own model choice away. */
  failureAction?: 'auto-roles' | 'chat-model';
  /** A note about how this reply was made (thinking cut at its budget, tools off…), shown under it and saved with it (noevia#4498). */
  warning?: string;
  /** Toolboxes the router picked for this reply, shown as "Using: …". */
  toolScope?: string;
  /** The same toolboxes by stable id (#624), so the "Using:" line can be worded in the interface language. */
  toolScopeBoxes?: { id: string; label: string; inApp?: boolean }[];
  /** Skills auto-loaded for this reply because the message matched them. */
  skillScope?: string;
  processingStatus?: string;
  /** The turn's place in the line for the model (a `queue` stream event); gone when the first token arrives. */
  queue?: { state: 'queued' | 'swapping'; position: number; etaS: number | null };
  /** web#301: a reply the server kept and is still writing (shown after a reload or a return, never saved). */
  keptRunning?: boolean;
  /** The server's stable id for `processingStatus` (#624), so the line can be worded in the interface language. */
  processingStatusId?: string;
  /** #1449: the model, role and expected wait of a `loadingModel` status (see chat-labels statusLineText).
   *  noevia#2115: the place in the queue and the wait so far of a `waitingForModel` status. */
  processingStatusDetail?: { model?: string; role?: string; expectedSeconds?: number; position?: number; waitedSeconds?: number };
  stats?: MessageStats;
  /** Set when this message was edited and the exchange re-run from here. */
  edited?: boolean;
  /** A Task turn (#236): the code task this reply follows, shown as an inline task card. Saved-chat field name (server rename pending). */
  coworkTask?: CodeTaskRef;
  /** A Task start that failed keeps its repository so Retry uses the same harness. Saved-chat field name (server rename pending). */
  coworkRepository?: string;
  /** The project passages placed in this reply's prompt (#552), in prompt order. */
  sources?: SourceRef[];
  /** On a user turn: the files attached with this message, by name (#1514). Shown as chips, and saved with the
   *  transcript, so they are there after a reload. */
  files?: string[];
  /** On a user turn: the Skill pin it was sent with, `skill_<id>@<sha256>` (#571), so Retry survives a reload. */
  skill?: string;
  /** #1512: On a user turn: the project image sources it attached. Kept in this session for Retry and
   *  Regenerate; not saved with the transcript. */
  turnImageIds?: string[];
  /** #658: the reply ended early after tool steps had run: step supervision paused it, or it
   *  failed after changes were saved. `applied` is how many changes were saved. Not an error. */
  paused?: ReplyPause;
  /** #1507: a reply the server kept partway when it was cut off. Shown with Retry and Continue. */
  interrupted?: boolean;
  /** #1784: the person pressed Stop after part of the answer had arrived. The text is kept and marked Stopped. */
  stopped?: boolean;
  /** #1517, user turns: the answers kept when Regenerate replaced one. `answer` is the one shown (the
   *  assistant message after this turn holds it); the others are stored here. */
  answers?: ReplyVariant[];
  answer?: number;
  /** #1517, user turns: the earlier versions of this turn kept when Edit & re-run replaced it, with
   *  the chat that followed each one. `branch` is the version shown. */
  branches?: TurnBranch[];
  branch?: number;
}

/** #1517: one stored answer to a user turn. Regenerate keeps the answer it replaces. */
export interface ReplyVariant {
  content: string;
  reasoning?: string;
  reasoningMs?: number;
  toolCalls?: ToolCallView[];
  stats?: MessageStats;
  /** The answer's note (see Message.warning). */
  warning?: string;
  senderLabel?: string;
  /** The sign-in that wrote this answer (Message.answeredBy, kind 'account'). Untrusted: read back with parseAnsweredBy. */
  answeredBy?: unknown;
  routingDecision?: RoutingDecision;
  routeFallbacks?: RouteFallback[];
  sources?: SourceRef[];
  /** #1784: this answer was stopped partway. */
  stopped?: true;
  /** The card this answer carried (see Message.ui). */
  ui?: ReplyUi;
}

/** #1517: an earlier version of a user turn, with its own answers and the chat that followed it, in the saved form. */
export interface TurnBranch {
  content: string;
  /** The mark and the time of this version's message (Message.mid, Message.at). */
  mid?: string;
  at?: number;
  skill?: string;
  /** The names of the files this version was sent with (Message.files). The server keeps a file that a version names. */
  files?: string[];
  answers?: ReplyVariant[];
  answer?: number;
  tail: HistoryEntry[];
}

/** Why a reply ended before a final answer, and how many changes it had already saved (#658).
 *  'declined' (#666): the person declined a write on its approval card, so the reply ended with
 *  no model text; `declined` names the tools they declined. 'unanswered' (#2968): the page had gone and
 *  nobody answered the card in time;  `declined` names the tools that did not run.
 *  'withdrawn': the page had gone and the card could not stay open; the same names. 'approved': the page had gone, the approved step
 *  ran, and the reply ended there. */
export interface ReplyPause {
  reason: 'supervision' | 'stopped' | 'declined' | 'unanswered' | 'withdrawn' | 'approved' | 'sensitive';
  applied: number;
  declined?: string[];
}

/** One project source the model was given for a reply. `file` is the project file's name. */
export interface SourceRef { id: string; file: string; snippet: string; kind: 'excerpt' | 'file'; score?: number }

/** The code task a Task reply started; the card reads its live state from the code API. */
export interface CodeTaskRef { projectId: string; taskId: string; repository: string }

/** What a finished reply cost. Token counts come from the provider's own
 *  usage chunk (never estimated locally); elapsedMs is measured client-side
 *  because it includes the queue/load time the provider does not report. */
export interface MessageStats {
  promptTokens?: number;
  completionTokens?: number;
  totalTokens?: number;
  tokensPerSecond?: number;
  elapsedMs?: number;
  /** Seconds until the first word (noevia#4498). Only on a saved reply: a live one has it in `replyExtras`. */
  firstTokenSeconds?: number;
  /** The other figures of `replyExtras` on a saved reply (#4713). */
  mtpRate?: number;
  contextUsed?: number;
  contextSize?: number;
}

/** What the engine does for one answer, as its status said it, field by field (read in v2/lib/engine-line.ts). Null: it did not say. */
export interface EngineStatus {
  state: string;
  /** Which of the answer's model calls this is. */
  call: number | null;
  at: number | null;
  since: number | null;
  wait: { position: number | null; behind: string | null; leftS: number | null } | null;
  read: { total: number | null; kept: number | null; done: number | null; pct: number | null; tokPerS: number | null; leftS: number | null; anew: string | null; why: string | null } | null;
  write: { tokens: number | null; tokPerS: number | null; thinking: boolean | null } | null;
  slowed: boolean;
  end: { why: string | null; retry: boolean | null } | null;
}

/** The state as the page keeps it with the reply: what has to be remembered from one event to the next. This session only, never saved. */
export interface EngineView {
  status: EngineStatus;
  /** About how long, in seconds; within one state it never grows. */
  leftS: number | null;
  /** In steps of 5; within one reading it never falls. */
  pct: number | null;
  /** The server goes on with this answer when the page is closed. */
  keeps: boolean;
  /** The answer had begun to write and is being started again. */
  again: boolean;
}

/** One step as the stream showed it: when, and which part of the reply it is. This session only, never saved. */
export interface StepMark {
  id: string;
  type: 'thinking' | 'tool' | 'looking' | 'shortening';
  since: number;
  until?: number;
  /** 'thinking': which part of the reply's thinking. */
  from?: number;
  to?: number;
  /** 'tool': which of the reply's calls. */
  call?: number;
}

export interface ToolCallView {
  name: string;
  args: string;
  /** Write tools wait for a human before they run (step 16). 'pending' means
   *  the model has asked and the user has not answered yet; the id is what the
   *  approval is posted against. Reads never enter this state. */
  status?: 'running' | 'pending' | 'done' | 'denied' | 'stopped' | 'error';
  approvalId?: string;
  /** A pending project file edit: the full stored path of the file it would change (#648); for a
   *  Google Drive write, the Drive file's name and id (#659). Kept on the chip once it ran. */
  target?: string;
  /** #659: whose file `target` names: a Google Drive file, or a new one. Absent: a project file. */
  targetKind?: 'drive' | 'drive-new';
  /** #658: the same tool, target and arguments as a change already saved in this chat. */
  repeatOf?: boolean;
  /** #2446: the server asks about this call every time, so the card has no "Allow for this chat". */
  once?: boolean;
  /** #769: sensitive arguments holding untrusted text (or `unchecked`), shown on the card. */
  provenance?: ToolProvenance[];
  /** #887: the id of the MCP server the call goes to (the `server` of a 'tool_pending' event). */
  server?: string;
  /** #658: a write that ran and succeeded. Later turns tell the model it is done. */
  applied?: boolean;
  /** #1700: the server marked this tool positively public (search, Wikipedia). Only such a read is resent after a
   *  failed reply; anything unmarked (private, unknown, or saved before the mark existed) never is. */
  public?: boolean;
  /** #1702: the server skipped this call (not run). */
  notRun?: boolean;
  /** web#343: why the server skipped it, from the 'tool_result' event's `reason` (never read from the tool's text).
   *  'webOff': a web call refused because web search was off for the turn. */
  notRunReason?: 'webOff';
  /** What the tool returned, bounded for display and history. */
  result?: string;
}

export interface DocumentStatus {
  version?: string;
  byteHash?: string;
  /** `queued` (#2237): the service that reads documents was not there; the file is kept and is read when it is back. */
  state: 'ready' | 'partial' | 'failed' | 'queued';
  stale?: boolean;
  pages?: number;
  truncated?: boolean;
  error?: string;
  errorId?: string;
  indexing?: string;
  /** #1865: `retry` is what a page's OCR retry came to, when the first pass left it incomplete. */
  pageStatus?: { number: number; status: string; reason?: string; retry?: PageRetry }[];
  /** #1864: where reading stopped and why, when the document has more pages than were read. */
  stoppedAt?: { page: number; limit: 'pages' | 'text' | 'error'; error?: string };
  /** The version whose text is readable (the current one, or the last readable one when stale). */
  availableVersion?: string;
  /** #1868: how far search covers a long document's text past its 200,000-character head: up to `page`
   *  while `complete` is false (the rest is still being indexed), for the record of `version`. */
  searchable?: { version: string; page: number | null; complete: boolean; limited?: boolean };
}

export interface PageRetry {
  outcome: 'recovered' | 'empty' | 'failed' | 'unavailable' | 'skipped';
  error?: string;
}

export interface ProjectFile {
  attachment?: { id: string; bytes: number; group: string; state: string; reason?: string; reasonId?: string; reasonParams?: Record<string, string | number>; assetId?: string; readerVersion?: string };
  document?: DocumentStatus;
  name: string;
  /** #1806: absent in GET /api/workspace, which lists sources without their text; the text is
   *  GET /api/projects/{id}/sources/text. Present on a source this client is about to send. */
  content?: string;
  /** #1806: the text's length and the pointer to it, as the server lists a source. */
  chars?: number;
  textRef?: string;
  /** #1815: set by the server when the source's text file is gone or unreadable. The source and
   *  its pointer are kept; re-uploading or refreshing it writes the text again. */
  textMissing?: boolean;
  /** The attached storage folder this came from. Absent for uploaded files,
   *  which a folder sync must never overwrite. */
  source?: string;
}

export interface ProjectAsset {
  sourceName?: string;
  storagePath?: string;
  id: string;
  name: string;
  mime: string;
  bytes: number;
}

/** Values once recorded in `Project.modes` (storage name only since #1576). */
export type ProjectMode = 'chat' | WireCodeTaskMode | 'code';

export interface Project {
  reasoningEffort?: 'default' | 'low' | 'high' | null;
  /** #1079: Context: High serves the model's long-context profile; absent means Low. */
  contextProfile?: 'high' | null;
  icon?: string;
  color?: string;
  id: string;
  name: string;
  goal: string;
  instructions: string;
  memories: string[];
  files: ProjectFile[];
  model?: string; // unset until picked; server defaults to the loaded model
  provider?: string; // unset = the server-configured default provider
  routing?: 'manual' | 'auto'; // default 'auto'; 'auto' = Fast/Smart per-message routing
  pinned?: boolean;
  archived?: boolean;
  /** Storage folders whose text files are pulled in as sources on sync. */
  sourceFolders?: string[];
  /** This project's own folder in storage. Uploads land here, and only files
   *  here may be deleted from within the project. */
  projectFolder?: string;
  /** Storage path reserved at creation; the first upload creates exactly this folder. */
  reservedFolder?: string;
  /** Image sources. Stored as bytes on the server, not inline. */
  assets?: ProjectAsset[];
  toolboxes?: string[]; // step 14: named tool sets offered to the model; defaults to ['core']
  /** #1006: 'auto' sends the default set (narrowed per message by tool routing); 'manual' the
   *  `toolboxes` list. Absent: manual when `toolboxes` is set, otherwise the default set. */
  toolsMode?: 'auto' | 'manual';
  /** #1007: this chat's or project's own routing mode; absent follows the account's. */
  routingMode?: { mode: 'local' | 'cloud' | 'hybrid'; whenSensitive: 'ask' | 'local' };
  /** #1576: informational only. Every project is a chat project; Task is a per-send composer
   *  choice. Older data may still hold the code-task value or 'code' here; this client never reads or sends it. */
  modes?: ProjectMode[];
  /** Which modes receive the others' context (shared-context.cjs); both off by default. */
  sharedContext?: { chat: boolean; code: boolean };
  chats: ChatMeta[];
  createdAt: number;
  updatedAt: number;
}

/** An OpenAI-compatible chat and embedding endpoint. */
export interface ProviderCapabilities {
  reasoningEffortParam?: boolean;
  reasoningEffortModels?: string[];
  tokenBudgetField?: 'max_tokens' | 'max_completion_tokens';
  /** Accepts `response_format` json_schema and constrains decoding to it (#517). */
  jsonSchemaParam?: boolean;
}

/** Explicit provider kinds accepted by POST/PUT /api/providers and POST /api/providers/test (#3503). */
export type ApiProviderKind = 'anthropic' | 'openai' | 'google' | 'openrouter' | 'openai-compatible';
/** All provider kinds returned by GET /api/providers (#3503, #447). */
export type ProviderKind = ApiProviderKind | 'chatgpt-oauth' | 'claude-cli' | 'codex-cli' | `${string}-cli`;

/** Account identity metadata returned for a connected provider (#3503). */
export interface ProviderAccount {
  label: string;
  org?: string;
}

/** Provider kinds supported by the generic auth flow endpoints (#3503). */
export type AuthFlowProviderKind = 'openrouter' | 'chatgpt-oauth';

export type ProviderAuthInteraction =
  | { type: 'browser'; url: string }
  | { type: 'deviceCode'; url: string; userCode: string; interval: number };

export interface ProviderAuthStart {
  flowId: string;
  interaction: ProviderAuthInteraction;
}

export interface ProviderAuthPoll {
  state: 'waiting' | 'connected' | 'expired' | 'failed';
  code?: string;
  providerId?: string;
  account?: ProviderAccount | null;
}

export interface Provider {
  id: string;
  label: string;
  /** Admins and the row's owner only: the server leaves the address and the masked key out of default and shared rows for members (rs#946). */
  baseUrl?: string;
  apiKeyMasked?: string | null;
  /** Connected account identity metadata when available (#3503). */
  account?: ProviderAccount | null;
  isDefault?: boolean;
  managed?: boolean;
  shared?: boolean;
  defaultModel?: string;
  /** The person's stated context window in tokens (#536); absent means the server default. */
  contextTokens?: number;
  /** What the provider's API accepts (#675); the server fills a preset's default for older rows. */
  capabilities?: ProviderCapabilities;
  /** Provider kind (#3503, #447): server returns explicit or inferred kind, plus chatgpt-oauth / *-cli. */
  kind?: ProviderKind;
  external?: boolean;
  connection?: ChatGptConnectionState;
  /** S2a/S2b: registered driver id, assigned machine id, and enabled state when `aiProviders` is enabled. */
  driver?: string;
  machineId?: string | null;
  enabled?: boolean;
  /** #4074: non-local chat source id ("cli:<rowId>" or "provider:<rowId>") when a chat may pick this provider directly. */
  chatSource?: string;
  /** Legacy #4074 boolean compatibility flag. */
  plainChat?: boolean;
  /** Backend gap (S3c): the list colour the owner picked. Present (even null) only once the server stores it. */
  accentColor?: string | null;
}

export type ChatGptConnectionState = 'connected' | 'reconnect' | 'disconnected';
/** GET /api/providers/chatgpt: never a token, only the state and a masked account. */
export interface ChatGptStatus {
  state: ChatGptConnectionState;
  account?: { email: string | null; plan: string | null };
  providerId?: string;
}
export interface ChatGptDeviceLogin { loginId: string; userCode: string; verificationUrl: string; interval: number; expiresAt: number }
export interface ChatGptPoll { state: 'pending' | 'connected' | 'expired'; interval?: number; account?: { email: string | null; plan: string | null } }

/** A named conversation inside a project (or free-floating). */
export interface ChatMeta {
  id: string;
  title: string;
  projectId?: string | null;
  updatedAt: number;
  /** The latest user message, for the project chat list. */
  preview?: string;
  /** Sorts to a Pinned group above the rest; independent of archived. */
  pinned?: boolean;
  /** Hidden from the default lists, still reachable under Archived. */
  archived?: boolean;
  /** The session's harness (#236). Absent means Chat, as for every chat before modes. */
  mode?: 'chat' | WireCodeTaskMode;
  /** When the chat was first saved (ms). Set once; the server keeps the first value (#737). */
  createdAt?: number;
  /** Chat framing (#737): suggested or confirmed. Absent means unframed. */
  frame?: ChatFrame | null;
  /** #778 routing modes: always local in this chat, no question asked. */
  forceLocal?: boolean;
  /** #778: the person chose "Send to cloud" and "remember for this chat". */
  allowCloud?: boolean;
  /** #223: the model choice made for this chat alone, mirroring a project's `routing` and `model`. `routing: 'manual'` names `model`;
   *  `routing: 'auto'` is true Auto. Absent means the chat follows its project (or the account default). `null` clears a stored value on a save. */
  routing?: 'auto' | 'manual' | null;
  model?: string | null;
  /** #4074: per-chat source ('local' | 'cli:<rowId>' | 'provider:<rowId>'); null clears. */
  source?: string | null;
  /** #4074: per-chat thinking effort ('default' | 'low' | 'high'); null clears. */
  effort?: 'default' | 'low' | 'high' | null;
}

export type ChatKind = 'search' | 'action' | 'idea' | 'question' | 'code';

export interface ChatFrame {
  projectId?: string | null;
  kind: ChatKind;
  tags: string[];
  /** Ids of related chats. */
  links: string[];
  confirmed: boolean;
  source: 'suggested' | 'user';
}

export interface HistoryEntry {
  role: Role;
  content: string;
  /** #3867: when the message was sent (ms since the epoch, the client's clock); the server states it as a compact stamp in the model's replay. */
  at?: number;
  /** User turns: see Message.mid. Absent on messages saved before Dec 25, 2026. */
  mid?: string;
  model?: string;
  routingDecision?: RoutingDecision;
  /** #3505: assistant turns: what fell back (see Message.routeFallbacks). Read back with parseFallbacks. */
  routeFallbacks?: unknown;
  routeTarget?: RouteTarget;
  /** #291, assistant turns: who answered and the busy notice (Message.answeredBy / overflow), as saved. Untrusted: read back with
   *  parseAnsweredBy / parseOverflow. */
  answeredBy?: unknown;
  overflow?: unknown;
  // Persisted so a reloaded chat still shows its thinking, tool activity and
  // cost. The server stores these opaquely and strips everything but
  // role/content before the history is replayed to a model.
  reasoning?: string;
  reasoningMs?: number;
  toolCalls?: ToolCallView[];
  stats?: MessageStats;
  /** Assistant turns (noevia#4498): the reply's note (Message.warning). Read back with storedWarning. */
  warning?: unknown;
  coworkTask?: CodeTaskRef;
  sources?: SourceRef[];
  /** User turns only (#571): the exact Skill pin the message was sent with. */
  skill?: string;
  /** User turns: the names of the files the message was sent with (Message.files). Untrusted: read back with storedFiles. */
  files?: unknown;
  /** Assistant turns (#658): the reply ended early after saving changes. */
  paused?: ReplyPause;
  /** #2116: assistant turns only: the reply failed. The sentence the person was shown, saved so a reload still shows
   *  the failure and Retry; `content` then holds only the text that had streamed in before it (usually none). */
  failure?: string;
  /** #3505: assistant turns: the button the failure card offers beside Retry (see Message.failureAction). */
  failureAction?: string;
  /** #1507: assistant turns only: the reply was saved partway and never finished (see interrupted-reply.ts). */
  interrupted?: true;
  /** #1784: assistant turns only: the person stopped the reply after part of its text had arrived. */
  stopped?: true;
  /** #1517, user turns: stored answers and versions (see Message). */
  answers?: ReplyVariant[];
  answer?: number;
  branches?: TurnBranch[];
  branch?: number;
  /** Assistant turns: the card (see Message.ui). Untrusted: read back with readUi. */
  ui?: unknown;
  /** User turns: the card answer (see Message.uiAnswer). Untrusted: read back with readUiAnswer. */
  uiAnswer?: unknown;
}

/** One entry of the history sent to /api/chat: a turn, or (#658) a change an earlier reply
 *  already saved, which the server words for the model as done so it is not proposed again. */
export type ModelHistoryEntry = HistoryEntry | { role: 'tool'; name: string; content: string; applied: true; target?: string; args?: string }
  /** #666: a write the user did not approve; the server tells the model it did not run. */
  | { role: 'tool'; name: string; content: string; declined: true }
  /** #1692: a finished read of a reply that failed before its answer; the server carries it for the next turn. */
  | { role: 'tool'; name: string; content: string };

export interface WorkspaceInfo {
  projects: Project[];
  freeChats?: ChatMeta[];
}

export interface HealthState {
  inferenceUp: boolean | null;
  /** One-release compatibility field returned by older/newer mixed deployments. */
  lemonadeUp?: boolean | null;
  diaryUp: boolean | null;
  /** Project RAG readiness — false means native deps are missing (keyword-only context). */
  ragAvailable?: boolean | null;
  /**
   * Tri-state retrieval readiness (#340): 'available' the embedding probe answered; 'degraded'
   * the index is installed but the configured embedding endpoint could not be reached (small
   * files and source excerpts still reach the model, semantic search does not); 'unavailable'
   * native index deps are missing; 'off' an administrator turned the embedding service off
   * (#1668). Older/newer mixed deployments may omit this field.
   */
  retrieval?: 'available' | 'degraded' | 'off' | 'unavailable' | null;
}

export type ModelKind = 'chat' | 'vision' | 'drafter' | 'embedding' | 'reranker' | 'decision' | 'projector' | 'control' | 'system';

export interface InstalledModel {
  status?: string;
  failed?: boolean;
  /** Optional load-failure detail when the router exited non-zero or failed to load. */
  failedReason?: string | null;
  /** Optional server-reported load problem code (e.g. 'engine_unsupported', 'projector_mismatch'). */
  loadProblem?: string | null;
  /** Optional human-readable explanation accompanying `loadProblem`. */
  loadProblemReason?: string | null;
  error?: string | null;
  exitCode?: number | null;
  exit_code?: number | null;
  /** S1-BE: explicit model role/kind from GGUF metadata, preset flags, or sidecar assignments. */
  kind?: ModelKind;
  /** S1-BE: target model name for drafter/projector helper models when known. */
  targetModel?: string | null;
  canDelete?: boolean;
  /** True when a live sidecar (embedding or reranking) depends on this exact model right now
   *  (#336) — distinct from canDelete, which keeps the manager's own can_remove meaning and the
   *  client's existing folder-scan-delete fallback when it is false. */
  sidecarProtected?: boolean;
  /** #545: a models.ini preset whose GGUF is not in the models folder. Listed as failed, never offered for chat, loading or tuning. */
  missingFile?: boolean;
  /** #1084: a preset with no file here because its own service (the decision model, an embedding/reranking sidecar) runs it. Not a fault. */
  servedElsewhere?: boolean;
  /** #1084: the loader's architecture label for the model file, for loaded and unloaded models alike. */
  shape?: { arch?: string; moe?: boolean; experts?: number; active?: number; label: string } | null;
  source?: string | null;
  /** Its file and settings are here, but the engine hasn't read its list since (`status` is then 'pending-reload', `servable` false). */
  pendingReload?: boolean;
  mtp?: {supported:boolean;enabled:boolean;reason:string};
  /** #1179: true when the model is the system routing model (the decision role, as the server reports it); absent on older servers. */
  system?: boolean;
  /** #228: the server's own answer to "can this model answer a chat". Only an exact `false` hides it from the pickers; absent (an older server) hides nothing. */
  chatCapable?: boolean;
  /** #228: the server's own answer to "can this model be served right now". Only an exact `false` hides it from the pickers; absent hides nothing. */
  servable?: boolean;
  name: string;
  sizeGB: number | null;
  loaded: boolean;
  labels: string[];
  maxContext: number | null;
  suggested: boolean;
  /** #1079: this model's long-context profile (`<model>-long`, made by a Long tune), and whether
   *  that profile is the one loaded now. Chats choose it with Context: High. */
  longVariant?: string;
  longLoaded?: boolean;
  /** Looped Depth: present and available when the engine can loop this model's middle layers for deeper reasoning (see shared/loop-adapter.ts). */
  loopAdapter?: LoopAdapter | null;
  /** The capability tier the server assigns this model ('frontier' | 'flagship' | 'balanced' | 'swift' | 'system'), when it sends one. It wins over the page's size rule; any other value is ignored. */
  tier?: string;
  /** Capabilities the server states for this model ('vision', 'tools', 'reasoning', 'multi-agent'), when it sends the list. The Tools, Reasoning and Multi-Agent badges come only from this list. */
  capabilities?: string[];
}

export interface DiaryCorpus {
  todayLog: string;
  standing: string;
}


/** Optional live statistics supplied by a model-management adapter. */
export interface LiveStats {
  mtp?: {model:string;source?:string;rate:number|null;drafted:number|null;accepted:number|null}[];
  up: boolean;
  tokensPerSecond: number | null;
  timeToFirstToken: number | null;
  inputTokens: number | null;
  outputTokens: number | null;
  telemetryScope?: string | null;
  inputTokensTotal: number | null;
  outputTokensTotal: number | null;
  requestCount: number | null;
  cpuPercent: number | null;
  gpuPercent: number | null;
  vramGb: number | null;
  vramTotalGb?: number | null;
  gpus?: { id: string; vramUsedGb: number | null; vramTotalGb: number | null }[];
  memoryGb: number | null;
}


/** Aggregate usage for the signed-in user, from GET /api/usage. Days are a
 *  dense series (zeros included) covering the retention window, oldest first,
 *  so the heat map can render straight from it. */
export interface UsageDay { day: string; input: number; output: number; replies: number }
export interface UsageTotals { input: number; output: number; replies: number }
export interface UsageModel { name: string; input: number; output: number; replies: number }
export interface UsageSummary {
  aggregate?: {accounts:number;unreadableAccounts:number;checkedAt:number};
  days: UsageDay[];
  allTime: UsageTotals;
  last7: UsageTotals;
  last30: UsageTotals;
  activeDays: number;
  currentStreak: number;
  longestStreak: number;
  models: UsageModel[];
  /** Tools the model actually ran, busiest first. Empty before any ran. */
  tools: { name: string; calls: number }[];
  /** Replies per hour of the server's local clock, 0–23. */
  hours: number[];
  peakHour: { hour: number; replies: number } | null;
  retentionDays: number;
  timeZone: string;
}

// A selectable set of tools. `estTokens` is what the set costs in the prompt
// on every single turn — the number that decides whether a box is affordable
// on a small local model, so it is surfaced in the picker.
export interface Toolbox {
  id: string;
  label: string;
  description: string;
  source: 'builtin' | 'mcp';
  /** Shipped with noevia (built in, or curated in the MCP manifest): worded from the catalogue by id (#615). */
  inApp?: boolean;
  toolCount: number;
  estTokens: number;
  /** A connector (e.g. Google Drive): only ever present here when this account has it connected,
   *  since its on/off state lives in Settings → Connectors, not a project's own toolboxes list
   *  (#354). Every reader must count it as enabled and never offer it as a checkbox to toggle. */
  connector?: boolean;
}

/** #769: one sensitive argument of a write that holds text from an untrusted source. */
export type ToolProvenance = { field: string | null; source: string | null; unchecked?: boolean };
