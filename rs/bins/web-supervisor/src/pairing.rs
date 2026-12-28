//! The pre-launch checks: the selected front's `--features` against the installed Core's files and
//! exported markers. Every ownership moves as one pair; old/old (rollback) and new/new start, a mix
//! is refused before either process runs. Order and messages follow build/web-supervisor.sh, so the
//! first refusal a mixed image meets is the same one.

use crate::env::Env;

/// The permanent front read routes (#1071): every one, or nothing starts.
pub const FRONT_ROUTE_FEATURES: &[&str] = &[
    "rust-chatgpt-status",
    "rust-storage-reads",
    "rust-storage-browse",
    "rust-export",
    "rust-free-chats",
    "rust-usage",
    "rust-stats",
    "rust-routing-default",
    "rust-sampling-settings",
    "rust-reasoning-settings",
    "rust-routing-mode",
    "rust-projects",
    "rust-project-chats",
    "rust-project-writes",
    "project-store",
];

/// What the front reported with `--features`, one capability per line.
#[derive(Debug, Clone, Default)]
pub struct Features {
    lines: Vec<String>,
}

impl Features {
    pub fn parse(stdout: &str) -> Self {
        Self {
            lines: stdout.split('\n').map(str::to_owned).collect(),
        }
    }

    /// `grep -qx`: one whole line equals the capability.
    pub fn has(&self, capability: &str) -> bool {
        self.lines.iter().any(|l| l == capability)
    }

    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().map(String::as_str)
    }
}

/// How a probe ended (noevia#2702). Only [`End::Ran`] says anything about the version.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum End {
    /// It ran to its own end, whatever it answered.
    #[default]
    Ran,
    /// It gave no answer in time and was stopped.
    Slow,
    /// The program could not be started.
    NotStarted,
    /// It was ended by a signal (no memory left, say), whatever it had printed until then.
    Crashed,
}

/// The result of one `node -e` probe: whether it exited 0, how it ended, and what it printed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NodeOut {
    pub ok: bool,
    pub end: End,
    pub stdout: String,
}

/// The installed Core as the checks see it (paths relative to the Core directory, the working
/// directory the script ran in). The real one reads files and runs `node`; tests use a fake.
pub trait CoreView {
    /// The file's text, or None when it is missing or unreadable (`grep … 2>/dev/null` fails).
    fn read(&self, rel: &str) -> Option<String>;
    /// `[ -e ]`.
    fn exists(&self, rel: &str) -> bool;
    /// `[ -f ]`.
    fn is_file(&self, rel: &str) -> bool;
    /// `node -e <script> <args…>` in the Core directory, stderr dropped, bounded in time.
    fn node(&self, script: &str, args: &[String]) -> NodeOut;
    /// `command -v node`.
    fn has_node(&self) -> bool;
    /// The absolute path of a Core file (for probes that take it as an argument).
    fn abs(&self, rel: &str) -> String;
}

fn contains(core: &dyn CoreView, rel: &str, needle: &str) -> bool {
    core.read(rel).is_some_and(|text| text.contains(needle))
}

