// Copies the repository's own Markdown and pictures into the site at build time, so every page has one source.
// The generated files are ignored by git. README.md is split at its second-level headings, because on the site
// each of them is a page. Links to what the site carries lead there, all others to the file on GitHub.
import { cp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { publish } from "./film-files.mjs";

const SITE = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const REPO = path.resolve(SITE, "..");
const GITHUB = "https://github.com/devgyurak/killerwhale";
const CONTENT = path.join(SITE, "src/content/docs/docs");
const PICTURES = path.join(SITE, "public/repo");

// Heading in README.md -> page.
const SECTIONS = {
  "Get started": "get-started",
  "Supported agents": "agents",
  "Command line": "command-line",
  "Keyboard shortcuts": "shortcuts",
  "Your data": "your-data",
};
const FILES = {
  "crates/kw/src/guide.md": "teamwork",
  "docs/architecture.md": "architecture",
  "docs/orca-parity.md": "orca-parity",
};

function link(target, from) {
  if (/^([a-z]+:|#)/i.test(target)) return target;
  const [file, hash] = target.split("#");
  const resolved = path.posix.normalize(path.posix.join(path.posix.dirname(from), file));
  const anchor = hash ? `#${hash}` : "";
  return FILES[resolved] ? `/docs/${FILES[resolved]}/${anchor}` : `${GITHUB}/blob/main/${resolved}${anchor}`;
}

// Forms of Markdown that link() does not see would lead nowhere on the site, so they stop the build.
function assertCarried(text, from) {
  const prose = text.replace(/^(```|~~~)[\s\S]*?^\1/gm, "").replace(/`[^`\n]*`/g, "");
  const lost = prose.match(/!\[[^\]]*\]\([^)]*\)|\]\((?!https?:|mailto:|\/docs\/|#)[^)]*\)|\]\([^)\s]+\s[^)]*\)|(?:href|src)=["'](?!https?:|#)[^"']*["']|^\[[^\]]+\]:.*$|<!--.*$/m);
  if (lost) throw new Error(`${from}: the site cannot take along ${JSON.stringify(lost[0])}`);
}

// These pages say killerwhale until the program has its new name, too. What one types keeps the old one: code and addresses.
function renamed(text) {
  return text
    .split(/(^```[\s\S]*?^```)/m)
    .map((part, at) => (at % 2 === 1 ? part : part.replace(/`[^`\n]*`|\]\([^)]*\)|https?:\S+|\bkillerwhale\b/g, (found) => (found === "killerwhale" ? "Seiren" : found))))
    .join("");
}

function page(title, body, from) {
  const text = body
    .split(/(^```[\s\S]*?^```)/m)
    .map((part, at) =>
      at % 2 === 1
        ? part
        : part
            .replace(/<!-- sync:.*?-->/g, "")
            .replace(/\]\(([^)\s]+)\)/g, (_, target) => `](${link(target, from)})`),
    )
    .join("");
  assertCarried(text, from);
  // Changes come from the maintainer only, so no page asks for one.
  const front = { title, editUrl: false };
  return `---\n${Object.entries(front).map(([key, value]) => `${key}: ${JSON.stringify(value)}`).join("\n")}\n---\n\n${text.trim()}\n`;
}

await rm(CONTENT, { recursive: true, force: true });
await mkdir(CONTENT, { recursive: true });

const readme = await readFile(path.join(REPO, "README.md"), "utf8");
// A line in a block of code may begin like a heading.
let fence = "";
const marked = readme.split("\n").map((line) => {
  const [mark] = line.match(/^(```|~~~)/) ?? [];
  if (mark && (!fence || fence === mark)) fence = fence ? "" : mark;
  return !fence && line.startsWith("## ") ? `\0${line.slice(3)}` : line;
});
const parts = new Map(marked.join("\n").split("\0").slice(1).map((part) => {
  const end = part.indexOf("\n");
  // On a page of its own, what was below the heading moves up by one level.
  return [part.slice(0, end).trim(), part.slice(end + 1).replace(/^###/gm, "##")];
}));
for (const [heading, name] of Object.entries(SECTIONS)) {
  const body = parts.get(heading);
  if (body === undefined) throw new Error(`README.md has no section "${heading}"`);
  await writeFile(path.join(CONTENT, `${name}.md`), page(heading, body, "README.md"));
}
for (const [file, name] of Object.entries(FILES)) {
  const text = renamed(await readFile(path.join(REPO, file), "utf8"));
  const title = text.match(/^# (.+)$/m);
  if (!title) throw new Error(`${file} has no title`);
  await writeFile(path.join(CONTENT, `${name}.md`), page(title[1], text.replace(title[0], ""), file));
}

await rm(PICTURES, { recursive: true, force: true });
await publish(path.join(REPO, "assets/readme"), path.join(PICTURES, "shots"));
await cp(path.join(REPO, "assets/logo/seiren/web"), path.join(PICTURES, "web"), { recursive: true });
console.log(`synced ${Object.keys(SECTIONS).length + Object.keys(FILES).length} pages and the pictures`);
