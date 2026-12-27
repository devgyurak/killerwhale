// The controls of the film.
interface Phone extends HTMLVideoElement { webkitEnterFullscreen?: () => void }

for (const player of document.querySelectorAll<HTMLElement>("[data-player]")) {
  const find = <T extends HTMLElement>(name: string) => player.querySelector<T>(`[data-${name}]`)!;
  const video = player.querySelector<Phone>("video")!;
  const [begin, toggle, full, controls] = [find("begin"), find("toggle"), find("full"), find("controls")];
  const [seek, now] = [find<HTMLInputElement>("seek"), find("now")];
  video.controls = false;
  begin.hidden = controls.hidden = false;

  // Refused, for example to save power: the button stays as it is.
  const turn = () => (video.paused ? void video.play().catch(() => {}) : video.pause());
  const show = () => {
    const isPlaying = !video.paused && !video.ended;
    player.classList.toggle("is-playing", isPlaying);
    toggle.setAttribute("aria-label", (isPlaying ? player.dataset.pause : player.dataset.play)!);
    if (isPlaying && !begin.hidden) {
      const hadFocus = document.activeElement === begin;
      begin.hidden = true;
      if (hadFocus) toggle.focus();
    }
  };
  const tell = () => {
    const at = video.currentTime;
    seek.value = String(at);
    seek.style.setProperty("--at", `${(at / Number(seek.max)) * 100}%`);
    now.textContent = `0:${String(Math.floor(at)).padStart(2, "0")}`;
    seek.setAttribute("aria-valuetext", now.textContent);
  };
  for (const part of [begin, toggle, video]) part.addEventListener("click", turn);
  for (const name of ["play", "pause", "ended"]) video.addEventListener(name, show);
  for (const name of ["timeupdate", "seeking", "pause"]) video.addEventListener(name, tell);
  seek.addEventListener("input", () => {
    const at = Number(seek.value);
    begin.hidden = true;
    // Nothing is loaded before the first use, and there is no place to go to yet.
    if (video.readyState > 0) video.currentTime = at;
    else {
      video.addEventListener("loadedmetadata", () => (video.currentTime = Number(seek.value)), { once: true });
      video.preload = "auto";
      video.load();
    }
    seek.style.setProperty("--at", `${(at / Number(seek.max)) * 100}%`);
  });
  full.addEventListener("click", () => {
    if (document.fullscreenElement) void document.exitFullscreen();
    // iPhones only know it for the film itself.
    else if (player.requestFullscreen) void player.requestFullscreen().catch(() => {});
    else video.webkitEnterFullscreen?.();
  });
}

export {};
