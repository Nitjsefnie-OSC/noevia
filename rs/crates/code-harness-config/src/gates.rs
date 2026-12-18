//! The two gate scripts, as the files the harnesses load. Byte-identical to the template literals
//! in core `server/code-harness-config.cjs` (proved by the recorded fixture); the read-tool lists
//! they embed are [`crate::PI_READ_TOOLS`] and [`crate::DSH_NO_ASK_TOOLS`] (checked by a unit test).

/// `~/.pi/agent/extensions/noevia-gate.js`: every tool that is not a plain read inside the working
/// directory asks, with its full input, and is blocked when nothing can ask.
pub const PI_GATE: &str = r#"// Written by noevia for this task: every tool that is not a plain read asks, with its full
// input, and is blocked when nothing can ask. Unknown and future tools ask too. A read is only
// plain inside the task's working directory: one that names a path outside it (absolute, `..`,
// `~`, or a symlink out) asks like any other tool, since pi has no read confinement of its own.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
const READ = new Set(["read","grep","find","ls"]);
const ROOT = (() => { try { return fs.realpathSync(process.cwd()); } catch { return null; } })();
function realish(target) {
  let probe = target, rest = '';
  for (let i = 0; i < 128; i++) {
    try { return path.join(fs.realpathSync(probe), rest); }
    catch { const parent = path.dirname(probe); if (parent === probe) return null; rest = path.join(path.basename(probe), rest); probe = parent; }
  }
  return null;
}
// The path pi will open, spelled as pi spells it (pi's utils/paths.js: normalizePath, resolvePath): its
// unusual spaces become spaces, ONE leading '@' is dropped, a '~' is the home directory, and a file://
// URL is the file it names (percent-decoded). A value that cannot be told is outside.
function isSpace(ch) {
  const n = ch.charCodeAt(0);
  return n === 0xA0 || (n >= 0x2000 && n <= 0x200A) || n === 0x202F || n === 0x205F || n === 0x3000;
}
function asPi(value) {
  let v = Array.from(value, (ch) => (isSpace(ch) ? ' ' : ch)).join('');
  if (v.startsWith('@')) v = v.slice(1);
  if (v.startsWith('~')) return null;
  if (v.startsWith('file://')) { try { v = fileURLToPath(v); } catch { return null; } }
  return v;
}
function isInside(target) {
  const resolved = realish(target);
  if (!resolved) return false;
  const rel = path.relative(ROOT, resolved);
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
}
// pi's read tool opens the first of these that exists (path-utils.js resolveReadPath): the path itself, then
// ' AM.' / ' PM.' with a narrow no-break space before it, the NFD form, every ' as the curly apostrophe
// U+2019, and NFD with the curly apostrophe. A link planted under any of those names leads out of the
// workspace, so a read is plain only when EVERY spelling stays inside.
function ampm(text) {
  let out = '';
  for (let i = 0; i < text.length; i++) {
    const word = text.slice(i + 1, i + 3).toUpperCase();
    out += text[i] === ' ' && (word === 'AM' || word === 'PM') && text[i + 3] === '.' ? String.fromCharCode(0x202F) : text[i];
  }
  return out;
}
function curly(text) { return text.split("'").join(String.fromCharCode(0x2019)); }
function spellings(base) {
  // pi varies the whole path; the part that is the workspace's own is left alone, since the variants of a
  // directory that is not ours are not ours to open either.
  const under = base === ROOT || base.startsWith(ROOT + path.sep);
  const tail = under ? path.relative(ROOT, base) : base;
  const nfd = tail.normalize('NFD');
  return [tail, ampm(tail), nfd, curly(tail), curly(nfd)].map((form) => (under ? path.join(ROOT, form) : form));
}
function inside(value) {
  if (value === undefined || value === null || value === '') return true;
  if (typeof value !== 'string' || !ROOT) return false;
  const spelled = asPi(value);
  if (spelled === null) return false;
  return spellings(path.resolve(ROOT, spelled)).every(isInside);
}
function patternInside(value) {
  if (value === undefined || value === null || value === '') return true;
  if (typeof value !== 'string') return false;
  return !/^[\/~]/.test(value) && !value.split(/[\/]/).includes('..');
}
export function readConfined(input) {
  const i = input && typeof input === 'object' ? input : {};
  return inside(i.path) && inside(i.file_path) && inside(i.cwd) && patternInside(i.pattern) && patternInside(i.glob);
}
export default function (pi) {
  pi.on('tool_call', async (event, ctx) => {
    const outside = READ.has(event.toolName) && !readConfined(event.input);
    if (READ.has(event.toolName) && !outside) return undefined;
    if (!ctx.hasUI) return { block: true, reason: 'noevia has no approval channel for this call, so it is blocked.' };
    let ok = false;
    // The message is machine-readable on purpose: noevia's pi bridge (services/code-sandbox/
    // pi-acp-bridge.cjs) turns it into an ACP permission request with the real tool and input.
    const payload = JSON.stringify({ noevia: 'tool_call', toolCallId: event.toolCallId ?? null, toolName: event.toolName, input: event.input ?? {},
      ...(outside ? { outsideWorkspace: true } : {}) });
    try { ok = await ctx.ui.confirm('Allow ' + event.toolName + '?', payload, { timeout: 300000 }); } catch { ok = false; }
    if (ok === true) return undefined;
    // Why it was refused, when noevia said (a malformed call, #704): asked for once, briefly, on the
    // same channel. A bridge that has no reason, or predates this, answers nothing and the generic
    // reason stands. It can only change the words of a refusal, never turn one into an allow.
    let reason = 'Declined in noevia.';
    try {
      const said = await ctx.ui.input('noevia refusal reason', JSON.stringify({ noevia: 'refusal_reason', toolCallId: event.toolCallId ?? null, toolName: event.toolName }), { timeout: 5000 });
      if (typeof said === 'string' && said.trim()) reason = said.slice(0, 4000);
    } catch { /* the generic reason stands */ }
    return { block: true, reason };
  });
}
"#;

