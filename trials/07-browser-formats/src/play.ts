// The four ways this trial plays a file in the browser, each returning the same measurements.
//   native    <video src>, no help.
//   remux     Mediabunny rewrites MKV into fragmented MP4 in the page and feeds it to Media Source
//             Extensions (MSE). Video is copied as is, so the browser's own (often hardware) decoder
//             and HDR output are used; audio the browser can't play (DTS, AC-3) is decoded in WASM
//             and re-encoded to AAC or Opus.
//   webcodecs Mediabunny decodes with WebCodecs (WASM for DTS/AC-3) and the page draws frames on a
//             canvas and schedules audio in WebAudio. Works without MSE, but no HDR output.
//   libmedia  libmedia's AVPlayer, a complete player with WASM fallback decoders, for comparison.
import {
  ALL_FORMATS,
  AudioBufferSink,
  CanvasSink,
  Conversion,
  Input,
  Mp4OutputFormat,
  Output,
  StreamTarget,
  UrlSource,
  canEncodeAudio,
  type ConversionAudioOptions,
} from "mediabunny";

// The WASM audio decoders are about 1.1 MB (AC-3/E-AC-3) and 1.6 MB (DTS) of script each, so they
// load only when a file needs them.
const extraDecoders: Record<string, () => Promise<void>> = {
  ac3: () => import("@mediabunny/ac3").then((m) => m.registerAc3Decoder()),
  eac3: () => import("@mediabunny/ac3").then((m) => m.registerAc3Decoder()),
  dts: () => import("@mediabunny/dts").then((m) => m.registerDtsDecoder()),
};
const loaded = new Map<string, Promise<void>>();
async function openInput(url: string): Promise<Input> {
  const input = new Input({ source: new UrlSource(url), formats: ALL_FORMATS });
  const codec = await (await input.getPrimaryAudioTrack())?.getCodec();
  const load = codec ? extraDecoders[codec] : undefined;
  if (codec && load) {
    if (!loaded.has(codec)) loaded.set(codec, load());
    await loaded.get(codec);
  }
  return input;
}

export type Route = "native" | "remux" | "webcodecs" | "libmedia";
export const ROUTES: Route[] = ["native", "remux", "webcodecs", "libmedia"];

export interface PlayResult {
  route: Route;
  ok: boolean; // media time moved forward and (if the file has video) frames were shown
  video: boolean | null; // frames shown; null when the file has no video
  audio: boolean | null; // audio was decoded; null when the browser can't tell us
  error?: string;
  firstFrameMs?: number; // from pressing play to the first frame (or first audio for audio-only)
  playedSeconds: number;
  framesShown?: number;
  framesDropped?: number;
  hdrOut?: boolean; // the page reached an HDR-capable output path
  // Keeping up: wall time from first frame to the end of playback, against media time played. A
  // route that keeps up spends about as long as the media it played.
  playWallMs?: number;
  stalls?: number; // <video> "waiting" events after the first frame, or late audio buffers (webcodecs)
  notes: string[];
}

export interface PlayOptions {
  maxSeconds: number;
  hasVideo: boolean;
  hasAudio: boolean;
  stallMs?: number;
  // Probes play muted: browsers only let unmuted media start right after a tap, and the device
  // test runs dozens of probes from one tap. Muted media still decodes its audio.
  muted?: boolean;
}

