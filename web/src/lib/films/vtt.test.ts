// What the reader of subtitles makes of WebVTT, in whatever pieces it comes.
import { expect, test } from "bun:test";
import { type Cue, VttReader } from "./vtt.ts";

function read(...pieces: string[]) {
  const cues: Cue[] = [];
  const reader = new VttReader((cue, isNew) => {
    if (isNew) cues.push(cue);
    else expect(cues.at(-1)).toBe(cue);
  });
  for (const piece of pieces) reader.read(piece);
  return cues;
}

const FILE = [
  "WEBVTT - made up",
  "",
  "STYLE",
  "::cue { color: red }",
  "",
  "NOTE nobody reads this",
  "",
  "7",
  "00:01.500 --> 00:03.000 line:0 align:start",
  "<i>Good morning.</i>",
  "Tea &amp; cake?",
  "",
  "10:59:58.007 --> 11:00:00.000",
  "Late.",
  "",
].join("\n");

const CUES = [
  { start: 1.5, end: 3, text: "<i>Good morning.</i>\nTea &amp; cake?" },
  { start: 39_598.007, end: 39_600, text: "Late." },
];

test("only cues count, with their times and all their lines", () => {
  expect(read(FILE)).toEqual(CUES);
  expect(read(FILE.replaceAll("\n", "\r\n"))).toEqual(CUES);
});

test("it doesn't matter where one piece ends and the next begins", () => {
  expect(read(...FILE)).toEqual(CUES);
  for (let at = 0; at < FILE.length; at++)
    expect(read(FILE.slice(0, at), FILE.slice(at))).toEqual(CUES);
});

test("a line counts before anything comes after it", () => {
  expect(read("WEBVTT\n\n00:01.000 --> 00:02.000\nHello\n")).toEqual([
    { start: 1, end: 2, text: "Hello" },
  ]);
});
