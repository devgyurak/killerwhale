/** Pi 0.85+ lifecycle adapter for the shared Python hooks. */
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

// Where this extension is. The session may be in another worktree, which the hooks find through the cwd they are sent.
const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
type HookOutput = {
  decision?: string;
  reason?: string;
  systemMessage?: string;
  hookSpecificOutput?: {
    permissionDecision?: string;
    permissionDecisionReason?: string;
    additionalContext?: string;
  };
};

// Hooks that are running. They are in groups of their own, so they would outlive Pi.
const active = new Set<() => void>();

export function endHooks(): void {
  for (const end of active) end();
}

export function runHook(script: string, payload: object, cancelled?: AbortSignal): Promise<HookOutput> {
  const path = resolve(root, "scripts/agent-hooks", script);
  // A commit from before the hooks is checked out. Failing here would even block the command that switches back.
  if (!existsSync(path)) return Promise.resolve({});
  return new Promise((accept, reject) => {
    const child = spawn("python3", [path], {
      cwd: root,
      stdio: ["pipe", "pipe", "pipe"],
      detached: true,
      env: { ...process.env, CLAUDE_PROJECT_DIR: root },
    });
    let stdout = "";
    let stderr = "";
    const end = (signal: NodeJS.Signals) => {
      try { if (child.pid) process.kill(-child.pid, signal); } catch { /* already exited */ }
    };
    const ask = () => end("SIGTERM"); // lets the stop gate end cargo, which runs in a group of its own
    active.add(ask);
    if (cancelled?.aborted) ask();
    else cancelled?.addEventListener("abort", ask, { once: true });
    const settle = () => {
      clearTimeout(timer);
      active.delete(ask);
      cancelled?.removeEventListener("abort", ask);
    };
    let timer = setTimeout(() => {
      ask();
      timer = setTimeout(() => end("SIGKILL"), 20_000); // longer than the hook needs to end cargo
    }, 900_000); // same as Stop in .claude/settings.json
    child.stdout.setEncoding("utf8"); // a chunk may end inside a character
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk) => { stdout += chunk; });
    child.stderr.on("data", (chunk) => { stderr += chunk; });
    child.stdin.on("error", () => {}); // spawn/close reports startup failures, including EPIPE.
    child.on("error", (error) => { settle(); reject(error); });
    child.on("close", (code) => {
      settle();
      if (code !== 0) return reject(new Error(`${script}: exit ${code}: ${stderr.slice(-2000)}`));
      try { accept(stdout.trim() ? JSON.parse(stdout) : {}); }
      catch { reject(new Error(`${script}: invalid hook JSON`)); }
    });
    child.stdin.end(JSON.stringify(payload));
  });
}

function message(output: HookOutput): string {
  return output.reason || output.hookSpecificOutput?.permissionDecisionReason
    || output.hookSpecificOutput?.additionalContext || output.systemMessage || "";
}

// Match Pi 0.85 resolveToCwd: Unicode spaces, @, tilde, and file URLs.
export function toolPath(path: string, cwd: string): string {
  let normalized = path.replace(/[\u00A0\u2000-\u200A\u202F\u205F\u3000]/g, " ");
  if (normalized.startsWith("@")) normalized = normalized.slice(1);
  if (normalized === "~") normalized = homedir();
  else if (normalized.startsWith("~/")) normalized = join(homedir(), normalized.slice(2));
  else if (normalized.startsWith("file://")) normalized = fileURLToPath(normalized);
  return resolve(cwd, normalized);
}

export default function workflow(pi: ExtensionAPI, hook = runHook) {
  let startContext = "";
  let hookFailures = 0;
  pi.on("session_start", async (_event, ctx) => {
    hookFailures = 0;
    try { startContext = message(await hook("session_start.py", { cwd: ctx.cwd })); }
    catch (error) { startContext = `Workflow start hook failed: ${String(error)}`; }
  });
  pi.on("session_shutdown", async () => endHooks());
  pi.on("before_agent_start", async () => ({
    message: {
      customType: "killerwhale-workflow",
      content: `${startContext}\nPi: follow AGENTS.md and the path-specific .agents/rules. Run skills like /skill:feature and role prompts like /orca-scout. Role prompts run in the current session, so they are not independent reviews. Review with scripts/agentic/cross_review.sh.`,
      display: false,
    },
  }));
  pi.on("tool_call", async (event, ctx) => {
    const input = { ...event.input } as Record<string, unknown>;
    try {
      if (typeof input.path === "string") input.path = toolPath(input.path, ctx.cwd);
      const output = await hook("guard.py", { cwd: ctx.cwd, tool_name: event.toolName, tool_input: input }, ctx.signal);
      if (output.hookSpecificOutput?.permissionDecision === "deny") {
        return { block: true, reason: message(output) };
      }
    } catch (error) { return { block: true, reason: `Guard failed to run: ${String(error)}` }; }
  });
  pi.on("tool_result", async (event, ctx) => {
    if (event.isError || !["edit", "write"].includes(event.toolName)) return;
    const input = { ...event.input } as Record<string, unknown>;
    try {
      if (typeof input.path === "string") input.path = toolPath(input.path, ctx.cwd);
      const output = await hook("post_edit.py", { cwd: ctx.cwd, tool_name: event.toolName, tool_input: input }, ctx.signal);
      const note = message(output);
      if (note) return {
        content: [...event.content, { type: "text" as const, text: note }],
        isError: output.decision === "block",
      };
    } catch (error) {
      return { content: [...event.content, { type: "text" as const, text: `Edit hook failed: ${String(error)}` }], isError: true };
    }
  });
  pi.on("agent_end", async (event, ctx) => {
    // Escape and provider errors must stay stopped; never revive them via a gate follow-up.
    if (event.messages.some((entry) => entry.role === "assistant"
      && (entry.stopReason === "aborted" || entry.stopReason === "error"))) return;
    const signal = ctx.signal; // of this run. The user may press Escape while the gate checks
    if (signal?.aborted) return;
    try {
      const output = await hook("stop_gate.py", { cwd: ctx.cwd, session_id: `pi-${ctx.sessionManager.getSessionId()}` }, signal);
      if (signal?.aborted) return;
      hookFailures = 0;
      if (output.decision === "block") pi.sendUserMessage(message(output), { deliverAs: "followUp" });
      else if (output.systemMessage) ctx.ui.notify(output.systemMessage, "warning");
    } catch (error) {
      if (signal?.aborted) return;
      const note = `Stop hook failed: ${String(error)}`;
      ctx.ui.notify(note, "error");
      if (++hookFailures <= 3) pi.sendUserMessage(note, { deliverAs: "followUp" });
    }
  });
}
