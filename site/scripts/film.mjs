// Makes the film: `node scripts/film.mjs <folder with the pictures of the window> [seconds]`. With a number, only that picture.
// Needs ffmpeg, and playwright-core with its browser: `npm install --no-save playwright-core`, then `npx playwright-core install chromium`. See docs/architecture.md, "Site".
import { execFileSync } from "node:child_process";
import { copyFile, mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { chromium } from "playwright-core";
import sharp from "sharp";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const SHOTS = path.resolve(HERE, "../../assets/readme");
const [RATE, LENGTH, PAGES] = [30, 30, 5];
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
    const some = Array.from({ length: (LENGTH * RATE) / 3 }, (_, at) => file(at * 3));
    const small = await Promise.all(some.map((frame) => sharp(frame).resize(1200).png().toBuffer()));
    // With less quality, traces of earlier pictures stay in the dark parts.
    const moving = sharp(small, { join: { animated: true } });
    await moving.webp({ quality: 90, effort: 4, delay: some.map(() => 3000 / RATE), loop: 0 }).toFile(path.join(frames, "film.webp"));
    ffmpeg("-i", file(17 * RATE + 15), "-q:v", "3", path.join(frames, "film.jpg"));
    // Only when all three are there, so that they never show different films.
    for (const name of ["film.mp4", "film.webp", "film.jpg"]) await copyFile(path.join(frames, name), path.join(SHOTS, name));
  }
} finally {
  await browser?.close();
  await rm(frames, { recursive: true, force: true });
}
