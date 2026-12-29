// The fourth part: what an agent wants to publish is held back, corrected, and goes out once, as it was seen.
const preview = document.querySelector<HTMLElement>("[data-preview]")!;
const words = JSON.parse(document.querySelector("[data-words]")!.textContent!) as Record<string, string>;
const one = <T extends HTMLElement = HTMLElement>(select: string) => preview.querySelector<T>(select)!;
const services = [...preview.querySelectorAll<HTMLButtonElement>("[data-pv-service]")];
const [line, agree, again] = [one<HTMLButtonElement>("[data-pv-remove]"), one<HTMLButtonElement>("[data-pv-agree]"), one<HTMLButtonElement>("[data-pv-reset]")];
let wasCorrected = false;
let timer = 0;

type Step = "held" | "fixing" | "again" | "out";
function step(at: Step) {
  preview.dataset.pvAt = at;
  one("[data-pv-says]").textContent = { held: words.pvHeld, fixing: words.pvFixing, again: words.pvAgain, out: words.pvSent }[at];
  one("[data-pv-state]").dataset.pvState = at === "held" || at === "again" ? "needs" : "";
  one("[data-pv-heard]").hidden = !wasCorrected;
  // Gone from the page only when it is out: until then one sees what the agent has changed.
  one("[data-pv-secret]").hidden = at === "out" && wasCorrected;
  line.disabled = at !== "held";
  agree.disabled = at === "fixing";
  agree.hidden = at === "out";
  again.hidden = at !== "out";
}

line.addEventListener("click", () => {
  wasCorrected = true;
  step("fixing");
  timer = window.setTimeout(() => {
    step("again");
    agree.focus({ preventScroll: true });
  }, 1600);
});
agree.addEventListener("click", () => {
  step("out");
  again.focus({ preventScroll: true });
});
function reset() {
  clearTimeout(timer);
  wasCorrected = false;
  step("held");
}
again.addEventListener("click", () => {
  reset();
  line.focus({ preventScroll: true });
});
for (const button of services) {
  button.addEventListener("click", () => {
    for (const other of services) other.setAttribute("aria-pressed", String(other === button));
    const { pvService, pvTool } = button.dataset;
    one("[data-pv-name]").textContent = pvTool!;
    one("[data-pv-title]").textContent = pvService!;
    one("[data-pv-sheet]").dataset.pvSheet = pvService;
    reset();
  });
}

export {};
