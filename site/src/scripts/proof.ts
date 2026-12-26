// The steps from "all tests pass" to a proof. Words in the card are those of the program.
type End = "" | "running" | "passed" | "failed";
interface Step {
  tone: "plain" | "bad" | "good" | "stale";
  test: string;
  runs: [run: string, end: End, note: string, isWrong?: boolean][];
  card: string;
}

const proof = document.querySelector<HTMLElement>("[data-proof]")!;
const words = JSON.parse(document.querySelector("[data-words]")!.textContent!) as Record<string, string>;
const find = (selector: string) => proof.querySelector<HTMLElement>(selector)!;
const go = find("[data-go]") as HTMLButtonElement;
const isStill = matchMedia("(prefers-reduced-motion: reduce)").matches;

const CALL = 'const to = redirect(session, "https://evil.example");\n';
const REAL = `${CALL}expect(to).toBe("/");`;
const EMPTY = `${CALL}expect(to).<mark>toBeDefined()</mark>;`;
const PROVEN = `${CALL}expect(to).<mark>toBe("/")</mark>;`;
const STEPS: Step[] = [
  { tone: "plain", test: REAL, runs: [], card: "not checked" },
  { tone: "bad", test: REAL, runs: [["new", "failed", "1 failed", true]], card: "check failed\nnpm test: failed with 1 after 4s, with the files as they are" },
  {
    tone: "bad",
    test: EMPTY,
    // The check itself comes first. Once the new tests pass with the old code, nothing more is run.
    runs: [["new", "passed", "41 passed"], ["old", "passed", "40 passed"], ["swap", "passed", "41 passed", true]],
    card: "tests prove nothing\nnpm test: passed in 4s, with the files as they are\nThe new tests also pass without the change",
  },
  {
    tone: "good",
    test: PROVEN,
    runs: [["old", "passed", "40 passed"], ["swap", "failed", "1 failed"], ["new", "passed", "41 passed"]],
    card: "checked\nnpm test: passed in 4s, with the files as they are\nThe new tests fail without the change",
  },
  {
    tone: "stale",
    test: PROVEN,
    runs: [["old", "passed", "40 passed"], ["swap", "failed", "1 failed"], ["new", "passed", "41 passed"]],
    card: "check out of date\nnpm test: passed in 4s, files have changed since then\nThe new tests fail without the change",
  },
];
let at = 0;

const wait = (time: number) => new Promise((done) => setTimeout(done, isStill ? 0 : time));

function mark(run: string, end: End, note = "", isWrong = false) {
  const element = find(`[data-run="${run}"]`);
  element.dataset.end = end;
  element.dataset.is = isWrong ? "wrong" : "";
  element.querySelector("small")!.textContent = note;
}

/** The claim and the test of a step, before anything has been run. */
function begin(step: number) {
  proof.dataset.tone = "plain";
  find("[data-verdict]").textContent = words.verdict0;
  find("[data-claim]").textContent = words[`claim${Math.min(Math.max(step, 1), 3)}`];
  // Only the lines above, which are ours.
  find("[data-test]").innerHTML = STEPS[step].test;
  find("[data-card]").textContent = "not checked";
  for (const run of ["old", "swap", "new"]) mark(run, "");
}

function end(step: number) {
  const { tone, card } = STEPS[step];
  find("[data-verdict]").textContent = words[`verdict${step}`];
  proof.dataset.tone = tone;
  find("[data-card]").textContent = card;
  find("[data-why]").textContent = words[`why${step + 1}`];
  go.textContent = words[`go${step + 1}`];
}

async function next() {
  at = (at + 1) % STEPS.length;
  go.disabled = true;
  if (at === 0) begin(0);
  else if (at < 4) {
    begin(at);
    // Read first what it says now.
    await wait(at === 1 ? 100 : 1300);
    find("[data-card]").textContent = "checking\u2026";
    for (const [run, result, note, isWrong] of STEPS[at].runs) {
      const takes = at === 1 ? 1500 : 1000;
      find(`[data-run="${run}"]`).style.setProperty("--takes", `${takes}ms`);
      mark(run, "running", "npm test");
      await wait(takes);
      mark(run, result, note, isWrong);
    }
    await wait(350);
  }
  end(at);
  go.disabled = false;
  // Disabled, it has lost the focus. Whoever has gone on to something else keeps theirs.
  if (document.activeElement === document.body) go.focus({ preventScroll: true });
}

begin(0);
go.addEventListener("click", next);

export {};
