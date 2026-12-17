// Shared code for the trial test pages: sign-in, sessions, the player, the log and the frame clock.
const q = new URLSearchParams(location.search);
const logEl = () => document.getElementById("log");
const entries = [];

export function log(msg) {
  const line = `${(performance.now() / 1000).toFixed(2)}s ${msg}`;
  entries.push(line);
  const el = logEl();
  if (el) el.textContent = `${entries.join("\n")}\n`;
  if (window.parent !== window) window.parent.postMessage({ trialLog: line }, "*");
}

export const param = (k, d) => q.get(k) ?? d;

/** Signs in (a stand-in cookie) and opens a playback session; returns the server's answer. */
export async function openSession(video, burn = false) {
  log(navigator.userAgent);
  await fetch("/api/login", { method: "POST" });
  const r = await fetch("/api/session", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ video, burn }),
  });
  if (!r.ok) throw new Error(`session: HTTP ${r.status}`);
  const s = await r.json();
  log(`session ${s.session.slice(0, 8)} for ${video}${burn ? " (burned-in subtitles)" : ""}, ${s.duration.toFixed(1)}s`);
  return s;
}

/** Keeps the pass alive while the page is open, so a long pause doesn't end it. */
export function keepAlive(s, everyMs = s.keepalive_every_ms ?? 10000) {
  return setInterval(async () => {
    const r = await fetch(s.keepalive, { method: "POST" });
    if (!r.ok) log(`keep-alive refused: HTTP ${r.status}`);
  }, everyMs);
}

export async function endSession(s) {
  const r = await fetch(`/api/session/${s.session}`, { method: "DELETE" });
  log(`end session: HTTP ${r.status}`);
}

/**
 * Plays the playlist: Safari's own HLS when canPlayType says so, hls.js otherwise.
 * Recent Chrome also answers "maybe" for HLS, so the native path is kept to Apple's engine
 * (iPhone, Mac Safari), where it is also what AirPlay needs. ?engine=native|hlsjs overrides.
 */
export function attach(video, playlist) {
  const nativeAnswer = video.canPlayType("application/vnd.apple.mpegurl");
  const apple = /Apple/.test(navigator.vendor);
  const hlsjsOk = typeof Hls !== "undefined" && Hls.isSupported();
  const engine = param("engine", nativeAnswer && (apple || !hlsjsOk) ? "native" : "hlsjs");
  log(`canPlayType(HLS)="${nativeAnswer}", using ${engine}`);
  let hls = null;
  if (engine === "native") {
    video.src = playlist;
  } else {
    hls = new Hls({ maxBufferLength: 20 });
    hls.on(Hls.Events.ERROR, (_e, d) => log(`hls.js ${d.fatal ? "FATAL " : ""}${d.type}/${d.details}`));
    hls.loadSource(playlist);
    hls.attachMedia(video);
  }
  for (const ev of ["loadedmetadata", "playing", "seeking", "seeked", "ended", "error"]) {
    video.addEventListener(ev, () =>
      log(`${ev} at ${video.currentTime.toFixed(2)}s${ev === "error" ? ` code ${video.error?.code}` : ""}`),
    );
  }
  return { engine, hls };
}

const barCanvas = document.createElement("canvas");
barCanvas.width = 1280;
barCanvas.height = 20;

/**
 * Reads the red progress bar burned into the test video (y 700..720) and returns the time the
 * shown frame belongs to, or null if the browser won't let the page read video pixels.
 */
export function frameTime(video, duration) {
  try {
    const ctx = barCanvas.getContext("2d", { willReadFrequently: true });
    ctx.drawImage(video, 0, 700, 1280, 20, 0, 0, 1280, 20);
    const row = ctx.getImageData(0, 10, 1280, 1).data;
    let red = 0;
    for (let x = 0; x < 1280; x++) {
      const [r, g, b] = [row[x * 4], row[x * 4 + 1], row[x * 4 + 2]];
      if (r > 150 && g < 90 && b < 90) red++;
    }
    return (red / 1280) * duration;
  } catch (e) {
    log(`frame clock unreadable: ${e.name}`);
    return null;
  }
}

/** Seeks to t; resolves with timings once the player is playing at or past t. */
export function seekTo(video, t) {
  return new Promise((resolve) => {
    const t0 = performance.now();
    let seekedAt = null;
    const onSeeked = () => {
      seekedAt = performance.now() - t0;
    };
    const onTime = () => {
      if (seekedAt == null || video.currentTime < t || video.readyState < 3) return;
      video.removeEventListener("seeked", onSeeked);
      video.removeEventListener("timeupdate", onTime);
      resolve({ target: t, seekedMs: Math.round(seekedAt), playingMs: Math.round(performance.now() - t0) });
    };
    video.addEventListener("seeked", onSeeked);
    video.addEventListener("timeupdate", onTime);
    video.currentTime = t;
    if (video.paused) video.play().catch(() => {});
  });
}

export async function seekRandom(video, duration) {
  const t = 5 + Math.random() * (duration - 15);
  log(`seek to ${t.toFixed(2)}s`);
  const r = await seekTo(video, t);
  const ft = frameTime(video, duration);
  log(
    `playing again after ${r.playingMs} ms (seeked event ${r.seekedMs} ms); player ${video.currentTime.toFixed(2)}s, frame clock ${ft == null ? "n/a" : `${ft.toFixed(2)}s`}`,
  );
  return { ...r, currentTime: video.currentTime, frameTime: ft };
}

/**
 * Counts subtitle-coloured pixels in the grey subtitle band (y 470..680 of 720) of a PNG
 * screenshot of the player. The band is flat grey in the test video, so only subtitles add these.
 */
export async function countSubtitleColours(pngBase64) {
  const blob = await (await fetch(`data:image/png;base64,${pngBase64}`)).blob();
  const img = await createImageBitmap(blob);
  const c = new OffscreenCanvas(img.width, img.height);
  const ctx = c.getContext("2d");
  ctx.drawImage(img, 0, 0);
  const y0 = Math.round((img.height * 470) / 720);
  const y1 = Math.round((img.height * 680) / 720);
  const d = ctx.getImageData(0, y0, img.width, y1 - y0).data;
  const n = { yellow: 0, cyan: 0, magenta: 0, white: 0 };
  // Loose limits: video compression and colour subsampling soften thin coloured strokes.
  for (let i = 0; i < d.length; i += 4) {
    const [r, g, b] = [d[i], d[i + 1], d[i + 2]];
    if (r > 150 && g > 150 && b < Math.min(r, g) / 2) n.yellow++;
    else if (g > 150 && b > 150 && r < Math.min(g, b) / 2) n.cyan++;
    else if (r > 150 && b > 150 && g < Math.min(r, b) / 2) n.magenta++;
    else if (r > 200 && g > 200 && b > 200) n.white++;
  }
  return n;
}
