// Phase 1 is a static, clickable shell (NEON-ARCHITECTURE-PLAN §5): nothing here calls the API.
// Phase 2 replaces each export with the matching noevia-core / noevia-rs endpoint.

export type Effort = 'Low' | 'Medium' | 'High' | 'Max';

export const EFFORTS: { id: Effort; hint: string }[] = [
  { id: 'Low', hint: 'Quick answers' },
  { id: 'Medium', hint: 'Balanced' },
  { id: 'High', hint: 'Thinks longer' },
  { id: 'Max', hint: 'Slowest; holds a GPU the longest' },
];

/** `active` marks a chat with something new or still running (Gemini-style dot in All). */
export interface ChatSummary { id: string; title: string; when: string; project?: string; active?: boolean }

export const RECENT_CHATS: ChatSummary[] = [
  { id: 'c1', title: 'Tune KV offload for the 27B', when: '12 min', project: 'HomeLab', active: true },
  { id: 'c2', title: 'Weekly grocery plan', when: '2 h' },
  { id: 'c3', title: 'Unraid share permissions', when: 'Yesterday', project: 'HomeLab', active: true },
  { id: 'c4', title: 'Draft reply to the landlord', when: 'Tue' },
  { id: 'c5', title: 'Rust trait objects vs generics', when: 'Mon' },
  { id: 'c6', title: 'B50 fan curve under sustained load', when: 'Sun' },
  { id: 'c7', title: 'Fix home Wi-Fi dropouts', when: 'Nov 20' },
];

/** Empty-home suggestion rows (Gemini M3, as icon-prefixed rows). `icon` keys map to lucide icons in Chat. */
export const SUGGESTIONS: { id: string; icon: 'lab' | 'plan' | 'fix'; text: string }[] = [
  { id: 'g1', icon: 'lab', text: 'Summarise what changed in my HomeLab this week' },
  { id: 'g2', icon: 'plan', text: 'Plan meals for the week around what I have' },
  { id: 'g3', icon: 'fix', text: 'Fix home Wi-Fi dropouts on the upstairs mesh' },
];

/** Rail "Projects / Notebooks" rows. `icon` keys map to lucide icons in the rail. */
export const PINNED_PROJECTS: { id: string; name: string; icon: 'server' | 'sparkles' | 'utensils' }[] = [
  { id: 'homelab', name: 'HomeLab', icon: 'server' },
  { id: 'noevia', name: 'Noevia', icon: 'sparkles' },
  { id: 'kitchen', name: 'Kitchen', icon: 'utensils' },
];

export type AgentStatus = 'idle' | 'running' | 'waiting';

export interface Agent { id: string; name: string; role: string; status: AgentStatus; last: string }

export const AGENTS: Agent[] = [
  { id: 'a1', name: 'Overseer', role: 'Watches the queue and hands out work', status: 'running', last: 'running now' },
  { id: 'a2', name: 'Researcher', role: 'Reads sources and writes vault notes', status: 'waiting', last: 'waiting for you' },
  { id: 'a3', name: 'Gardener', role: 'Tidies project vault links nightly', status: 'idle', last: 'last ran 4 h ago' },
];

export interface RunNode { id: string; label: string; status: AgentStatus | 'done'; tools: number; elapsed: string; children?: RunNode[] }

export const RUN_TREE: RunNode = {
  id: 'r1', label: 'Overseer · Summarise this week in HomeLab', status: 'running', tools: 14, elapsed: '3m 12s',
  children: [
    { id: 'r1a', label: 'Researcher · read 6 changed notes', status: 'done', tools: 6, elapsed: '48s' },
    {
      id: 'r1b', label: 'Researcher · draft summary page', status: 'running', tools: 5, elapsed: '1m 40s',
      children: [{ id: 'r1b1', label: 'Web search · "llama.cpp --fit"', status: 'done', tools: 2, elapsed: '9s' }],
    },
    { id: 'r1c', label: 'Gardener · relink backlinks', status: 'idle', tools: 0, elapsed: 'queued' },
  ],
};

