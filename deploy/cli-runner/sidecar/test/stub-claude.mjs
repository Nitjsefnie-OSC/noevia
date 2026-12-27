#!/usr/bin/env node
// A stand-in for the Claude Code binary: records what it was started with (argv, environment, every stdin line) in
// $HOME/stub-record.json and answers the SDK's stream-json protocol with a fixed reply. Test only.
import { appendFileSync, writeFileSync, readFileSync } from "node:fs";
import { createInterface } from "node:readline";

const home = process.env["HOME"];
const rec = `${home}/stub-record.json`;
const record = { pid: process.pid, argv: process.argv.slice(2), env: { ...process.env }, stdin: [], mcpConfig: null };
const save = () => writeFileSync(rec, JSON.stringify(record));
const i = process.argv.indexOf("--mcp-config");
if (i > 0) {
  try { record.mcpConfig = readFileSync(process.argv[i + 1], "utf8"); } catch { record.mcpConfig = "UNREADABLE"; }
}
save();
const out = (o) => process.stdout.write(JSON.stringify(o) + "\n");
let mode = "";
try { mode = readFileSync(`${home}/stub-mode`, "utf8").trim(); } catch { /* none */ }
const rl = createInterface({ input: process.stdin });
rl.on("line", async (line) => {
  let m;
  try { m = JSON.parse(line); } catch { return; }
  record.stdin.push(m); save();
  if (m.type === "control_request") {
    out({ type: "control_response", response: { subtype: "success", request_id: m.request_id, response: { commands: [], models: [], account: {} } } });
  } else if (m.type === "user") {
    const sid = "00000000-0000-4000-8000-000000000001";
    out({ type: "system", subtype: "init", session_id: sid, uuid: sid, model: "stub-model", tools: [], mcp_servers: [], cwd: process.cwd(), apiKeySource: "none", permissionMode: "default", slash_commands: [], output_style: "default", claude_code_version: "0", skills: [], plugins: [] });
    if (mode === "silent") return;
    if (mode === "limit") {
      out({ type: "rate_limit_event", rate_limit_info: { status: "rejected", rateLimitType: "five_hour", resetsAt: 1900000000 }, uuid: sid, session_id: sid });
      out({ type: "result", subtype: "error_during_execution", is_error: true, result: "Claude AI usage limit reached", duration_ms: 1, duration_api_ms: 1, num_turns: 1, stop_reason: null, total_cost_usd: 0, usage: {}, modelUsage: {}, permission_denials: [], uuid: sid, session_id: sid });
    } else {
      out({ type: "stream_event", event: { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "hello " } }, parent_tool_use_id: null, uuid: sid, session_id: sid });
      if (mode === "slow") await new Promise((r) => setTimeout(r, 2500));
      out({ type: "stream_event", event: { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "world" } }, parent_tool_use_id: null, uuid: sid, session_id: sid });
      out({ type: "assistant", message: { id: "m1", type: "message", role: "assistant", model: "stub-model", content: [{ type: "text", text: "hello world" }], stop_reason: "end_turn", usage: { input_tokens: 3, output_tokens: 2 } }, parent_tool_use_id: null, uuid: sid, session_id: sid });
      out({ type: "result", subtype: "success", is_error: false, result: "hello world", duration_ms: 1, duration_api_ms: 1, num_turns: 1, stop_reason: "end_turn", total_cost_usd: 0, usage: { input_tokens: 3, output_tokens: 2, cache_read_input_tokens: 1, cache_creation_input_tokens: 0 }, modelUsage: {}, permission_denials: [], uuid: sid, session_id: sid });
    }
  }
});
rl.on("close", () => process.exit(0));
