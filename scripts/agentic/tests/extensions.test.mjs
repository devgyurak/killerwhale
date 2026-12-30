import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const root = new URL("../../../", import.meta.url);

function read(path) {
  return readFileSync(new URL(path, root), "utf8");
}

function host() {
  let now = 0;
  const events = [];
  const intervals = new Set();
  const spawn = () => {
    const close = [];
    return {
      on(name, fn) {
        if (name === "close") close.push(fn);
      },
      stdin: {
        on() {},
        end(data) {
          events.push(JSON.parse(data));
          for (const fn of close) fn(0);
        },
      },
      unref() {},
    };
  };
  const timers = {
    setInterval(fn, ms) {
      const handle = { fn, ms, active: true, unref() {} };
      intervals.add(handle);
      return handle;
    },
    clearInterval(handle) {
      if (handle) handle.active = false;
    },
  };
  return {
    events,
    clock: {
      get now() {
        return now;
      },
      advance(ms) {
        now += ms;
      },
    },
    spawn,
    tick() {
      for (const handle of intervals) if (handle.active) handle.fn();
    },
    timers,
  };
}

function context(fake) {
  return {
    spawn: fake.spawn,
    existsSync: () => true,
    setInterval: fake.timers.setInterval,
    clearInterval: fake.timers.clearInterval,
    Date: { now: () => fake.clock.now },
    JSON,
    Symbol,
  };
}

function loadPi(fake) {
  const source =
    read("crates/kw-agents/src/pi.ts")
      .replace(/^import .*$/gm, "")
      .replaceAll("@CLI@", "/bin/kw")
      .replace("export default function killerwhale", "function killerwhale") + "\nkillerwhale";
  return vm.runInNewContext(source, context(fake));
}

function loadOpenCode(fake) {
  const source =
    read("crates/kw-agents/src/opencode.js")
      .replace(/^import .*$/gm, "")
      .replaceAll("@CLI@", "/bin/kw")
      .replace("export default {", "const plugin = {") + "\nplugin";
  return vm.runInNewContext(source, context(fake));
}

const piContext = { cwd: "/w", sessionManager: { getSessionId: () => "s1" } };

test("Given a Pi turn When three minutes pass and the turn ends Then heartbeats stop", () => {
  // Given
  const fake = host();
  const plugin = loadPi(fake);
  const handlers = new Map();
  plugin({ on: (name, fn) => handlers.set(name, fn), events: { on() {} } });
  handlers.get("session_start")({}, piContext);
  handlers.get("agent_start")({}, piContext);
  fake.events.length = 0;

  // When
  fake.clock.advance(2 * 60 * 1000);
  fake.tick();
  const early = fake.events.filter((event) => event.event === "heartbeat").length;
  fake.clock.advance(60 * 1000);
  fake.tick();
  const due = fake.events.filter((event) => event.event === "heartbeat").length;
  handlers.get("agent_end")({ messages: [] }, piContext);
  fake.events.length = 0;
  fake.clock.advance(10 * 60 * 1000);
  fake.tick();
  const after = fake.events.filter((event) => event.event === "heartbeat").length;
  handlers.get("agent_start")({}, piContext);
  fake.events.length = 0;
  fake.clock.advance(3 * 60 * 1000);
  fake.tick();
  const next = fake.events.filter((event) => event.event === "heartbeat").length;

  // Then
  assert.deepEqual([early, due, after, next], [0, 1, 0, 1]);
});

test("Given a Pi session that shuts down When the extension loads again Then its handlers are registered", () => {
  // Given
  const fake = host();
  const plugin = loadPi(fake);
  const first = new Map();
  plugin({ on: (name, fn) => first.set(name, fn), events: { on() {} } });
  first.get("session_shutdown")({ reason: "new" }, piContext);

  // When
  const next = new Map();
  plugin({ on: (name, fn) => next.set(name, fn), events: { on() {} } });

  // Then
  assert.ok(next.has("agent_start"));
});

test("Given an OpenCode turn When three minutes pass and the turn ends Then heartbeats stop", () => {
  // Given
  const fake = host();
  let running = true;
  const sessions = {
    status: (id) => (id === "s1" && running ? "running" : "idle"),
    get: (id) => (id === "s1" ? { location: { directory: "/w" } } : undefined),
    root: (id) => id,
    family: () => ["s1"],
    permission: { list: () => [] },
    form: { list: () => [] },
  };
  const ui = { router: { current: () => ({ type: "session", sessionID: "s1" }) } };
  const ctx = { data: { session: sessions, listen: () => () => {} }, ui };
  const plugin = loadOpenCode(fake);
  const cleanup = plugin.setup(ctx);
  fake.tick();
  fake.events.length = 0;

  // When
  fake.clock.advance(2 * 60 * 1000);
  fake.tick();
  const early = fake.events.filter((event) => event.event === "heartbeat").length;
  fake.clock.advance(60 * 1000);
  fake.tick();
  const due = fake.events.filter((event) => event.event === "heartbeat").length;
  running = false;
  fake.clock.advance(500);
  fake.tick();
  fake.events.length = 0;
  fake.clock.advance(10 * 60 * 1000);
  fake.tick();
  const after = fake.events.filter((event) => event.event === "heartbeat").length;
  cleanup();

  // Then
  assert.deepEqual([early, due, after], [0, 1, 0]);
});
