// Surfaces of water: between the window and what keeps working below it, and where the page comes up again. Columns on
// springs, pushed by the pointer, and by the window when it goes under.
const isStill = matchMedia("(prefers-reduced-motion: reduce)");
const COUNT = 110;

function float(host: HTMLElement) {
  const water = host.querySelector<SVGPathElement>("[data-water]")!;
  const surface = host.querySelector<SVGPathElement>("[data-surface]")!;
  const heights = new Float32Array(COUNT);
  const speeds = new Float32Array(COUNT);
  let width = 0;
  let high = 0;
  let level = 0;
  let levelSpeed = 0;
  let wanted = 0;
  let isSeen = false;
  let frame = 0;

  function measure() {
    width = host.clientWidth;
    high = host.clientHeight;
    const name = host.classList.contains("is-closed") ? "--level-closed" : "--level-open";
    wanted = Number.parseFloat(getComputedStyle(host).getPropertyValue(name));
  }

  function draw(time: number) {
    const step = width / (COUNT - 1);
    let line = "";
    for (let at = 0; at < COUNT; at++) {
      const swell = isStill.matches ? 0 : Math.sin(at * 0.16 + time / 1400) * 2.6 + Math.sin(at * 0.07 - time / 2300) * 3.4;
      line += `${at ? "L" : "M"}${(at * step).toFixed(1)} ${(level + heights[at] + swell).toFixed(1)}`;
    }
    surface.setAttribute("d", line);
    water.setAttribute("d", `${line}L${width} ${high}L0 ${high}Z`);
  }

  function move(time: number) {
    frame = 0;
    levelSpeed = (levelSpeed + (wanted - level) * 0.012) * 0.86;
    level += levelSpeed;
    for (let at = 0; at < COUNT; at++) {
      const left = heights[Math.max(at - 1, 0)];
      const right = heights[Math.min(at + 1, COUNT - 1)];
      speeds[at] = (speeds[at] + (left + right - 2 * heights[at]) * 0.22 - heights[at] * 0.012) * 0.975;
    }
    for (let at = 0; at < COUNT; at++) heights[at] += speeds[at];
    draw(time);
    go();
  }

  function go() {
    if (isSeen && !frame && !isStill.matches) frame = requestAnimationFrame(move);
  }

  function push(x: number, force: number, reach: number) {
    const center = (x / width) * (COUNT - 1);
    for (let at = 0; at < COUNT; at++) speeds[at] += force * Math.exp(-(((at - center) / reach) ** 2));
  }

  function settle() {
    measure();
    if (!isStill.matches) return;
    level = wanted;
    draw(0);
  }

  host.addEventListener("dive", () => {
    settle();
    push(width / 2, 9, 16);
  });
  host.addEventListener("surface", () => {
    settle();
    push(width / 2, -7, 16);
  });
  host.addEventListener("pointermove", (event) => {
    const box = host.getBoundingClientRect();
    if (Math.abs(event.clientY - box.top - level) > 46) return;
    push(event.clientX - box.left, Math.max(-1.6, Math.min(1.6, event.movementY * 0.16)), 3);
  });
  new ResizeObserver(() => {
    measure();
    level = wanted;
    draw(0);
  }).observe(host);
  new IntersectionObserver(([entry]) => {
    isSeen = entry.isIntersecting;
    go();
  }).observe(host);
  isStill.addEventListener("change", () => {
    settle();
    go();
  });
}

for (const host of document.querySelectorAll<HTMLElement>("[data-stage], [data-edge]")) float(host);

export {};