fn requires(core: &dyn CoreView, rel: &str, module: &str) -> bool {
    contains(core, rel, &format!("require('./{module}')"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequireScan {
    Yes,
    No,
    Invalid,
}

#[derive(Debug, PartialEq, Eq)]
enum JsTok {
    Id(String),
    Str(String),
    Punct(char),
    Other,
}

fn decode_hex_u32(chars: &[char], pos: usize, count: usize) -> Option<u32> {
    let slice = chars.get(pos..pos.checked_add(count)?)?;
    let mut val: u32 = 0;
    for &c in slice {
        let d = c.to_digit(16)?;
        val = val.checked_mul(16)?.checked_add(d)?;
    }
    Some(val)
}

fn decode_hex_char(chars: &[char], pos: usize, count: usize) -> Option<char> {
    char::from_u32(decode_hex_u32(chars, pos, count)?)
}

fn scan_js_escape(chars: &[char], i: &mut usize, out: &mut String, allow_octal: bool) -> bool {
    let Some(&esc) = chars.get(*i) else {
        return false;
    };
    *i += 1;
    match esc {
        'b' => out.push('\x08'),
        'f' => out.push('\x0C'),
        'n' => out.push('\n'),
        'r' => out.push('\r'),
        't' => out.push('\t'),
        'v' => out.push('\x0B'),
        '\\' => out.push('\\'),
        '"' => out.push('"'),
        '\'' => out.push('\''),
        '`' => out.push('`'),
        // #4250 L4: ES Annex B legacy octal escapes (\0..\377) in quoted strings; template literals
        // forbid legacy octal escapes and \8/\9, allowing only \0 not followed by an ASCII digit.
        '0'..='9' if !allow_octal => {
            if esc == '0' && !chars.get(*i).is_some_and(char::is_ascii_digit) {
                out.push('\0');
            } else {
                return false;
            }
        }
        '0'..='7' => {
            let d0 = u32::from(esc as u8 - b'0');
            let mut val = d0;
            if let Some(&c1) = chars.get(*i).filter(|c| matches!(c, '0'..='7')) {
                val = val * 8 + u32::from(c1 as u8 - b'0');
                *i += 1;
                if d0 <= 3 {
                    if let Some(&c2) = chars.get(*i).filter(|c| matches!(c, '0'..='7')) {
                        val = val * 8 + u32::from(c2 as u8 - b'0');
                        *i += 1;
                    }
                }
            }
            let Some(ch) = char::from_u32(val) else {
                return false;
            };
            out.push(ch);
        }
        '\n' => {}
        '\r' => {
            if chars.get(*i) == Some(&'\n') {
                *i += 1;
            }
        }
        'x' => {
            let Some(ch) = decode_hex_char(chars, *i, 2) else {
                return false;
            };
            *i += 2;
            out.push(ch);
        }
        'u' => {
            if chars.get(*i) == Some(&'{') {
                *i += 1;
                let start = *i;
                while let Some(&c) = chars.get(*i) {
                    if c == '}' {
                        break;
                    }
                    *i += 1;
                }
                if chars.get(*i) != Some(&'}') || *i == start {
                    return false;
                }
                let Some(ch) = decode_hex_char(chars, start, *i - start) else {
                    return false;
                };
                *i += 1;
                out.push(ch);
            } else {
                let Some(code) = decode_hex_u32(chars, *i, 4) else {
                    return false;
                };
                *i += 4;
                // #4250 L4: decode UTF-16 surrogate pairs (`\uD800..=\uDBFF` followed by `\uDC00..=\uDFFF`).
                if (0xD800..=0xDBFF).contains(&code) {
                    if chars.get(*i) != Some(&'\\') || chars.get(*i + 1) != Some(&'u') {
                        return false;
                    }
                    let Some(low) = decode_hex_u32(chars, *i + 2, 4) else {
                        return false;
                    };
                    if !(0xDC00..=0xDFFF).contains(&low) {
                        return false;
                    }
                    *i += 6;
                    let scalar = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                    let Some(ch) = char::from_u32(scalar) else {
                        return false;
                    };
                    out.push(ch);
                } else {
                    let Some(ch) = char::from_u32(code) else {
                        return false;
                    };
                    out.push(ch);
                }
            }
        }
        other => out.push(other),
    }
    true
}

fn scan_js_template(
    chars: &[char],
    i: &mut usize,
    first: bool,
    toks: &mut Vec<JsTok>,
    stack: &mut Vec<char>,
) -> bool {
    let mut cooked = String::new();
    loop {
        let Some(&c) = chars.get(*i) else {
            return false;
        };
        if c == '\\' {
            *i += 1;
            if !scan_js_escape(chars, i, &mut cooked, false) {
                return false;
            }
            continue;
        }
        if c == '`' {
            *i += 1;
            toks.push(if first {
                JsTok::Str(cooked)
            } else {
                JsTok::Other
            });
            return true;
        }
        if c == '$' && chars.get(*i + 1) == Some(&'{') {
            *i += 2;
            stack.push('t');
            toks.push(JsTok::Punct('('));
            return true;
        }
        cooked.push(c);
        *i += 1;
    }
}

fn js_regex_ok(toks: &[JsTok]) -> bool {
    const KW: &[&str] = &[
        "return",
        "typeof",
        "instanceof",
        "in",
        "of",
        "new",
        "delete",
        "void",
        "throw",
        "case",
        "do",
        "else",
        "yield",
        "await",
    ];
    match toks.last() {
        None => true,
        Some(JsTok::Punct(p)) => *p != ')' && *p != ']',
        Some(JsTok::Id(id)) => KW.contains(&id.as_str()),
        Some(JsTok::Str(_) | JsTok::Other) => false,
    }
}

/// Strict JS tokenizer matching `build/web-supervisor.sh` / `deploy/tools/assemble-release.sh`
/// `core_requires` (#2436): ignores line/block comments, string literals, template literals and
/// regex literals, recognizes only real `require(<literal>)` calls not preceded by `.`, and fails
/// closed (`Invalid`) on unterminated tokens.
fn scan_js_requires(source: &str, want: &str) -> RequireScan {
    let body = source.strip_prefix('\u{feff}').unwrap_or(source);
    let chars: Vec<char> = body.chars().collect();
    let n = chars.len();
    let mut i = 0;
    if chars.first() == Some(&'#') && chars.get(1) == Some(&'!') {
        while i < n && chars.get(i) != Some(&'\n') {
            i += 1;
        }
    }
    let mut toks: Vec<JsTok> = Vec::new();
    let mut stack: Vec<char> = Vec::new();
    while let Some(&c) = chars.get(i) {
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            i += 2;
            while i < n && chars.get(i) != Some(&'\n') {
                i += 1;
            }
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            let mut closed = false;
            while i + 1 < n {
                if chars.get(i) == Some(&'*') && chars.get(i + 1) == Some(&'/') {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return RequireScan::Invalid;
            }
            continue;
        }
        if c == '\'' || c == '"' {
            let quote = c;
            i += 1;
            let mut cooked = String::new();
            let mut closed = false;
            while let Some(&d) = chars.get(i) {
                if d == '\n' {
                    return RequireScan::Invalid;
                }
                if d == '\\' {
                    i += 1;
                    if !scan_js_escape(&chars, &mut i, &mut cooked, true) {
                        return RequireScan::Invalid;
                    }
                    continue;
                }
                if d == quote {
                    i += 1;
                    closed = true;
                    break;
                }
                cooked.push(d);
                i += 1;
            }
            if !closed {
                return RequireScan::Invalid;
            }
            toks.push(JsTok::Str(cooked));
            continue;
        }
        if c == '`' {
            i += 1;
            if !scan_js_template(&chars, &mut i, true, &mut toks, &mut stack) {
                return RequireScan::Invalid;
            }
            continue;
        }
        if c == '{' {
            stack.push('{');
            toks.push(JsTok::Punct(c));
            i += 1;
            continue;
        }
        if c == '}' {
            if stack.last() == Some(&'t') {
                stack.pop();
                toks.push(JsTok::Punct(')'));
                i += 1;
                if !scan_js_template(&chars, &mut i, false, &mut toks, &mut stack) {
                    return RequireScan::Invalid;
                }
                continue;
            }
            stack.pop();
            toks.push(JsTok::Punct(c));
            i += 1;
            continue;
        }
        if c == '/' && js_regex_ok(&toks) {
            i += 1;
            let mut in_class = false;
            let mut closed = false;
            while let Some(&d) = chars.get(i) {
                if d == '\n' {
                    return RequireScan::Invalid;
                }
                if d == '\\' {
                    i += 2;
                    continue;
                }
                if in_class {
                    if d == ']' {
                        in_class = false;
                    }
                    i += 1;
                    continue;
                }
                if d == '[' {
                    in_class = true;
                    i += 1;
                    continue;
                }
                if d == '/' {
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return RequireScan::Invalid;
            }
            while chars.get(i).is_some_and(char::is_ascii_alphabetic) {
                i += 1;
            }
            toks.push(JsTok::Other);
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' || c == '$' || !c.is_ascii() {
            let mut id = String::new();
            while let Some(&d) = chars.get(i) {
                if d.is_ascii_alphanumeric() || d == '_' || d == '$' || !d.is_ascii() {
                    id.push(d);
                    i += 1;
                } else {
                    break;
                }
            }
            toks.push(JsTok::Id(id));
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) {
            while let Some(&d) = chars.get(i) {
                if d.is_ascii_alphanumeric() || d == '_' || d == '.' {
                    i += 1;
                } else {
                    break;
                }
            }
            toks.push(JsTok::Other);
            continue;
        }
        toks.push(JsTok::Punct(c));
        i += 1;
    }
    for k in 0..toks.len() {
        let before = k.checked_sub(1).and_then(|idx| toks.get(idx));
        let is_prop = matches!(before, Some(JsTok::Punct('.')));
        if !is_prop
            && matches!(toks.get(k), Some(JsTok::Id(id)) if id == "require")
            && matches!(toks.get(k + 1), Some(JsTok::Punct('(')))
            && matches!(toks.get(k + 2), Some(JsTok::Str(m)) if m == want)
            && matches!(toks.get(k + 3), Some(JsTok::Punct(')')))
        {
            return RequireScan::Yes;
        }
    }
    RequireScan::No
}

fn core_requires(core: &dyn CoreView, rel: &str, module: &str) -> RequireScan {
    if !core.is_file(rel) {
        return RequireScan::No;
    }
    let Some(text) = core.read(rel) else {
        return RequireScan::Invalid;
    };
    scan_js_requires(&text, &format!("./{module}"))
}

/// A Core `require` of one module in `server/index.cjs` beside one front capability.
struct RequirePair {
    module: &'static str,
    capability: &'static str,
    label: &'static str,
}

/// The groups the script checks one by one before its PAIRS table, in its order, with its wording
/// ("<label> mismatch between noevia-server and noevia-core").
const EARLY_PAIRS: &[RequirePair] = &[
    RequirePair {
        module: "rust-diary.cjs",
        capability: "rust-diary",
        label: "Diary route ownership",
    },
    RequirePair {
        module: "rust-models.cjs",
        capability: "rust-model-reads",
        label: "model read route ownership",
    },
    RequirePair {
        module: "rust-project-reads.cjs",
        capability: "rust-project-reads",
        label: "project source read ownership",
    },
    RequirePair {
        module: "rust-project-lifecycle.cjs",
        capability: "rust-project-lifecycle",
        label: "project create/delete ownership",
    },
];

const MID_PAIRS: &[RequirePair] = &[
    RequirePair {
        module: "rust-project-files.cjs",
        capability: "rust-project-files",
        label: "project file delete ownership",
    },
    RequirePair {
        module: "rust-project-document-pages.cjs",
        capability: "rust-project-document-pages",
        label: "project document page reader ownership",
    },
    RequirePair {
        module: "rust-conversation-import.cjs",
        capability: "rust-conversation-import",
        label: "conversation import ownership",
    },
    RequirePair {
        module: "rust-project-documents.cjs",
        capability: "rust-project-documents",
        label: "project document upload ownership",
    },
];

/// The script's PAIRS heredoc: "<label> route ownership mismatch …".
pub const ROUTE_PAIRS: &[(&str, &str, &str)] = &[
    ("rust-public-pages.cjs", "rust-public-pages", "public page"),
    (
        "rust-plugin-directory.cjs",
        "rust-plugin-directory",
        "plugin directory",
    ),
    (
        "rust-decision-settings.cjs",
        "rust-decision-settings",
        "decision settings",
    ),
    (
        "rust-storage-integrations.cjs",
        "rust-storage-integrations",
        "storage integration",
    ),
    (
        "rust-vault-mirror-preferences.cjs",
        "rust-vault-mirror-preferences",
        "vault mirror preference",
    ),
    (
        "rust-storage-connection.cjs",
        "rust-storage-connection",
        "storage connection",
    ),
    (
        "rust-provider-test.cjs",
        "rust-provider-test",
        "provider test",
    ),
    (
        "rust-chatgpt-oauth.cjs",
        "rust-chatgpt-oauth",
        "ChatGPT sign-in",
    ),
    (
        "rust-provider-models.cjs",
        "rust-provider-models",
        "provider model list",
    ),
    ("rust-providers.cjs", "rust-providers", "provider registry"),
    (
        "rust-providers-reseal.cjs",
        "rust-providers-reseal",
        "provider key reseal",
    ),
    ("rust-google-drive.cjs", "rust-google-drive", "Google Drive"),
    (
        "rust-offsite-backup.cjs",
        "rust-offsite-backup",
        "off-site backup",
    ),
    (
        "rust-mcp-credentials.cjs",
        "rust-mcp-credentials",
        "MCP credential",
    ),
    ("rust-health.cjs", "rust-health", "health check"),
    ("rust-auto-roles.cjs", "rust-auto-roles", "auto-roles read"),
    ("rust-workspace.cjs", "rust-workspace", "workspace list"),
    ("rust-chat-search.cjs", "rust-chat-search", "chat search"),
    ("rust-chat-export.cjs", "rust-chat-export", "chat download"),
    (
        "rust-diary-routes.cjs",
        "rust-diary-routes",
        "Diary connector and recovery",
    ),
    (
        "rust-diary-local-exchange.cjs",
        "rust-diary-local-exchange",
        "Diary local exchange",
    ),
    (
        "rust-mcp-directory.cjs",
        "rust-mcp-directory",
        "MCP directory",
    ),
    (
        "rust-toolbox-picker.cjs",
        "rust-toolbox-picker",
        "toolbox picker",
    ),
    (
        "rust-toolboxes-permitted.cjs",
        "rust-toolboxes-permitted",
        "permitted tools",
    ),
    ("rust-connectors.cjs", "rust-connectors", "connectors"),
    (
        "rust-project-config.cjs",
        "rust-project-config",
        "project configuration",
    ),
    (
        "rust-admin-users.cjs",
        "rust-admin-users",
        "account deletion",
    ),
    ("rust-research.cjs", "rust-research", "deep research"),
    ("rust-task-reads.cjs", "rust-task-reads", "task read"),
    (
        "rust-autotune-read.cjs",
        "rust-autotune-read",
        "auto-tune status GET",
    ),
    (
        "rust-idle-unload-read.cjs",
        "rust-idle-unload-read",
        "idle unload read",
    ),
    (
        "rust-model-assignments.cjs",
        "rust-model-assignments",
        "model assignments read",
    ),
    (
        "rust-model-downloads-read.cjs",
        "rust-model-downloads-read",
        "model download GET",
    ),
    ("rust-preset-read.cjs", "rust-preset-read", "preset GET"),
    (
        "rust-autotune-resume.cjs",
        "rust-autotune-resume",
        "auto-tune resume",
    ),
    (
        "rust-autotune-cancel.cjs",
        "rust-autotune-cancel",
        "auto-tune cancellation",
    ),
    (
        "rust-autotune-clear.cjs",
        "rust-autotune-clear",
        "autotune dismissal",
    ),
    (
        "rust-model-manager-scan.cjs",
        "rust-model-manager-scan",
        "model folder scan read",
    ),
    (
        "rust-calibration-cancel.cjs",
        "rust-calibration-cancel",
        "calibration cancellation",
    ),
    (
        "rust-autotune-untuned.cjs",
        "rust-autotune-untuned",
        "untuned discovery",
    ),
    (
        "rust-calibration-routes.cjs",
        "rust-calibration-routes",
        "calibration start/read",
    ),
    (
        "rust-autotune-settings.cjs",
        "rust-autotune-settings",
        "auto-tune settings",
    ),
    (
        "rust-tool-approvals.cjs",
        "rust-tool-approvals",
        "tool approval decision",
    ),
    (
        "rust-model-evidence-recheck.cjs",
        "rust-model-evidence-recheck",
        "model evidence recheck",
    ),
    (
        "rust-model-state-reads.cjs",
        "rust-model-state-reads",
        "model state read",
    ),
    (
        "rust-chat-framing-suggest.cjs",
        "rust-chat-framing-suggest",
        "framing suggestion",
    ),
];

const INDEX: &str = "server/index.cjs";

// The Core probes, from the script (each runs in the Core directory). The three that evaluate a file stop after 2 s, but
// that counts the clock, not the work: stopped before it had 5 s of the processor, the machine was slow, and it is
// evaluated again until the probe's own time limit ends it as slow (noevia#2702). An export that never returns uses
// its 5 s up and is invalid.
const MACHINES_PROBE: &str = "try { const m = require('./server/rust-inference-machines.cjs'); if (m.MACHINES_CLIENT_MARKER === 'noevia-inference-machines-client/1') process.stdout.write('rust'); } catch {}";
const AUTO_ROLES_PROBE: &str = r#"
    const fs = require("node:fs"), vm = require("node:vm");
    const src = fs.readFileSync(process.argv[1], "utf8");
    let value;
    for (;;) try {
      // Invocation and export access both run inside the timed evaluation.
      value = vm.runInNewContext(
        "(function () {" +
        "  const stub = new Proxy(function () {}, { get: () => stub, apply: () => stub, construct: () => stub });" +
        "  const module = { exports: {} };" +
        "  (function (require, module, exports) {" + src + "\n})(() => stub, module, module.exports);" +
        "  const v = module.exports.RUST_AUTO_ROLES_WRITE_OWNED;" +
        "  return v === undefined ? undefined : typeof v === \"string\" ? v : null;" +
        "})()", {}, { timeout: 2000 });
      break;
    } catch (e) {
      if (e && e.code === "ERR_SCRIPT_EXECUTION_TIMEOUT" && process.cpuUsage().user < 5e6) continue;
      process.stdout.write("invalid"); process.exit(0);
    }
    if (value === undefined) { process.stdout.write("invalid"); process.exit(0); }
    const markers = src.match(/["\x27]rust-auto-roles-write[^"\x27\r\n]*["\x27]/g) || [];
    process.stdout.write(value === "rust-auto-roles-write" && markers.length === 1 ? "rust" : "invalid");
  "#;
const EMBEDDING_PROBE: &str = "try { const m = require('./server/rust-embedding-background.cjs'); if (m.RUST_EMBEDDING_OWNED === 'rust-embedding-background-v1') process.stdout.write('rust'); } catch {}";
const CHAT_MIRROR_PROBE: &str = "try { const m = require('./server/rust-chat-mirror.cjs'); if (m.RUST_CHAT_MIRROR_OWNED === 'rust-chat-mirror-v1') process.stdout.write('rust'); } catch {}";
const SOURCE_STARTUP_PROBE: &str = r#"
    const fs=require("node:fs"),vm=require("node:vm");
    for (;;) try {
      const src=fs.readFileSync(process.argv[1],"utf8");
      const value=vm.runInNewContext("const module={exports:{}};"+src+"\nmodule.exports.RUST_SOURCE_STARTUP_OWNED",{}, {timeout:2000});
      process.stdout.write(value === "rust-source-startup-v1" ? "v1" : "invalid");
      break;
    } catch (e) {
      if (e && e.code === "ERR_SCRIPT_EXECUTION_TIMEOUT" && process.cpuUsage().user < 5e6) continue;
      process.stdout.write("invalid"); break;
    }
  "#;
const DAV_LISTENER_PROBE: &str = r#"
    const fs=require("node:fs"),vm=require("node:vm");
    for (;;) try {
      const src=fs.readFileSync(process.argv[1],"utf8");
      const value=vm.runInNewContext("const module={exports:{}};"+src+"\nmodule.exports.RUST_DAV_LISTENER_OWNED",{}, {timeout:2000});
      process.stdout.write(value === "rust-dav-listener-v1" ? "v1" : "invalid");
      break;
    } catch (e) {
      if (e && e.code === "ERR_SCRIPT_EXECUTION_TIMEOUT" && process.cpuUsage().user < 5e6) continue;
      process.stdout.write("invalid"); break;
    }
  "#;
const WEB_READ_PROBE: &str = "try { const m = require('./server/rust-web-address.cjs'); if (m.WEB_ADDRESS_READ_OWNER === 'noevia-web-address-read-rust/1') process.stdout.write('rust'); } catch {}";
const WEB_WRITE_PROBE: &str = "try { const m = require('./server/rust-web-address.cjs'); if (m.WEB_ADDRESS_WRITE_OWNER === 'noevia-web-address-write-rust/1') process.stdout.write('rust'); } catch {}";
const DIARY_BACKUP_PROBE: &str = "try { const m = require('./server/rust-diary.cjs'); if (m.DIARY_BACKUP_WORKER_OWNER === 'noevia-diary-backup-worker-rust/1') process.stdout.write('rust'); } catch {}";
const BUDGET_WATCH_PROBE: &str = "try { const m = require('./server/rust-budget-watch.cjs'); if (m.BUDGET_WATCH_OWNER === 'noevia-budget-watch-rust/1') process.stdout.write('v1'); else if (m.BUDGET_WATCH_OWNER === 'noevia-budget-watch-rust/2') process.stdout.write('v2'); else if (m.BUDGET_WATCH_OWNER === 'noevia-budget-watch-rust/3') process.stdout.write('v3'); } catch {}";
const CALIBRATION_PROBE: &str = "try { const m = require('./server/rust-calibration-routes.cjs'); if (m.CALIBRATION_WORKER_OWNER === 'noevia-calibration-worker-rust/1') process.stdout.write('v1'); else if (m.CALIBRATION_WORKER_OWNER === 'noevia-calibration-worker-rust/2') process.stdout.write('v2'); } catch {}";
const SOURCE_CLIENT_PROBE: &str =
    "const c=require(process.argv[1]); if(c.SOURCE_JOBS_CLIENT_MARKER) process.stdout.write(c.SOURCE_JOBS_CLIENT_MARKER)";

/// Refuses a probe without an answer in its own words: too slow and not started say nothing about the version, so
/// neither may read as a mismatch (noevia#2702).
fn answered(out: &NodeOut, who: &str) -> Result<(), Refusal> {
    match out.end {
        End::Ran => Ok(()),
        End::Slow => refuse(format!(
            "{who} did not answer a start check within {} seconds, so this start is given up; the machine is too slow right now, and this says nothing about the installed version. Start it again",
            crate::PROBE_TIMEOUT.as_secs()
        )),
        End::NotStarted => refuse(format!(
            "{who} could not be run for a start check: the program is missing or cannot be executed"
        )),
        End::Crashed => crashed(who),
    }
}

fn crashed<T>(who: &str) -> Result<T, Refusal> {
    refuse(format!(
        "{who} crashed during a start check; this says nothing about the installed version. Look whether the machine has memory left, then start it again"
    ))
}

/// The front's `--features` answer. One that ended with a failure is none: its list may be cut off.
pub fn front_features(out: &NodeOut) -> Result<Features, Refusal> {
    answered(out, "noevia-server")?;
    if !out.ok {
        return crashed("noevia-server");
    }
    Ok(Features::parse(&out.stdout))
}

const CORE: &str = "node (noevia-core)";

/// What a probe printed. Each one catches what the module it asks throws, so one that fails has crashed.
fn probe_with(core: &dyn CoreView, script: &str, args: &[String]) -> Result<String, Refusal> {
    let out = core.node(script, args);
    answered(&out, CORE)?;
    if !out.ok {
        return crashed(CORE);
    }
    Ok(out.stdout)
}

fn probe(core: &dyn CoreView, script: &str) -> Result<String, Refusal> {
    probe_with(core, script, &[])
}

fn probe_file(core: &dyn CoreView, script: &str, rel: &str) -> Result<String, Refusal> {
    probe_with(core, script, &[core.abs(rel)])
}

/// What the checks hand to the launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paired {
    /// The front strips client copies of X-Noevia-Client-Ip, so Node may believe it.
    pub client_ip_confirmed: bool,
    /// noevia#3059: the front checks core's `writeFence` lease before every delegated effect
    /// (`rust-write-fence-v1`), so Node may delegate approved writes to it.
    pub write_fence_confirmed: bool,
    /// The front's absolute path when it advertises legacy-root-claim.
    pub legacy_claim_bin: Option<String>,
    /// Core's DAV listener generation ("none", "v1").
    pub dav_listener_core: String,
}

/// A refusal before either process starts: printed to stderr, exit 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal(pub String);

fn refuse<T>(msg: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal(format!("web-supervisor: {}", msg.into())))
}

fn mismatch(label: &str) -> String {
    format!("{label} mismatch between noevia-server and noevia-core; update the paired image")
}

fn pair(core_rust: bool, front_rust: bool, label: &str) -> Result<(), Refusal> {
    if core_rust != front_rust {
        return refuse(mismatch(label));
    }
    Ok(())
}

/// Every check after the front binary was found, in the script's order. `warn` gets the
/// non-fatal notes as they happen.
pub fn check(
    env: &Env,
    bin: &str,
    features: &Features,
    core: &dyn CoreView,
    warn: &mut dyn FnMut(String),
) -> Result<Paired, Refusal> {
    // #1246: with the code network configured only the front can refuse its requests.
    if !env.get("COWORK_CODE_NET_ADDR").is_empty() && !features.has("code-net-guard") {
        return refuse("COWORK_CODE_NET_ADDR is set but this noevia-server has no code-net-guard; update the image");
    }
    // #1578: Node believes the client address header only behind a front that strips client copies.
    let client_ip_confirmed = features.has("client-address-header");
    if !client_ip_confirmed {
        warn("web-supervisor: this noevia-server has no client-address-header; Node ignores X-Noevia-Client-Ip and sees every client as the front".to_owned());
    }
    // noevia#3059: an older front ignores the lease and runs the write; Node then delegates none.
    let write_fence_confirmed = features.has("rust-write-fence-v1");
    if !write_fence_confirmed {
        warn("web-supervisor: this noevia-server has no rust-write-fence-v1; Node refuses every write it would delegate to the front until the image is updated".to_owned());
    }
    if !features.has("rust-auth") {
        return refuse("this noevia-server has no rust-auth; Node no longer answers sign-in (sbstndalton/noevia#1071), so update the image");
    }
    let missing: Vec<&str> = FRONT_ROUTE_FEATURES
        .iter()
        .copied()
        .filter(|f| !features.has(f))
        .collect();
    if !missing.is_empty() {
        let list: String = missing.iter().map(|f| format!(" {f}")).collect();
        return refuse(format!(
            "this noevia-server lacks the front route feature(s):{list}; Node no longer answers those routes (sbstndalton/noevia#1071), so update the image"
        ));
    }
    // sbstndalton/noevia#4174: this supervisor passes the per-start store secret via
    // NOEVIA_PROJECT_STORE_TOKEN_FD (never in the environment). Refuse an older front before
    // starting either process so a mismatched image never restart-loops.
    if !features.has("store-token-fd") {
        return refuse(
            "this noevia-server lacks store-token-fd (--features); update the paired image",
        );
    }
    let owner_loop = match env.get("NOEVIA_OWNER_LOOP") {
        "" | "0" => false,
        "1" => true,
        _ => {
            return refuse("NOEVIA_OWNER_LOOP must be unset, empty, 0 or 1; refusing to start");
        }
    };
    if owner_loop {
        if !features.has("owner-loop-cap-ed25519-v1") {
            return refuse(
                "this noevia-server lacks owner-loop-cap-ed25519-v1 (--features); update the paired image",
            );
        }
        if !contains(core, "server/owner-loop.cjs", "takeLoopVerifyKeyFromEnv") {
            return refuse(
                "Core server/owner-loop.cjs lacks takeLoopVerifyKeyFromEnv; update the paired image",
            );
        }
    }
    pair(
        contains(core, INDEX, ".createReadOnlyFeatures("),
        features.has("rust-feature-owner"),
        "feature ownership",
    )?;
    for p in EARLY_PAIRS {
        pair(
            requires(core, INDEX, p.module),
            features.has(p.capability),
            p.label,
        )?;
    }
    // Round 3: either index.cjs requires the storage split, or it loads the outbox view that does.
    // Strict JS tokenizer (#2436): matches build/web-supervisor.sh and assemble-release.sh.
    let ps_direct = core_requires(core, INDEX, "rust-project-storage.cjs");
    let ps_outbox = core_requires(core, INDEX, "rust-index-outbox.cjs");
    let ps_chain = if ps_outbox == RequireScan::Yes {
        core_requires(
            core,
            "server/rust-index-outbox.cjs",
            "rust-project-storage.cjs",
        )
    } else {
        RequireScan::No
    };
    if matches!(
        (ps_direct, ps_outbox, ps_chain),
        (RequireScan::Invalid, _, _) | (_, RequireScan::Invalid, _) | (_, _, RequireScan::Invalid)
    ) {
        return refuse("project storage write ownership cannot be read from noevia-core (an unscannable require); update the paired image");
    }
    let storage_core = ps_direct == RequireScan::Yes || ps_chain == RequireScan::Yes;
    pair(
        storage_core,
        features.has("rust-project-storage"),
        "project storage write ownership",
    )?;
    for p in MID_PAIRS {
        pair(
            requires(core, INDEX, p.module),
            features.has(p.capability),
            p.label,
        )?;
    }
    for (module, capability, label) in ROUTE_PAIRS {
        pair(
            requires(core, INDEX, module),
            features.has(capability),
            &format!("{label} route ownership"),
        )?;
    }
    // #1638: Core's native-owner clients export their marker (loaded from routes, not index.cjs).
    pair(
        probe(core, MACHINES_PROBE)? == "rust",
        features.has("rust-inference-machines"),
        "inference machines route ownership",
    )?;
    // F1: the exact export beside exactly one compiled capability line.
    let auto_core = if !core.is_file("server/rust-auto-roles-write.cjs") {
        "none".to_owned()
    } else if !core.has_node() {
        "invalid".to_owned()
    } else {
        probe_file(core, AUTO_ROLES_PROBE, "server/rust-auto-roles-write.cjs")?
    };
    let mut auto_front = "none";
    for line in features
        .lines()
        .filter(|l| l.contains("rust-auto-roles-write"))
    {
        auto_front = if line == "rust-auto-roles-write" && auto_front == "none" {
            "rust"
        } else {
            "invalid"
        };
    }
    if auto_core == "invalid" || auto_front == "invalid" || auto_core != auto_front {
        return refuse("auto-roles write route ownership mismatch or ambiguous capability marker; update the paired image");
    }
    pair(
        requires(core, INDEX, "rust-model-sizing.cjs"),
        features.has("rust-model-sizing"),
        "model sizing route ownership",
    )?;
    pair(
        requires(core, INDEX, "rust-model-maintenance.cjs"),
        features.has("rust-model-maintenance"),
        "model maintenance route ownership",
    )?;
    // Embedding background: a new front beside an old Core stays idle; a new Core needs the front.
    let embedding_core = probe(core, EMBEDDING_PROBE)? == "rust";
    if requires(core, INDEX, "rust-embedding-background.cjs") && !embedding_core {
        return refuse("invalid embedding background ownership marker");
    }
    if embedding_core && !features.has("rust-embedding-background-v1") {
        return refuse(
            "embedding background requires rust-embedding-background-v1; update the paired image",
        );
    }
    let chat_mirror_core = probe(core, CHAT_MIRROR_PROBE)? == "rust";
    if requires(core, INDEX, "rust-chat-mirror.cjs") && !chat_mirror_core {
        return refuse("invalid chat mirror ownership marker");
    }
    if chat_mirror_core != features.has("rust-chat-mirror-v1") {
        return refuse("chat mirror schedule ownership mismatch between noevia-server and noevia-core (rust-chat-mirror-v1); update the paired image");
    }
    let generation = |rel: &str, script: &str| {
        if core.is_file(rel) {
            probe_file(core, script, rel)
        } else {
            Ok("none".to_owned())
        }
    };
    let source_startup_core = generation("server/rust-source-startup.cjs", SOURCE_STARTUP_PROBE)?;
    let source_startup_front = if features.has("rust-source-startup-v1") {
        "v1"
    } else {
        "none"
    };
    if source_startup_core == "invalid" || source_startup_core != source_startup_front {
        return refuse("source startup ownership mismatch; update the paired image");
    }
    let dav_listener_core = generation("server/rust-dav-listener.cjs", DAV_LISTENER_PROBE)?;
    let dav_listener_front = if features.has("rust-dav-listener-v1") {
        "v1"
    } else {
        "none"
    };
    if dav_listener_core == "invalid" || dav_listener_core != dav_listener_front {
        return refuse("DAV listener ownership mismatch; update the paired image");
    }
    // One direction only: an older Core beside a baseline front is shared mode and starts.
    if contains(
        core,
        "server/preset-reload.cjs",
        "'noevia-preset-baseline-bridge/1'",
    ) && !features.has("rust-preset-baseline")
    {
        return refuse("this noevia-core asks the front for the preset reload baseline, but this noevia-server has no rust-preset-baseline; update the paired image");
    }
    pair(
        probe(core, WEB_READ_PROBE)? == "rust",
        features.has("rust-web-address-read"),
        "web-address GET ownership",
    )?;
    pair(
        probe(core, WEB_WRITE_PROBE)? == "rust",
        features.has("rust-web-address-write"),
        "web-address POST ownership",
    )?;
    pair(
        probe(core, DIARY_BACKUP_PROBE)? == "rust",
        features.has("rust-diary-backup-worker"),
        "diary backup worker ownership",
    )?;
    let mut budget_front = "";
    for (cap, level) in [
        ("rust-budget-watch", "v1"),
        ("rust-budget-watch-v2", "v2"),
        ("rust-budget-watch-v3", "v3"),
    ] {
        if features.has(cap) {
            budget_front = level;
        }
    }
    if budget_front != probe(core, BUDGET_WATCH_PROBE)? {
        return refuse(mismatch("budget watch ownership"));
    }
    let mut calibration_front = "";
    for (cap, level) in [
        ("rust-calibration-worker", "v1"),
        ("rust-calibration-worker-v2", "v2"),
    ] {
        if features.has(cap) {
            calibration_front = level;
        }
    }
    if calibration_front != probe(core, CALIBRATION_PROBE)? {
        return refuse(mismatch("calibration worker ownership"));
    }
    check_source_jobs(features, core)?;
    let source_work_core = requires(core, INDEX, "rust-project-source-work.cjs");
    pair(
        source_work_core,
        features.has("rust-project-source-work"),
        "project source operations ownership",
    )?;
    if source_work_core {
        for worker_file in ["source-work.cjs", "folder-import.cjs", "pdf-reduce.cjs"] {
            if core.exists(&format!("server/{worker_file}")) {
                return refuse(format!("project source operations ownership mismatch between noevia-server and noevia-core (Core still carries server/{worker_file}); update the paired image"));
            }
        }
        let answers_worker = ["server/routes/projects.cjs", INDEX].iter().any(|rel| {
            core.read(rel)
                .is_some_and(|t| t.to_ascii_lowercase().contains("x-noevia-source-work"))
        });
        if answers_worker {
            return refuse("project source operations ownership mismatch between noevia-server and noevia-core (Core still answers the worker call); update the paired image");
        }
    }
    pair(
        requires(
            core,
            "server/large-document-lock.cjs",
            "large-document-file-lock.cjs",
        ),
        features.has("rust-large-document-host-lock"),
        "large-document lock",
    )?;
    // #2027: only the selected front, by absolute path, never an inherited one.
    let legacy_claim_bin = if features.has("legacy-root-claim") {
        if !bin.starts_with('/') {
            return refuse("legacy-root-claim requires an absolute NOEVIA_SERVER_BIN");
        }
        Some(bin.to_owned())
    } else {
        None
    };
    Ok(Paired {
        client_ip_confirmed,
        write_fence_confirmed,
        legacy_claim_bin,
        dav_listener_core,
    })
}

/// Source job journals (#2191 round 6): Node's client export, the front's store, then the route owner.
fn check_source_jobs(features: &Features, core: &dyn CoreView) -> Result<(), Refusal> {
    const CLIENT: &str = "server/project-store-client.cjs";
    const CANONICAL: &str = "noevia-source-jobs-client/1";
    let out = core.node(SOURCE_CLIENT_PROBE, &[core.abs(CLIENT)]);
    // This one lets a missing module throw: no marker then.
    answered(&out, CORE)?;
    let marker = out.stdout;
    let declares = core
        .read(CLIENT)
        .is_some_and(|t| t.contains("SOURCE_JOBS_CLIENT_MARKER") || t.contains("sourceJobsFor("))
        || contains(core, "server/source-jobs.cjs", "workspace.sourceJobs");
    if declares && marker != CANONICAL {
        return refuse(
            "core declares a source job store client but does not export its canonical capability",
        );
    }
    if !marker.is_empty() && marker != CANONICAL {
        return refuse("unknown source job client capability");
    }
    let store = features.has("noevia-source-jobs-store/1");
    if !marker.is_empty() && !store {
        return refuse(
            "core source job client requires noevia-source-jobs-store/1 from this noevia-server",
        );
    }
    if marker.is_empty() && store {
        return refuse("noevia-server source job store requires a paired core source job client");
    }
    pair(
        requires(core, INDEX, "rust-source-jobs.cjs"),
        features.has("rust-source-jobs"),
        "source job ownership",
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A Core made of in-memory files; each node probe answers by the module it names.
    #[derive(Default)]
    struct Fake {
        files: HashMap<String, String>,
        probes: HashMap<String, NodeOut>,
    }

    impl Fake {
        fn file(mut self, rel: &str, text: &str) -> Self {
            self.files.insert(rel.to_owned(), text.to_owned());
            self
        }
        fn probe(mut self, module: &str, out: &str) -> Self {
            self.probes.insert(
                module.to_owned(),
                NodeOut {
                    ok: true,
                    end: End::Ran,
                    stdout: out.to_owned(),
                },
            );
            self
        }
    }

    impl CoreView for Fake {
        fn read(&self, rel: &str) -> Option<String> {
            self.files.get(rel).cloned()
        }
        fn exists(&self, rel: &str) -> bool {
            self.files.contains_key(rel)
        }
        fn is_file(&self, rel: &str) -> bool {
            self.files.contains_key(rel)
        }
        fn node(&self, script: &str, args: &[String]) -> NodeOut {
            let haystack = format!("{script} {}", args.join(" "));
            self.probes
                .iter()
                .find(|(m, _)| haystack.contains(m.as_str()))
                .map(|(_, o)| o.clone())
                .unwrap_or(NodeOut {
                    ok: true,
                    ..NodeOut::default()
                })
        }
        fn has_node(&self) -> bool {
            true
        }
        fn abs(&self, rel: &str) -> String {
            format!("/core/{rel}")
        }
    }

    const BASE: &str = "code-net-guard rust-auth client-address-header rust-chatgpt-status rust-storage-reads rust-storage-browse rust-export rust-free-chats rust-usage rust-stats rust-routing-default rust-sampling-settings rust-reasoning-settings rust-routing-mode rust-projects rust-project-chats rust-project-writes project-store store-token-fd";

    fn features(extra: &str) -> Features {
        Features::parse(
            &format!("{BASE} {extra}")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    fn run(core: &Fake, f: &Features, env: &Env) -> Result<Paired, Refusal> {
        check(env, "/usr/local/bin/noevia-server", f, core, &mut |_| {})
    }

    fn refusal(core: &Fake, f: &Features) -> String {
        run(core, f, &Env::default())
            .err()
            .map(|r| r.0)
            .unwrap_or_default()
    }

    #[test]
    fn an_old_core_beside_a_base_front_starts() {
        let p = run(&Fake::default(), &features(""), &Env::default()).unwrap();
        assert!(p.client_ip_confirmed);
        assert_eq!(p.legacy_claim_bin, None);
        assert_eq!(p.dav_listener_core, "none");
    }

    #[test]
    fn features_are_whole_lines() {
        let f = Features::parse("rust-auth-extra\nrust-auth \n");
        assert!(!f.has("rust-auth"));
        assert!(Features::parse("a\nrust-auth\n").has("rust-auth"));
    }

    #[test]
    fn every_missing_route_feature_is_named_in_order() {
        let f = Features::parse("code-net-guard\nrust-auth\nrust-usage");
        let err = refusal(&Fake::default(), &f);
        assert!(
            err.contains(
                "lacks the front route feature(s): rust-chatgpt-status rust-storage-reads"
            ),
            "{err}"
        );
        assert!(!err.contains(" rust-usage "), "{err}");
        assert!(err.ends_with("so update the image"));
    }

    #[test]
    fn code_net_guard_is_required_only_with_the_code_network() {
        let f = Features::parse(&BASE.replace("code-net-guard ", "").replace(' ', "\n"));
        assert!(run(&Fake::default(), &f, &Env::default()).is_ok());
        let env = Env::from_pairs([("COWORK_CODE_NET_ADDR", "egress")]);
        let err = run(&Fake::default(), &f, &env).err().unwrap().0;
        assert!(err.contains("no code-net-guard"));
    }

    #[test]
    fn a_missing_client_address_header_only_warns() {
        let f = Features::parse(
            &BASE
                .replace("client-address-header ", "")
                .replace(' ', "\n"),
        );
        let mut notes = Vec::new();
        let p = check(&Env::default(), "/f", &f, &Fake::default(), &mut |w| {
            notes.push(w)
        })
        .unwrap();
        assert!(!p.client_ip_confirmed);
        assert_eq!(notes.len(), 2);
        assert!(notes[0].contains("no client-address-header"));
        assert!(notes[1].contains("no rust-write-fence-v1"));
    }

    // noevia#3059: Node delegates approved writes only to a front that enforces the lease; an older
    // front still starts (reads go on), with Node's delegated writes refused and a note.
    #[test]
    fn the_write_fence_is_confirmed_only_by_a_front_that_lists_it() {
        let with = Features::parse(&format!("{BASE} rust-write-fence-v1").replace(' ', "\n"));
        let mut notes = Vec::new();
        let p = check(&Env::default(), "/f", &with, &Fake::default(), &mut |w| {
            notes.push(w)
        })
        .unwrap();
        assert!(p.write_fence_confirmed);
        assert!(
            notes.iter().all(|n| !n.contains("rust-write-fence-v1")),
            "{notes:?}"
        );

        let without = Features::parse(&BASE.replace(' ', "\n"));
        let mut notes = Vec::new();
        let p = check(
            &Env::default(),
            "/f",
            &without,
            &Fake::default(),
            &mut |w| notes.push(w),
        )
        .unwrap();
        assert!(!p.write_fence_confirmed);
        assert!(
            notes.iter().any(|n| n.contains("no rust-write-fence-v1")),
            "{notes:?}"
        );
    }

    #[test]
    fn every_route_pair_refuses_both_mixes_and_accepts_the_match() {
        for (module, capability, label) in ROUTE_PAIRS {
            let core = Fake::default().file(
                INDEX,
                &format!("  if (require('./{module}').refuseOwned(req, res)) return;"),
            );
            let want =
                format!("{label} route ownership mismatch between noevia-server and noevia-core");
            assert!(
                refusal(&core, &features("")).contains(&want),
                "{module}: core only"
            );
            assert!(
                run(&core, &features(capability), &Env::default()).is_ok(),
                "{module}: pair"
            );
            assert!(
                refusal(&Fake::default(), &features(capability)).contains(&want),
                "{module}: front only"
            );
        }
        for p in EARLY_PAIRS.iter().chain(MID_PAIRS) {
            let core = Fake::default().file(INDEX, &format!("require('./{}')", p.module));
            assert!(
                refusal(&core, &features("")).contains(p.label),
                "{}",
                p.module
            );
            assert!(
                run(&core, &features(p.capability), &Env::default()).is_ok(),
                "{}",
                p.module
            );
            assert!(
                refusal(&Fake::default(), &features(p.capability)).contains(p.label),
                "{}",
                p.module
            );
        }
    }

    #[test]
    fn the_storage_split_counts_through_the_outbox_view_on_code_lines_only() {
        let chained = Fake::default()
            .file(INDEX, "const o = require('./rust-index-outbox.cjs');")
            .file(
                "server/rust-index-outbox.cjs",
                "const s = require('./rust-project-storage.cjs');",
            );
        assert!(run(&chained, &features("rust-project-storage"), &Env::default()).is_ok());
        let commented = Fake::default().file(
            INDEX,
            "  // require('./rust-project-storage.cjs')\n/*\n * require('./rust-project-storage.cjs')\n */",
        );
        assert!(run(&commented, &features(""), &Env::default()).is_ok());
        assert!(refusal(&commented, &features("rust-project-storage"))
            .contains("project storage write ownership"));
        // #2436: inline block comment, string literal, template literal, trailing comment are not requires.
        for fake in [
            "const keep = /* require('./rust-project-storage.cjs') */ 1;",
            "const note = \"require('./rust-project-storage.cjs')\";",
            "const note = `require('./rust-project-storage.cjs')`;",
            "const x = 1; // require('./rust-project-storage.cjs')",
        ] {
            let f = Fake::default().file(INDEX, fake);
            assert!(run(&f, &features(""), &Env::default()).is_ok(), "{fake}");
            assert!(
                refusal(&f, &features("rust-project-storage"))
                    .contains("project storage write ownership"),
                "{fake}"
            );
        }
        let real_with_comments = Fake::default().file(
            INDEX,
            "const real = /* before */ require('./rust-project-storage.cjs'); // after",
        );
        assert!(run(
            &real_with_comments,
            &features("rust-project-storage"),
            &Env::default()
        )
        .is_ok());
        let unscannable = Fake::default().file(
            INDEX,
            "const broken = require('./rust-project-storage.cjs'\nconst s = `unterminated",
        );
        assert!(refusal(&unscannable, &features("")).contains("unscannable require"));
        let broken = Fake::default().file(INDEX, "require('./rust-index-outbox.cjs')");
        assert!(refusal(&broken, &features("rust-project-storage"))
            .contains("project storage write ownership"));
    }

    #[test]
    fn exported_markers_pair_with_their_capability() {
        let cases: &[(&str, &str, &str, &str)] = &[
            (
                "rust-inference-machines.cjs",
                "rust",
                "rust-inference-machines",
                "inference machines route ownership",
            ),
            (
                "rust-web-address.cjs",
                "rust",
                "rust-web-address-read rust-web-address-write",
                "web-address GET ownership",
            ),
            (
                "rust-diary.cjs",
                "rust",
                "rust-diary-backup-worker",
                "diary backup worker ownership",
            ),
            (
                "rust-budget-watch.cjs",
                "v2",
                "rust-budget-watch-v2",
                "budget watch ownership",
            ),
            (
                "rust-calibration-routes.cjs",
                "v2",
                "rust-calibration-worker-v2",
                "calibration worker ownership",
            ),
        ];
        for (module, out, capability, label) in cases {
            let core = Fake::default().probe(module, out);
            assert!(
                run(&core, &features(capability), &Env::default()).is_ok(),
                "{module}"
            );
            assert!(refusal(&core, &features("")).contains(label), "{module}");
            assert!(
                refusal(&Fake::default(), &features(capability)).contains(label),
                "{module}"
            );
        }
        // The newest generation listed wins; a v1 Core beside a v1+v3 front is a mismatch.
        let core = Fake::default().probe("rust-budget-watch.cjs", "v1");
        assert!(
            refusal(&core, &features("rust-budget-watch rust-budget-watch-v3"))
                .contains("budget watch")
        );
    }

    #[test]
    fn embedding_background_is_one_directional() {
        // A new front beside an old Core stays idle and starts.
        assert!(run(
            &Fake::default(),
            &features("rust-embedding-background-v1"),
            &Env::default()
        )
        .is_ok());
        let core = Fake::default().probe("rust-embedding-background.cjs", "rust");
        assert!(refusal(&core, &features("")).contains("requires rust-embedding-background-v1"));
        let required = Fake::default().file(INDEX, "require('./rust-embedding-background.cjs')");
        assert!(
            refusal(&required, &features("rust-embedding-background-v1"))
                .contains("invalid embedding background")
        );
    }

    #[test]
    fn auto_roles_write_needs_one_exact_capability_line() {
        let core = Fake::default()
            .file("server/rust-auto-roles-write.cjs", "x")
            .probe("rust-auto-roles-write.cjs", "rust");
        assert!(run(&core, &features("rust-auto-roles-write"), &Env::default()).is_ok());
        assert!(refusal(
            &core,
            &features("rust-auto-roles-write rust-auto-roles-write")
        )
        .contains("ambiguous"));
        assert!(refusal(&core, &features("rust-auto-roles-write-v2")).contains("ambiguous"));
        assert!(
            refusal(&Fake::default(), &features("rust-auto-roles-write")).contains("ambiguous")
        );
        let invalid = Fake::default()
            .file("server/rust-auto-roles-write.cjs", "x")
            .probe("rust-auto-roles-write.cjs", "invalid");
        assert!(refusal(&invalid, &features("rust-auto-roles-write")).contains("ambiguous"));
    }

    /// noevia#2702: a probe that is slow or cannot be started refuses in its own words; a wrong answer is still the
    /// mismatch it was.
    #[test]
    fn slow_missing_and_wrong_are_three_different_refusals() {
        let with = |end| {
            let mut core = Fake::default().file("server/rust-dav-listener.cjs", "x");
            for module in ["rust-dav-listener.cjs", "rust-inference-machines.cjs"] {
                core.probes.insert(
                    module.to_owned(),
                    NodeOut {
                        ok: false,
                        end,
                        stdout: String::new(),
                    },
                );
            }
            core
        };
        let front = features("rust-dav-listener-v1");
        let slow = refusal(&with(End::Slow), &front);
        assert!(slow.contains("did not answer a start check within 60 seconds"));
        let missing = refusal(&with(End::NotStarted), &front);
        assert!(missing.contains("could not be run for a start check"));
        for end in [End::Crashed, End::Ran] {
            let crashed = refusal(&with(end), &front);
            assert!(
                crashed.contains("crashed during a start check"),
                "{crashed}"
            );
            assert!(!crashed.contains("mismatch"));
        }
        let old = Fake::default()
            .file("server/rust-dav-listener.cjs", "x")
            .probe("rust-dav-listener.cjs", "invalid");
        let wrong = refusal(&old, &front);
        assert!(wrong.contains("DAV listener ownership mismatch"), "{wrong}");
        assert!(!slow.contains("mismatch") && !missing.contains("mismatch"));

        let answer = |ok, end, stdout: &str| {
            front_features(&NodeOut {
                ok,
                end,
                stdout: stdout.to_owned(),
            })
        };
        assert!(answer(false, End::Slow, "rust-auth").is_err_and(|r| r.0.contains("60 seconds")));
        assert!(answer(false, End::NotStarted, "").is_err_and(|r| r.0.contains("could not be run")));
        for (end, printed) in [
            (End::Ran, ""),
            (End::Ran, "rust-auth"),
            (End::Crashed, "rust-auth"),
        ] {
            assert!(answer(false, end, printed).is_err_and(|r| r.0.contains("crashed")));
        }
        assert!(answer(true, End::Ran, "rust-auth\n").is_ok_and(|f| f.has("rust-auth")));
        assert!(
            answer(true, End::Ran, "").is_ok(),
            "an old front that lists nothing is refused by the pairing"
        );
    }

    #[test]
    fn generations_compare_exactly_and_a_failed_probe_is_a_crash() {
        let core = Fake::default()
            .file("server/rust-dav-listener.cjs", "x")
            .probe("rust-dav-listener.cjs", "v1");
        let p = run(&core, &features("rust-dav-listener-v1"), &Env::default()).unwrap();
        assert_eq!(p.dav_listener_core, "v1");
        assert!(refusal(&core, &features("")).contains("DAV listener ownership mismatch"));
        let mut failed = Fake::default().file("server/rust-source-startup.cjs", "x");
        failed.probes.insert(
            "rust-source-startup.cjs".to_owned(),
            NodeOut {
                ok: false,
                end: End::Ran,
                stdout: "v1".to_owned(),
            },
        );
        assert!(refusal(&failed, &features("rust-source-startup-v1"))
            .contains("crashed during a start check"));
    }

    /// noevia#2702, with the real node: a file whose evaluation stands still for longer than its 2 s is asked again and
    /// answers; one that never returns is still invalid, and so is a wrong marker.
    #[test]
    fn a_stalled_evaluation_is_asked_again_and_an_endless_one_is_invalid() {
        if std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_err()
        {
            assert!(std::env::var_os("CI").is_none(), "this test needs node");
            eprintln!("skip - needs node on PATH");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let env = Env::from_process();
        let core = crate::FsCore {
            dir: dir.path().to_path_buf(),
            env: &env,
        };
        let rel = "marker.cjs";
        for (script, export, marker, good) in [
            (
                AUTO_ROLES_PROBE,
                "RUST_AUTO_ROLES_WRITE_OWNED",
                "rust-auto-roles-write",
                "rust",
            ),
            (
                SOURCE_STARTUP_PROBE,
                "RUST_SOURCE_STARTUP_OWNED",
                "rust-source-startup-v1",
                "v1",
            ),
            (
                DAV_LISTENER_PROBE,
                "RUST_DAV_LISTENER_OWNED",
                "rust-dav-listener-v1",
                "v1",
            ),
        ] {
            let until = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
                + 3_000;
            // Stands still without using the processor, as on a stalled machine.
            let stall = format!("while (Date.now() < {until}) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);");
            for (before, value, expected) in [
                (stall.as_str(), marker, good),
                ("for (;;) {}", marker, "invalid"),
                ("", "rust-something-else", "invalid"),
            ] {
                std::fs::write(
                    dir.path().join(rel),
                    format!("{before}\nmodule.exports = {{ {export}: '{value}' }};\n"),
                )
                .unwrap();
                assert_eq!(
                    probe_file(&core, script, rel).unwrap(),
                    expected,
                    "{export}: {before}"
                );
            }
        }
    }

    #[test]
    fn source_job_client_and_store_pair() {
        let canonical = "noevia-source-jobs-client/1";
        let core = Fake::default()
            .file(
                "server/project-store-client.cjs",
                "SOURCE_JOBS_CLIENT_MARKER",
            )
            .probe("project-store-client.cjs", canonical);
        assert!(run(
            &core,
            &features("noevia-source-jobs-store/1"),
            &Env::default()
        )
        .is_ok());
        assert!(refusal(&core, &features("")).contains("requires noevia-source-jobs-store/1"));
        assert!(
            refusal(&Fake::default(), &features("noevia-source-jobs-store/1"))
                .contains("requires a paired core source job client")
        );
        let declared = Fake::default().file("server/source-jobs.cjs", "workspace.sourceJobs");
        assert!(
            refusal(&declared, &features("")).contains("does not export its canonical capability")
        );
        let unknown =
            Fake::default().probe("project-store-client.cjs", "noevia-source-jobs-client/2");
        assert!(refusal(&unknown, &features("noevia-source-jobs-store/1"))
            .contains("unknown source job client capability"));
    }

    #[test]
    fn source_work_core_must_have_dropped_the_worker_path() {
        let base = Fake::default().file(INDEX, "require('./rust-project-source-work.cjs')");
        assert!(run(
            &base,
            &features("rust-project-source-work"),
            &Env::default()
        )
        .is_ok());
        let carries = Fake::default()
            .file(INDEX, "require('./rust-project-source-work.cjs')")
            .file("server/pdf-reduce.cjs", "");
        assert!(refusal(&carries, &features("rust-project-source-work"))
            .contains("Core still carries server/pdf-reduce.cjs"));
        let answers = Fake::default()
            .file(INDEX, "require('./rust-project-source-work.cjs')")
            .file(
                "server/routes/projects.cjs",
                "headers['X-Noevia-Source-Work']",
            );
        assert!(refusal(&answers, &features("rust-project-source-work"))
            .contains("Core still answers the worker call"));
    }

    #[test]
    fn preset_baseline_and_large_lock() {
        let bridge = Fake::default().file(
            "server/preset-reload.cjs",
            "const B = 'noevia-preset-baseline-bridge/1';",
        );
        assert!(refusal(&bridge, &features("")).contains("has no rust-preset-baseline"));
        assert!(run(&bridge, &features("rust-preset-baseline"), &Env::default()).is_ok());
        assert!(
            run(
                &Fake::default(),
                &features("rust-preset-baseline"),
                &Env::default()
            )
            .is_ok(),
            "shared mode"
        );
        let host = Fake::default().file(
            "server/large-document-lock.cjs",
            "require('./large-document-file-lock.cjs')",
        );
        assert!(refusal(&host, &features("")).contains("large-document lock mismatch"));
        assert!(run(
            &host,
            &features("rust-large-document-host-lock"),
            &Env::default()
        )
        .is_ok());
    }

    #[test]
    fn legacy_claim_needs_an_absolute_front_path() {
        let f = features("legacy-root-claim");
        let p = run(&Fake::default(), &f, &Env::default()).unwrap();
        assert_eq!(
            p.legacy_claim_bin.as_deref(),
            Some("/usr/local/bin/noevia-server")
        );
        let err = check(
            &Env::default(),
            "./noevia-server",
            &f,
            &Fake::default(),
            &mut |_| {},
        )
        .err()
        .unwrap()
        .0;
        assert!(err.contains("requires an absolute NOEVIA_SERVER_BIN"));
    }

    #[test]
    fn missing_store_token_fd_refuses_with_update_paired_image() {
        let without = Features::parse(
            &BASE
                .split_whitespace()
                .filter(|f| *f != "store-token-fd")
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let err = refusal(&Fake::default(), &without);
        assert!(err.contains("store-token-fd"), "{err}");
        assert!(err.contains("update the paired image"), "{err}");
    }

    #[test]
    fn owner_loop_pairing_matrix_requires_both_front_feature_and_core_verify_key_export() {
        let with_cap = Features::parse(&format!(
            "{}\nowner-loop-cap-ed25519-v1",
            BASE.split_whitespace().collect::<Vec<_>>().join("\n")
        ));
        let with_old_feat = Features::parse(&format!(
            "{}\nowner-loop-secret-fd",
            BASE.split_whitespace().collect::<Vec<_>>().join("\n")
        ));
        let new_core = Fake::default().file(
            "server/owner-loop.cjs",
            "module.exports = { takeLoopVerifyKeyFromEnv };",
        );
        let old_core = Fake::default().file(
            "server/owner-loop.cjs",
            "module.exports = { takeLoopSecretFromEnv };",
        );

        let loop_on = Env::from_pairs([("NOEVIA_OWNER_LOOP", "1")]);
        // Old front + new Core -> refuse.
        let e1 = check(
            &loop_on,
            "/bin/noevia-server",
            &with_old_feat,
            &new_core,
            &mut |_| {},
        )
        .unwrap_err()
        .0;
        assert!(
            e1.contains("owner-loop-cap-ed25519-v1") && e1.contains("update the paired image"),
            "{e1}"
        );
        // New front + old Core -> refuse.
        let e2 = check(
            &loop_on,
            "/bin/noevia-server",
            &with_cap,
            &old_core,
            &mut |_| {},
        )
        .unwrap_err()
        .0;
        assert!(
            e2.contains("takeLoopVerifyKeyFromEnv") && e2.contains("update the paired image"),
            "{e2}"
        );
        // New front + missing Core file -> refuse.
        let e3 = check(
            &loop_on,
            "/bin/noevia-server",
            &with_cap,
            &Fake::default(),
            &mut |_| {},
        )
        .unwrap_err()
        .0;
        assert!(e3.contains("takeLoopVerifyKeyFromEnv"), "{e3}");
        // Both paired -> ok.
        assert!(check(
            &loop_on,
            "/bin/noevia-server",
            &with_cap,
            &new_core,
            &mut |_| {}
        )
        .is_ok());

        // NOEVIA_OWNER_LOOP=0 unaffected even on old front/core.
        let loop_off = Env::from_pairs([("NOEVIA_OWNER_LOOP", "0")]);
        assert!(check(
            &loop_off,
            "/bin/noevia-server",
            &with_old_feat,
            &old_core,
            &mut |_| {}
        )
        .is_ok());
    }
}

#[cfg(test)]
mod js_escape_tests_4250 {
    use super::*;

    #[test]
    fn decodes_octal_control_and_surrogate_pair_escapes_4250() {
        // #4250 L4 repro: octal \163 == 's'
        assert_eq!(
            scan_js_requires(
                "require('./rust-project-\\163torage.cjs');",
                "./rust-project-storage.cjs"
            ),
            RequireScan::Yes
        );
        // Control escapes \b, \f, \v and octal boundaries \0, \07, \377, \400 (' ' + '0')
        let decode = |raw: &str| {
            let chars: Vec<char> = raw.chars().collect();
            let mut i = 0;
            let mut out = String::new();
            while let Some(&ch) = chars.get(i) {
                if ch == '\\' {
                    i += 1;
                    assert!(
                        scan_js_escape(&chars, &mut i, &mut out, true),
                        "failed on {raw}"
                    );
                } else {
                    out.push(ch);
                    i += 1;
                }
            }
            out
        };
        assert_eq!(decode("\\b\\f\\v"), "\x08\x0C\x0B");
        assert_eq!(decode("\\0\\07\\163\\377\\400"), "\0\x07s\u{FF} 0");
        assert_eq!(decode("\\uD83D\\uDE00"), "😀");

        // Unpaired surrogate still fails cleanly.
        let bad: Vec<char> = "uD83D".chars().collect();
        let mut idx = 0;
        let mut out = String::new();
        assert!(!scan_js_escape(&bad, &mut idx, &mut out, true));

        // #4250 r2: template literals reject legacy octal escapes, \0<digit>, and \8/\9,
        // allowing only \0 not followed by an ASCII decimal digit (matches Node).
        for bad_tpl in [
            "require(`./rust-project-\\163torage.cjs`);",
            "require(`a\\00b`);",
            "require(`a\\08b`);",
            "require(`a\\8b`);",
            "require(`a\\9b`);",
        ] {
            assert_eq!(
                scan_js_requires(bad_tpl, "./rust-project-storage.cjs"),
                RequireScan::Invalid,
                "template literal must reject {bad_tpl}"
            );
        }
        assert_eq!(
            scan_js_requires(
                "require(`./rust-project-storage.cjs`);",
                "./rust-project-storage.cjs"
            ),
            RequireScan::Yes
        );
        assert_eq!(
            scan_js_requires("require(`a\\0b`);", "a\0b"),
            RequireScan::Yes
        );
        assert_eq!(
            scan_js_requires("require(`a\\0`);", "a\0"),
            RequireScan::Yes
        );
    }
}
