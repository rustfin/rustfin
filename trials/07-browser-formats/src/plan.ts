// Clip catalog and the route planner: given a device-test result, which way to play a file.
import type { Route } from "./play";

export type Container = "mp4" | "mkv" | "webm";
export type VCodec = "h264" | "hevc8" | "hevc10" | "av1" | "vp9";
export type ACodec = "aac" | "opus" | "ac3" | "eac3" | "dts";

export interface Clip {
  file: string;
  container: Container;
  video?: VCodec;
  audio?: ACodec;
  hdr?: boolean;
}

export const CLIPS: Clip[] = [
  { file: "clips/mkv-h264-dts.mkv", container: "mkv", video: "h264", audio: "dts" },
  { file: "clips/mkv-hevc10-hdr10-ac3.mkv", container: "mkv", video: "hevc10", audio: "ac3", hdr: true },
  { file: "clips/mkv-av1-opus.mkv", container: "mkv", video: "av1", audio: "opus" },
  { file: "clips/mp4-h264-aac.mp4", container: "mp4", video: "h264", audio: "aac" },
];

// One codec under test per probe. Audio probes also hold a 720p H.264 (VP9 in WebM) picture,
// since a browser can play an audio codec alone yet stall when it sits next to real-size video.
export const PROBES: Clip[] = [
  { file: "clips/probe/v-h264.mp4", container: "mp4", video: "h264" },
  { file: "clips/probe/v-h264.mkv", container: "mkv", video: "h264" },
  { file: "clips/probe/v-hevc8.mp4", container: "mp4", video: "hevc8" },
  { file: "clips/probe/v-hevc10-hdr.mp4", container: "mp4", video: "hevc10", hdr: true },
  { file: "clips/probe/v-hevc10-hdr.mkv", container: "mkv", video: "hevc10", hdr: true },
  { file: "clips/probe/v-av1.mp4", container: "mp4", video: "av1" },
  { file: "clips/probe/v-av1.mkv", container: "mkv", video: "av1" },
  { file: "clips/probe/v-vp9.webm", container: "webm", video: "vp9" },
  { file: "clips/probe/a-aac.mp4", container: "mp4", audio: "aac" },
  { file: "clips/probe/a-opus.webm", container: "webm", audio: "opus" },
  { file: "clips/probe/a-opus.mkv", container: "mkv", audio: "opus" },
  { file: "clips/probe/a-ac3.mp4", container: "mp4", audio: "ac3" },
  { file: "clips/probe/a-ac3.mkv", container: "mkv", audio: "ac3" },
  { file: "clips/probe/a-eac3.mp4", container: "mp4", audio: "eac3" },
  { file: "clips/probe/a-dts.mp4", container: "mp4", audio: "dts" },
  { file: "clips/probe/a-dts.mkv", container: "mkv", audio: "dts" },
];

/** What the device test learned: did this codec really play, per route and container. */
export interface Capabilities {
  // key: `${codec}@${container}` for native, `${codec}` for the other routes
  native: Record<string, boolean>;
  remux: Record<string, boolean>;
  webcodecs: Record<string, boolean>;
  libmedia?: Record<string, boolean>;
  hdrScreen: boolean;
}

export interface PlanResult {
  route: Route | "server";
  why: string;
}

/**
 * Picks the cheapest route that the device test saw work for both tracks.
 * Order: native (no extra code), remux (browser decodes video, keeps HDR and hardware decode),
 * webcodecs (page decodes, no HDR), then the server converts. libmedia is measured for comparison
 * but is not part of the picked stack (see docs/trials/07-browser-formats.md).
 */
export function plan(c: Capabilities, clip: Clip): PlanResult {
  const v = clip.video;
  const a = clip.audio;
  const nativeOk = (!v || c.native[`${v}@${clip.container}`]) && (!a || c.native[`${a}@${clip.container}`]);
  if (nativeOk) return { route: "native", why: "browser plays the file as is" };
  // Remux copies video; audio is copied when MSE takes it, otherwise re-encoded in the page.
  const remuxAudio = !a || c.remux[a];
  if ((!v || c.remux[v]) && remuxAudio) return { route: "remux", why: "video copied into MP4 for the browser's decoder" };
  if ((!v || c.webcodecs[v]) && (!a || c.webcodecs[a])) {
    return { route: "webcodecs", why: clip.hdr ? "decoded in page; HDR shown as SDR" : "decoded in page" };
  }
  return { route: "server", why: "no browser route passed the device test" };
}
