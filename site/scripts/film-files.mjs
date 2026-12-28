// The files of the film belong together, and four files cannot be replaced at once. So a list tells what each of them has
// to be, and the site is not built from files that do not fit it. The next film puts that right.
import { createHash } from "node:crypto";
import { copyFile, cp, link, mkdir, readFile, readdir, rename, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { setTimeout as pause } from "node:timers/promises";
import { isDeepStrictEqual } from "node:util";

export const FILM = ["film.mp4", "film.webm", "film.webp", "film.jpg"];
const LIST = ".film.json";
/** So often a film is put in place while other runs do the same. */
const TRIES = 50;

const sums = async (folder) => {
  const sum = async (name) => [name, createHash("sha256").update(await readFile(path.join(folder, name))).digest("hex")];
  return Object.fromEntries(await Promise.all(FILM.map(sum)));
};

/** Are the files in `folder` those of the list in `shots`? One that is missing or cannot be read does not fit. */
async function fits(folder, shots) {
  try {
    return isDeepStrictEqual(await sums(folder), JSON.parse(await readFile(path.join(shots, LIST), "utf8")));
  } catch (error) {
    if (error.code === "ENOENT" || error instanceof SyntaxError) return false;
    throw error;
  }
}

function isRunning(id) {
  try {
    process.kill(id, 0);
    return true;
  } catch (error) {
    return error.code !== "ESRCH";
  }
}

/** A second name for a file, or a copy where the disk knows no second names. */
const again = (from, to) => link(from, to).catch(() => copyFile(from, to));

/** Takes the files of a film from `made` into `shots`. `beforeLook` is for tests. */
export async function replace(made, shots, beforeLook = async () => {}) {
  for (const name of await readdir(shots)) {
    // Of a run that was killed.
    const id = /^\.film-(\d+)$/.exec(name)?.[1];
    if (id && (Number(id) === process.pid || !isRunning(Number(id)))) await rm(path.join(shots, name), { recursive: true, force: true });
  }
  const copies = path.join(shots, `.film-${process.pid}`);
  await mkdir(copies);
  try {
    // All of it first, for which the disk can be full. A name for another file needs no more room.
    for (const name of FILM) await copyFile(path.join(made, name), path.join(copies, name));
    await writeFile(path.join(copies, LIST), `${JSON.stringify(await sums(copies), null, 2)}\n`);
    // Another run may put its own there at the same time. Whoever writes last looks last, and leaves one film.
    const next = path.join(copies, "next");
    for (let tries = 0; tries < TRIES; tries++) {
      for (const name of [...FILM, LIST]) {
        // It is still there when the file in place is this one already.
        await rm(next, { force: true });
        await again(path.join(copies, name), next);
        await rename(next, path.join(shots, name));
      }
      await beforeLook();
      if (await fits(shots, shots)) return;
      // Not all at the same time again.
      await pause(Math.random() * 5 * (tries + 1));
    }
    throw new Error(`Other runs keep putting their film into ${shots}. Run it again when they are done.`);
  } finally {
    await rm(copies, { recursive: true, force: true });
  }
}

/** Copies the pictures to where the site is built from. Fails when the files of the film there are not of one film. */
export async function publish(shots, target) {
  await cp(shots, target, { recursive: true, filter: (file) => !path.basename(file).startsWith(".") });
  if (await fits(target, shots)) return;
  await rm(target, { recursive: true });
  throw new Error(`The files of the film in ${shots} are not of one film. Make it anew with scripts/film.mjs, or take ${[...FILM, LIST].join(", ")} back from git.`);
}
