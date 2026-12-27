// One Claude turn through the official Claude Agent SDK, which starts the UNMODIFIED Claude Code binary under the
// account's own sign-in (its files in the account's home; this code never opens them and never sees a token).
//
// Rules (owner + L8, see agents/plans/2026-12-11-subscription-signin-delta.md):
//  - the CLI's environment is built here from a fixed list: nothing is inherited, no API key is ever set;
//  - every built-in tool is off, settings files are not read, only the one per-turn MCP config file is used
//    (read-only Noevia tools, a token in a 0600 file the caller revokes after the turn; it is never in argv or env);
//  - telemetry, update checks and non-essential traffic are off; no session is written to disk;
//  - the events handed back are counts and text only; CLI error text is never passed on (fixed sentences).

import { query } from "@anthropic-ai/claude-agent-sdk";

/** The only variables the CLI gets (plus the ones built from the account's own directories below). */
export const FIXED_ENV = Object.freeze({
  PATH: "/usr/local/bin:/usr/bin:/bin",
  LANG: "C.UTF-8",
  DISABLE_AUTOUPDATER: "1",
  DISABLE_TELEMETRY: "1",
  DISABLE_ERROR_REPORTING: "1",
  DISABLE_BUG_COMMAND: "1",
  CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
  CLAUDE_AGENT_SDK_CLIENT_APP: "noevia-cli-runner/1",
});

/** Only Noevia's own read-only MCP server may be called; the name is fixed by the config the caller writes. */
export const MCP_TOOL_PREFIX = "mcp__noevia__";

/** A tool name the caller may allow: Noevia's MCP server, one plain tool name. */
export const TOOL_NAME = /^mcp__noevia__[a-z][a-z0-9_]{0,63}$/;

/**
 * A Diary tool's name, as the Rust side reads it (chat_graph.rs `is_diary_tool`): any segment of the name, split on
 * `__`, `.`, `/` and `:`, that is `diary`, starts `diary_` / `diary-`, or names the Diary's MCP server (`noevia_diary...`).
 */
export function isDiaryTool(name) {
  return String(name)
    .split("__")
    .flatMap((part) => part.split(/[./:]/))
    .some((seg) => {
      const s = seg.toLowerCase();
      return s === "diary" || s.startsWith("diary_") || s.startsWith("diary-") || s.startsWith("noevia_diary") || s.startsWith("noevia-diary");
    });
}

/**
 * The tool names a turn may call: exactly the list the caller gave, each one a plain `mcp__noevia__<tool>` name, none a
 * Diary tool. `null` when the list is not acceptable (a list that is not an array, empty, too long, or holding anything else).
 */
export function checkedToolList(list) {
  if (!Array.isArray(list) || list.length === 0 || list.length > 32) return null;
  const names = new Set();
  for (const n of list) {
    if (typeof n !== "string" || !TOOL_NAME.test(n) || isDiaryTool(n)) return null;
    names.add(n);
  }
  return [...names];
}

export function turnEnv({ home, tmp, proxy, noProxy }) {
  // CLAUDE_CONFIG_DIR is the home itself: the runner's `claude auth login` signs in with CLAUDE_CONFIG_DIR=<home>
  // (bins/cli-runner/src/spawn.rs), so a turn must read the same directory or it would look signed out.
  const env = { ...FIXED_ENV, HOME: home, CLAUDE_CONFIG_DIR: home, TMPDIR: tmp };
  if (proxy) {
    env.HTTPS_PROXY = proxy;
    env.HTTP_PROXY = proxy;
    // The MCP host is reached directly: the bearer token on plain http must not go through the proxy.
    if (noProxy) {
      env.NO_PROXY = noProxy;
      env.no_proxy = noProxy;
    }
  }
  return env;
}

export function buildOptions({ cwd, home, tmp, proxy, noProxy, allowedTools, executable, model, effort, mcpConfigFile, abort, stderr }) {
  const allowed = new Set(checkedToolList(allowedTools) ?? []);
  const options = {
    cwd,
    env: turnEnv({ home, tmp, proxy, noProxy }),
    tools: [], // every built-in tool off
    settingSources: [], // no user, project or local settings file
    strictMcpConfig: true,
    persistSession: false,
    includePartialMessages: true,
    permissionMode: "default",
    // Only the exact read-only tools the caller listed are allowed; everything else (and any Diary tool, listed or not)
    // is refused, whatever the CLI asks.
    canUseTool: async (name) =>
      allowed.has(name) && !isDiaryTool(name)
        ? { behavior: "allow" }
        : { behavior: "deny", message: "This tool is not available here." },
    abortController: abort,
    // The SDK would otherwise print the CLI's stderr somewhere we do not control; it is dropped (counted only).
    stderr,
  };
  if (executable) options.pathToClaudeCodeExecutable = executable;
  if (model) options.model = model;
  if (effort) options.effort = effort;
  // The config file is passed by path: the token inside it is in no argv and no environment of ours.
  if (mcpConfigFile) options.extraArgs = { "mcp-config": mcpConfigFile };
  return options;
}

