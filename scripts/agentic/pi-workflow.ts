/** Pi 0.85+ lifecycle adapter for the shared Python hooks. */
import { spawn } from "node:child_process";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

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

export function runHook(script: string, payload: object): Promise<HookOutput> {
  return new Promise((accept, reject) => {
    const child = spawn("python3", [resolve(root, "scripts/agent-hooks", script)], {
      cwd: root,
      stdio: ["pipe", "pipe", "pipe"],
      detached: true, // 제한 시간이 지나면 훅이 띄운 cargo 까지 그룹째 끝낸다
      env: { ...process.env, CLAUDE_PROJECT_DIR: root },
    });
    let stdout = "";
    let stderr = "";
    const timer = setTimeout(() => {
      try { if (child.pid) process.kill(-child.pid, "SIGKILL"); } catch { /* 이미 끝났다 */ }
    }, 900_000); // .claude/settings.json 의 Stop 과 같다
    child.stdout.on("data", (chunk) => { stdout += chunk; });
    child.stderr.on("data", (chunk) => { stderr += chunk; });
    child.stdin.on("error", () => {}); // spawn/close reports startup failures, including EPIPE.
    child.on("error", (error) => { clearTimeout(timer); reject(error); });
    child.on("close", (code) => {
      clearTimeout(timer);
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
  pi.on("session_start", async () => {
    try { startContext = message(await hook("session_start.py", { cwd: root })); }
    catch (error) { startContext = `워크플로 시작 훅 실패: ${String(error)}`; }
  });
  pi.on("before_agent_start", async () => ({
    message: {
      customType: "killerwhale-workflow",
      content: `${startContext}\nPi: AGENTS.md와 경로별 .agents/rules를 따른다. 스킬은 /skill:feature 처럼, 역할 프롬프트는 /orca-scout 처럼 실행한다. 역할 프롬프트는 현재 세션에서 돌므로 독립 리뷰가 아니다. 리뷰는 scripts/agentic/cross_review.sh로 한다.`,
      display: false,
    },
  }));
  pi.on("tool_call", async (event, ctx) => {
    const input = { ...event.input } as Record<string, unknown>;
    try {
      if (typeof input.path === "string") input.path = toolPath(input.path, ctx.cwd);
      const output = await hook("guard.py", { cwd: root, tool_name: event.toolName, tool_input: input });
      if (output.hookSpecificOutput?.permissionDecision === "deny") {
        return { block: true, reason: message(output) };
      }
    } catch (error) { return { block: true, reason: `가드 실행 실패: ${String(error)}` }; }
  });
  pi.on("tool_result", async (event, ctx) => {
    if (event.isError || !["edit", "write"].includes(event.toolName)) return;
    const input = { ...event.input } as Record<string, unknown>;
    try {
      if (typeof input.path === "string") input.path = toolPath(input.path, ctx.cwd);
      const output = await hook("post_edit.py", { cwd: root, tool_name: event.toolName, tool_input: input });
      const note = message(output);
      if (note) return {
        content: [...event.content, { type: "text" as const, text: note }],
        isError: output.decision === "block",
      };
    } catch (error) {
      return { content: [...event.content, { type: "text" as const, text: `편집 훅 실패: ${String(error)}` }], isError: true };
    }
  });
  pi.on("agent_end", async (event, ctx) => {
    // Escape and provider errors must stay stopped; never revive them via a gate follow-up.
    if (event.messages.some((entry) => entry.role === "assistant"
      && (entry.stopReason === "aborted" || entry.stopReason === "error"))) return;
    try {
      const output = await hook("stop_gate.py", { cwd: root, session_id: `pi-${process.pid}` });
      hookFailures = 0;
      if (output.decision === "block") pi.sendUserMessage(message(output), { deliverAs: "followUp" });
      else if (output.systemMessage) ctx.ui.notify(output.systemMessage, "warning");
    } catch (error) {
      const note = `종료 훅 실패: ${String(error)}`;
      ctx.ui.notify(note, "error");
      if (++hookFailures <= 3) pi.sendUserMessage(note, { deliverAs: "followUp" });
    }
  });
}
