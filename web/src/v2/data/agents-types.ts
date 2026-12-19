// The shapes the Agents screens draw. Types only: every value on screen comes from the server (data/agents-api.ts).

export type AgentStatus = 'idle' | 'running' | 'waiting';

export interface RunNode { id: string; label: string; status: AgentStatus | 'done'; tools: number; elapsed: string; children?: RunNode[] }

export type TaskState = 'running' | 'needs-input' | 'queued' | 'done' | 'failed' | 'cancelled' | 'interrupted';

export interface TaskLink { id: string; title: string; state: TaskState | null }

export type FeedItem =
  | { id: string; kind: 'briefing'; channel: string; when: string; title: string; points: string[]; links: TaskLink[] }
  | { id: string; kind: 'alert'; channel: string; when: string; title: string; body: string; source: string; links: TaskLink[] }
  | { id: string; kind: 'update'; channel: string; when: string; title: string; body: string; links: TaskLink[] }
  | {
    id: string; kind: 'approval'; channel: string; when: string; title: string; agent: string;
    action: string; detail: string; arguments?: string; browser?: boolean;
    /** A diff to approve (inline diff card) instead of a bare tool call. */
    diff?: { file: string; lines: { kind: 'same' | 'add' | 'del'; text: string }[] };
  };

export interface AgentTask {
  id: string; title: string; channel: string; state: TaskState; elapsed: string;
  bucket: 'today' | 'earlier' | 'needs-you' | 'active' | 'finished'; archived?: boolean;
  /** Why a queued run waits or an interrupted run needs verification. */
  reason?: 'busy' | 'no-model' | 'loading' | 'needs_reconcile';
}

export type OutputKind = 'page' | 'design' | 'report' | 'script';

export interface AgentOutput { id: string; kind: OutputKind; title: string; agent: string; when: string; channel: string; preview: string }
