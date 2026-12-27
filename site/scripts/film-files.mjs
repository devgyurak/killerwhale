// The files of the film belong together, and four files cannot be replaced at once. So a list tells what each of them has
// to be, and the site is not built from files that do not fit it. The next film puts that right.
import { createHash } from "node:crypto";
import { copyFile, cp, mkdir, readFile, readdir, rename, rm, writeFile } from "node:fs/promises";
import path from "node:path";

export const FILM = ["film.mp4", "film.webm", "film.webp", "film.jpg"];
const LIST = ".film.json";

const sums = async (folder) => {
  const sum = async (name) => [name, createHash("sha256").update(await readFile(path.join(folder, name))).digest("hex")];
  return `${JSON.stringify(Object.fromEntries(await Promise.all(FILM.map(sum))), null, 2)}\n`;
};

function isRunning(id) {
  try {
    process.kill(id, 0);
    return true;
  } catch (error) {
    return error.code !== "ESRCH";
  }
}

/** Takes the files of a film from `made` into `shots`. */
export async function replace(made, shots) {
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
    await writeFile(path.join(copies, LIST), await sums(copies));
    for (const name of [...FILM, LIST]) await rename(path.join(copies, name), path.join(shots, name));
  } finally {
    await rm(copies, { recursive: true, force: true });
  }
}

/** Copies the pictures to where the site is built from. Fails when the files of the film there are not of one film. */
export async function publish(shots, target) {
  await cp(shots, target, { recursive: true, filter: (file) => !path.basename(file).startsWith(".") });
  const isWhole = async () => (await sums(target)) === (await readFile(path.join(shots, LIST), "utf8"));
  // One that is missing does not fit either.
  if (await isWhole().catch((error) => error.code !== "ENOENT" && Promise.reject(error))) return;
  await rm(target, { recursive: true });
  throw new Error(`The files of the film in ${shots} are not of one film. Make it anew with scripts/film.mjs, or take ${[...FILM, LIST].join(", ")} back from git.`);
}
