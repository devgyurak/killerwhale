// The controls of the film.
interface Phone extends HTMLVideoElement { webkitEnterFullscreen?: () => void; webkitSupportsFullscreen?: boolean }

for (const player of document.querySelectorAll<HTMLElement>("[data-player]")) {
  const find = <T extends HTMLElement>(name: string) => player.querySelector<T>(`[data-${name}]`)!;
  const video = player.querySelector<Phone>("video")!;
  const [begin, toggle, full, controls, failed] = [find("begin"), find("toggle"), find("enlarge"), find("controls"), find("failed")];
  const [seek, now] = [find<HTMLInputElement>("seek"), find("now")];
  const words = player.dataset as Record<"play" | "pause" | "enter" | "exit" | "failure" | "unplayable", string>;
  let isAsked = false;
  /** Where to go once the length is known: nothing is loaded before the first use. */
  let wanted: number | null = null;
  video.controls = false;
  // Some browsers stop at it with Tab, where no key does anything now.
  video.tabIndex = -1;
  controls.hidden = false;
  const sources = () => [...video.querySelectorAll("source")];
  // Trying again would not help: the browser has none of the formats.
  const giveUp = () => {
    begin.hidden = true;
    player.classList.add("is-unplayable", "is-failed");
    failed.textContent = words.unplayable;
  };
  // The types name the exact formats, so the answer is no guess.
  if (sources().every(({ type }) => video.canPlayType(type) === "")) {
    giveUp();
    continue;
  }
  begin.hidden = false;

  const show = (at: number) => {
    seek.value = String(at);
    seek.style.setProperty("--at", `${(at / Number(seek.max)) * 100}%`);
    now.textContent = `0:${String(Math.floor(at)).padStart(2, "0")}`;
    seek.setAttribute("aria-valuetext", now.textContent);
  };
  const load = () => {
    if (isAsked) return;
    isAsked = true;
    failed.textContent = "";
    player.classList.remove("is-failed");
    video.preload = "auto";
    video.load();
  };
  const turn = () => {
    if (player.classList.contains("is-unplayable")) return;
    if (!video.paused) return video.pause();
    load();
    // Refused, for example to save power: the button stays as it is.
    void video.play().catch(() => {});
  };
  const go = (at: number) => {
    show(at);
    if (video.readyState > 0) return void (video.currentTime = at);
    wanted = at;
    load();
  };
  const tell = () => {
    const isPlaying = !video.paused && !video.ended;
    player.classList.toggle("is-playing", isPlaying);
    toggle.setAttribute("aria-label", isPlaying ? words.pause : words.play);
    if (!isPlaying || begin.hidden) return;
    const hadFocus = document.activeElement === begin;
    begin.hidden = true;
    if (hadFocus) toggle.focus();
  };
  // The next press tries again, from where it was.
  const fail = () => {
    wanted = Number(seek.value);
    isAsked = false;
    video.pause();
    // It said that it can play this one, and could not. The next press takes the other one. A file that it cannot even open
    // needs nothing here: with several sources the browser goes on to the next one itself, and tells the source, not the film.
    if (video.error?.code === MediaError.MEDIA_ERR_DECODE) sources().find(({ src }) => src === video.currentSrc)?.remove();
    if (sources().length === 0) return giveUp();
    player.classList.add("is-failed");
    failed.textContent = words.failure;
  };

  for (const part of [begin, toggle, video]) part.addEventListener("click", turn);
  for (const name of ["play", "pause", "ended"]) video.addEventListener(name, tell);
  for (const name of ["timeupdate", "seeking", "pause"]) video.addEventListener(name, () => wanted === null && show(video.currentTime));
  for (const name of ["waiting", "playing", "pause", "error"]) video.addEventListener(name, () => player.classList.toggle("is-waiting", name === "waiting"));
  // A file that cannot be found is told to its source, and one that breaks off to the film. The browser goes from one source
  // to the next, so only the last one means that there is no film.
  video.addEventListener("error", fail);
  for (const source of sources()) source.addEventListener("error", () => source === sources().at(-1) && fail());
  seek.addEventListener("input", () => {
    begin.hidden = true;
    go(Number(seek.value));
  });
  // A tenth of a second is right for a pointer, and nothing for a key.
  seek.addEventListener("keydown", (event) => {
    const step = { ArrowLeft: -1, ArrowDown: -1, ArrowRight: 1, ArrowUp: 1 }[event.key];
    if (!step || event.altKey || event.ctrlKey || event.metaKey) return;
    event.preventDefault();
    begin.hidden = true;
    go(Math.min(Math.max(Math.round(Number(seek.value)) + step, 0), Number(seek.max)));
  });

  // iPhones only know full screen for the film itself, and only once it is loaded.
  const offer = () => (full.hidden = !document.fullscreenEnabled && !video.webkitSupportsFullscreen);
  offer();
  video.addEventListener("loadedmetadata", () => {
    offer();
    if (wanted !== null) video.currentTime = wanted;
    wanted = null;
  });
  full.addEventListener("click", () => {
    if (document.fullscreenElement) void document.exitFullscreen();
    else if (document.fullscreenEnabled) void player.requestFullscreen().catch(() => {});
    else video.webkitEnterFullscreen?.();
  });
  document.addEventListener("fullscreenchange", () => {
    const isFull = document.fullscreenElement === player;
    player.classList.toggle("is-full", isFull);
    full.title = isFull ? words.exit : words.enter;
    full.setAttribute("aria-label", full.title);
  });
}

export {};
