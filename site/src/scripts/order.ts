// The order to merge. Whoever conflicts is solved once whichever goes first, so what an order changes is how many
// worktrees have something to solve. `propose` follows `order` in crates/kw-core/src/radar.rs.
interface Tree {
  id: string;
  files: number;
}

const CLASHES = [["checkout", "fix-login"], ["checkout", "search"], ["checkout", "prices"]];
const clash = (one: string, other: string) => CLASHES.some((pair) => pair.includes(one) && pair.includes(other) && one !== other);

const order = document.querySelector<HTMLElement>("[data-order]")!;
const list = order.querySelector<HTMLElement>("[data-list]")!;
const propose = order.querySelector<HTMLButtonElement>("[data-propose]")!;
const isStill = matchMedia("(prefers-reduced-motion: reduce)");
const items = () => [...list.children] as HTMLElement[];
const idOf = (item: HTMLElement) => item.dataset.item!;

function proposed(trees: Tree[]): string[] {
  let waiting = [...trees];
  const steps: string[] = [];
  const late: string[] = [];
  while (waiting.length) {
    const clashing = (own: Tree) => waiting.filter((other) => clash(own.id, other.id)).length;
    const [next] = [...waiting].sort((a, b) => clashing(a) - clashing(b) || a.files - b.files);
    waiting = waiting.filter((tree) => tree !== next);
    (steps.some((before) => clash(before, next.id)) ? late : steps).push(next.id);
  }
  return [...steps, ...late];
}
const best = proposed(items().map((item) => ({ id: idOf(item), files: Number(item.dataset.files) })));

function show() {
  const all = items();
  let left = 0;
  all.forEach((item, at) => {
    const rivals = all.slice(0, at).map(idOf).filter((before) => clash(before, idOf(item)));
    if (rivals.length) left++;
    item.querySelector(".nth")!.textContent = String(at + 1);
    item.querySelector("[data-with]")!.textContent = rivals.length ? `Conflicts with ${rivals.join(", ")}` : "";
    for (const button of item.querySelectorAll<HTMLButtonElement>("[data-move]")) {
      button.disabled = button.dataset.move === "-1" ? at === 0 : at === all.length - 1;
    }
  });
  order.querySelector("[data-score]")!.textContent = String(left);
  const isBest = left === 1;
  order.classList.toggle("is-best", isBest);
  propose.disabled = all.map(idOf).join() === best.join();
  order.querySelector<HTMLElement>("[data-best]")!.hidden = !isBest;
}

/** Changes the list, and lets every item glide from where it was. */
function change(what: () => void, held?: HTMLElement) {
  const before = new Map(items().map((item) => [item, item.getBoundingClientRect().top]));
  what();
  show();
  if (isStill.matches) return;
  for (const item of items()) {
    const way = before.get(item)! - item.getBoundingClientRect().top;
    if (way && item !== held) item.animate([{ transform: `translateY(${way}px)` }, { transform: "none" }], { duration: 380, easing: "cubic-bezier(0.2, 0.8, 0.2, 1)" });
  }
}

list.addEventListener("click", (event) => {
  const button = (event.target as Element).closest<HTMLButtonElement>("[data-move]");
  if (!button) return;
  const item = button.closest("li")!;
  const isUp = button.dataset.move === "-1";
  const other = isUp ? item.previousElementSibling : item.nextElementSibling;
  if (other) change(() => (isUp ? other.before(item) : other.after(item)));
  // At either end one of the two arrows has nothing to do, and cannot keep the keyboard.
  const next = button.disabled ? item.querySelector<HTMLButtonElement>("[data-move]:not(:disabled)")! : button;
  next.focus({ preventScroll: true });
});

for (const item of items()) {
  item.addEventListener("pointerdown", (event) => {
    if (event.button || (event.target as Element).closest("button")) return;
    // A finger scrolls the page; on touch the arrows move an item.
    if (event.pointerType === "touch") return;
    // Not the item: it leaves the page for a moment whenever it changes places, and would lose the pointer.
    list.setPointerCapture(event.pointerId);
    item.classList.add("is-held");
    let from = event.clientY;
    const move = (event: PointerEvent) => {
      const step = item.offsetHeight + 10;
      const way = event.clientY - from;
      const other = way < -step / 2 ? item.previousElementSibling : way > step / 2 ? item.nextElementSibling : null;
      if (other) {
        change(() => (way < 0 ? other.before(item) : other.after(item)), item);
        from += Math.sign(way) * step;
      }
      item.style.transform = `translateY(${event.clientY - from}px)`;
    };
    list.addEventListener("pointermove", move);
    const end = () => {
      list.removeEventListener("pointermove", move);
      item.classList.remove("is-held");
      item.style.transform = "";
    };
    list.addEventListener("lostpointercapture", end, { once: true });
  });
}

propose.addEventListener("click", () => {
  change(() => list.append(...best.map((id) => items().find((item) => idOf(item) === id)!)));
});
show();

export {};
