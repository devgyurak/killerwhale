// Written by killerwhale. Reports what OpenCode is doing to killerwhale. Do not edit: it is replaced.
// It runs in the program of the terminal. The server is often shared by several terminals and knows none of them.
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";

const KW = "@CLI@";
// Permissions that OpenCode grants by itself are open for a moment as well.
const SETTLE = 500;
// While a turn runs, the report is repeated so a long turn does not go stale.
const HEARTBEAT = 3 * 60 * 1000;

export default {
  id: "killerwhale",
  setup(ctx) {
    const sessions = ctx.data?.session;
    if (!sessions || !ctx.data.listen || !ctx.ui?.router) return;
    const queue = [];
    let sending = false;
    // The conversation that this terminal shows, or showed last.
    let root;
    let runs = false;
    let asked;
    let lastAlive = 0;
    const kids = new Map();
    const outcomes = new Map();
    const firstSeen = new Map();

    // One at a time, so that events arrive in order.
    function next() {
      const event = queue.shift();
      sending = event !== undefined;
      if (!sending) return;
      let over = false;
      const done = () => { if (!over) { over = true; next(); } };
      try {
        const child = spawn(KW, ["hook", "opencode"], { stdio: ["pipe", "ignore", "ignore"] });
        child.on("error", done);
        child.on("close", done);
        child.stdin.on("error", () => {});
        child.stdin.end(JSON.stringify(event));
        child.unref();
      } catch { done(); }
    }

    function report(event, more = {}) {
      // What ends something is not left out as soon as the rest: nobody would tell it again.
      if (!existsSync(KW) || queue.length > (/_(stop|failure|end|use)$|^stop$/.test(event) ? 1000 : 100)) return;
      queue.push({ event, session_id: root, cwd: sessions.get(root)?.location?.directory, ...more });
      if (!sending) next();
    }

    const isRunning = (id) => sessions.status(id) === "running";
    const working = () => [...kids].map(([id, kid]) => ({ id, type: "subagent", status: "running", ...kid }));

    function show(id) {
      for (const kid of kids.keys()) report("subagent_stop", { agent_id: kid });
      kids.clear();
      firstSeen.clear();
      [root, runs, asked, lastAlive] = [id, false, undefined, 0];
      report("session_start");
    }

    function lookAtKids(family) {
      const start = (id) => {
        if (id === root || kids.has(id) || !family.includes(id) || !isRunning(id)) return;
        const kid = sessions.get(id);
        const about = { agent_type: kid?.agent, description: String(kid?.title ?? "").slice(0, 200) };
        kids.set(id, about);
        // The one that has started it must be known first.
        if (kid?.parentID) start(kid.parentID);
        report("subagent_start", { session_id: kid?.parentID ?? root, agent_id: id, ...about });
      };
      family.forEach(start);
      for (const id of [...kids.keys()].filter((id) => !isRunning(id))) {
        kids.delete(id);
        report("subagent_stop", { agent_id: id, background_tasks: working() });
      }
    }

    // What waits for the user, in the conversation or below it.
    function question(family) {
      const now = Date.now();
      const open = new Set();
      let found;
      for (const id of family.filter(isRunning)) {
        const agent = id === root ? {} : { agent_id: id };
        for (const { id: key } of sessions.permission?.list(id) ?? []) {
          open.add(key);
          if (!firstSeen.has(key)) firstSeen.set(key, now);
          if (now - firstSeen.get(key) >= SETTLE) found ??= { key, begin: "permission_request", end: "post_tool_use", agent };
        }
        for (const { id: key } of sessions.form?.list(id) ?? []) found ??= { key, begin: "ui_prompt_start", end: "ui_prompt_end", agent };
      }
      for (const key of firstSeen.keys()) if (!open.has(key)) firstSeen.delete(key);
      return found;
    }

    function look() {
      const route = ctx.ui.router.current();
      const shown = route?.type === "session" && sessions.get(route.sessionID) ? sessions.root(route.sessionID) : root;
      if (shown === undefined) return;
      if (shown !== root) show(shown);
      const family = [...new Set([root, ...(sessions.family(root) ?? [])])];
      if (!runs && isRunning(root)) {
        outcomes.delete(root);
        lastAlive = Date.now();
        report("agent_start");
      }
      if (runs && isRunning(root) && Date.now() - lastAlive >= HEARTBEAT) {
        lastAlive = Date.now();
        report("heartbeat");
      }
      lookAtKids(family);
      const asks = question(family);
      if (asks?.key !== asked?.key) {
        if (asked) report(asked.end, asked.agent);
        if (asks) report(asks.begin, asks.agent);
        asked = asks;
      }
      if (runs && !isRunning(root)) {
        const outcome = outcomes.get(root);
        report(outcome === "failed" ? "stop_failure" : "stop", { interrupted: outcome === "interrupted", background_tasks: working() });
      }
      runs = isRunning(root);
    }

    const guarded = (work) => (...given) => { try { work(...given); } catch { /* never in the way of the agent */ } };
    const stop = ctx.data.listen(guarded(({ details }) => {
      const { type, data } = details;
      const ended = /^session\.execution\.(succeeded|failed|interrupted)$/.exec(type)?.[1];
      if (ended) {
        if (outcomes.size > 100) outcomes.clear();
        outcomes.set(data.sessionID, ended);
      }
      look();
      if (type === "session.inbox.enqueued" && data.sessionID === root && data.item?.type === "user") {
        report("user_prompt_submit", { prompt: String(data.item.payload?.text ?? "").slice(0, 4000) });
      }
    }));
    // Changing to another conversation is no event, and a permission needs a second look.
    const timer = setInterval(guarded(look), SETTLE);
    timer.unref?.();
    return () => { clearInterval(timer); stop?.(); };
  },
};