export const ROUTINES = [
  { id: 'rt1', name: 'Morning brief', schedule: 'Weekdays 07:00', target: 'Chat', on: true },
  { id: 'rt2', name: 'Vault tidy', schedule: 'Every night 02:00', target: 'HomeLab vault', on: true },
  { id: 'rt3', name: 'Weekly review', schedule: 'Sundays 18:00', target: 'Noevia project', on: false },
];

export type ProviderState = 'connected' | 'disconnected' | 'busy';

export const PROVIDERS: { id: string; name: string; state: ProviderState; note: string }[] = [
  { id: 'claude-code', name: 'Claude Code', state: 'connected', note: 'uses your plan' },
  { id: 'gemini', name: 'Gemini CLI', state: 'disconnected', note: 'sign in to connect' },
  { id: 'openai', name: 'OpenAI Codex', state: 'connected', note: 'uses your plan' },
  { id: 'freebuff', name: 'Freebuff', state: 'disconnected', note: 'sign in to connect' },
  { id: 'local-b50', name: 'Local B50', state: 'busy', note: 'MODELHOST · 2× Arc Pro B50' },
];

export const PROJECTS = [
  { id: 'homelab', name: 'HomeLab', description: 'Unraid, MODELHOST and the network', last: 'Edited 12 min ago' },
  { id: 'noevia', name: 'Noevia', description: 'The app itself: plans, notes, research', last: 'Edited yesterday' },
  { id: 'kitchen', name: 'Kitchen', description: 'Recipes and weekly plans', last: 'Edited last week' },
];

export interface VaultFile { path: string; title: string; body: string; links: string[] }

export const VAULT: VaultFile[] = [
  {
    path: 'pages/kv-offload.md', title: 'KV offload',
    body: 'title:: KV offload\nproject:: [[HomeLab]]\ntags:: inference, b50\n\n- Keep KV in f16; offload to RAM before quantising.\n- See [[MODELHOST]] for the PCIe layout.\n- Related: [[llama.cpp router]]',
    links: ['MODELHOST', 'llama.cpp router'],
  },
  {
    path: 'pages/MODELHOST.md', title: 'MODELHOST',
    body: 'title:: MODELHOST\n\n- 96 GB = 64 GB RAM + 2× 16 GB B50.\n- Models SSD on CPU lanes.\n- Used by [[KV offload]].',
    links: ['KV offload'],
  },
  {
    path: 'pages/llama.cpp router.md', title: 'llama.cpp router',
    body: 'title:: llama.cpp router\n\n- Router mode plus --fit picks placement.\n- Linked from [[KV offload]].',
    links: ['KV offload'],
  },
  { path: 'journals/2026_11_28.md', title: '2026-11-28', body: '- Started the UI overhaul shell.\n- [[KV offload]] notes updated by Researcher.', links: ['KV offload'] },
];

export const VAULT_DIFF = {
  file: 'pages/kv-offload.md',
  agent: 'Researcher',
  lines: [
    { kind: 'same' as const, text: '- Keep KV in f16; offload to RAM before quantising.' },
    { kind: 'del' as const, text: '- See [[MODELHOST]] for the PCIe layout.' },
    { kind: 'add' as const, text: '- See [[MODELHOST]] for the PCIe layout (models SSD on CPU lanes).' },
    { kind: 'add' as const, text: '- 128K is the floor for every candidate quant.' },
  ],
};


// ── Agents hub (2026-11-28): the always-on proactive agent's feed, tasks, outputs and access. ──

/** Life/work areas the always-on agent files its updates under. `all` is the Everything pill. */
export const CHANNELS = ['server-management', 'school', 'small-business'] as const;

export type TaskState = 'running' | 'needs-input' | 'queued' | 'done' | 'failed' | 'cancelled' | 'interrupted';

export interface TaskLink { id: string; title: string; state: TaskState | null }