// The plan's limit (not a chat that got too long, "Context limit reached") is said only where the program says so: these words, or its own report of the limit (classify).
const USAGE = /usage limit|\b(hit|reached) your\b.{0,30}\blimit|(?<!context )\blimit reached|\bout of (extra usage|usage credits)/i;
// A rate limit is not the plan's; taken out before USAGE looks.
const RATE = /rate.?limit(ed)?/gi;
// Claude Code on a 429 of a busy server: it says itself that it is not the plan's limit, so nothing may hint at one.
const NOT_THE_PLAN = /not your usage limit/i;
// Turned down for now; the limit may be the reason or not. An overloaded provider and a refused request are neither: "failed".
const TURNED_DOWN = /rate.?limit|too many requests|\b429\b|quota/i;
const AUTH = /not (logged|signed) in|\blogin\b|\b401\b|unauthori[sz]ed|invalid.*(credential|token)|authentication/i;

const FAILED = Object.freeze({ kind: "failed", message: "The Claude turn failed." });

/** A fixed sentence for an error; the CLI's own text is looked at, never passed on. */
export function classify(text, limit) {
  const t = String(text ?? "");
  // Claude Code reports "rejected" for every 429. It is the plan's limit only when it also names the window or when that ends.
  const rejected = limit?.status === "rejected";
  if (NOT_THE_PLAN.test(t)) return FAILED;
  if (USAGE.test(t.replace(RATE, "")) || (rejected && (limit.resetsAt || limit.rateLimitType))) {
    return {
      kind: "usage_limit",
      message: "The subscription's usage limit is reached. Pick another provider until it resets.",
      ...(limit?.resetsAt ? { resetsAt: limit.resetsAt } : {}),
    };
  }
  if (TURNED_DOWN.test(t) || rejected) return { kind: "turned_down", message: "Claude turned this message down for now." };
  if (AUTH.test(t)) return { kind: "not_signed_in", message: "Claude is not signed in. Sign in again from Settings." };
  return FAILED;
}

const num = (v) => (Number.isFinite(v) ? v : 0);

/** Turns one SDK message into zero or more events: text, tool names, counts, rate-limit facts, the end. */
export function* events(message, state) {
  switch (message.type) {
    case "system":
      if (message.subtype === "init") yield { type: "init", model: message.model };
      return;
    case "stream_event": {
      const d = message.event?.delta;
      if (message.event?.type === "content_block_delta" && d?.type === "text_delta" && d.text) {
        yield { type: "text", text: d.text };
      }
      return;
    }
    case "assistant":
      for (const block of message.message?.content ?? []) {
        if (block.type === "tool_use") yield { type: "tool_use", id: block.id, name: block.name };
      }
      return;
    case "rate_limit_event": {
      const i = message.rate_limit_info ?? {};
      state.limit = i;
      yield {
        type: "rate_limit",
        status: i.status,
        rateLimitType: i.rateLimitType,
        resetsAt: i.resetsAt,
        utilization: i.utilization,
      };
      return;
    }
    case "result": {
      if (message.subtype === "success" && !message.is_error) {
        const u = message.usage ?? {};
        yield {
          type: "result",
          ok: true,
          usage: {
            input: num(u.input_tokens),
            output: num(u.output_tokens),
            cacheRead: num(u.cache_read_input_tokens),
            cacheCreate: num(u.cache_creation_input_tokens),
          },
        };
      } else {
        yield { type: "error", ...classify(message.result ?? message.subtype, state.limit) };
      }
      return;
    }
    default:
      return;
  }
}

// The permission callback needs the SDK's streaming-input mode: the prompt goes in as one user message.
async function* oneMessage(text) {
  yield { type: "user", message: { role: "user", content: text }, parent_tool_use_id: null };
}

/** The longest a turn may take to the first sign of the model, start of the program included (codex_turn.rs FIRST_SIGN). */
export const FIRST_SIGN_MS = 90_000;
/** Messages that are such a sign: the model's own stream (it opens before the first thought or word), or the end. */
const SIGNS = new Set(["stream_event", "assistant", "result"]);

/** Runs one turn; yields events; always ends with a `result` or an `error` event. */
export async function* runTurn({ prompt, firstSignMs = FIRST_SIGN_MS, ...settings }) {
  const state = { limit: undefined, stderr: 0 };
  const abort = settings.abort ?? new AbortController();
  const options = buildOptions({ ...settings, abort, stderr: () => { state.stderr += 1; } });
  let ended = false;
  let silent = false;
  const late = setTimeout(() => { silent = !abort.signal.aborted; abort.abort(); }, firstSignMs);
  try {
    for await (const message of query({ prompt: oneMessage(prompt), options })) {
      if (silent) break; // over: what was still on its way does not come before the sentence
      if (SIGNS.has(message.type)) clearTimeout(late);
      for (const event of events(message, state)) {
        if (event.type === "result" || event.type === "error") ended = true;
        yield event;
      }
    }
  } catch (error) {
    if (!abort.signal.aborted && !ended) {
      ended = true;
      yield { type: "error", ...classify(error?.message, state.limit) };
    }
  } finally {
    clearTimeout(late);
  }
  if (silent && !ended) yield { type: "error", kind: "no_answer", message: "Claude did not start to answer, so the turn was stopped." };
  if (!ended && !abort.signal.aborted) yield { type: "error", ...classify("", state.limit) };
}