/// [`PI_GATE`] with the categories the person set to Never refused outright (#4089): the pi tools
/// of `read_workspace` (`read`, `grep`, `find`, `ls`), `edit_workspace` (`edit`, `write`) and
/// `shell` (`bash`) are blocked, and `read_outside_workspace` blocks a read that is not plain.
/// Nothing denied: [`PI_GATE`] itself.
pub fn pi_gate_for(denied: &[&str]) -> String {
    let mut tools: Vec<&str> = Vec::new();
    if denied.contains(&"read_workspace") {
        tools.extend(["read", "grep", "find", "ls"]);
    }
    if denied.contains(&"edit_workspace") {
        tools.extend(["edit", "write"]);
    }
    if denied.contains(&"shell") {
        tools.push("bash");
    }
    let outside = denied.contains(&"read_outside_workspace");
    if tools.is_empty() && !outside {
        return PI_GATE.to_owned();
    }
    let list = tools
        .iter()
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(",");
    let consts = format!(
        "const READ = new Set([\"read\",\"grep\",\"find\",\"ls\"]);\nconst DENY = new Set([{list}]);\nconst DENY_OUTSIDE = {outside};\n"
    );
    let checks = "    if (DENY.has(event.toolName)) return { block: true, reason: 'Your Code settings say never for this.' };\n    const outside = READ.has(event.toolName) && !readConfined(event.input);\n    if (outside && DENY_OUTSIDE) return { block: true, reason: 'Your Code settings say never for reading outside the workspace.' };\n";
    PI_GATE
        .replacen(
            "const READ = new Set([\"read\",\"grep\",\"find\",\"ls\"]);\n",
            &consts,
            1,
        )
        .replacen(
            "    const outside = READ.has(event.toolName) && !readConfined(event.input);\n",
            checks,
            1,
        )
}

