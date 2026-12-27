import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdir, mkdtemp, readFile, readdir, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { FILM, alone, publish, replace } from "./film-files.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const folder = () => mkdtemp(path.join(tmpdir(), "killerwhale-film-test-"));
async function film(place, text, names = FILM) {
  await mkdir(place, { recursive: true });
  for (const name of names) await writeFile(path.join(place, name), text);
  return place;
}
const texts = (place) => Promise.all(FILM.map((name) => readFile(path.join(place, name), "utf8")));
const all = (text) => FILM.map(() => text);
const names = async (place) => (await readdir(place)).sort();
const ONLY_FILM = [...FILM].sort();
/** A number no process has: ours end below it. */
const NOBODY = "99999999";

test("a new film takes the place of the old one and leaves nothing behind", async () => {
  const [made, shots] = [await film(await folder(), "new"), await film(await folder(), "old")];
  await replace(made, shots);
  assert.deepEqual(await texts(shots), all("new"));
  assert.deepEqual(await names(shots), ONLY_FILM);
});

test("a film that could not be made as a whole leaves the old one", async () => {
  const [made, shots] = [await film(await folder(), "new", FILM.slice(0, 2)), await film(await folder(), "old")];
  await assert.rejects(replace(made, shots), { code: "ENOENT" });
  assert.deepEqual(await texts(shots), all("old"));
  assert.deepEqual(await names(shots), ONLY_FILM);
});

test("the site gets one whole film after a run that was interrupted between two files", async () => {
  const [shots, target] = [await film(await folder(), "old"), path.join(await folder(), "shots")];
  await film(shots, "new", FILM.slice(0, 1));
  await film(path.join(shots, ".film-ready"), "new");
  await film(path.join(shots, ".film-part"), "part", FILM.slice(0, 1));
  await writeFile(path.join(shots, ".film-lock"), NOBODY);
  await writeFile(path.join(shots, "agents.png"), "picture");
  await publish(shots, target);
  assert.deepEqual(await texts(target), all("new"));
  assert.deepEqual(await names(target), [...FILM, "agents.png"].sort());
  assert.deepEqual(await names(shots), [...FILM, "agents.png"].sort());
});

test("a run that was interrupted before its film was whole leaves the old one", async () => {
  const [shots, target] = [await film(await folder(), "old"), path.join(await folder(), "shots")];
  await film(path.join(shots, ".film-part"), "part", FILM.slice(0, 1));
  await publish(shots, target);
  assert.deepEqual(await texts(target), all("old"));
  assert.deepEqual(await names(shots), ONLY_FILM);
});

test("a link in the place of a file is replaced and not followed", async () => {
  const [made, shots, other] = [await film(await folder(), "new"), await film(await folder(), "old", FILM.slice(1)), await folder()];
  await writeFile(path.join(other, "mine.mp4"), "mine");
  await symlink(path.join(other, "mine.mp4"), path.join(shots, FILM[0]));
  await replace(made, shots);
  assert.equal(await readFile(path.join(other, "mine.mp4"), "utf8"), "mine");
  assert.deepEqual(await texts(shots), all("new"));
});

test("nobody is at the film while another run is", async () => {
  const shots = await film(await folder(), "old");
  await writeFile(path.join(shots, ".film-lock"), String(process.ppid));
  await assert.rejects(alone(shots, () => assert.fail("not alone"), 200), /Another run/);
  assert.deepEqual(await names(shots), [".film-lock", ...ONLY_FILM].sort());
});

/** Runs a line of code of the module in a process of its own, and ends it after `life` milliseconds. */
function other(code, life = 60_000) {
  const script = `import { readFile } from "node:fs/promises"; import { FILM, publish, replace } from ${JSON.stringify(path.join(HERE, "film-files.mjs"))}; ${code}`;
  const child = spawn(process.execPath, ["--input-type=module", "-e", script], { stdio: ["ignore", "ignore", "pipe"] });
  const timer = setTimeout(() => child.kill("SIGKILL"), life);
  let said = "";
  child.stderr.on("data", (text) => (said += text));
  return new Promise((done) => child.on("close", (status) => (clearTimeout(timer), done({ status, said }))));
}
const quoted = (...values) => values.map((value) => JSON.stringify(value)).join();

test("processes that replace and publish at once never mix two films", async () => {
  const shots = await film(await folder(), "a".repeat(200_000));
  const [b, c] = [await film(await folder(), "b".repeat(200_000)), await film(await folder(), "c".repeat(200_000))];
  const targets = await Promise.all([1, 2].map(async () => path.join(await folder(), "shots")));
  const work = [b, c].map((made) => other(`for (let i = 0; i < 15; i++) await replace(${quoted(made, shots)});`));
  const isOne = "new Set(await Promise.all(FILM.map((name) => readFile(`${target}/${name}`, 'utf8')))).size === 1";
  for (const target of targets) {
    work.push(other(`const target = ${quoted(target)}; for (let i = 0; i < 15; i++) { await publish(${quoted(shots)}, target); if (!(${isOne})) throw new Error("mixed"); }`));
  }
  for (const { status, said } of await Promise.all(work)) assert.equal(status, 0, said);
  assert.equal(new Set(await texts(shots)).size, 1);
  assert.deepEqual(await names(shots), ONLY_FILM);
});

test("a run that is killed at any moment is put right by the next one", async () => {
  const [made, shots] = [await film(await folder(), "b".repeat(2_000_000)), await film(await folder(), "a".repeat(2_000_000))];
  for (let life = 40; life < 120; life += 8) {
    await other(`for (;;) await replace(${quoted(made, shots)});`, life);
    const target = path.join(await folder(), "shots");
    await publish(shots, target);
    assert.equal(new Set(await texts(target)).size, 1, `ended after ${life} ms`);
    await film(shots, "a".repeat(2_000_000));
  }
});
