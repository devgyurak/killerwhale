// Plays the agents of the demo. They go on whether the window is open or not, as they do in the program.
type State = "working" | "needs" | "done" | "idle";
/** How a line of a terminal looks. `out` is what came of the call above it, `add` and `del` are changed lines. */
type Kind = "where" | "cmd" | "you" | "say" | "run" | "out" | "add" | "del" | "plain" | "yes" | "no";
type Line = [kind: Kind, text: string];

interface Agent {
  id: string;
  kind: string;
  title: string;
  tree: string;
  state: State;
  since: number;
  /** When its last turn has ended. It is news as long as nothing has begun since. */
  ended?: number;
  started: number;
  /** Since when it was in which state, for the line below its row. */
  history: [at: number, state: State][];
  lines: Line[];
  next: Line[];
}
interface Tree {
  path: string;
  /** `agent:<id>`, `shell:<number>`, `dev`, or one of the views. */
  tabs: string[];
  front: string;
}
interface Note {
  row: HTMLElement;
  text: string;
}

const one = <E extends HTMLElement>(selector: string) => document.querySelector<E>(selector)!;
const all = (selector: string) => [...document.querySelectorAll<HTMLElement>(selector)];
const make = (tag: string, className = "", ...content: (Node | string)[]) => {
  const element = document.createElement(tag);
  element.className = className;
  element.append(...content);
  return element;
};

const LOGIN: Line[] = [
  ["run", "Read(packages/web/login.ts)"],
  ["out", "Read 9 lines"],
  ["say", "The redirect takes any address. A link could send people to another site."],
  ["run", "Update(packages/web/login.ts)"],
  ["out", "Added 6 lines, removed 1 line"],
  ["del", "7 -     return wanted ?? \"/\";"],
  ["add", "7 +     // Never to another site."],
  ["add", "8 +     return wanted?.startsWith(\"/\") ? wanted : \"/\";"],
  ["run", "Write(packages/web/login.test.ts)"],
  ["out", "Wrote 6 lines"],
  ["run", "Bash(npm test -- login)"],
  ["out", "6 passed"],
  ["say", "Now the other places that ask where to go."],
  ["run", "Search(pattern: \"redirect(\")"],
  ["out", "Found 4 files"],
  ["run", "Read(packages/web/router.ts)"],
  ["out", "Read 212 lines"],
  ["say", "The router asks Login as well, so there is nothing to change."],
  ["run", "Bash(npm test)"],
  ["out", "41 passed"],
  ["say", "Two slashes at the start lead to another site, too. I look at that next."],
];
const LOGIN_FILE = "packages/web/login.ts";
const port = (payments: string): Line[] => [
  ["run", "Edited apps/web/checkout.ts (+2 -1)"],
  ["add", `2 + import { charge } from "${payments}";`],
  ["del", "5 -   return legacy.pay(cart.total);"],
  ["add", "5 +   return charge(cart.total);"],
  ["run", "Ran npm test -- checkout"],
  ["out", "12 passed"],
  ["run", `Edited ${LOGIN_FILE} (+1 -0)`],
  ["add", "7 +     if (this.session.cart) return \"/checkout\";"],
  ["say", "The checkout is ported."],
];
const PAYMENTS = { yes: "@shop/payments", no: "../payments/charge" };
const ALLOWED: Line[] = [["run", "Ran npm install @shop/payments"], ["out", "added 1 package"], ...port(PAYMENTS.yes)];
const DENIED: Line[] = [["say", "Without the package, then. I use what is there."], ...port(PAYMENTS.no)];
const DEV: Line[] = [
  ["where", "~/shop-fix-login fix-login"],
  ["cmd", "npm run dev"],
  ["plain", ""],
  ["plain", "> shop@2.4.0 dev"],
  ["plain", "> vite --port $KILLERWHALE_PORT"],
  ["plain", ""],
  ["plain", "  VITE  ready in 312 ms"],
  ["plain", ""],
  ["plain", "  ➜  Local:   http://localhost:41010/"],
];

const MINUTE = 60_000;
/** The height of a line of the terminal. */
const ROW = 17;
const now = Date.now();
const begin = (path: string, branch: string, command: string): Line[] => [["where", `${path} ${branch}`], ["cmd", command], ["plain", ""]];
const agents: Record<string, Agent> = {
  login: {
    id: "login", kind: "claude", title: "Fix the login redirect", tree: "shop/fix-login", state: "working",
    since: now - 10.2 * MINUTE, started: now - 10.2 * MINUTE, history: [[now - 10.2 * MINUTE, "working"]],
    lines: [...begin("~/shop-fix-login/packages/web", "fix-login", "claude"), ["you", "Fix the login redirect"], ...LOGIN.slice(0, 12)],
    next: LOGIN.slice(12),
  },
  checkout: {
    id: "checkout", kind: "codex", title: "Port the checkout", tree: "shop/checkout", state: "needs",
    since: now - 0.8 * MINUTE, started: now - 7.4 * MINUTE, history: [[now - 7.4 * MINUTE, "working"], [now - 0.8 * MINUTE, "needs"]],
    lines: [...begin("~/shop-checkout", "checkout", "codex"), ["you", "Port the checkout"], ["run", "Read apps/legacy/checkout.js"], ["out", "318 lines"], ["say", "It needs the package for payments."]],
    next: [],
  },
  notes: {
    id: "notes", kind: "claude", title: "Sort the notes", tree: "notes/main", state: "done",
    since: now - 2.1 * MINUTE, ended: now - 2.1 * MINUTE, started: now - 9 * MINUTE, history: [[now - 9 * MINUTE, "working"], [now - 2.1 * MINUTE, "done"]],
    lines: [...begin("~/notes", "main", "claude"), ["you", "Sort the notes by date, and commit"], ["run", "Bash(git mv …)"], ["out", "14 files"], ["say", "All 14 notes are sorted and committed."]],
    next: [],
  },
};
const trees: Record<string, Tree> = {
  "shop/main": { path: "/code/shop", tabs: ["shell:1"], front: "shell:1" },
  "shop/fix-login": { path: "/code/shop-fix-login", tabs: ["agent:login", "dev"], front: "agent:login" },
  "shop/checkout": { path: "/code/shop-checkout", tabs: ["agent:checkout"], front: "agent:checkout" },
  "notes/main": { path: "/code/notes", tabs: ["agent:notes"], front: "agent:notes" },
};
const VIEWS: Record<string, string> = { agents: "Agents", changes: "Changes", merges: "Merge order", worktrees: "All changes" };
/** There is no more room for them below the window. */
const MOST_STARTED = 2;