export type FeedItem =
  | { id: string; kind: 'briefing'; channel: string; when: string; title: string; points: string[]; links: TaskLink[] }
  | { id: string; kind: 'alert'; channel: string; when: string; title: string; body: string; source: string; links: TaskLink[] }
  | { id: string; kind: 'update'; channel: string; when: string; title: string; body: string; links: TaskLink[] }
  | {
    id: string; kind: 'approval'; channel: string; when: string; title: string; agent: string;
    action: string; detail: string; browser?: boolean;
    /** A diff to approve (AG-UI style inline diff card) instead of a bare tool call. */
    diff?: { file: string; lines: { kind: 'same' | 'add' | 'del'; text: string }[] };
  };

export const FEED: FeedItem[] = [
  {
    id: 'f1', kind: 'briefing', channel: 'server-management', when: '07:00', title: 'Morning briefing',
    points: [
      'Overnight soak on MODELHOST held 41 tok/s at a 48K prompt; no errors in 6 h.',
      'Appdata backup on Apphost finished at 04:31, 212 GB, verified.',
      'Two emails need a reply today; one invoice is due Friday.',
      'Chemistry problem set 7 is due Monday 09:00.',
    ],
    links: [
      { id: 't1', title: 'Soak test Chat 27B at 128K', state: 'running' },
      { id: 't3', title: 'Reply to the hosting renewal email', state: 'needs-input' },
    ],
  },
  {
    id: 'f2', kind: 'approval', channel: 'server-management', when: '07:12', title: 'Restart the docling sidecar',
    agent: 'Overseer', action: 'docker restart noevia-docling', detail: 'Health check failed 3× since 06:50. A restart takes about 20 s; open chats are not affected.',
  },
  {
    id: 'f3', kind: 'alert', channel: 'small-business', when: '07:40', title: 'Invoice #1042 is due Friday',
    source: 'Mail · billing@', body: 'Hosting renewal, $84.00. The card on file expires this month.',
    links: [{ id: 't3', title: 'Reply to the hosting renewal email', state: 'needs-input' }],
  },
  {
    id: 'f4', kind: 'update', channel: 'server-management', when: '08:05', title: 'Backup check passed',
    body: 'Spot-restored 3 random files from last night’s Apphost backup; hashes match.',
    links: [{ id: 't5', title: 'Weekly backup restore drill', state: 'done' }],
  },
  {
    id: 'f5', kind: 'approval', channel: 'school', when: '08:20', title: 'Download the problem set from the course site',
    agent: 'Researcher', action: 'open course portal in the remote browser', detail: 'Needs your sign-in once. The agent waits in the remote browser until you hand it back.', browser: true,
  },
  {
    id: 'f6', kind: 'update', channel: 'school', when: '08:24', title: 'Study plan drafted',
    body: 'Split problem set 7 into three 40-minute sessions before Monday.',
    links: [{ id: 't4', title: 'Chemistry problem set 7 study plan', state: 'queued' }],
  },
  {
    id: 'f7', kind: 'approval', channel: 'server-management', when: '08:31', title: 'Update the KV offload note',
    agent: 'Researcher', action: 'edit HomeLab/pages/kv-offload.md', detail: 'Two lines added from last night’s soak results.',
    diff: VAULT_DIFF,
  },
];

/** "While you were away": what happened since the last visit (the away summary). */
export const AWAY = {
  since: '23:10 yesterday',
  stats: [
    { id: 'done', label: 'finished', value: 3 },
    { id: 'outputs', label: 'new outputs', value: 4 },
    { id: 'needs', label: 'need you', value: 4 },
  ],
  lines: [
    'Overnight soak on MODELHOST finished clean; the report is in Outputs.',
    'Backup drill passed; nothing to do.',
    'Researcher wants to edit one vault note and needs a sign-in on the course site.',
  ],
};

/** n8n-style flow for the HomeLab summary run: every write sits behind an approval gate. */
export type FlowStepState = 'done' | 'running' | 'gate' | 'pending' | 'failed';
export const RUN_FLOW: { id: string; label: string; detail: string; state: FlowStepState }[] = [
  { id: 's1', label: 'Read', detail: '6 changed notes', state: 'done' },
  { id: 's2', label: 'Search', detail: 'SearXNG · 2 queries', state: 'done' },
  { id: 's3', label: 'Draft', detail: 'summary page', state: 'running' },
  { id: 's4', label: 'Your approval', detail: 'before any write', state: 'gate' },
  { id: 's5', label: 'Write', detail: 'weekly-2026-48.md', state: 'pending' },
];

