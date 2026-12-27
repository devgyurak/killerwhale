// Every link of the built site to itself has to lead somewhere, also to the right heading. Pages come from README.md and docs/,
// where a heading can get another name without anybody thinking of the site.
import { readFile, readdir } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const DIST = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../dist");
const files = new Set((await readdir(DIST, { recursive: true, withFileTypes: true })).filter((entry) => entry.isFile()).map((entry) => path.relative(DIST, path.join(entry.parentPath, entry.name))));
const pages = new Map();
for (const file of files) if (file.endsWith(".html")) pages.set(file, await readFile(path.join(DIST, file), "utf8"));

const broken = [];
for (const [from, html] of pages) {
  const here = new URL(from.replace(/index\.html$/, ""), "https://site.test/");
  for (const [, , target] of html.matchAll(/\s(href|src)="([^"]+)"/g)) {
    const url = new URL(target.replaceAll("&amp;", "&"), here);
    if (url.origin !== here.origin) continue;
    const name = decodeURIComponent(url.pathname).slice(1);
    const file = [name, path.join(name, "index.html"), `${name}.html`].find((each) => files.has(each));
    const heading = decodeURIComponent(url.hash.slice(1));
    if (!file) broken.push(`${from}: ${target} is not there`);
    else if (heading && pages.has(file) && !pages.get(file).includes(` id="${heading}"`)) broken.push(`${from}: ${target} has no such heading`);
  }
}
if (broken.length) throw new Error(`Links that lead nowhere:\n${[...new Set(broken)].join("\n")}`);
console.log(`the links of ${pages.size} pages lead somewhere`);
