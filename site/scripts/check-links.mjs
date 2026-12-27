// Every link of the built site to itself has to lead somewhere, also to the right heading. Pages come from README.md and docs/,
// where a heading can get another name without anybody thinking of the site.
import { readFile, readdir } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import config from "../astro.config.mjs";

const DIST = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../dist");
const files = new Set((await readdir(DIST, { recursive: true, withFileTypes: true })).filter((entry) => entry.isFile()).map((entry) => path.relative(DIST, path.join(entry.parentPath, entry.name))));
const pages = new Map();
for (const file of files) if (file.endsWith(".html")) pages.set(file, await readFile(path.join(DIST, file), "utf8"));

const broken = [];
for (const [from, html] of pages) {
  const here = new URL(from.replace(/index\.html$/, ""), config.site);
  // Only in tags: code that is shown may have links as well.
  const tags = html.replace(/(<(script|style)\b[^>]*>)[\s\S]*?<\/\2>/g, "$1").matchAll(/<[a-z](?:"[^"]*"|'[^']*'|[^<>"'])*>/g);
  const targets = [...tags].flatMap(([tag]) => {
    const own = [...tag.matchAll(/\s(?:href|src)="([^"]+)"/g)];
    return /^<meta\s[^>]*"(?:og|twitter):(?:image|url)"/.test(tag) ? [...own, ...tag.matchAll(/\scontent="([^"]+)"/g)] : own;
  });
  for (const [, target] of targets) {
    const url = new URL(target.replaceAll("&amp;", "&"), here);
    if (url.origin !== here.origin) continue;
    const name = decodeURIComponent(url.pathname).slice(1);
    const file = [name, path.join(name, "index.html"), `${name.replace(/\/$/, "")}.html`].find((each) => files.has(each));
    const heading = decodeURIComponent(url.hash.slice(1));
    if (!file) broken.push(`${from}: ${target} is not there`);
    else if (heading && pages.has(file) && !pages.get(file).includes(` id="${heading}"`)) broken.push(`${from}: ${target} has no such heading`);
  }
}
if (broken.length) throw new Error(`Links that lead nowhere:\n${[...new Set(broken)].join("\n")}`);
console.log(`the links of ${pages.size} pages lead somewhere`);