// Browsers only start an AudioContext inside a tap. The page calls this in its click handler and
// every later WebAudio playback reuses the one context.
let sharedAudio: AudioContext | undefined;
export function unlockAudio(): void {
  sharedAudio ??= new AudioContext();
  void sharedAudio.resume();
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const errText = (e: unknown) => (e instanceof Error ? `${e.name}: ${e.message}` : String(e));

export function play(url: string, route: Route, host: HTMLElement, o: PlayOptions): Promise<PlayResult> {
  host.replaceChildren();
  const run = { native: playNative, remux: playRemux, webcodecs: playWebCodecs, libmedia: playLibmedia }[route];
  // A route that hangs (never fires an event) counts as a failure, not a stuck test.
  const limit = (o.maxSeconds + 20) * 1000;
  const timeout = sleep(limit).then(() => {
    throw new Error(`no result after ${limit / 1000} s`);
  });
  return Promise.race([run(url, host, o), timeout]).catch((e) => ({
    route,
    ok: false,
    video: o.hasVideo ? false : null,
    audio: o.hasAudio ? false : null,
    error: errText(e),
    playedSeconds: 0,
    notes: [],
  }));
}

// ---- shared <video> measurement (native and remux) ----

type Vid = HTMLVideoElement & {
  webkitAudioDecodedByteCount?: number;
  mozHasAudio?: boolean;
  audioTracks?: { length: number };
};

async function watchVideoElement(v: Vid, route: Route, o: PlayOptions, t0: number, notes: string[], failed: () => string | undefined): Promise<PlayResult> {
  let firstFrameMs: number | undefined;
  let frames = 0;
  if ("requestVideoFrameCallback" in v) {
    const onFrame = () => {
      frames++;
      firstFrameMs ??= performance.now() - t0;
      v.requestVideoFrameCallback(onFrame);
    };
    v.requestVideoFrameCallback(onFrame);
  }
  let elementError: string | undefined;
  let stalls = 0;
  v.addEventListener("error", () => (elementError = `MediaError ${v.error?.code}: ${v.error?.message ?? ""}`));
  v.addEventListener("waiting", () => firstFrameMs !== undefined && stalls++);
  try {
    await v.play();
  } catch (e) {
    elementError ??= errText(e);
  }
  let last = -1;
  let lastMove = performance.now();
  const stallMs = o.stallMs ?? 6000;
  while (!elementError && !failed() && !v.ended && v.currentTime < o.maxSeconds) {
    if (v.currentTime !== last) {
      last = v.currentTime;
      lastMove = performance.now();
      if (!o.hasVideo && v.currentTime > 0) firstFrameMs ??= performance.now() - t0;
    } else if (performance.now() - lastMove > stallMs) {
      notes.push(`stalled at ${v.currentTime.toFixed(2)} s (readyState ${v.readyState})`);
      break;
    }
    await sleep(50);
  }
  const endMs = performance.now() - t0;
  v.pause();
  const q = v.getVideoPlaybackQuality?.();
  // Each engine exposes "did audio decode" differently; none is standard.
  let audio: boolean | null = null;
  if (o.hasAudio) {
    if (typeof v.webkitAudioDecodedByteCount === "number") audio = v.webkitAudioDecodedByteCount > 0;
    else if (typeof v.mozHasAudio === "boolean") audio = v.mozHasAudio;
    else if (v.audioTracks) audio = v.audioTracks.length > 0;
  } else audio = null;
  const played = v.currentTime;
  const err = elementError ?? failed();
  const video = o.hasVideo ? frames > 0 || (q?.totalVideoFrames ?? 0) > 0 : null;
  return {
    route,
    ok: !err && played > Math.min(0.5, o.maxSeconds / 2) && video !== false,
    video,
    audio,
    error: err,
    firstFrameMs,
    playedSeconds: played,
    framesShown: q ? q.totalVideoFrames - q.droppedVideoFrames : frames,
    framesDropped: q?.droppedVideoFrames,
    hdrOut: o.hasVideo ? matchMedia("(video-dynamic-range: high)").matches : undefined,
    playWallMs: firstFrameMs === undefined ? undefined : endMs - firstFrameMs,
    stalls,
    notes,
  };
}

function newVideo(host: HTMLElement, o: PlayOptions): Vid {
  const v = document.createElement(o.hasVideo ? "video" : "audio") as Vid;
  v.muted = !!o.muted;
  v.playsInline = true;
  v.controls = true;
  host.append(v);
  return v;
}

// ---- native ----

async function playNative(url: string, host: HTMLElement, o: PlayOptions): Promise<PlayResult> {
  const v = newVideo(host, o);
  const t0 = performance.now();
  v.src = url;
  return watchVideoElement(v, "native", o, t0, [], () => undefined);
}

// ---- remux: MKV -> fragmented MP4 -> MSE ----

const MSE: typeof MediaSource | undefined =
  // iOS Safari only has ManagedMediaSource.
  (globalThis as { ManagedMediaSource?: typeof MediaSource }).ManagedMediaSource ?? globalThis.MediaSource;

async function audioPlan(input: Input): Promise<{ opts: ConversionAudioOptions; note: string } | null> {
  const at = await input.getPrimaryAudioTrack();
  if (!at) return null;
  const codec = await at.getCodec();
  const param = await at.getCodecParameterString();
  if (param && MSE?.isTypeSupported(`audio/mp4; codecs="${param}"`)) return { opts: {}, note: `audio ${codec} copied` };
  // ponytail: always downmix to stereo when re-encoding; a 5.1 AAC output is the upgrade if a
  // device test ever shows a browser that passes surround through.
  for (const target of ["aac", "opus"] as const) {
    if (MSE?.isTypeSupported(`audio/mp4; codecs="${target === "aac" ? "mp4a.40.2" : "opus"}"`) && (await canEncodeAudio(target))) {
      return { opts: { codec: target, numberOfChannels: 2, forceTranscode: true }, note: `audio ${codec} -> ${target} in page` };
    }
  }
  throw new Error(`no AAC or Opus encoder to re-encode ${codec}`);
}

async function playRemux(url: string, host: HTMLElement, o: PlayOptions): Promise<PlayResult> {
  if (!MSE) throw new Error("no MediaSource in this browser");
  const notes: string[] = [];
  const t0 = performance.now();
  const input = await openInput(url);
  const audio = await audioPlan(input);
  if (audio) notes.push(audio.note);

  const queue: Uint8Array[] = [];
  let expected = 0;
  let failure: string | undefined;
  let wake = () => {};
  const target = new StreamTarget(
    new WritableStream({
      write(chunk) {
        // MSE takes bytes in order only; fragmented MP4 output should never seek back.
        if (chunk.position !== expected) failure ??= `muxer wrote at ${chunk.position}, expected ${expected}`;
        expected += chunk.data.byteLength;
        queue.push(chunk.data);
        wake();
      },
    }),
  );
  const output = new Output({ format: new Mp4OutputFormat({ fastStart: "fragmented", minimumFragmentDuration: 1 }), target });
  const conversion = await Conversion.init({
    input,
    output,
    audio: audio?.opts ?? { discard: true },
    showWarnings: false,
  });
  if (!conversion.isValid) throw new Error(`cannot remux: ${conversion.discardedTracks.map((d) => `${d.track.type} ${d.reason}`).join(", ")}`);
  for (const d of conversion.discardedTracks) notes.push(`dropped ${d.track.type}: ${d.reason}`);
  // ponytail: converts the whole file as fast as it can and lets MSE buffer it. Fine for 12 s
  // clips; a real player pauses the conversion (pauseSignal / execute({until})) near the buffer goal.
  let done = false;
  const converting = conversion.execute().then(
    () => ((done = true), wake()),
    (e) => ((failure ??= `conversion: ${errText(e)}`), (done = true), wake()),
  );

  const v = newVideo(host, o);
  (v as HTMLVideoElement & { disableRemotePlayback: boolean }).disableRemotePlayback = true; // needed by ManagedMediaSource
  const ms = new MSE();
  v.src = URL.createObjectURL(ms);
  await new Promise((r) => ms.addEventListener("sourceopen", r, { once: true }));
  const mime = await output.getMimeType();
  notes.push(`MSE type ${mime}`);
  if (!MSE.isTypeSupported(mime)) throw new Error(`MSE rejects ${mime}`);
  const sb = ms.addSourceBuffer(mime);

  // Pump the muxer output into the SourceBuffer, one append at a time.
  const pump = (async () => {
    while (!failure) {
      const next = queue.shift();
      if (!next) {
        if (done) break;
        await new Promise<void>((r) => (wake = r));
        continue;
      }
      await new Promise<void>((res, rej) => {
        sb.addEventListener("updateend", () => res(), { once: true });
        sb.addEventListener("error", () => rej(new Error("SourceBuffer error")), { once: true });
        sb.appendBuffer(next as Uint8Array<ArrayBuffer>);
      }).catch((e) => (failure ??= errText(e)));
    }
    if (!failure && ms.readyState === "open") ms.endOfStream();
  })();
  const result = await watchVideoElement(v, "remux", o, t0, notes, () => failure);
  await conversion.cancel().catch(() => {});
  await Promise.race([converting, pump, sleep(100)]);
  return result;
}

// ---- webcodecs: decode in page, draw to canvas, schedule audio in WebAudio ----

async function playWebCodecs(url: string, host: HTMLElement, o: PlayOptions): Promise<PlayResult> {
  const notes: string[] = [];
  const t0 = performance.now();
  const input = await openInput(url);
  const vt = await input.getPrimaryVideoTrack();
  const at = await input.getPrimaryAudioTrack();
  if (vt && !(await vt.canDecode())) throw new Error(`cannot decode video ${await vt.getCodec()}`);
  if (at && !(await at.canDecode())) throw new Error(`cannot decode audio ${await at.getCodec()}`);
  if (vt && (await vt.hasHighDynamicRange())) notes.push("HDR source drawn on an SDR canvas (browser color conversion, no tone mapping)");

  // The audio clock drives the video when there is audio; otherwise the page clock does.
  const ac = at ? (sharedAudio ?? new AudioContext()) : null;
  if (ac) {
    // A browser with no audio output never resumes; fail fast instead of hanging.
    const resumed = await Promise.race([ac.resume().then(() => true), sleep(3000).then(() => false)]);
    if (!resumed) throw new Error(`AudioContext stuck in "${ac.state}" (no audio output?)`);
  }
  let out: AudioNode | undefined;
  if (ac) {
    const gain = ac.createGain();
    gain.gain.value = o.muted ? 0 : 1;
    gain.connect(ac.destination);
    out = gain;
  }
  const clock = () => (ac ? ac.currentTime : performance.now() / 1000);
  let start = Number.NaN; // clock time of media time 0
  const now = () => (Number.isNaN(start) ? 0 : clock() - start);
  let firstFrameMs: number | undefined;
  let framesShown = 0;
  let framesDropped = 0;
  let audioOk = false;
  let lateAudio = 0; // buffers that arrived after their play time: a gap in the sound
  let stop = false;
  let mediaEnd = 0; // end of the last scheduled audio or drawn frame
  start = clock() + 0.3; // small lead so the first buffers are scheduled in time

  const audioLoop = (async () => {
    if (!at || !ac || !out) return;
    for await (const { buffer, timestamp } of new AudioBufferSink(at).buffers(0)) {
      if (stop || timestamp > o.maxSeconds) break;
      const node = ac.createBufferSource();
      node.buffer = buffer;
      node.connect(out);
      if (start + timestamp < ac.currentTime && timestamp > 0) lateAudio++;
      node.start(Math.max(start + timestamp, ac.currentTime));
      audioOk = true;
      mediaEnd = Math.max(mediaEnd, timestamp + buffer.duration);
      if (!vt) firstFrameMs ??= performance.now() - t0;
      while (!stop && timestamp - now() > 1) await sleep(100); // keep about a second scheduled
    }
  })();

  let canvas: HTMLCanvasElement | undefined;
  const videoLoop = (async () => {
    if (!vt) return;
    canvas = document.createElement("canvas");
    canvas.width = await vt.getDisplayWidth();
    canvas.height = await vt.getDisplayHeight();
    canvas.style.maxWidth = "100%";
    host.append(canvas);
    const ctx = canvas.getContext("2d")!;
    for await (const frame of new CanvasSink(vt, { poolSize: 2 }).canvases(0)) {
      if (stop || frame.timestamp > o.maxSeconds) break;
      while (!stop && now() < frame.timestamp) await new Promise((r) => requestAnimationFrame(r));
      if (now() > frame.timestamp + frame.duration * 2) {
        framesDropped++; // decoded too late to show
        continue;
      }
      ctx.drawImage(frame.canvas, 0, 0);
      framesShown++;
      mediaEnd = Math.max(mediaEnd, frame.timestamp + frame.duration);
      firstFrameMs ??= performance.now() - t0;
    }
  })();

  const loops = Promise.all([audioLoop, videoLoop]);
  let error: string | undefined;
  loops.catch((e) => (error = errText(e)));
  const deadline = performance.now() + (o.maxSeconds + 10) * 1000;
  while (!error && now() < o.maxSeconds && performance.now() < deadline) {
    // Decoding runs ahead of the clock; once it is done, wait for the scheduled audio to play out.
    const settled = await Promise.race([loops.then(() => true, () => true), sleep(100).then(() => false)]);
    if (settled && now() >= mediaEnd) break;
    if (settled) await sleep(50);
  }
  const played = Math.min(now(), o.maxSeconds);
  const endMs = performance.now() - t0;
  stop = true;
  if (ac !== sharedAudio) await ac?.close();
  return {
    route: "webcodecs",
    ok: !error && played > Math.min(0.5, o.maxSeconds / 2) && (!vt || framesShown > 0),
    video: vt ? framesShown > 0 : null,
    audio: at ? audioOk : null,
    error,
    firstFrameMs,
    playedSeconds: played,
    framesShown,
    framesDropped,
    hdrOut: vt ? false : undefined,
    // The audio clock never waits, so falling behind shows up as dropped frames and late audio.
    playWallMs: firstFrameMs === undefined ? undefined : endMs - firstFrameMs,
    stalls: lateAudio,
    notes,
  };
}

// ---- libmedia AVPlayer (comparison) ----

interface AVPlayerLike {
  on(ev: string, fn: (...a: unknown[]) => void): void;
  load(src: string): Promise<void>;
  play(): Promise<void>;
  stop(): Promise<void>;
  destroy(): Promise<void>;
  currentTime: bigint | number;
  getStats(): Record<string, unknown>;
  isMSE(): boolean;
}

async function playLibmedia(url: string, host: HTMLElement, o: PlayOptions): Promise<PlayResult> {
  const notes: string[] = [];
  const t0 = performance.now();
  // Loaded at run time from its own prebuilt bundle: it ships webpack chunks and worker files that
  // a second bundler pass would break.
  const libUrl = new URL("/node_modules/@libmedia/avplayer/dist/esm/avplayer.js", location.href).href;
  const mod = await import(libUrl);
  const AVPlayer = mod.default as new (opts: Record<string, unknown>) => AVPlayerLike;
  const box = document.createElement("div");
  box.style.cssText = "width:640px;height:360px;position:relative";
  host.append(box);
  const p = new AVPlayer({ container: box, wasmBaseUrl: "/vendor/libmedia/dist", enableHardware: true, enableWebCodecs: true });
  let firstFrameMs: number | undefined;
  let firstAudio = false;
  let error: string | undefined;
  let ended = false;
  let mediaTime = 0;
  p.on("firstVideoRendered", () => (firstFrameMs ??= performance.now() - t0));
  p.on("firstAudioRendered", () => {
    firstAudio = true;
    if (!o.hasVideo) firstFrameMs ??= performance.now() - t0;
  });
  p.on("error", (e) => (error = `libmedia: ${errText(e)}`));
  p.on("ended", () => (ended = true));
  p.on("time", (t) => (mediaTime = Number(t) / 1000));
  await p.load(new URL(url, location.href).href); // its demuxer runs in a worker, so no relative URLs
  await p.play();
  const deadline = performance.now() + (o.maxSeconds + 15) * 1000;
  while (!error && !ended && mediaTime < o.maxSeconds && performance.now() < deadline) {
    mediaTime = Math.max(mediaTime, Number(p.currentTime) / 1000); // int64 milliseconds
    await sleep(100);
  }
  const endMs = performance.now() - t0;
  const s = p.getStats() as Record<string, unknown>;
  const n = (k: string) => (typeof s[k] === "bigint" ? Number(s[k]) : typeof s[k] === "number" ? (s[k] as number) : undefined);
  const shown = n("videoFrameRenderCount");
  const decoded = n("videoFrameDecodeCount");
  notes.push(`libmedia path: ${p.isMSE() ? "MSE" : "own decode + canvas"}; decoded ${decoded ?? "?"} frames, stutter ${n("videoStutter") ?? "?"}`);
  await p.stop().catch(() => {});
  await p.destroy().catch(() => {});
  return {
    route: "libmedia",
    ok: !error && mediaTime > Math.min(0.5, o.maxSeconds / 2) && (!o.hasVideo || (shown ?? 0) > 0),
    video: o.hasVideo ? (shown ?? 0) > 0 : null,
    audio: o.hasAudio ? firstAudio : null,
    error,
    firstFrameMs,
    playedSeconds: mediaTime,
    framesShown: shown,
    framesDropped: decoded !== undefined && shown !== undefined ? Math.max(0, decoded - shown) : undefined,
    playWallMs: firstFrameMs === undefined ? undefined : endMs - firstFrameMs,
    stalls: n("videoStutter"),
    notes,
  };
}
