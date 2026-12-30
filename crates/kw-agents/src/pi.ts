// Written by killerwhale. Reports what Pi is doing to killerwhale. Do not edit: it is replaced.
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";

const KW = "@CLI@";
const LOADED = Symbol.for("killerwhale.pi");
// While an agent runs, the report is repeated so a long turn does not go stale.
const HEARTBEAT = 3 * 60 * 1000;

export default function killerwhale(pi) {
  // Installed for all sessions and also given on the command line.
  if (globalThis[LOADED]) return;
  globalThis[LOADED] = true;
  const queue = [];
  let sending = false;
  let latest;
  let active = false;
  let lastAlive = 0;
  let alive;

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
      latest = ctx ?? latest;
      if (!existsSync(KW) || queue.length > 100) return;
      queue.push({ event, session_id: ctx?.sessionManager?.getSessionFile?.() ?? ctx?.sessionManager?.getSessionId?.(), cwd: ctx?.cwd, ...more });
      if (!sending) next();
    } catch { /* never in the way of the agent */ }
  }

  function beat() {
    if (active && Date.now() - lastAlive >= HEARTBEAT) {
      lastAlive = Date.now();
      report("heartbeat", latest);
    }
  }

  pi.on("session_start", (_event, ctx) => report("session_start", ctx));
  pi.on("before_agent_start", (event, ctx) => report("before_agent_start", ctx, { prompt: String(event.prompt ?? "").slice(0, 4000) }));
  pi.on("agent_start", (_event, ctx) => {
    clearInterval(alive);
    active = true;
    lastAlive = Date.now();
    alive = setInterval(beat, 30 * 1000);
    alive.unref?.();
    report("agent_start", ctx);
  });
  pi.on("tool_execution_start", (event, ctx) => report("tool_execution_start", ctx, { tool_name: event.toolName, tool_use_id: event.toolCallId }));
  pi.on("tool_execution_end", (event, ctx) => report("tool_execution_end", ctx, { tool_name: event.toolName, tool_use_id: event.toolCallId }));
  pi.on("agent_end", (event, ctx) => {
    active = false;
    clearInterval(alive);
    const last = [...(event.messages ?? [])].reverse().find((entry) => entry.role === "assistant");
    if (last?.stopReason === "error") report("stop_failure", ctx);
    else report("agent_end", ctx, { interrupted: last?.stopReason === "aborted" });
  });
  pi.on("ui_prompt_start", (_event, ctx) => report("ui_prompt_start", ctx));
  pi.on("ui_prompt_end", (_event, ctx) => report("ui_prompt_end", ctx));
  // Extensions that run subagents inside of Pi tell others about them this way. One that is a program of its own is seen anyway.
  const subagent = (event) => (data) => {
    if (typeof data?.id !== "string") return;
    report(event, latest, { agent_id: data.id, agent_type: data.type, description: String(data.description ?? "").slice(0, 200) });
  };
  pi.events?.on("subagents:started", subagent("subagent_start"));
  pi.events?.on("subagents:completed", subagent("subagent_stop"));
  pi.events?.on("subagents:failed", subagent("subagent_stop"));
  pi.on("session_shutdown", (event, ctx) => {
    clearInterval(alive);
    globalThis[LOADED] = false;
    if (event.reason === "quit") report("session_end", ctx);
  });
}
