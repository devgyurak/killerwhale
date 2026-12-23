import assert from "node:assert/strict";
import { homedir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { execFileSync } from "node:child_process";
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import workflow, { runHook, toolPath } from "../pi-workflow.ts";

function setup(hook) {
  const handlers = new Map();
  const messages = [];
  const pi = { on: (name, fn) => handlers.set(name, fn), sendUserMessage: (...args) => messages.push(args) };
  workflow(pi, hook);
  return { handlers, messages };
}

const ctx = (id = "one") => ({ cwd: process.cwd(), sessionManager: { getSessionId: () => id }, ui: { notify() {} } });

test("Given a denied hook When Pi calls a tool Then execution is blocked", async () => {
  // Given
  const { handlers } = setup(async () => ({ hookSpecificOutput: { permissionDecision: "deny", permissionDecisionReason: "secret" } }));
  // When
  const result = await handlers.get("tool_call")({ toolName: "read", input: { path: ".env" } }, { cwd: process.cwd() });
  // Then
  assert.deepEqual(result, { block: true, reason: "secret" });
});

test("Given unavailable Python When Pi calls a tool Then the guard fails closed", async () => {
  // Given
  const { handlers } = setup(async () => { throw new Error("unavailable"); });
  // When
  const result = await handlers.get("tool_call")({ toolName: "bash", input: { command: "pwd" } }, { cwd: process.cwd() });
  // Then
  assert.equal(result.block, true);
  assert.match(result.reason, /unavailable/);
});

test("Given a nested cwd When Pi edits Then hook receives the absolute tool path", async () => {
  // Given
  let payload;
  const { handlers } = setup(async (_script, input) => { payload = input; return { decision: "block", reason: "GWT" }; });
  // When
  const result = await handlers.get("tool_result")({ toolName: "edit", input: { path: "lib.rs" }, content: [], isError: false }, { cwd: "/tmp/sub" });
  // Then
  assert.equal(payload.tool_input.path, "/tmp/sub/lib.rs");
  assert.equal(result.isError, true);
  assert.deepEqual(result.content, [{ type: "text", text: "GWT" }]);
});

test("Given a blocked Stop gate When Pi finishes Then corrections are queued", async () => {
  // Given
  const { handlers, messages } = setup(async () => ({ decision: "block", reason: "fix docs" }));
  // When
  await handlers.get("agent_end")({ messages: [] }, ctx());
  // Then
  assert.deepEqual(messages, [["fix docs", { deliverAs: "followUp" }]]);
});

test("Given a passing Stop gate When Pi finishes Then no new turn is queued", async () => {
  // Given
  const { handlers, messages } = setup(async () => ({}));
  // When
  await handlers.get("agent_end")({ messages: [] }, ctx());
  // Then
  assert.deepEqual(messages, []);
});

test("Given a real Python guard When reading a secret Then the JSON denial reaches Pi", async () => {
  // Given
  const payload = { tool_name: "read", tool_input: { path: ".env" } };
  // When
  const result = await runHook("guard.py", payload);
  // Then
  assert.equal(result.hookSpecificOutput.permissionDecision, "deny");
});


test("Given user cancellation When Pi ends Then the Stop gate cannot restart work", async () => {
  // Given
  let called = false;
  const { handlers, messages } = setup(async () => { called = true; return { decision: "block", reason: "fix" }; });
  // When
  await handlers.get("agent_end")({ messages: [{ role: "assistant", stopReason: "aborted" }] }, ctx());
  // Then
  assert.equal(called, false);
  assert.deepEqual(messages, []);
});

test("Given a provider error When Pi ends Then the Stop gate cannot retry model calls", async () => {
  // Given
  let called = false;
  const { handlers, messages } = setup(async () => { called = true; return { decision: "block", reason: "fix" }; });
  // When
  await handlers.get("agent_end")({ messages: [{ role: "assistant", stopReason: "error" }] }, ctx());
  // Then
  assert.equal(called, false);
  assert.deepEqual(messages, []);
});

test("Given an at-prefixed generated path When Pi calls write Then the real guard blocks it", async () => {
  // Given
  const { handlers } = setup(runHook);
  // When
  const result = await handlers.get("tool_call")({ toolName: "write", input: { path: "@.pi/settings.json" } }, { cwd: process.cwd() });
  // Then
  assert.equal(result?.block, true);
  assert.match(result.reason, /is a generated file/);
});

test("Given a file URL to a generated path When Pi calls write Then the real guard blocks it", async () => {
  // Given
  const { handlers } = setup(runHook);
  // When
  const result = await handlers.get("tool_call")({ toolName: "write", input: { path: new URL("../../../.pi/settings.json", import.meta.url).href } }, { cwd: process.cwd() });
  // Then
  assert.equal(result?.block, true);
  assert.match(result.reason, /is a generated file/);
});


test("Given Pi path aliases When normalizing Then home and Unicode spaces match Pi", () => {
  // Given
  const cwd = "/tmp/project";
  // When
  const homePath = toolPath("~//.env", cwd);
  const unicodePath = toolPath("folder\u00a0name/file.py", cwd);
  // Then
  assert.equal(homePath, join(homedir(), ".env"));
  assert.equal(unicodePath, "/tmp/project/folder name/file.py");
});

test("Given another Pi session When it finishes Then the gate counts it separately", async () => {
  // Given
  const sessions = [];
  const { handlers } = setup(async (_script, input) => { sessions.push(input.session_id); return {}; });
  // When
  await handlers.get("agent_end")({ messages: [] }, ctx("one"));
  await handlers.get("agent_end")({ messages: [] }, ctx("two"));
  // Then
  assert.deepEqual(sessions, ["pi-one", "pi-two"]);
});

test("Given a session in another worktree When Pi calls every hook Then each is told that folder", async () => {
  // Given
  const folders = [];
  const { handlers } = setup(async (_script, input) => { folders.push(input.cwd); return {}; });
  const elsewhere = { ...ctx(), cwd: "/tmp/linked/packages/app" };
  // When
  await handlers.get("session_start")({}, elsewhere);
  await handlers.get("tool_call")({ toolName: "bash", input: { command: "pwd" } }, elsewhere);
  await handlers.get("tool_result")({ toolName: "edit", input: { path: "a.rs" }, content: [], isError: false }, elsewhere);
  await handlers.get("agent_end")({ messages: [] }, elsewhere);
  // Then
  assert.deepEqual(folders, Array(4).fill("/tmp/linked/packages/app"));
});

for (const [name, end] of [
  ["blocks", async () => ({ decision: "block", reason: "fix docs" })],
  ["is ended", async () => { throw new Error("exit null"); }],
]) {
  test(`Given a Stop gate that ${name} When the user cancels meanwhile Then Pi stays stopped`, async () => {
    // Given
    const run = new AbortController();
    const { handlers, messages } = setup(async () => { run.abort(); return end(); });
    // When
    await handlers.get("agent_end")({ messages: [] }, { ...ctx(), signal: run.signal });
    // Then
    assert.deepEqual(messages, []);
  });
}

test("Given a call that is cancelled When its hooks run Then they are told", async () => {
  // Given
  const signals = [];
  const { handlers } = setup(async (_script, _payload, signal) => { signals.push(signal); return {}; });
  const { signal } = new AbortController();
  // When
  await handlers.get("tool_call")({ toolName: "bash", input: { command: "ls" } }, { ...ctx(), signal });
  await handlers.get("tool_result")({ toolName: "edit", input: { path: "a" }, content: [] }, { ...ctx(), signal });
  // Then
  assert.deepEqual(signals, [signal, signal]);
});

test("Given a running hook When the user cancels Then the hook is ended", async () => {
  // Given
  const folder = mkdtempSync(join(tmpdir(), "killerwhale-pi-"));
  const script = join(folder, "hangs.py");
  writeFileSync(script, "import time\ntime.sleep(60)\n");
  const run = new AbortController();
  const running = runHook(script, {}, run.signal).catch((error) => String(error));
  // When
  run.abort();
  const ended = await running;
  // Then
  assert.match(ended, /exit null/);
  rmSync(folder, { recursive: true });
});

test("Given git variables of another repository When a real hook runs below a linked worktree Then it finds that worktree", async () => {
  // Given
  const folder = realpathSync(mkdtempSync(join(tmpdir(), "killerwhale-pi-")));
  const [main, linked] = [join(folder, "main"), join(folder, "linked")];
  const clean = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith("GIT_")));
  Object.assign(clean, { HOME: folder, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_SYSTEM: "/dev/null" });
  const git = (...args) => execFileSync("git", args, { env: clean, stdio: "ignore" });
  git("clone", "-q", join(import.meta.dirname, "../../.."), main);
  git("-C", main, "worktree", "add", "-q", "--detach", linked);
  const script = join(folder, "where.py");
  writeFileSync(script, `import json, sys
sys.path.insert(0, ${JSON.stringify(join(main, "scripts/agent-hooks"))})
import _hookio
print(json.dumps({"reason": str(_hookio.repo_root(json.load(sys.stdin)))}))
`);
  const before = { ...process.env };
  Object.assign(process.env, { GIT_DIR: join(main, ".git"), GIT_WORK_TREE: main });
  // When
  const found = await runHook(script, { cwd: join(linked, "docs") });
  // Then
  process.env = before;
  assert.equal(found.reason, linked);
  rmSync(folder, { recursive: true });
});

test("Given a running hook When the session shuts down Then the hook is ended", async () => {
  // Given
  const folder = mkdtempSync(join(tmpdir(), "killerwhale-pi-"));
  const script = join(folder, "hangs.py");
  writeFileSync(script, "import time\ntime.sleep(60)\n");
  const { handlers } = setup(runHook);
  const running = runHook(script, {}).catch((error) => String(error));
  // When
  await handlers.get("session_shutdown")({}, ctx());
  const ended = await running;
  // Then
  assert.match(ended, /exit null/);
  rmSync(folder, { recursive: true });
});
