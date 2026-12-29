// Voices as lines. Every form is a function that says how high a line is at a place and a time, so that all of them
// share one way of drawing. There is no sound on this page, and none of this says anything that the text does not.
const isStill = matchMedia("(prefers-reduced-motion: reduce)");
const TURN = Math.PI * 2;
const smooth = (from: number, to: number, x: number) => {
  const part = Math.min(1, Math.max(0, (x - from) / (to - from)));
  return part * part * (3 - 2 * part);
};

// Each voice has a way of its own to move: how often, how fast, how high, and where it begins.
const VOICES = [
  [2.1, 0.55, 0.3, 0], [3.4, -0.42, 0.22, 1.3], [1.4, 0.36, 0.36, 2.6], [4.6, 0.62, 0.14, 0.7],
  [2.7, -0.5, 0.26, 3.9], [5.3, 0.45, 0.11, 5.1], [1.8, -0.3, 0.32, 4.4],
];
const own = (line: number, x: number, time: number) => {
  const [often, fast, high, from] = VOICES[line % VOICES.length];
  return high * Math.sin(often * x * TURN + fast * time + from) * (0.72 + 0.28 * Math.sin(x * 5 + from + time * 0.2));
};
const together = (x: number, time: number) => 0.34 * Math.sin(2.1 * x * TURN - 0.7 * time) * (0.8 + 0.2 * Math.sin(x * 4 - time * 0.3));
const spread = (line: number, count: number) => (count === 1 ? 0 : (line / (count - 1)) * 2 - 1);

interface Form { count: number; calls?: number; weight: (line: number, count: number) => number; at: (line: number, count: number, x: number, time: number, trouble: number) => number }
const FORMS: Record<string, Form> = {
  // Many become one. The voice that waits for an answer is heard in it, too.
  gather: {
    count: 7,
    calls: 2,
    weight: () => 0.42,
    at(line, count, x, time) {
      const joined = smooth(0.12, 0.72, x);
      return (1 - joined) * (spread(line, count) * 0.6 + own(line, x, time)) + joined * together(x, time);
    },
  },
  // What has been stays visible for a while.
  echo: {
    count: 13,
    weight: (line) => 0.95 * 0.76 ** line,
    at(line, _count, x, time) {
      const then = time - line * 0.34;
      return 0.86 * Math.sin(1.7 * x * TURN - 0.62 * then) * Math.sin(0.5 * x * TURN + 0.17 * then) * (1 - line * 0.03);
    },
  },
  // One gives the beat, and three go on by themselves.
  split: {
    count: 3,
    weight: () => 0.62,
    at(line, count, x, time) {
      const apart = smooth(0.26, 0.82, x);
      return (1 - apart) * together(x, time) * 0.8 + apart * (spread(line, count) * 0.62 + own(line, x, time) * 0.8);
    },
  },
  // Two voices, and what is between them. In trouble the second one loses the beat.
  harmony: {
    count: 26,
    weight: (line, count) => (line === 0 || line === count - 1 ? 0.95 : 0.24),
    at(line, count, x, time, trouble) {
      const one = 0.72 * Math.sin(2 * x * TURN + 0.42 * time);
      const calm = 0.72 * Math.sin(3 * x * TURN - 0.42 * time + 1.1);
      const lost = 0.62 * Math.sin(4.7 * x * TURN - 2.3 * time) + 0.3 * Math.sin(11.3 * x * TURN + 3.1 * time);
      const part = line / (count - 1);
      return one * (1 - part) + (calm * (1 - trouble) + lost * trouble) * part;
    },
  },
  // It leaves the window.
  leave: {
    count: 11,
    weight: (line, count) => 0.3 + 0.5 * (1 - Math.abs(spread(line, count))),
    at(line, count, x, time) {
      const far = x ** 1.9;
      return together(x, time) * (0.5 + 0.3 * far) + far * spread(line, count) * 0.62 + far * 0.3 * own(line, x, time);
    },
  },
  one: { count: 1, weight: () => 0.9, at: (_line, _count, x, time) => together(x, time) * 1.6 * Math.sin(x * Math.PI) },
};

