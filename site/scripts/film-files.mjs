// How a new film takes the place of the old one: all of its files or none, also when a run is interrupted.
import { randomUUID } from "node:crypto";
import { access, copyFile, cp, link, mkdir, readFile, rename, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { setTimeout as wait } from "node:timers/promises";

export const FILM = ["film.mp4", "film.webm", "film.webp", "film.jpg"];
/** Has the number of the process that is at the film. Everything here is done by one at a time. */
const LOCK = ".film-lock";
/** A whole film that is on its way into place. While it is there, the files beside it can be of two films. */
const READY = ".film-ready";
/** Not all there yet, or not needed anymore. */
const PART = ".film-part";

function isRunning(id) {
  try {
    process.kill(id, 0);
    return true;
  } catch (error) {
    return error.code !== "ESRCH";
  }
}
const isThere = (file) => access(file).then(() => true, () => false);

/** Does something while no other process is at the film. */
export async function alone(shots, act, patience = 60_000) {
  const lock = path.join(shots, LOCK);
  const own = `${lock}-${randomUUID()}`;
  await writeFile(own, String(process.pid));
  try {
    for (const end = Date.now() + patience; ; ) {
      try {
        // With its number in it from the start, which creating a file and then writing to it would not have.
        await link(own, lock);
        break;
      } catch (error) {
        if (error.code !== "EEXIST") throw error;
      }
      const holder = await readFile(lock, "utf8").catch(() => null);
      if (holder !== null && !isRunning(Number(holder))) await takeAway(lock, holder, own);
      else if (Date.now() > end) throw new Error(`Another run is at the film. If there is none, delete ${lock}`);
      else await wait(50);
    }
  } finally {
    await rm(own, { force: true });
  }
  try {
    return await act();
  } finally {
    await rm(lock, { force: true });
  }
}

/** Removes the lock of a process that has ended, unless somebody else has done so and has one of its own there by now. */
async function takeAway(lock, holder, own) {
  const old = `${own}-old`;
  try {
    await rename(lock, old);
  } catch (error) {
    if (error.code === "ENOENT") return;
    throw error;
  }
  if ((await readFile(old, "utf8")) !== holder) await link(old, lock).catch(() => {});
  await rm(old, { force: true });
}

/** Puts a film in place whose run was interrupted while it did so. Without one, nothing happens. */
async function finish(shots) {
  const [ready, part] = [path.join(shots, READY), path.join(shots, PART)];
  await rm(part, { recursive: true, force: true });
  if (!(await isThere(ready))) return;
  await mkdir(part);
  for (const name of FILM) {
    // Copied and not moved from there: until all are in place, this can begin again. Renamed over the old one, so that a
    // link in its place is replaced and not followed.
    await copyFile(path.join(ready, name), path.join(part, name));
    await rename(path.join(part, name), path.join(shots, name));
  }
  await rm(part, { recursive: true });
  // Away at once, so that nobody takes what is left of it for a whole film.
  await rename(ready, part);
  await rm(part, { recursive: true });
}

/** Takes the files of a film from `made` into `shots`. */
export const replace = (made, shots) => alone(shots, async () => {
  await finish(shots);
  const part = path.join(shots, PART);
  await mkdir(part);
  // The disk can be full. Then the old film stays.
  try {
    for (const name of FILM) await copyFile(path.join(made, name), path.join(part, name));
    await rename(part, path.join(shots, READY));
  } catch (error) {
    await rm(part, { recursive: true, force: true });
    throw error;
  }
  await finish(shots);
});

/** Copies the pictures to where the site is built from, with the files of one film only. */
export const publish = (shots, target) => alone(shots, async () => {
  await finish(shots);
  await cp(shots, target, { recursive: true, filter: (file) => !path.basename(file).startsWith(".") });
});
