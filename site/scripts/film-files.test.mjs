import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { access, mkdir, mkdtemp, readFile, readdir, rename, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { FILM, publish, replace } from "./film-files.mjs";

const folder = () => mkdtemp(path.join(tmpdir(), "killerwhale-film-test-"));
async function film(text, names = FILM) {
  const place = await folder();
  for (const name of names) await writeFile(path.join(place, name), text);
  return place;
}
/** A folder that has a film as the script leaves it. */
async function shots(text) {
  const place = await folder();
  await replace(await film(text), place);
  return place;
}
const texts = (place) => Promise.all(FILM.map((name) => readFile(path.join(place, name), "utf8")));
const all = (text) => FILM.map(() => text);
const WHOLE = [".film.json", ...FILM].sort();

test("a new film takes the place of the old one, and the site gets it", async () => {
  const [place, target] = [await shots("old"), path.join(await folder(), "shots")];
  await writeFile(path.join(place, "agents.png"), "picture");
  await replace(await film("new"), place);
  await publish(place, target);
  assert.deepEqual((await readdir(place)).sort(), [...WHOLE, "agents.png"].sort());
  assert.deepEqual((await readdir(target)).sort(), [...FILM, "agents.png"].sort());
  assert.deepEqual(await texts(target), all("new"));
});

test("a film that is not there as a whole leaves the old one", async () => {
  const place = await shots("old");
  await assert.rejects(replace(await film("new", FILM.slice(0, 2)), place), { code: "ENOENT" });
  assert.deepEqual(await texts(place), all("old"));
  assert.deepEqual((await readdir(place)).sort(), WHOLE);
});

for (let count = 1; count <= FILM.length; count++) {
  test(`a run that ended after ${count} files gives nothing to the site, and the next one puts that right`, async () => {
    const [place, target] = [await shots("old"), path.join(await folder(), "shots")];
    for (const name of FILM.slice(0, count)) await writeFile(path.join(place, name), "new");
    // No process has this number.
    await mkdir(path.join(place, ".film-99999999"));
    await assert.rejects(publish(place, target), /not of one film/);
    await assert.rejects(access(target), { code: "ENOENT" });
    await replace(await film("newer"), place);
    await publish(place, target);
    assert.deepEqual(await texts(target), all("newer"));
    assert.deepEqual((await readdir(place)).sort(), WHOLE);
  });
}

for (const name of [".film.json", "film.webm"]) {
  test(`nothing goes to the site without ${name}`, async () => {
    const [place, target] = [await shots("old"), path.join(await folder(), "shots")];
    await rm(path.join(place, name));
    await assert.rejects(publish(place, target), /not of one film/);
    await assert.rejects(access(target), { code: "ENOENT" });
  });
}

test("what another run is still at stays", async () => {
  const place = await shots("old");
  await mkdir(path.join(place, `.film-${process.ppid}`));
  await replace(await film("new"), place);
  assert.deepEqual((await readdir(place)).sort(), [`.film-${process.ppid}`, ...WHOLE].sort());
});

test("a run that another one gets in the way of puts its own film there again", async () => {
  const place = await shots("old");
  const others = ["film.jpg", "film.webm", "film.mp4"];
  await replace(await film("new"), place, async () => {
    const name = others.pop();
    if (name) await rename(path.join(await film("other"), name), path.join(place, name));
  });
  assert.equal(others.length, 0);
  assert.deepEqual(await texts(place), all("new"));
  await publish(place, path.join(await folder(), "shots"));
});

test("runs that end at the same time leave one film", async () => {
  const place = await shots("old");
  const script = `import { replace } from ${JSON.stringify(new URL("film-files.mjs", import.meta.url))};
    await replace(process.argv[1], process.argv[2]);`;
  const run = async (text) => promisify(execFile)(process.execPath, ["--input-type=module", "-e", script, await film(text), place]);
  for (let round = 0; round < 5; round++) {
    await Promise.all(["one", "two", "three"].map(run));
    const [first] = await texts(place);
    assert.ok(["one", "two", "three"].includes(first));
    assert.deepEqual(await texts(place), all(first));
    await publish(place, path.join(await folder(), "shots"));
  }
  assert.deepEqual((await readdir(place)).sort(), WHOLE);
});

test("a list that git has given other ends of lines still fits", async () => {
  const place = await shots("old");
  const list = path.join(place, ".film.json");
  await writeFile(list, (await readFile(list, "utf8")).replaceAll("\n", "\r\n"));
  await publish(place, path.join(await folder(), "shots"));
});

test("the film of the repository is of one film", async () => {
  await publish(fileURLToPath(new URL("../../assets/readme", import.meta.url)), path.join(await folder(), "shots"));
});

test("a link in the place of a file is replaced and not followed", async () => {
  const [place, other] = [await folder(), await folder()];
  await writeFile(path.join(other, "mine.mp4"), "mine");
  await symlink(path.join(other, "mine.mp4"), path.join(place, FILM[0]));
  await replace(await film("new"), place);
  assert.equal(await readFile(path.join(other, "mine.mp4"), "utf8"), "mine");
  assert.deepEqual(await texts(place), all("new"));
});
