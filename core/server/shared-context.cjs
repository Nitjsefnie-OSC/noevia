'use strict';
const { frameUntrusted } = require('./prompt-framing.cjs');
// Shared context across a project's modes (roadmap; master-prompt-history D.2). Per project and
// per receiving mode, off by default:
//   sharedContext.code — a Code task starts knowing the project: goal, instructions, memories
//                        and what its recent chats were about.
//   sharedContext.chat — a project chat knows what recent Code tasks were asked and how they ended.
// Everything here is read from the same user's workspace the request already runs in, so it
// crosses modes, never accounts. The text is framed as reference data, not instructions to obey:
// a chat title or a task prompt is user-authored, and the harness still asks before every action.

const RECEIVERS = ['chat', 'code'];
const MAX_CHATS = 8, MAX_TASKS = 6, MAX_BLOCK = 6000;

function defaults() { return { chat: false, code: false }; }

function read(project) {
  const value = project && project.sharedContext;
  const out = defaults();
  if (value && typeof value === 'object') for (const mode of RECEIVERS) out[mode] = value[mode] === true;
  return out;
}

function sanitize(value) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw Object.assign(Error('sharedContext must be an object'), { status: 400 });
  const unknown = Object.keys(value).filter((k) => !RECEIVERS.includes(k));
  if (unknown.length) throw Object.assign(Error(`sharedContext may only contain ${RECEIVERS.join(', ')}`), { status: 400 });
  for (const k of Object.keys(value)) if (typeof value[k] !== 'boolean') throw Object.assign(Error(`sharedContext.${k} must be true or false`), { status: 400 });
  return { ...defaults(), ...value };
}

const clip = (text, n) => { const s = String(text || '').replace(/\s+/g, ' ').trim(); return s.length > n ? s.slice(0, n - 1) + '…' : s; };
const cap = (text, max = MAX_BLOCK) => text.length > max ? text.slice(0, max - 1) + '…' : text;
// Bound the body, not the frame, so the closing marker always survives the cap.
const framed = (kind, label, body) => frameUntrusted(kind, label, cap(body, MAX_BLOCK - frameUntrusted(kind, label, '').length));

/** The chats a Code task may be told about: it can run on a cloud model, so one that ever used the Diary gives neither its
 *  title nor its last line, nor does one with no stored transcript, which cannot be checked. `dir` is the account's workspace directory. */
async function shareableChats(dir, chats = []) {
  const { everUsedDiary } = require('./diary-scope.cjs'), { safeChatId } = require('./chat-lists.cjs');
  const stored = (id) => require('node:fs').existsSync(require('node:path').join(dir, `history-${safeChatId(id)}.json`));
  const kept = [];
  for (const c of chats) if (c?.id && stored(c.id) && !(await everUsedDiary(dir, c.id))) kept.push(c);
  return kept;
}

/** What a Code task is told about its project; '' when sharing into Code is off. */
function forCode(project, chats = []) {
  if (!read(project).code) return '';
  const parts = [];
  if (project.goal) parts.push(`Project goal: ${clip(project.goal, 600)}`);
  if (project.instructions) parts.push(`Project instructions:\n${String(project.instructions).slice(0, 3000)}`);
  const memories = (project.memories || []).filter((m) => typeof m === 'string' && m.trim()).slice(0, 20);
  if (memories.length) parts.push(`Project memories:\n${memories.map((m) => `- ${clip(m, 300)}`).join('\n')}`);
  const recent = [...chats].filter((c) => c && c.title).sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0)).slice(0, MAX_CHATS);
  if (recent.length) parts.push(`Recent chats in this project (titles and last lines, for background):\n${recent.map((c) => `- ${clip(c.title, 100)}${c.preview ? ` — ${clip(c.preview, 160)}` : ''}`).join('\n')}`);
  if (!parts.length) return '';
  return framed('shared project context', clip(project.name, 80), parts.join('\n\n'));
}

/** The system-prompt part a project chat gets about recent Code tasks; '' when off or none. */
function forChat(project, tasks = []) {
  if (!read(project).chat) return '';
  const recent = [...tasks].filter((t) => t && t.task).sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0)).slice(0, MAX_TASKS);
  if (!recent.length) return '';
  const line = (t) => {
    const bits = [t.status || 'unknown'];
    if (t.branch) bits.push(`branch ${t.branch}`);
    if (t.error) bits.push(`error: ${clip(t.error, 160)}`);
    return `- "${clip(t.task, 160)}" (${bits.join(', ')})`;
  };
  return framed('recent Code tasks', 'diffs not visible', recent.map(line).join('\n'));
}

module.exports = { RECEIVERS, read, sanitize, shareableChats, forCode, forChat };