/// `~/.dsh/profiles/acp/noevia-gate.mjs`: a `tools/pre-execute` handler that answers `ask` for
/// every tool not in the no-ask list.
pub const DSH_GATE: &str = r#"// Written by noevia for this task: every DeepSeek Harness tool that is not a plain read asks
// through the harness's fail-closed approval seam (no answer, an error or anything but
// "allowed-once" refuses). Unknown and future tools ask too. A read is only plain inside the
// task's working directory: one that names a path outside it (absolute, '..', '~', or a symlink
// out) asks like any other tool, since DeepSeek has no read confinement of its own (#4220).
import fs from 'node:fs';
import path from 'node:path';
const NO_ASK = new Set(["read","read_image","glob","grep","todo_write","get_goal"]);
const READ = new Set(["read","read_image","glob","grep"]);
function realish(target) {
  let probe = target, rest = '';
  for (let i = 0; i < 128; i++) {
    try { return path.join(fs.realpathSync(probe), rest); }
    catch { const parent = path.dirname(probe); if (parent === probe) return null; rest = path.join(path.basename(probe), rest); probe = parent; }
  }
  return null;
}
function inside(root, value) {
  if (value === undefined || value === null || value === '') return true;
  if (typeof value !== 'string' || !root) return false;
  // A '..' is not folded away as text: the harness resolves it on the real filesystem, after following a link, so 'link/../x' can land outside.
  if (value.startsWith('~') || value.split('/').includes('..')) return false;
  const resolved = realish(path.resolve(root, value));
  if (!resolved) return false;
  const rel = path.relative(root, resolved);
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
}
function patternInside(value) {
  if (value === undefined || value === null || value === '') return true;
  if (typeof value !== 'string') return false;
  return value.split('{').flatMap((part) => part.split(',')).every((part) => !part.startsWith('/') && !part.startsWith('~') && !part.split('/').includes('..'));
}
function readConfined(exec) {
  const a = exec.arguments && typeof exec.arguments === 'object' ? exec.arguments : {};
  let root = null;
  try { root = fs.realpathSync(exec.agent?.session?.header?.cwd ?? process.cwd()); } catch { root = null; }
  return inside(root, a.file_path) && inside(root, a.path) && (exec.name !== 'glob' || patternInside(a.pattern)) && patternInside(a.include);
}
export const name = 'noevia-gate';
export function apply(ctx) {
  ctx.on('tools/pre-execute', async (exec, next) => {
    if (NO_ASK.has(exec.name) && (!READ.has(exec.name) || readConfined(exec))) return next();
    return { kind: 'ask', reason: 'noevia asks before every tool that is not a plain read.' };
  }, { prepend: true });
}
"#;

/// [`DSH_GATE`] with the reads the person set to Never made to ask (#4089). A tool that is not in
/// the no-ask list returns `ask`, which the harness sends to noevia as a permission request, and
/// noevia refuses a call in a Never category there without a card. So when `read_workspace` or
/// `read_outside_workspace` is Never, the four read tools (`read`, `read_image`, `glob`, `grep`)
/// leave the no-ask list and every read is judged by the session: a read inside the workspace by
/// `read_workspace`, one outside it by `read_outside_workspace`. Nothing denied: [`DSH_GATE`] itself.
pub fn dsh_gate_for(denied: &[&str]) -> String {
    if !denied.contains(&"read_workspace") && !denied.contains(&"read_outside_workspace") {
        return DSH_GATE.to_owned();
    }
    DSH_GATE
        .replacen(
            "const NO_ASK = new Set([\"read\",\"read_image\",\"glob\",\"grep\",\"todo_write\",\"get_goal\"]);",
            "const NO_ASK = new Set([\"todo_write\",\"get_goal\"]);",
            1,
        )
        .replacen(
            "every DeepSeek Harness tool that is not a plain read asks",
            "every DeepSeek Harness tool asks (the person set reading to Never, so reads are judged too)",
            1,
        )
}