/** Live tool log for the selected run (Operator Console middle pane). */
export const TOOL_LOG = [
  { id: 'l1', at: '08:28:02', tool: 'vault.read', arg: 'pages/kv-offload.md', ok: true },
  { id: 'l2', at: '08:28:04', tool: 'vault.read', arg: 'pages/MODELHOST.md', ok: true },
  { id: 'l3', at: '08:28:31', tool: 'web.search', arg: '"llama.cpp --fit"', ok: true },
  { id: 'l4', at: '08:29:10', tool: 'vault.diff', arg: 'pages/kv-offload.md (+2 −1)', ok: true },
  { id: 'l5', at: '08:29:12', tool: 'approval.request', arg: 'edit kv-offload.md', ok: false },
];

/** The agents' shared workspace (Operator Console right pane): folders of files with previews. */
export interface WorkspaceFile { path: string; kind: 'md' | 'sh' | 'json' | 'log'; size: string; preview: string }
export const WORKSPACE: WorkspaceFile[] = [
  { path: 'HomeLab/pages/weekly-2026-48.md', kind: 'md', size: '1.3 KB', preview: '# Week 48\n- KV offload notes updated\n- Router presets sealed for the fast model\n- Backup drill passed' },
  { path: 'HomeLab/pages/kv-offload.md', kind: 'md', size: '0.6 KB', preview: VAULT[0].body },
  { path: 'HomeLab/scripts/restore-drill.sh', kind: 'sh', size: '0.4 KB', preview: '#!/usr/bin/env bash\nset -euo pipefail\n# pick 3 random files and verify hashes' },
  { path: 'runs/r1/plan.json', kind: 'json', size: '0.2 KB', preview: '{\n  "steps": ["read", "search", "draft", "approve", "write"]\n}' },
  { path: 'runs/r1/tools.log', kind: 'log', size: '2.1 KB', preview: '08:28:02 vault.read pages/kv-offload.md ok\n08:28:31 web.search "llama.cpp --fit" ok' },
  { path: 'School/chem/ps7-plan.md', kind: 'md', size: '0.3 KB', preview: 'Session 1: stoichiometry\nSession 2: equilibria\nSession 3: review' },
];

export interface AgentTask {
  id: string; title: string; channel: string; state: TaskState; elapsed: string;
  bucket: 'today' | 'earlier' | 'needs-you' | 'active' | 'finished'; archived?: boolean;
  /** Why a queued run waits or an interrupted run needs verification (live runs only). */
  reason?: 'busy' | 'no-model' | 'needs_reconcile';
}

export const TASKS: AgentTask[] = [
  { id: 't1', title: 'Soak test Chat 27B at 128K', channel: 'server-management', state: 'running', elapsed: '2h 14m', bucket: 'today' },
  { id: 't2', title: 'Summarise this week in HomeLab', channel: 'server-management', state: 'running', elapsed: '3m 12s', bucket: 'today' },
  { id: 't3', title: 'Reply to the hosting renewal email', channel: 'small-business', state: 'needs-input', elapsed: '41m', bucket: 'today' },
  { id: 't4', title: 'Chemistry problem set 7 study plan', channel: 'school', state: 'queued', elapsed: 'queued', bucket: 'today' },
  { id: 't5', title: 'Weekly backup restore drill', channel: 'server-management', state: 'done', elapsed: '6m 02s', bucket: 'today' },
  { id: 't6', title: 'Quarterly receipts into one sheet', channel: 'small-business', state: 'done', elapsed: '11m', bucket: 'earlier' },
  { id: 't7', title: 'Renew the Cloudflare tunnel token', channel: 'server-management', state: 'done', elapsed: '2m', bucket: 'earlier', archived: true },
];

