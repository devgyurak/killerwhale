// Where two agents change a file, and what comes of it. The look goes round as in the program: agents are told about
// a conflict once two looks have seen it.
const radar = document.querySelector<HTMLElement>("[data-radar]")!;
const grips = [...radar.querySelectorAll<HTMLElement>("[data-grip]")];
const lines = [...radar.querySelectorAll<HTMLElement>("[data-code]")];
const LONG = 3;
const LAST = lines.length - LONG + 1;
const at = new Map(grips.map((grip) => [grip, Number(grip.getAttribute("aria-valuenow"))]));
const isStill = matchMedia("(prefers-reduced-motion: reduce)").matches;
let telling = 0;
let isTouched = false;

function show() {
  const [one, other] = grips.map((grip) => at.get(grip)!);
  // git puts changes together only when at least one line between them is as it was.
  const isClash = Math.abs(one - other) <= LONG;
  const isIn = (start: number, line: number) => line >= start && line < start + LONG;
  for (const element of lines) {
    const line = Number(element.dataset.code);
    const isChanged = isIn(one, line) || isIn(other, line);
    element.classList.toggle("is-changed", isChanged && !isClash);
    element.classList.toggle("is-clash", isChanged && isClash);
  }
  const was = radar.classList.contains("has-clash");
  radar.classList.toggle("has-clash", isClash);
  if (was === isClash) return;
  clearTimeout(telling);
  const tell = (news: "fine" | "clash" | "told") => {
    for (const each of radar.querySelectorAll<HTMLElement>("[data-news]")) each.hidden = each.dataset.news !== news;
  };
  tell(isClash ? "clash" : "fine");
  if (isClash) telling = window.setTimeout(() => tell("told"), 3000);
}

function put(grip: HTMLElement, line: number) {
  const next = Math.max(1, Math.min(LAST, Math.round(line)));
  at.set(grip, next);
  grip.style.setProperty("--at", String(next));
  grip.setAttribute("aria-valuenow", String(next));
  grip.setAttribute("aria-valuetext", `${next}–${next + LONG - 1}`);
  show();
}

for (const grip of grips) {
  grip.addEventListener("pointerdown", (event) => {
    isTouched = true;
    grip.setPointerCapture(event.pointerId);
    const row = lines[0].offsetHeight;
    const from = event.clientY;
    const start = at.get(grip)!;
    const move = (event: PointerEvent) => put(grip, start + (event.clientY - from) / row);
    grip.addEventListener("pointermove", move);
    const end = () => grip.removeEventListener("pointermove", move);
    grip.addEventListener("lostpointercapture", end, { once: true });
  });
  grip.addEventListener("keydown", (event) => {
    const step = { ArrowUp: -1, ArrowLeft: -1, ArrowDown: 1, ArrowRight: 1, Home: -99, End: 99 }[event.key];
    if (!step) return;
    event.preventDefault();
    isTouched = true;
    put(grip, at.get(grip)! + step);
  });
}

for (const grip of grips) put(grip, at.get(grip)!);
// Shows once what the grips do, for those who only scroll by.
let shown = false;
new IntersectionObserver(
  ([entry]) => {
    radar.classList.toggle("is-looking", entry.isIntersecting);
    if (!entry.isIntersecting || shown) return;
    shown = true;
    const grip = grips[1];
    if (isTouched) return;
    if (isStill) return put(grip, 6);
    const climb = () => {
      if (isTouched || at.get(grip)! <= 6) return;
      put(grip, at.get(grip)! - 1);
      setTimeout(climb, 230);
    };
    setTimeout(climb, 1500);
  },
  { threshold: 0.45 },
).observe(radar.querySelector(".file")!);

export {};
