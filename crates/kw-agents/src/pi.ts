// Written by killerwhale. Reports what Pi is doing to killerwhale. Do not edit: it is replaced.
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";

const KW = "@CLI@";
const LOADED = Symbol.for("killerwhale.pi");

export default function killerwhale(pi) {
  // Installed for all sessions and also given on the command line.
  if (globalThis[LOADED]) return;
  globalThis[LOADED] = true;
  const queue = [];
  let sending = false;

  // One at a time, so that events arrive in order.
  function next() {
    const event = queue.shift();
    sending = event !== undefined;
    if (!sending) return;
    let over = false;
    const done = () => { if (!over) { over = true; next(); } };
    try {
      const child = spawn(KW, ["hook", "pi"], { stdio: ["pipe", "ignore", "ignore"] });
      child.on("error", done);
      child.on("close", done);
      child.stdin.on("error", () => {});
      child.stdin.end(JSON.stringify(event));
      child.unref();
    } catch { done(); }
  }

  function report(event, ctx, more = {}) {
    try {
      if (!existsSync(KW) || queue.length > 100) return;
      queue.push({ event, session_id: ctx?.sessionManager?.getSessionFile?.() ?? ctx?.sessionManager?.getSessionId?.(), cwd: ctx?.cwd, ...more });
      if (!sending) next();
    } catch { /* never in the way of the agent */ }
  }

  pi.on("session_start", (_event, ctx) => report("session_start", ctx));
  pi.on("before_agent_start", (event, ctx) => report("before_agent_start", ctx, { prompt: String(event.prompt ?? "").slice(0, 4000) }));
  pi.on("agent_start", (_event, ctx) => report("agent_start", ctx));
  pi.on("tool_execution_start", (event, ctx) => report("tool_execution_start", ctx, { tool_name: event.toolName, tool_use_id: event.toolCallId }));
  pi.on("tool_execution_end", (event, ctx) => report("tool_execution_end", ctx, { tool_name: event.toolName, tool_use_id: event.toolCallId }));
  pi.on("agent_end", (event, ctx) => {
    const last = [...(event.messages ?? [])].reverse().find((entry) => entry.role === "assistant");
    if (last?.stopReason === "error") report("stop_failure", ctx);
    else report("agent_end", ctx, { interrupted: last?.stopReason === "aborted" });
  });
  pi.on("ui_prompt_start", (_event, ctx) => report("ui_prompt_start", ctx));
  pi.on("ui_prompt_end", (_event, ctx) => report("ui_prompt_end", ctx));
  pi.on("session_shutdown", (event, ctx) => {
    if (event.reason === "reload") globalThis[LOADED] = false;
    if (event.reason === "quit") report("session_end", ctx);
  });
}
