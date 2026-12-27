// Makes the film: `node scripts/film.mjs <folder with the pictures of the window> [seconds]`. With a number, only that picture.
// Needs ffmpeg, img2webp (of the package webp), and playwright-core with its browser: `npm install --no-save playwright-core`, then `npx playwright-core install chromium`. See docs/architecture.md, "Site".
import { execFileSync } from "node:child_process";
import { copyFile, mkdir, mkdtemp, readdir, rename, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { chromium } from "playwright-core";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const SHOTS = path.resolve(HERE, "../../assets/readme");
const [RATE, LENGTH, PAGES, POSTER] = [30, 30, 5, 16.6];
const [folder, only] = process.argv.slice(2);
const names = (await readdir(folder)).filter((file) => file.endsWith(".png")).map((file) => file.slice(0, -4));
const address = pathToFileURL(path.join(HERE, "film.html"));
address.search = new URLSearchParams({ names: names.join(), folder: pathToFileURL(path.resolve(folder)).href }).toString();

const frames = await mkdtemp(path.join(tmpdir(), "killerwhale-film-"));
let browser;
const file = (frame) => path.join(frames, `${String(frame).padStart(4, "0")}.jpg`);
async function open() {
  const page = await browser.newPage();
  const failed = new Promise((_, reject) => page.on("pageerror", reject));
  await Promise.race([failed, page.goto(address.href).then(() => page.waitForFunction("globalThis.isReady"))]);
  return page;
}
const draw = async (page, time) => Buffer.from(await page.evaluate((time) => globalThis.picture(time), time), "base64");
try {
  browser = await chromium.launch({ args: ["--allow-file-access-from-files"] });
  if (only !== undefined) {
    const page = await open();
    for (const time of only.split(",")) await writeFile(path.join(folder, `at-${time}.jpg`), await draw(page, Number(time)));
  } else {
    let next = 0;
    await Promise.all(Array.from({ length: PAGES }, async () => {
      const page = await open();
      while (next < RATE * LENGTH) {
        const frame = next++;
        await writeFile(file(frame), await draw(page, frame / RATE));
      }
    }));
    const ffmpeg = (...rest) => execFileSync("ffmpeg", ["-v", "error", "-y", ...rest], { stdio: "inherit" });
    const input = ["-framerate", String(RATE), "-i", path.join(frames, "%04d.jpg")];
    ffmpeg(...input, "-c:v", "libx264", "-preset", "slow", "-crf", "22", "-pix_fmt", "yuv420p", "-movflags", "+faststart", path.join(frames, "film.mp4"));
    // GitHub plays no film that lies in the repository, but shows a moving picture.
    ffmpeg(...input, "-vf", `fps=${RATE / 3},scale=1200:-1`, path.join(frames, "small-%04d.png"));
    const small = (await readdir(frames)).filter((name) => name.startsWith("small-")).sort().map((name) => path.join(frames, name));
    // A whole picture at least every 5, or slow changes in the dark parts are not drawn until the next one.
    const look = ["-lossy", "-q", "85", "-m", "4", "-kmin", "3", "-kmax", "5", "-d", String(3000 / RATE)];
    execFileSync("img2webp", ["-loop", "0", ...look, ...small, "-o", path.join(frames, "film.webp")], { stdio: ["ignore", "ignore", "inherit"] });
    // Here the whole window can be seen, before the view comes closer.
    ffmpeg("-i", file(Math.round(POSTER * RATE)), "-q:v", "3", path.join(frames, "film.jpg"));
    // Only when all three are there and have been copied, for which the disk can be full, so that they do not show different films.
    const made = ["film.mp4", "film.webp", "film.jpg"];
    const copies = path.join(SHOTS, ".new");
    // Stops when it is there: another run is at it, or was interrupted here. Then git has the old films, and the folder can go.
    await mkdir(copies);
    try {
      for (const name of made) await copyFile(path.join(frames, name), path.join(copies, name));
      for (const name of made) await rename(path.join(copies, name), path.join(SHOTS, name));
    } finally {
      await rm(copies, { recursive: true, force: true });
    }
  }
} finally {
  await browser?.close();
  await rm(frames, { recursive: true, force: true });
}
