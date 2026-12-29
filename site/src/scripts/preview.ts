// The steps of the fourth part: run a version, make a link that ends, and try it as somebody else would.
const preview = document.querySelector<HTMLElement>("[data-preview]")!;
const words = JSON.parse(document.querySelector("[data-words]")!.textContent!) as Record<string, string>;
const one = <T extends HTMLElement = HTMLElement>(select: string) => preview.querySelector<T>(select)!;
const times = [...preview.querySelectorAll<HTMLButtonElement>("[data-time]")];
const say = (text: string) => (one("[data-preview-says]").textContent = text);

function page(name: string) {
  one("[data-shop]").dataset.page = name;
  for (const each of preview.querySelectorAll<HTMLElement>("[data-is]")) each.hidden = each.dataset.is !== name;
}
function bar(where: string, until = "") {
  one("[data-where]").textContent = where;
  one("[data-until]").textContent = until;
}
const chosen = () => times.find((button) => button.getAttribute("aria-pressed") === "true")!;
const until = () => words.until.replace("{time}", chosen().textContent!);
const isShared = () => preview.dataset.reached === "2";

function step(at: number) {
  preview.dataset.reached = String(at);
  one<HTMLButtonElement>("[data-run]").disabled = at > 0;
  one<HTMLButtonElement>("[data-link]").disabled = at !== 1;
  one("[data-stop]").hidden = at !== 2;
  one("[data-opinion]").hidden = at !== 2;
  for (const button of times) button.disabled = at === 0;
}

one("[data-run]").addEventListener("click", () => {
  one("[data-call]").hidden = false;
  step(1);
  page("cart");
  bar(words.onlyHere);
  say(words.onlyHere);
});
for (const button of times) {
  button.addEventListener("click", () => {
    for (const other of times) other.setAttribute("aria-pressed", String(other === button));
    if (isShared()) bar(words.reviewer, until());
  });
}
one("[data-link]").addEventListener("click", () => {
  step(2);
  page("cart");
  bar(words.reviewer, until());
  say(`${words.reviewer}. ${until()}`);
});
one("[data-login]").addEventListener("click", () => {
  page("order");
  say(words.orderKept);
});
one("[data-stop]").addEventListener("click", () => {
  step(1);
  page("over");
  bar(words.reviewer, words.stopped);
  say(words.stopped);
});
one<HTMLFormElement>("[data-opinion]").addEventListener("submit", (event) => {
  event.preventDefault();
  const input = one<HTMLInputElement>("[data-opinion] input");
  if (!input.value.trim()) return;
  const heard = one("[data-heard]");
  heard.lastChild!.textContent = input.value.trim();
  heard.hidden = false;
  one("[data-opinion]").hidden = true;
  say(words.heard);
});
step(0);

export {};