export type OutputKind = 'page' | 'design' | 'report' | 'script';

export interface AgentOutput { id: string; kind: OutputKind; title: string; agent: string; when: string; channel: string; preview: string }

export const OUTPUTS: AgentOutput[] = [
  { id: 'o1', kind: 'report', title: 'MODELHOST overnight soak report', agent: 'Overseer', when: 'Today 07:00', channel: 'server-management', preview: '6 h at a 48K prompt · 41.2 tok/s mean · 0 errors · GPU0 71 °C peak' },
  { id: 'o2', kind: 'page', title: 'weekly-2026-48.md', agent: 'Researcher', when: 'Today 06:40', channel: 'server-management', preview: '# Week 48\n- KV offload notes updated\n- Router presets sealed for the fast model' },
  { id: 'o3', kind: 'script', title: 'restore-drill.sh', agent: 'Overseer', when: 'Yesterday', channel: 'server-management', preview: '#!/usr/bin/env bash\nset -euo pipefail\n# pick 3 random files and verify hashes' },
  { id: 'o4', kind: 'design', title: 'Invoice template, v2', agent: 'Researcher', when: 'Tue', channel: 'small-business', preview: 'One-page A4 layout · logo top-left · totals right-aligned' },
  { id: 'o5', kind: 'report', title: 'Problem set 7 study plan', agent: 'Researcher', when: 'Today 08:24', channel: 'school', preview: 'Session 1: stoichiometry · Session 2: equilibria · Session 3: review' },
];

export interface AccessItem { id: string; name: string; scope: string; on: boolean }
export interface AccessGroup { id: string; title: string; icon: 'files' | 'mail' | 'calendar' | 'server' | 'vault' | 'browser'; note?: string; items: AccessItem[] }

export const ACCESS: AccessGroup[] = [
  {
    id: 'files', title: 'Files & docs', icon: 'files', items: [
      { id: 'vault', name: 'Project vaults', scope: 'Read and propose changes; writes need approval', on: true },
      { id: 'nextcloud', name: 'Nextcloud', scope: 'Documents and Photos folders, read only', on: true },
    ],
  },
  { id: 'mail', title: 'Mail', icon: 'mail', items: [{ id: 'imap', name: 'Personal inbox', scope: 'Read and draft; never sends without you', on: true }] },
  { id: 'calendar', title: 'Calendar', icon: 'calendar', items: [{ id: 'caldav', name: 'Personal calendar', scope: 'Read events; propose new ones', on: true }] },
  {
    id: 'server', title: 'Server / SSH', icon: 'server', items: [
      { id: 'modelhost', name: 'MODELHOST', scope: 'Inference host · read logs, restart Noevia services', on: true },
      { id: 'apphost', name: 'Apphost', scope: 'Production · read only; restarts need approval', on: true },
    ],
  },
  {
    id: 'vault-creds', title: 'Encrypted credentials vault', icon: 'vault',
    note: 'Secrets are injected into tool calls at run time and never enter the model’s context.',
    items: [{ id: 'creds', name: '6 credentials', scope: 'SSH keys, mail app password, API tokens', on: true }],
  },
  {
    id: 'browser', title: 'Remote browser container', icon: 'browser',
    items: [{ id: 'chromium', name: 'Chromium sandbox', scope: 'Isolated profile; you can take control at any time', on: true }],
  },
];

export const SUGGESTED_CONNECTORS = [
  { id: 'gh', name: 'GitHub', hint: 'Issues and pull requests for your repos' },
  { id: 'logseq', name: 'Logseq', hint: 'Your graph as notes and journals' },
  { id: 'ha', name: 'Home Assistant', hint: 'Sensors, lights and automations' },
  { id: 'unraid', name: 'Unraid', hint: 'Array, Docker and VM status' },
];

/** Items waiting on you across the Agents hub (feed approvals + tasks that need input); the rail badge. */
export const NEEDS_YOU_COUNT = FEED.filter((f) => f.kind === 'approval').length + TASKS.filter((t) => t.state === 'needs-input').length;
