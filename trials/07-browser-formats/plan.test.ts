// Checks the route planner on the case this trial found: a browser that plays the MKV picture
// natively but drops DTS sound must not be sent down the native route.
import { expect, test } from "bun:test";
import { plan, type Capabilities, type Clip } from "./src/plan";

const dtsClip: Clip = { file: "x.mkv", container: "mkv", video: "h264", audio: "dts" };
const base: Capabilities = { native: { "h264@mkv": true, "dts@mkv": false }, remux: { h264: true, dts: true }, webcodecs: {}, hdrScreen: false };

test("silent native playback is skipped for remux", () => {
  expect(plan(base, dtsClip).route).toBe("remux");
});

test("falls back to webcodecs, then the server", () => {
  const noRemux = { ...base, remux: { h264: true, dts: false }, webcodecs: { h264: true, dts: true } };
  expect(plan(noRemux, dtsClip).route).toBe("webcodecs");
  expect(plan({ ...noRemux, webcodecs: { h264: true } }, dtsClip).route).toBe("server");
});
