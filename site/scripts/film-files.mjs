// How a new film takes the place of the old one: all of its files or none, also when a run is interrupted.
import { constants } from "node:fs";
import { copyFile, cp, mkdir, readdir, rename, rm, stat } from "node:fs/promises";
import path from "node:path";

export const FILM = ["film.mp4", "film.webm", "film.webp", "film.jpg"];
/** A whole film that is on its way into place. While it is there, the files beside it can be of two films. */
const READY = ".film-ready";
/** Files of a run, with the number of its process: not all there yet, or not needed anymore. */
const OF_A_RUN = /^\.film-(\d+)$/;

const isGone = (error) => error.code === "ENOENT";
function isRunning(id) {
  try {
    process.kill(id, 0);
    return true;
  } catch (error) {
    return error.code !== "ESRCH";
  }
}

/** Puts a film in place whose run was interrupted while it did so. Without one, nothing happens. */
export async function finish(shots) {
  const ready = path.join(shots, READY);
  try {
    // Copied and not moved: until all are in place, this can begin again from the start.
    for (const name of FILM) await copyFile(path.join(ready, name), path.join(shots, name), constants.COPYFILE_FICLONE);
    const old = path.join(shots, `.film-${process.pid}`);
    // Away at once, so that nobody finds a part of it.
    await rename(ready, old);
    await rm(old, { recursive: true, force: true });
  } catch (error) {
    // Not there, or somebody else has finished it.
    if (!isGone(error)) throw error;
  }
}

/** Takes the files of a film from `made` into `shots`. */
export async function replace(made, shots) {
  await clear(shots);
  await finish(shots);
  const mine = path.join(shots, `.film-${process.pid}`);
  await rm(mine, { recursive: true, force: true });
  await mkdir(mine);
  // The disk can be full. Then the old film stays.
  try {
    for (const name of FILM) await copyFile(path.join(made, name), path.join(mine, name));
    await rename(mine, path.join(shots, READY));
  } catch (error) {
    await rm(mine, { recursive: true, force: true });
    throw error;
  }
  await finish(shots);
}

/** Removes what interrupted runs have left. Stops when another run is at it. */
async function clear(shots) {
  for (const name of await readdir(shots)) {
    const id = Number(name.match(OF_A_RUN)?.[1]);
    if (!id || id === process.pid) continue;
    if (isRunning(id)) throw new Error(`Another run is putting its film in place. If there is none, delete ${path.join(shots, name)}`);
    await rm(path.join(shots, name), { recursive: true, force: true });
  }
}

/** Copies the pictures to where the site is built from, with the files of one film only. */
export async function publish(shots, target) {
  const stamp = async () => JSON.stringify(await Promise.all(FILM.map(async (name) => {
    const { ino, size, mtimeMs } = await stat(path.join(shots, name));
    return [ino, size, mtimeMs];
  })));
  for (let left = 5; left > 0; left--) {
    await finish(shots);
    const before = await stamp();
    await rm(target, { recursive: true, force: true });
    await cp(shots, target, { recursive: true, filter: (file) => !path.basename(file).startsWith(".") });
    // A film that was replaced meanwhile would be there in parts.
    if (await stamp() === before) return;
  }
  throw new Error(`The film in ${shots} keeps changing`);
}
