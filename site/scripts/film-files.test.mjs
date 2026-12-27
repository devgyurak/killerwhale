import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, readdir, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { FILM, finish, publish, replace } from "./film-files.mjs";

const folder = () => mkdtemp(path.join(tmpdir(), "killerwhale-film-test-"));
async function film(place, text, names = FILM) {
  await mkdir(place, { recursive: true });
  for (const name of names) await writeFile(path.join(place, name), text);
  return place;
}
const texts = (place) => Promise.all(FILM.map((name) => readFile(path.join(place, name), "utf8")));
const all = (text) => FILM.map(() => text);
/** A number no process has: ours end below it. */
const NOBODY = 99999999;

test("a new film takes the place of the old one and leaves nothing behind", async () => {
  const [made, shots] = [await film(await folder(), "new"), await film(await folder(), "old")];
  await replace(made, shots);
  assert.deepEqual(await texts(shots), all("new"));
  assert.deepEqual((await readdir(shots)).sort(), [...FILM].sort());
});

test("a film that could not be made as a whole leaves the old one", async () => {
  const [made, shots] = [await film(await folder(), "new", FILM.slice(0, 2)), await film(await folder(), "old")];
  await assert.rejects(replace(made, shots), { code: "ENOENT" });
  assert.deepEqual(await texts(shots), all("old"));
  assert.deepEqual((await readdir(shots)).sort(), [...FILM].sort());
});

test("a run that was interrupted between two files is finished by the next one", async () => {
  const shots = await film(await folder(), "old");
  await film(shots, "new", FILM.slice(0, 1));
  await film(path.join(shots, ".film-ready"), "new");
  await finish(shots);
  assert.deepEqual(await texts(shots), all("new"));
  assert.deepEqual((await readdir(shots)).sort(), [...FILM].sort());
});

test("the site gets one whole film and nothing in between", async () => {
  const [shots, target] = [await film(await folder(), "old"), path.join(await folder(), "shots")];
  await film(shots, "new", FILM.slice(0, 1));
  await film(path.join(shots, ".film-ready"), "new");
  await film(path.join(shots, `.film-${NOBODY}`), "part", FILM.slice(0, 1));
  await writeFile(path.join(shots, "agents.png"), "picture");
  await publish(shots, target);
  assert.deepEqual(await texts(target), all("new"));
  assert.deepEqual((await readdir(target)).sort(), [...FILM, "agents.png"].sort());
});

test("what an interrupted run has left goes with the next run", async () => {
  const [made, shots] = [await film(await folder(), "new"), await film(await folder(), "old")];
  await film(path.join(shots, `.film-${NOBODY}`), "part", FILM.slice(0, 1));
  await replace(made, shots);
  assert.deepEqual((await readdir(shots)).sort(), [...FILM].sort());
});

test("a run stops while another one is at it", async () => {
  const [made, shots] = [await film(await folder(), "new"), await film(await folder(), "old")];
  await mkdir(path.join(shots, `.film-${process.ppid}`));
  await assert.rejects(replace(made, shots), /Another run/);
  assert.deepEqual(await texts(shots), all("old"));
});