let chosen = "shop/fix-login";
let showsClasses = false;
/** Worktrees whose open review was jumped to a file and shows lines until a switch is used. */
const reviewPreview = new Set<string>();
let watch = "tell";
let zoom = 100;
/** Whether the agents know that they are in each other's way. */
let isTold = false;
let shells = 1;
let started = 0;
let closedAt = 0;
let linesWhileClosed = 0;
/** When the window was closed and opened the last time, as long as somebody wants to hear about it. */
let absence: { from: number; to: number } | undefined;
/** Since when the two worktrees conflict, until that is looked at. */
let clashedAt = 0;
let hasSeenClash = false;
let returnedAt = 0;
/** News of agents that was looked at, by the agent and when it began. */
const looked = new Set<string>();
const isNews = (agent: Agent, state: "needs" | "done") => (state === "needs" ? agent.state === state : agent.ended === agent.since);
const newsOf = (agent: Agent) => `${agent.id} ${agent.since}`;
/** The one worktree whose changes are shown, or all of them. */
let isolatedLayer: string | null = null;
let notes: Note[] = [];
/** The files that Codex has edited. */
const edited = new Set<string>();

const stage = one("[data-stage]");
const shell = one(".window");
const screen = one("[data-screen]");
const words = stage.dataset as Record<string, string>;

const nameOf = (tree: string) => tree.slice(tree.indexOf("/") + 1);
const projectOf = (tree: string) => tree.slice(0, tree.indexOf("/"));
const agentOf = (tab: string): Agent | undefined => (tab.startsWith("agent:") ? agents[tab.slice(6)] : undefined);
const inFront = () => agentOf(trees[chosen].front);
const own = (tree: string) => Object.values(agents).filter((agent) => agent.tree === tree);
/** The files of the worktree of fix-login are changed from the start, those of checkout once Codex gets there. */
const isChanged = (tree: string, path: string) => tree === "shop/fix-login" || [...edited].some((file) => file.startsWith(path));
const iconOf = (kind: string, size = 13) => {
  const icon = one(`[data-kind="${kind}"] .icon`).cloneNode(true) as HTMLElement;
  icon.querySelector("svg")!.setAttribute("width", String(size));
  icon.querySelector("svg")!.setAttribute("height", String(size));
  return icon;
};