function sing(canvas: HTMLCanvasElement) {
  const paper = canvas.getContext("2d");
  if (!paper) return;
  const { voices = "", voice } = canvas.dataset;
  const form = FORMS[voices];
  // The line of one agent says the same as the mark beside it: it moves at work, stops for an answer, and rests when done.
  const agent = voice === undefined ? null : canvas.closest<HTMLElement>("[data-state]");
  const radar = voices === "harmony" ? document.querySelector("[data-radar]") : null;
  let [width, high, dots, color, signal] = [0, 0, 1, "", ""];
  let [time, last, frame, trouble, lively] = [Number(voice ?? 0) * 7, 0, 0, 0, 1];
  let isSeen = false;

  function line(at: (x: number) => number, weight: number) {
    const step = Math.max(4, width / 260);
    paper!.beginPath();
    for (let x = 0; x <= width + step; x += step) paper!.lineTo(x, high / 2 + at(x / width) * high * 0.46);
    paper!.globalAlpha = weight;
    paper!.stroke();
  }

  function draw() {
    paper!.setTransform(dots, 0, 0, dots, 0, 0);
    paper!.clearRect(0, 0, width, high);
    paper!.strokeStyle = color;
    paper!.lineWidth = 1.25;
    if (form) {
      for (let at = form.count - 1; at >= 0; at--) {
        paper!.strokeStyle = at === form.calls ? called() : color;
        paper!.lineWidth = at === form.calls ? 1.9 : 1.25;
        line((x) => form.at(at, form.count, x, time, trouble), at === form.calls ? 1 : form.weight(at, form.count));
      }
    } else {
      const which = Number(voice);
      line((x) => own(which, x * 1.4, time * 3) * 2.3 * lively, 0.9);
    }
  }

  function called() {
    const fade = paper!.createLinearGradient(0, 0, width, 0);
    fade.addColorStop(0.3, signal);
    fade.addColorStop(0.66, color);
    return fade;
  }

  function look() {
    const style = getComputedStyle(canvas);
    [color, signal] = [style.color, style.getPropertyValue("--signal").trim()];
  }

  function wanted() {
    if (radar) return [radar.classList.contains("has-clash") ? 1 : 0, 1];
    const state = agent?.dataset.state;
    return [0, !agent || state === "working" ? 1 : state === "needs" ? 0.55 : 0];
  }

  function move(now: number) {
    frame = 0;
    const passed = Math.min(0.05, (now - last) / 1000);
    last = now;
    const [off, alive] = wanted();
    trouble += (off - trouble) * Math.min(1, passed * 3.2);
    lively += (alive - lively) * Math.min(1, passed * 3);
    if (agent?.dataset.state !== "needs") time += passed;
    draw();
    go();
  }

  function go() {
    if (isSeen && !frame && !isStill.matches) frame = requestAnimationFrame(move);
  }

  function rest() {
    if (!isStill.matches) return go();
    [trouble, lively] = wanted();
    draw();
  }

  new ResizeObserver(() => {
    dots = Math.min(2, devicePixelRatio || 1);
    [width, high] = [canvas.clientWidth, canvas.clientHeight];
    [canvas.width, canvas.height] = [Math.round(width * dots), Math.round(high * dots)];
    look();
    draw();
  }).observe(canvas);
  new IntersectionObserver(([entry]) => {
    isSeen = entry.isIntersecting;
    last = performance.now();
    go();
  }).observe(canvas);
  const changed = new MutationObserver(() => {
    look();
    rest();
    draw();
  });
  changed.observe(document.documentElement, { attributeFilter: ["data-theme"] });
  if (agent) changed.observe(agent, { attributeFilter: ["data-state"] });
  if (radar) changed.observe(radar, { attributeFilter: ["class"] });
  isStill.addEventListener("change", rest);
}

for (const canvas of document.querySelectorAll<HTMLCanvasElement>("canvas[data-voices], canvas[data-voice]")) sing(canvas);

export {};
