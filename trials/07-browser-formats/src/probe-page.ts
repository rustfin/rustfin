// Device test: plays each 1 s probe clip by every route and records what really played, next to
// what the browser's own capability answers (canPlayType, MSE, MediaCapabilities, WebCodecs) said.
import { ALL_FORMATS, Input, UrlSource } from "mediabunny";
import { play, unlockAudio, type PlayResult, type Route } from "./play";
import { PROBES, CLIPS, plan, type Capabilities, type Clip } from "./plan";

const MIME: Record<Clip["container"], string> = { mp4: "mp4", mkv: "x-matroska", webm: "webm" };

async function codecString(clip: Clip): Promise<string | null> {
  const input = new Input({ source: new UrlSource(clip.file), formats: ALL_FORMATS });
  const t = clip.video ? await input.getPrimaryVideoTrack() : await input.getPrimaryAudioTrack();
  return (await t?.getCodecParameterString()) ?? null;
}

async function predictions(clip: Clip, codec: string | null) {
  const kind = clip.video ? "video" : "audio";
  const containerType = `${kind}/${MIME[clip.container]}; codecs="${codec}"`;
  const mp4Type = `${kind}/mp4; codecs="${codec}"`;
  const el = document.createElement(kind);
  const MSE = (globalThis as { ManagedMediaSource?: typeof MediaSource }).ManagedMediaSource ?? globalThis.MediaSource;
  const mcConfig = (type: "file" | "media-source", contentType: string): MediaDecodingConfiguration =>
    clip.video
      ? { type, video: { contentType, width: 640, height: 360, bitrate: 1_000_000, framerate: 30, ...(clip.hdr ? { transferFunction: "pq", colorGamut: "rec2020" } : {}) } }
      : { type, audio: { contentType, channels: "2", samplerate: 48000 } };
  const mc = async (type: "file" | "media-source", ct: string) => {
    try {
      const r = await navigator.mediaCapabilities.decodingInfo(mcConfig(type, ct));
      return r.supported ? (r.powerEfficient ? "supported+efficient" : "supported") : "no";
    } catch (e) {
      return `error ${(e as Error).name}`;
    }
  };
  let webcodecs: boolean | string = "no WebCodecs";
  try {
    if (clip.video && "VideoDecoder" in globalThis) webcodecs = (await VideoDecoder.isConfigSupported({ codec: codec! })).supported ?? false;
    if (clip.audio && "AudioDecoder" in globalThis) webcodecs = (await AudioDecoder.isConfigSupported({ codec: codec!, sampleRate: 48000, numberOfChannels: 2 })).supported ?? false;
  } catch (e) {
    webcodecs = `error ${(e as Error).name}`;
  }
  return {
    canPlayType: el.canPlayType(containerType) || "''",
    mseIsTypeSupported_mp4: MSE ? MSE.isTypeSupported(mp4Type) : "no MSE",
    mediaCapabilities_file: await mc("file", containerType),
    mediaCapabilities_mse_mp4: await mc("media-source", mp4Type),
    webcodecsIsConfigSupported: webcodecs,
  };
}

// What each capability API "predicts" for a route, so the JSON can show where they lie.
function predicted(route: Route, p: Awaited<ReturnType<typeof predictions>>, clip: Clip): boolean | null {
  if (route === "native") return p.canPlayType !== "''";
  if (route === "remux") return clip.video ? p.mseIsTypeSupported_mp4 === true : null; // audio may be re-encoded
  if (route === "webcodecs") return clip.audio && ["ac3", "eac3", "dts"].includes(clip.audio) ? null : p.webcodecsIsConfigSupported === true;
  return null;
}

// libmedia is left out by default: each AVPlayer keeps WASM memory after destroy(), and sixteen
// in one tab crashed Chromium's renderer in this trial. Add it with ?routes=native,remux,webcodecs,libmedia.
const DEFAULT_ROUTES: Route[] = ["native", "remux", "webcodecs"];

export async function runDeviceTest(host: HTMLElement, log: (s: string) => void, routes: Route[] = DEFAULT_ROUTES) {
  const started = performance.now();
  const caps: Capabilities = { native: {}, remux: {}, webcodecs: {}, ...(routes.includes("libmedia") ? { libmedia: {} } : {}), hdrScreen: matchMedia("(dynamic-range: high)").matches };
  const probes = [];
  const mismatches: string[] = [];
  for (const clip of PROBES) {
    const codec = await codecString(clip).catch(() => null);
    const p = await predictions(clip, codec);
    const actual: Partial<Record<Route, PlayResult>> = {};
    for (const route of routes) {
      log(`${clip.file} ${route}...`);
      console.log(`probe ${clip.file} ${route}`);
      const t = performance.now();
      actual[route] = await play(clip.file, route, host, { maxSeconds: 0.6, hasVideo: true, hasAudio: !!clip.audio, stallMs: 4000, muted: true });
      // A route "plays" a probe only if the codec under test came through. Audio probes carry a
      // 720p H.264 picture, so for them both tracks must play.
      const r = actual[route]!;
      r.notes.push(`took ${Math.round(performance.now() - t)} ms`);
      const ok = r.ok && r.video === true && (clip.video ? true : r.audio !== false);
      const key = route === "native" ? `${clip.video ?? clip.audio}@${clip.container}` : (clip.video ?? clip.audio)!;
      const seen = caps[route]!;
      seen[key] = seen[key] || ok;
      const pred = predicted(route, p, clip);
      if (pred !== null && pred !== ok) mismatches.push(`${clip.file} ${route}: API said ${pred ? "yes" : "no"}, really ${ok ? "played" : "failed"}`);
    }
    probes.push({ ...clip, codec, predictions: p, actual });
  }
  host.replaceChildren();
  return {
    userAgent: navigator.userAgent,
    hdrScreen: caps.hdrScreen,
    hdrVideoPlane: matchMedia("(video-dynamic-range: high)").matches,
    crossOriginIsolated,
    seconds: Math.round(performance.now() - started) / 1000,
    capabilities: caps,
    plan: Object.fromEntries(CLIPS.map((c) => [c.file, plan(caps, c)])),
    mismatches,
    probes,
  };
}

declare global {
  interface Window {
    __deviceTest?: unknown;
  }
}

const out = document.getElementById("out")!;
const host = document.getElementById("host")!;
document.getElementById("start")!.addEventListener("click", async () => {
  unlockAudio();
  out.textContent = "running...";
  const only = new URLSearchParams(location.search).get("routes");
  const result = await runDeviceTest(host, (s) => (out.textContent = s), only ? (only.split(",") as Route[]) : undefined);
  window.__deviceTest = result;
  sessionStorage.setItem("deviceTest", JSON.stringify(result));
  out.textContent = JSON.stringify(result, null, 2);
});