function lineOf([kind, text]: Line) {
  const line = make("div", `line ${kind}`);
  if (kind === "where") {
    const at = text.lastIndexOf(" ");
    line.append(text.slice(0, at + 1), make("i", "", text.slice(at + 1)));
  } else if (kind === "run") {
    const at = text.search(/[ (]/);
    line.append(make("b", "", text.slice(0, at)), text.slice(at));
  } else {
    line.append(text);
  }
  return line;
}

function clock(agent: Agent) {
  const seconds = Math.floor((Date.now() - agent.since) / 1000);
  return `${Math.floor(seconds / 60)}m ${String(seconds % 60).padStart(2, "0")}s`;
}
function short(since: number) {
  const minutes = Math.floor((Date.now() - since) / MINUTE);
  return minutes ? `${minutes}m` : "now";
}

/** The last half hour: grey is work, orange is waiting for the user. */
function strip(agent: Agent) {
  const colors = { working: "color-mix(in srgb, var(--faint) 55%, transparent)", needs: "var(--signal)", done: "var(--line)", idle: "var(--line)" };
  const place = (at: number) => `${Math.max(0, 100 - ((Date.now() - at) / (30 * MINUTE)) * 100).toFixed(1)}%`;
  const parts = agent.history.flatMap(([at, state], nth) => {
    const end = agent.history[nth + 1]?.[0] ?? Date.now();
    return [`${colors[state]} ${place(at)}`, `${colors[state]} ${place(end)}`];
  });
  return `linear-gradient(90deg, transparent ${place(agent.history[0][0])}, ${parts.join(", ")})`;
}

let drawn = "";
/** Only when they are others than before, so that a click or the keyboard never loses what it is on. */
function drawTabs() {
  const tree = trees[chosen];
  const key = [chosen, ...tree.tabs, tree.front].join(" ");
  if (key === drawn) return;
  drawn = key;
  const list = one("[data-tabs]");
  const hadFocus = list.contains(document.activeElement);
  const cross = one<HTMLTemplateElement>("[data-x]").content;
  list.replaceChildren(
    ...tree.tabs.map((tab) => {
      const agent = agentOf(tab);
      const title = agent?.title ?? VIEWS[tab] ?? (tab === "dev" ? "npm run dev" : "zsh");
      const select = make("button", "", ...(agent ? [make("span", "mark"), iconOf(agent.kind)] : []), make("span", "", title));
      select.setAttribute("aria-pressed", String(tab === tree.front));
      select.addEventListener("click", () => front(tab));
      // Closing the terminal of something that runs ends it. That is left out here.
      const canClose = !agent && tab !== "dev" && tree.tabs.length > 1;
      const close = make(canClose ? "button" : "span", "x", cross.cloneNode(true));
      if (canClose) {
        close.setAttribute("aria-label", `Close ${title}`);
        close.addEventListener("click", () => closeTab(tab));
      } else {
        close.dataset.app = "";
        close.ariaHidden = "true";
      }
      const element = make("div", tab === tree.front ? "tab is-front" : "tab", select, close);
      if (agent) element.dataset.tabOf = agent.id;
      return element;
    }),
  );
  if (hadFocus) list.querySelector<HTMLElement>(".is-front button")?.focus({ preventScroll: true });
  // Only sideways, and only the list: scrollIntoView would move the page as well, already when it opens.
  const shown = list.querySelector(".is-front")?.getBoundingClientRect();
  const room = list.getBoundingClientRect();
  if (shown) list.scrollLeft += Math.min(0, shown.left - room.left) || Math.max(0, shown.right - room.right);
}

function drawTerminal() {
  const tab = trees[chosen].front;
  const agent = agentOf(tab);
  const folder = trees[chosen].path.replace("/code", "~");
  const lines: Line[] = agent ? agent.lines : tab === "dev" ? DEV : [["where", `${folder} ${nameOf(chosen)}`]];
  // Who has scrolled up stays there.
  const isAtEnd = screen.dataset.of !== `${chosen} ${tab}` || screen.scrollHeight - screen.scrollTop - screen.clientHeight < 20;
  const before = screen.scrollTop;
  screen.dataset.of = `${chosen} ${tab}`;
  screen.dataset.cli = agent?.kind ?? "";
  screen.replaceChildren(...lines.map(lineOf));

  const entry = one("[data-entry]");
  const cursor = make("span", "cursor");
  one("[data-ask]").hidden = agent?.state !== "needs";
  if (!agent) entry.replaceChildren(make("div", "", tab === "dev" ? "" : "$ ", cursor));
  else if (agent.state === "needs") entry.replaceChildren();
  else {
    const isCodex = agent.kind === "codex";
    const spin = make("div", "spin", isCodex ? "• Working " : "✻ Working… ", make("small", "", "(", make("span", "since", clock(agent)), " · esc to interrupt)"));
    const box = make("div", "box", isCodex ? "› " : "> ", cursor);
    entry.replaceChildren(...(agent.state === "working" ? [spin] : []), box, make("div", "low", "? for shortcuts"));
  }
  // Whole rows, as in a terminal.
  const room = screen.parentElement!.clientHeight - 12 - entry.offsetHeight - one("[data-ask]").offsetHeight;
  screen.style.maxHeight = `${Math.max(1, Math.floor(room / ROW)) * ROW}px`;
  screen.scrollTop = isAtEnd ? screen.scrollHeight : before;
}

function show() {
  const tree = trees[chosen];
  const project = projectOf(chosen);
  drawTabs();
  for (const agent of Object.values(agents)) {
    for (const element of all(`[data-agent="${agent.id}"], [data-node="${agent.id}"], [data-keeps="${agent.id}"], [data-tab-of="${agent.id}"]`)) {
      element.dataset.state = agent.state;
    }
    one(`[data-agent="${agent.id}"] .time`).textContent = agent.state === "needs" ? "permission" : short(agent.since);
    one(`[data-agent="${agent.id}"] .strip`).style.background = strip(agent);
    one(`[data-node="${agent.id}"] .up`).textContent = `up ${short(agent.started).replace("now", "0m")}`;
  }
  one("[data-project]").textContent = project;
  one("[data-workspace]").textContent = nameOf(chosen);
  one("[data-path]").textContent = tree.path;
  one("[data-branch]").textContent = nameOf(chosen);
  for (const button of all("[data-tree]")) button.setAttribute("aria-pressed", String(button.dataset.tree === chosen));
  // What a closed project hides must still be seen.
  for (const element of all(".projects > .project")) {
    const states = Object.values(agents).filter((agent) => projectOf(agent.tree) === element.dataset.in).map((agent) => agent.state);
    element.querySelector<HTMLElement>(".name")!.dataset.state = (["needs", "working", "done", "idle"] as const).find((state) => states.includes(state));
  }

  const pane = VIEWS[tree.front] ? tree.front : "terminal";
  for (const element of all("[data-pane]")) element.hidden = element.dataset.pane !== pane;
  for (const button of all(".views [data-view]")) {
    button.setAttribute("aria-pressed", String(button.dataset.view === tree.front));
  }
  for (const element of all("[data-graph] [data-in]")) element.toggleAttribute("hidden", element.dataset.in !== project);

  showChanges();
  showMerges(project);
  showWorktrees(project);
  showNews();
  showStatus();
}

/** What has happened and was not looked at, what needs the user first. The words of crates/kw-core/src/absence.rs. */
interface News { state: "needs" | "failed" | "done"; text: string; tree: string; at: number; go: () => void; see: () => void }
function news(): News[] {
  if (!absence) return [];
  const { to } = absence;
  const told = (state: "needs" | "done") => Object.values(agents).filter((agent) => isNews(agent, state) && agent.since <= to && !looked.has(newsOf(agent)));
  const about = (state: "needs" | "done", says: string) => told(state).map((agent) => ({ state, text: `${label(agent)} ${says}`, tree: agent.tree, at: agent.since, go: () => choose(agent.id), see: () => look(agent) }));
  const isClash = clashedAt && clashedAt <= to && watch !== "off";
  const clash: News[] = isClash ? [{ state: "failed", text: "New conflict with checkout", tree: "shop/fix-login", at: clashedAt, go: () => openTree("shop/fix-login", "merges"), see: seeClash }] : [];
  return [...about("needs", "asks for permission"), ...clash, ...about("done", "is done").sort((one, other) => other.at - one.at)];
}
const signOf = (state: News["state"]) => (state === "failed" ? one<HTMLTemplateElement>("[data-x]").content.firstElementChild!.cloneNode(true) : make("span", "mark"));
/** Looked at, so there is nothing new about it any more. */
function look(agent: Agent) {
  looked.add(newsOf(agent));
  if (agent.state === "done") agent.state = "idle";
}
function seeClash() {
  if (clashedAt) [clashedAt, hasSeenClash] = [0, true];
}
const awayFor = () => {
  const minutes = absence ? Math.floor((absence.to - absence.from) / MINUTE) : 0;
  return minutes ? `${minutes} minute${minutes === 1 ? "" : "s"}` : "less than a minute";
};
function showNews() {
  const events = news();
  const line = one("[data-news]");
  line.hidden = !events.length;
  shell.classList.toggle("has-news", events.length > 0);
  if (!events.length) return;
  const count = (state: News["state"]) => events.filter((event) => event.state === state).length;
  const [needs, failed, done] = [count("needs"), count("failed"), count("done")];
  const parts = [`Away for ${awayFor()}`, needs && `${needs} ${needs === 1 ? "waits" : "wait"} for you`, failed && `${failed} new conflict`, done && `${done} done`];
  one("[data-tell]").dataset.state = events[0].state;
  one("[data-tell]").firstElementChild!.replaceWith(signOf(events[0].state));
  one("[data-sums]").textContent = parts.filter(Boolean).join(" · ");
}

function showWorktrees(project: string) {
  const hasShop = project === "shop";
  const isShown = (share: HTMLElement) => hasShop && isChanged(share.dataset.share!, share.dataset.path!);
  const shares = all("[data-share]");
  const changed = shares.filter(isShown);
  if (isolatedLayer !== null && !changed.some((share) => share.dataset.share === isolatedLayer)) isolatedLayer = null;
  for (const share of shares) share.hidden = !changed.includes(share) || (isolatedLayer !== null && share.dataset.share !== isolatedLayer);
  for (const group of all("[data-shared]")) {
    const own = [...group.querySelectorAll<HTMLElement>("[data-share]")];
    const changedHere = own.filter(isShown).length;
    const seen = own.filter((share) => !share.hidden).length;
    group.hidden = !seen;
    group.querySelector("[data-both]")?.toggleAttribute("hidden", changedHere < 2);
  }
  for (const layer of all("[data-layer]")) {
    const count = changed.filter((share) => share.dataset.share === layer.dataset.layer).length;
    layer.hidden = !count;
    layer.querySelector("small")!.textContent = String(count);
    layer.setAttribute("aria-pressed", String(isolatedLayer === null || isolatedLayer === layer.dataset.layer));
  }
  for (const sheet of all("[data-worktree-sheet]")) sheet.hidden = (sheet.dataset.worktreeSheet === "classes") !== showsClasses;
  const rows = all("[data-all-by]");
  const classTrees = [...new Set(rows.map((row) => row.dataset.allBy!).filter((tree) => hasShop && isChanged(tree, LOGIN_FILE)))];
  const shownClassTrees = isolatedLayer === null ? classTrees : classTrees.filter((tree) => tree === isolatedLayer);
  one("[data-all-diagram]").hidden = shownClassTrees.length === 0;
  one("[data-all-empty]").hidden = shownClassTrees.length > 0;
  for (const row of rows) row.hidden = !shownClassTrees.includes(row.dataset.allBy!);
  const allBy = one("[data-all-names]");
  allBy.textContent = shownClassTrees.map(nameOf).join(" · ");
  one("[data-unshared]").hidden = shares.some((share) => !share.hidden);
  one("[data-unshared]").textContent = shares.some(isShown) ? "All changes are hidden." : "No worktree has changed anything since it left origin/main.";
}

function showChanges() {
  const files = all("[data-file]").filter((file) => file.dataset.of === chosen && isChanged(chosen, file.dataset.file!));
  for (const file of all("[data-file]")) file.hidden = !files.includes(file);
  for (const entry of all("[data-entry-of]")) entry.hidden = !files.some((file) => file.dataset.of === entry.dataset.entryOf && file.dataset.file === entry.dataset.entryFile);
  const sum = (key: string) => files.reduce((total, file) => total + Number(file.dataset[key]), 0);
  const classes = files.some((file) => file.dataset.file === LOGIN_FILE) ? 1 : 0;
  const reviewShowsClasses = showsClasses && !reviewPreview.has(chosen);
  one("[data-sum]").replaceChildren(
    ...(reviewShowsClasses
      ? [classes === 1 ? "1 class changed" : "0 classes changed"]
      : [files.length === 1 ? "1 file" : `${files.length} files`, ...(files.length ? [make("ins", "", `+${sum("added")}`), make("del", "", `−${sum("removed")}`)] : [])]),
  );
  for (const button of all("[data-shows]")) {
    const inReview = button.closest('[data-pane="changes"]') !== null;
    const shown = inReview ? reviewShowsClasses : showsClasses;
    button.setAttribute("aria-pressed", String((button.dataset.shows === "classes") === shown));
  }
  for (const sheet of all("[data-sheet]")) sheet.hidden = (sheet.dataset.sheet === "classes") !== reviewShowsClasses;
  one(".lines-only").hidden = reviewShowsClasses;
  one(".classes-only").hidden = !reviewShowsClasses;
  one("[data-zoombar]").hidden = !reviewShowsClasses;
  one('[data-empty="lines"]').hidden = files.length > 0;
  one('[data-empty="classes"]').hidden = classes > 0;
  one("[data-diagram]").hidden = classes === 0;
  one("[data-leave]").hidden = chosen !== "shop/fix-login";
  one("[data-foldall]").textContent = files.length && files.every((file) => heading(file).ariaExpanded === "false") ? "Unfold all" : "Fold all";
  one("[data-area] span").textContent = String(files.length);
  one("[data-area]").hidden = !files.length;
  one("[data-nothing]").hidden = files.length > 0;

  const here = notes.filter((note) => note.row.closest<HTMLElement>("[data-file]")!.dataset.of === chosen);
  const [agent] = own(chosen);
  one("[data-shelf]").hidden = reviewShowsClasses || !here.length || !agent;
  if (!here.length || !agent) return;
  one("[data-count]").textContent = here.length === 1 ? "1 note" : `${here.length} notes`;
  one("[data-send]").textContent = `Send to ${label(agent)} · ${agent.title}`;
}

function showMerges(project: string) {
  const isClash = isChanged("shop/checkout", LOGIN_FILE);
  const hasWork = (tree: string) => project === "shop" && isChanged(tree, tree === "shop/checkout" ? "apps/web/checkout.ts" : "");
  for (const line of all("[data-clash]")) line.hidden = !isClash || watch === "off";
  for (const button of all("[data-watch]")) button.setAttribute("aria-pressed", String(button.dataset.watch === watch));
  for (const step of all("[data-step]")) {
    const tree = `shop/${step.dataset.step}`;
    step.hidden = !hasWork(tree);
    const count = all(`[data-file][data-of="${tree}"]`).filter((file) => isChanged(tree, file.dataset.file!)).length;
    const isBusy = own(tree).some((agent) => agent.state === "working" || agent.state === "needs");
    step.querySelector("[data-missing]")!.textContent = [count === 1 ? "1 file" : `${count} files`, ...(isBusy ? ["an agent may be at work in it"] : []), "not everything is committed"].join(", ");
  }
  one("[data-fight]").hidden = !isClash;
  const isBusy = agents.checkout.state === "working";
  one("[data-later]").hidden = !isBusy;
  one("[data-solve]").hidden = isBusy;
  one("[data-none]").hidden = project === "shop";
}

function showStatus() {
  const counts = { needs: "permission", done: "done", working: "working" };
  const status = one("[data-status]");
  for (const [state, word] of Object.entries(counts)) {
    const count = Object.values(agents).filter((agent) => agent.state === state).length;
    let entry = status.querySelector<HTMLElement>(`[data-state="${state}"]`);
    if (!entry) {
      entry = make("button", "", make("span", "mark"), make("span", "word"));
      entry.dataset.state = state;
      entry.title = "Go to the next one";
      entry.addEventListener("click", () => {
        const next = Object.values(agents).filter((agent) => agent.state === state);
        const at = next.findIndex((agent) => agent === inFront());
        if (next.length) choose(next[(at + 1) % next.length].id);
      });
      status.append(entry);
    }
    entry.hidden = !count;
    entry.querySelector(".word")!.textContent = `${count} ${word}`;
  }
}

function fill() {
  drawTerminal();
  for (const agent of Object.values(agents)) {
    const tail = one(`[data-keeps="${agent.id}"] .tail`);
    tail.dataset.cli = agent.kind;
    tail.replaceChildren(...agent.lines.slice(-16).map(lineOf));
    tail.scrollTop = tail.scrollHeight;
  }
}
function draw() {
  // Asked before anything is hidden: the browser takes the keyboard from what is hidden as soon as something is measured.
  const focused = document.activeElement;
  show();
  fill();
  if (focused && shell.contains(focused) && !focused.checkVisibility()) focusTab();
}
function focusTab() {
  one("[data-tabs] .is-front button").focus({ preventScroll: true });
}

function add(agent: Agent, line: Line) {
  agent.lines.push(line);
  if (line[0] === "run" && line[1].startsWith("Edited ")) edited.add(line[1].split(" ")[1]);
  if (!clashedAt && edited.has(LOGIN_FILE) && !hasSeenClash) clashedAt = Date.now();
  if (agent.lines.length > 80) agent.lines.shift();
  if (closedAt) linesWhileClosed++;
}

function become(agent: Agent, state: State) {
  agent.state = state;
  agent.since = Date.now();
  agent.history.push([agent.since, state]);
}

function label(agent: Agent) {
  return one(`[data-kind="${agent.kind}"]`).dataset.name!;
}

/** Goes to a tab of the worktree. Views are opened beside the one in front when they are not there yet. */
function front(tab: string) {
  const tree = trees[chosen];
  if (!tree.tabs.includes(tab)) tree.tabs.splice(tree.tabs.indexOf(tree.front) + 1, 0, tab);
  tree.front = tab;
  const agent = agentOf(tab);
  if (agent?.state === "done") agent.state = "idle";
  draw();
}
/** Only this looks at what has happened there during an absence. Another tab of the same worktree does not. */
function openTree(tree: string, tab = trees[tree].front) {
  if (projectOf(tree) !== projectOf(chosen)) isolatedLayer = null;
  chosen = tree;
  seeWorktree();
  front(tab);
}
/** Looks at all news of the worktree on the screen from after that time, also of agents behind the tab in front. */
function seeWorktree(after = 0) {
  for (const agent of Object.values(agents)) if (agent.tree === chosen && agent.since > after && (isNews(agent, "done") || isNews(agent, "needs"))) looked.add(newsOf(agent));
  if (chosen === "shop/fix-login" && clashedAt > after) seeClash();
}
// What happens on the screen was looked at with the next touch. That of an absence stays until its worktree is opened.
for (const touch of ["click", "keydown", "wheel", "touchmove"]) shell.addEventListener(touch, () => seeWorktree(returnedAt), { capture: true, passive: true });
function closeTab(tab: string) {
  const tree = trees[chosen];
  const at = tree.tabs.indexOf(tab);
  tree.tabs.splice(at, 1);
  if (tab === "changes") reviewPreview.delete(chosen);
  if (tree.front === tab) tree.front = tree.tabs[Math.max(0, at - 1)];
  front(tree.front);
}
function choose(id: string) {
  openTree(agents[id].tree, `agent:${id}`);
}

/** What an agent is told about a conflict, as a prompt. The words of tidings() in crates/kw-core/src/radar.rs. */
const tidings = (other: string): Line => ["you", `[killerwhale] 1 file of this worktree would conflict with the work in the worktree "${other}". \`kw conflicts\` shows which. This is only for you to know: keep changes there small, tell the user about it at the end, and do not merge or undo anything because of it.`];

setInterval(() => {
  for (const agent of Object.values(agents)) {
    if (agent.state !== "working") continue;
    const line = agent.next.shift();
    if (line) add(agent, line);
    if (!isTold && watch === "tell" && isChanged("shop/checkout", LOGIN_FILE)) {
      isTold = true;
      add(agents.login, tidings("checkout"));
      add(agents.checkout, tidings("fix-login"));
    }
    if (agent.next.length) continue;
    if (agent.id === "login") agent.next = [...LOGIN];
    else {
      become(agent, !closedAt && inFront() === agent ? "idle" : "done");
      agent.ended = agent.since;
    }
  }
  draw();
}, 1500);

setInterval(() => {
  for (const agent of Object.values(agents)) {
    one(`[data-keeps="${agent.id}"] .clock`).textContent = agent.state === "needs" ? words.sayWaits : clock(agent);
  }
  const agent = inFront();
  const since = document.querySelector("[data-entry] .since");
  if (agent && since) since.textContent = clock(agent);
  if (closedAt) one("[data-away]").textContent = words.sayAway.replace("{s}", String(Math.floor((Date.now() - closedAt) / 1000)));
}, 250);

// The window goes under, and comes up again.
function close() {
  if (closedAt) return;
  closedAt = Date.now();
  linesWhileClosed = 0;
  endDialog();
  endList();
  stage.classList.add("is-closed");
  shell.inert = true;
  one("[data-away]").textContent = words.sayAway.replace("{s}", "0");
  one("[data-said]").textContent = "";
  stage.dispatchEvent(new Event("dive"));
  one("[data-open]").focus({ preventScroll: true });
}
function open() {
  if (!closedAt) return;
  const seconds = Math.floor((Date.now() - closedAt) / 1000);
  returnedAt = Date.now();
  absence = { from: closedAt, to: returnedAt };
  closedAt = 0;
  stage.classList.remove("is-closed");
  shell.inert = false;
  one("[data-said]").textContent = words.sayBack.replace("{s}", String(seconds)).replace("{n}", String(linesWhileClosed));
  show();
  stage.dispatchEvent(new Event("surface"));
  one("[data-shut]").focus({ preventScroll: true });
}
for (const button of all("[data-close], [data-shut]")) button.addEventListener("click", close);
one("[data-open]").addEventListener("click", open);
// What is below the window begins where the window ends, however many lines the text above it has.
new ResizeObserver(([entry]) => stage.style.setProperty("--hint", `${Math.ceil(entry.borderBoxSize[0].blockSize)}px`)).observe(one("[data-shut]").parentElement!);

// Title bar, sidebar, and tabs
const flip = (button: HTMLElement, name = "aria-pressed") => {
  const isOn = button.getAttribute(name) !== "true";
  button.setAttribute(name, String(isOn));
  return isOn;
};
one("[data-sidebar]").addEventListener("click", (event) => shell.classList.toggle("has-no-sidebar", !flip(event.currentTarget as HTMLElement)));
one("[data-panel]").addEventListener("click", (event) => (one("[data-side]").hidden = !flip(event.currentTarget as HTMLElement)));
for (const button of all("[data-fold]")) button.addEventListener("click", () => flip(button, "aria-expanded"));
one(".projects").addEventListener("click", (event) => {
  const row = (event.target as Element).closest<HTMLElement>("[data-agent], [data-tree]");
  if (row?.dataset.agent) choose(row.dataset.agent);
  if (row?.dataset.tree) openTree(row.dataset.tree);
});
for (const button of all("[data-goes]")) button.addEventListener("click", () => openTree(button.dataset.goes!));
for (const button of all("[data-view], [data-entry-of]")) {
  button.addEventListener("click", () => {
    const view = button.dataset.view ?? "changes";
    if (button.dataset.entryFile) reviewPreview.add(chosen);
    front(view);
    if (button.dataset.entryFile) showFile(button.dataset.entryFile);
  });
}
function showFile(path: string, line?: number) {
  const file = one(`[data-file="${path}"][data-of="${chosen}"]`);
  heading(file).ariaExpanded = "true";
  show();
  const sheet = file.parentElement!;
  const target = line === undefined ? file : file.querySelector<HTMLElement>(`[data-line="${line}"]`) ?? file;
  sheet.scrollTop += target.getBoundingClientRect().top - sheet.getBoundingClientRect().top;
}
// All changes: a name shows only its worktree, a second click shows all, and a line goes to where it was changed.
for (const layer of all("[data-layer]")) {
  layer.addEventListener("click", () => {
    isolatedLayer = isolatedLayer === layer.dataset.layer ? null : layer.dataset.layer!;
    show();
  });
}
for (const share of all("[data-share]")) {
  share.addEventListener("click", () => {
    openTree(share.dataset.share!, "changes");
    reviewPreview.add(chosen);
    showFile(share.dataset.path!);
    focusTab();
  });
}
for (const member of all("[data-all-open]")) {
  member.addEventListener("click", () => {
    openTree(member.dataset.allOpen!, "changes");
    reviewPreview.add(chosen);
    showFile(member.dataset.allPath!, Number(member.dataset.allLine));
    focusTab();
  });
}
one("[data-graph]").addEventListener("click", (event) => {
  const node = (event.target as Element).closest<HTMLElement>("[data-node]");
  if (node) choose(node.dataset.node!);
});
one("[data-new]").addEventListener("click", () => {
  shells++;
  front(`shell:${shells}`);
});
const AWAKE = [
  ["Awake with agents", "The computer does not fall asleep while an agent works."],
  ["Always awake", "The computer does not fall asleep while killerwhale runs."],
  ["Sleep allowed", "The computer may fall asleep while agents work."],
];
one("[data-awake]").addEventListener("click", (event) => {
  const button = event.currentTarget as HTMLElement;
  [button.textContent, button.title] = AWAKE[(AWAKE.findIndex(([text]) => text === button.textContent) + 1) % AWAKE.length];
});

// What only the program itself can do says so where it is clicked.
const only = one("[data-only]");
let hiding = 0;
shell.addEventListener("click", (event) => {
  if (!(event.target as Element).closest("[data-app]")) return;
  const box = shell.getBoundingClientRect();
  only.textContent = words.sayOnly;
  only.hidden = false;
  const half = only.offsetWidth / 2 + 8;
  const top = event.clientY - box.top;
  only.style.left = `${Math.min(Math.max(event.clientX - box.left, half), box.width - half)}px`;
  only.style.top = `${top > box.height - 50 ? top - 50 : top}px`;
  clearTimeout(hiding);
  hiding = window.setTimeout(() => (only.hidden = true), 1600);
});

// The answer to the question of Codex
for (const button of all("[data-answer]")) {
  button.addEventListener("click", () => {
    const agent = agents.checkout;
    const answer = button.dataset.answer as "yes" | "no";
    add(agent, [answer, `You ${answer === "yes" ? "approved codex" : "did not approve codex"} to run npm install @shop/payments`]);
    one("[data-payments]").textContent = `"${PAYMENTS[answer]}"`;
    agent.next = [...(answer === "yes" ? ALLOWED : DENIED)];
    become(agent, "working");
    draw();
    // The button is gone, and the keyboard must not be lost with it.
    focusTab();
  });
}

// Changes
const heading = (file: HTMLElement) => file.querySelector<HTMLElement>("[data-foldfile]")!;
for (const button of all("[data-shows]")) {
  button.addEventListener("click", () => {
    const shows = button.dataset.shows === "classes";
    const inReview = button.closest('[data-pane="changes"]') !== null;
    if (inReview) reviewPreview.delete(chosen);
    if (shows !== showsClasses) {
      showsClasses = shows;
      reviewPreview.clear();
    }
    show();
  });
}
for (const button of all("[data-foldfile]")) {
  button.addEventListener("click", () => {
    flip(button, "aria-expanded");
    show();
  });
}
one("[data-foldall]").addEventListener("click", (event) => {
  const isFolded = (event.currentTarget as HTMLElement).textContent === "Unfold all";
  for (const file of all("[data-file]:not([hidden])")) heading(file).ariaExpanded = String(isFolded);
  show();
});
one("[data-wrap]").addEventListener("click", (event) => one('[data-sheet="lines"]').classList.toggle("does-wrap", flip(event.currentTarget as HTMLElement)));
for (const button of all("[data-zoom]")) {
  button.addEventListener("click", () => {
    zoom = Math.min(150, Math.max(50, zoom + 10 * Number(button.dataset.zoom)));
    for (const sheet of all(".zoomed")) sheet.style.zoom = String(zoom / 100);
    for (const text of all("[data-percent]")) text.textContent = `${zoom}%`;
  });
}
for (const button of all("[data-watch]")) {
  button.addEventListener("click", () => {
    watch = button.dataset.watch!;
    show();
  });
}

// Notes on lines, as in the program: written, kept, and sent all at once
const placeOf = (row: HTMLElement) => `${row.closest<HTMLElement>("[data-file]")!.dataset.file!.split("/").pop()}:${row.dataset.line}`;
const small = (text: string, does: () => void) => {
  const button = make("button", "", text) as HTMLButtonElement;
  button.type = "button";
  button.addEventListener("click", does);
  return button;
};
let draft: { card: HTMLElement; row: HTMLElement; text: HTMLTextAreaElement; begun: string; old?: Note } | undefined;
function dropDraft() {
  draft?.card.remove();
  draft = undefined;
}
/** What is in the field was not cancelled, so it becomes a note. What the demo itself has put there does not. */
function keepDraft() {
  const said = draft?.text.value.trim();
  if (draft && said && said !== draft.begun) {
    if (draft.old) draft.old.text = said;
    else notes.push({ row: draft.row, text: said });
  }
  dropDraft();
}
function drawNotes() {
  keepDraft();
  for (const card of all(".window .note")) card.remove();
  for (const row of all("[data-line]")) row.classList.toggle("is-noted", notes.some((note) => note.row === row));
  for (const note of notes) {
    const foot = make("div", "", placeOf(note.row), make("span", "gap"), small("Edit", () => write(note.row)), small("Remove", () => forget(note)));
    note.row.after(make("div", "note", make("p", "", note.text), foot));
  }
  show();
}
function forget(note: Note) {
  notes = notes.filter((other) => other !== note);
  drawNotes();
  note.row.focus({ preventScroll: true });
}
function write(row: HTMLElement) {
  drawNotes();
  const old = notes.find((note) => note.row === row);
  if (old && row.nextElementSibling?.classList.contains("note")) row.nextElementSibling.remove();
  const text = make("textarea") as HTMLTextAreaElement;
  text.maxLength = 120;
  text.value = old?.text ?? words.sayNote;
  text.placeholder = "What should change here?";
  text.ariaLabel = words.sayNoteName;
  const cancel = () => {
    dropDraft();
    drawNotes();
    row.focus({ preventScroll: true });
  };
  const save = () => {
    const said = text.value.trim();
    if (!said) return cancel();
    dropDraft();
    if (old) old.text = said;
    else notes.push({ row, text: said });
    drawNotes();
    one("[data-send]").focus({ preventScroll: true });
  };
  text.addEventListener("keydown", (event) => {
    if (event.isComposing) return;
    if (event.key === "Escape") cancel();
    if (event.key !== "Enter" || event.shiftKey) return;
    event.preventDefault();
    save();
  });
  row.classList.add("is-noted");
  const card = make("div", "note", text, make("div", "", `Line ${row.dataset.line}`, make("span", "gap"), small("Cancel", cancel), small("Save", save)));
  draft = { card, row, text, begun: text.value, old };
  row.after(card);
  text.focus({ preventScroll: true });
  text.select();
  card.scrollIntoView({ block: "nearest" });
}
for (const row of all("[data-line]")) row.addEventListener("click", () => write(row));
const isHere = (note: Note) => note.row.closest<HTMLElement>("[data-file]")!.dataset.of === chosen;
one("[data-clear]").addEventListener("click", () => {
  dropDraft();
  notes = notes.filter((note) => !isHere(note));
  drawNotes();
  one("[data-foldall]").focus({ preventScroll: true });
});
one("[data-send]").addEventListener("click", () => {
  keepDraft();
  const [agent] = own(chosen);
  const sent = notes.filter(isHere);
  add(agent, ["you", sent.map((note) => `${placeOf(note.row)}  ${note.text}`).join("\n")]);
  notes = notes.filter((note) => !isHere(note));
  const file = sent[0].row.closest<HTMLElement>("[data-file]")!.dataset.file!;
  const isCodex = agent.kind === "codex";
  agent.next = [
    ["say", sent.length === 1 ? "Understood. I look at that line." : "Understood. I look at those lines."],
    ["run", isCodex ? `Read ${file}` : `Read(${file})`],
    ["run", isCodex ? "Ran npm test" : "Bash(npm test)"],
    ["out", "41 passed"],
    // And then on with what it was at.
    ...(agent.next.length ? agent.next : ([["say", "That is settled."]] as Line[])),
  ];
  if (agent.state !== "working") become(agent, "working");
  drawNotes();
  choose(agent.id);
  focusTab();
});

// Starting an agent
const dialog = one<HTMLFormElement>("[data-dialog]");
const prompt = one<HTMLTextAreaElement>("[data-prompt]");
const besides = (over: HTMLElement) => [...shell.children].filter((part): part is HTMLElement => part instanceof HTMLElement && part !== over);
const rest = () => besides(dialog);
function endDialog() {
  if (dialog.hidden) return;
  dialog.hidden = true;
  for (const part of rest()) part.inert = false;
  one("[data-start]").focus({ preventScroll: true });
}
one("[data-start]").addEventListener("click", () => {
  one("[data-there]").textContent = nameOf(chosen);
  const isFull = started >= MOST_STARTED;
  one<HTMLButtonElement>("[data-go-start]").disabled = isFull;
  if (isFull) one("[data-full]").textContent = "This demo has room for two more agents, and both are there.";
  dialog.hidden = false;
  for (const part of rest()) part.inert = true;
  prompt.value = "";
  prompt.focus({ preventScroll: true });
});
one("[data-cancel]").addEventListener("click", endDialog);
/** Escape and a click beside it end it, and Tab goes round and round as long as it is open. */
function keepsKeyboard(over: HTMLElement, end: () => void) {
  over.addEventListener("pointerdown", (event) => {
    if (event.target === over) end();
  });
  over.addEventListener("keydown", (event) => {
    if (event.key === "Escape") end();
    if (event.key !== "Tab") return;
    const stops = [...over.querySelectorAll<HTMLElement>("button:not(:disabled), textarea")];
    const [first, last] = [stops[0], stops[stops.length - 1]];
    const isOut = event.shiftKey ? document.activeElement === first || !stops.includes(document.activeElement as HTMLElement) : document.activeElement === last;
    if (!isOut) return;
    event.preventDefault();
    (event.shiftKey ? last : first).focus();
  });
}
keepsKeyboard(dialog, endDialog);

// What has happened while the window was closed
const list = one("[data-told]");
function endList() {
  if (list.hidden) return;
  list.hidden = true;
  for (const part of besides(list)) part.inert = false;
  if (one("[data-news]").hidden) focusTab();
  else one("[data-tell]").focus({ preventScroll: true });
}
one("[data-tell]").addEventListener("click", () => {
  one("[data-time]").textContent = awayFor();
  one("[data-events]").replaceChildren(
    ...news().map((event) => {
      const row = make("button", "", signOf(event.state), make("span", "", event.text), make("span", "at", event.tree.replace("/", " / ")), make("small", "", short(event.at)));
      row.dataset.state = event.state;
      row.addEventListener("click", () => {
        endList();
        event.go();
        focusTab();
      });
      return row;
    }),
  );
  list.hidden = false;
  for (const part of besides(list)) part.inert = true;
  one("[data-first]").focus({ preventScroll: true });
});
one("[data-first]").addEventListener("click", () => one("[data-events] button").click());
one("[data-shut-list]").addEventListener("click", endList);
one("[data-seen]").addEventListener("click", () => {
  // What the list does not have yet comes the next time.
  for (const event of news()) event.see();
  absence = undefined;
  show();
  endList();
});
one("[data-later-on]").addEventListener("click", () => {
  absence = undefined;
  show();
  focusTab();
});
keepsKeyboard(list, endList);

prompt.addEventListener("keydown", (event) => {
  if (event.key !== "Enter" || event.shiftKey || event.isComposing) return;
  event.preventDefault();
  dialog.requestSubmit(one<HTMLButtonElement>("[data-go-start]"));
});
for (const button of all("[data-kind]")) {
  button.addEventListener("click", () => {
    for (const other of all("[data-kind]")) other.setAttribute("aria-pressed", String(other === button));
  });
}
dialog.addEventListener("submit", (event) => {
  event.preventDefault();
  if (started >= MOST_STARTED) return;
  started++;
  const button = one('[data-kind][aria-pressed="true"]');
  const kind = button.dataset.kind!;
  const task = prompt.value.trim();
  const id = `new${started}`;
  const at = Date.now();
  const agent: Agent = {
    id, kind, title: task || button.dataset.name!, tree: chosen, state: task ? "working" : "idle", since: at, started: at, history: [[at, task ? "working" : "idle"]],
    lines: [...begin(trees[chosen].path.replace("/code", "~"), nameOf(chosen), kind), ...(task ? ([["you", task]] as Line[]) : [])],
    next: [
      ["run", kind === "codex" ? "Read README.md" : "Read(README.md)"],
      ["out", "Read 64 lines"],
      ["say", "This is a demo, so I stop here. In the program I would go on until it is done."],
    ],
  };
  agents[id] = agent;

  // Everything that shows an agent gets one more.
  const row = make("button", "agent", make("span", "mark"), iconOf(kind), make("span", "title", agent.title), make("span", "time"), make("span", "strip"));
  row.dataset.agent = id;
  one(`[data-tree="${chosen}"]`).parentElement!.append(row);
  const top = make("span", "", make("span", "mark"), iconOf(kind, 12), make("b", "", button.dataset.name!), make("small", "up"));
  const node = make("button", "node", top, make("span", "task", agent.title));
  node.dataset.node = id;
  node.dataset.in = projectOf(chosen);
  const above = all(`[data-graph] .node[data-in="${projectOf(chosen)}"]`).map((other) => Number.parseInt(other.style.top, 10));
  node.style.top = `${Math.max(...above) + 54}px`;
  one("[data-graph]").append(node);
  const keeps = one("[data-keeps]").parentElement!;
  const about = make("p", "", make("span", "mark"), iconOf(kind), make("span", "", agent.title), make("small", "clock"));
  const kept = make("article", "", about, make("div", "tail"));
  kept.dataset.keeps = id;
  keeps.append(kept);
  stage.style.setProperty("--count", String(keeps.children.length));
  endDialog();
  choose(id);
  focusTab();
});

draw();

export {};
