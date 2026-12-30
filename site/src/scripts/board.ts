// The board of the second part. A card moves because somebody pressed a button on it or its agent went on, as it would
// in the program. Nothing here runs, and no issue is made.
const board = document.querySelector<HTMLElement>("[data-board]")!;
const words = JSON.parse(document.querySelector("[data-words]")!.textContent!) as Record<string, string>;
const one = <T extends HTMLElement = HTMLElement>(select: string, from: ParentNode = board) => from.querySelector<T>(select)!;
const isStill = matchMedia("(prefers-reduced-motion: reduce)");
const KINDS = ["claude", "codex", "gemini"];

type Column = "backlog" | "ready" | "progress" | "review" | "done";
type State = "idle" | "working" | "needs" | "done";
interface Card { id: string; column: Column; state: State; note: string; clashes: boolean; acts: [string, () => void][]; element: HTMLElement }
let cards: Record<string, Card> = {};
let timers: number[] = [];

const later = (run: () => void, after: number) => timers.push(window.setTimeout(run, after));
const say = (text: string) => (one("[data-board-says]").textContent = text);

function draw() {
  const before = new Map(Object.values(cards).map((card) => [card, card.element.getBoundingClientRect()]));
  const focused = document.activeElement;
  let lost: HTMLElement | null = null;
  for (const card of Object.values(cards)) {
    const { element } = card;
    if (element.contains(focused)) lost = element;
    const column = one(`[data-column="${card.column}"] [data-cards]`);
    if (element.parentElement !== column) column.append(element);
    element.dataset.state = card.state;
    const note = one("[data-note]", element);
    note.textContent = card.note;
    note.classList.toggle("is-clash", card.clashes);
    one("[data-acts]", element).replaceChildren(...card.acts.map(([label, act]) => {
      const button = document.createElement("button");
      button.textContent = label;
      button.addEventListener("click", act);
      return button;
    }));
  }
  for (const column of board.querySelectorAll("[data-column]")) one("[data-count]", column).textContent = String(column.querySelectorAll("article").length);
  // Whoever uses the keyboard goes on from the same card.
  if (lost) {
    lost.tabIndex = -1;
    (lost.querySelector("button") ?? lost).focus({ preventScroll: true });
  }
  if (isStill.matches) return;
  for (const [{ element }, from] of before) {
    const to = element.getBoundingClientRect();
    if (!from.width || (from.left === to.left && from.top === to.top)) continue;
    element.animate([{ transform: `translate(${from.left - to.left}px, ${from.top - to.top}px)` }, { transform: "none" }], { duration: 520, easing: "cubic-bezier(0.2, 0.8, 0.2, 1)" });
  }
}

function put(id: string, change: Partial<Card>) {
  Object.assign(cards[id], { note: "", acts: [], clashes: false }, change);
  draw();
}

const inReview = (id: string) => cards[id].column === "review";

function start(id: string) {
  put(id, { column: "progress", state: "working", note: words.cardWorks });
  say(words.sayStarted);
  if (id === "120") later(() => review("120"), 3600);
  if (id === "121") later(ask, 2400);
  if (id === "122") later(() => review("122"), 3000);
}

function ask() {
  const answer = () => {
    put("121", { state: "working", note: words.cardWorks });
    say(words.sayAnswered);
    later(() => review("121"), 2600);
  };
  put("121", { state: "needs", note: words.cardAsks, acts: [[words.answerOrder, answer], [words.answerPage, answer]] });
  say(words.sayAsks);
}

function review(id: string) {
  put(id, { column: "review", state: "done", note: words.cardTested, acts: [[words.merge, () => merge(id)]] });
  if (id === "122") return say(words.sayLast);
  const other = id === "120" ? "121" : "120";
  if (cards[other].column === "done") return blocked(id, other);
  if (!inReview("120") || !inReview("121")) return;
  // Both changed the same method, so whoever is merged second has something to solve.
  for (const [own, other] of [["120", "121"], ["121", "120"]]) {
    put(own, { note: words.cardClashes.replace("{n}", other), clashes: true, acts: [[words.merge, () => merge(own)]] });
  }
  say(words.sayClash);
}

// The other one is in already, and both changed the same method.
function blocked(id: string, other: string) {
  const solve = () => {
    put(id, { column: "progress", state: "working", note: words.cardSolves });
    say(words.saySolves);
    later(() => put(id, { column: "review", state: "done", note: words.cardTested, acts: [[words.merge, () => merge(id)]] }), 2800);
  };
  put(id, { column: "review", state: "done", note: words.cardClashes.replace("{n}", other), clashes: true, acts: [[words.solve, solve]] });
  say(words.sayOneIn);
}

function merge(id: string) {
  const other = id === "120" ? "121" : "120";
  const clashed = id !== "122" && cards[id].clashes;
  put(id, { column: "done", state: "done", note: words.cardMerged });
  if (id === "122") {
    say(words.sayDone);
    const again = document.createElement("button");
    again.textContent = words.again;
    again.addEventListener("click", reset);
    one("[data-board-says]").append(again);
    return;
  }
  if (clashed) return blocked(other, id);
  if (cards[other].column === "done") {
    put("122", { column: "ready", note: words.cardFree, acts: [[words.begin, () => start("122")]] });
    say(words.sayFree);
  }
}

function approve() {
  board.dataset.phase = "board";
  one("[data-plan]").hidden = true;
  one("[data-columns]").hidden = false;
  cards = {};
  for (const template of board.querySelectorAll<HTMLTemplateElement>("template[data-card]")) {
    const id = template.dataset.card!;
    const element = (template.content.cloneNode(true) as DocumentFragment).firstElementChild as HTMLElement;
    one(".by", element).append(one(`[data-agent-of="${id}"] span:not([hidden]) .icon`).cloneNode(true));
    cards[id] = { id, element, column: "ready", state: "idle", note: "", clashes: false, acts: [[words.begin, () => start(id)]] };
  }
  Object.assign(cards["122"], { column: "backlog", note: words.cardWaits, acts: [] });
  draw();
  say(words.sayApproved);
  one("button", cards["120"].element).focus({ preventScroll: true });
}

function reset() {
  for (const timer of timers) clearTimeout(timer);
  timers = [];
  for (const { element } of Object.values(cards)) element.remove();
  board.dataset.phase = "plan";
  one("[data-plan]").hidden = false;
  one("[data-columns]").hidden = true;
  say("");
  one("[data-approve]").focus({ preventScroll: true });
}

const makers = [...board.querySelectorAll<HTMLButtonElement>("[data-agent-of]")];
const first = makers.map((button) => button.dataset.agent!);
function give(button: HTMLElement, agent: string) {
  button.dataset.agent = agent;
  for (const kind of button.querySelectorAll<HTMLElement>("[data-is]")) kind.hidden = kind.dataset.is !== agent;
}
for (const button of makers) button.addEventListener("click", () => give(button, KINDS[(KINDS.indexOf(button.dataset.agent!) + 1) % KINDS.length]));
const crews = [...board.querySelectorAll<HTMLButtonElement>("[data-crew]")];
for (const crew of crews) {
  crew.addEventListener("click", () => {
    const isOne = crew.dataset.crew === "one";
    for (const other of crews) other.setAttribute("aria-pressed", String(other === crew));
    makers.forEach((button, at) => {
      give(button, isOne ? "claude" : first[at]);
      button.disabled = isOne;
    });
    one("[data-crew-says]").textContent = isOne ? words.crewOneText : words.crewManyText;
  });
}
one("[data-approve]").addEventListener("click", approve);

export {};
