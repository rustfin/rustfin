// Reads WebVTT as it comes. A line of text counts at once, before the next one says that its cue is over: that can be
// ten minutes later, and players' own readers wait for it.

export type Cue = { start: number; end: number; text: string };

const TIMES = /^(?:(\d+):)?(\d\d):(\d\d)\.(\d{3})[ \t]+-->[ \t]+(?:(\d+):)?(\d\d):(\d\d)\.(\d{3})(?:[ \t]|$)/;

/** In seconds. */
const time = (parts: (string | undefined)[]) => {
  const [hours, minutes, seconds, rest] = parts.map((part) => Number(part ?? 0));
  return hours! * 3600 + minutes! * 60 + seconds! + rest! / 1000;
};

export class VttReader {
  readonly #onCue: (cue: Cue, isNew: boolean) => void;
  #rest = "";
  #cue: Cue | undefined;

  /** `onCue` hears of each cue with its first line, and again with each one after that. */
  constructor(onCue: (cue: Cue, isNew: boolean) => void) {
    this.#onCue = onCue;
  }

  read(piece: string) {
    const lines = (this.#rest + piece).split("\n");
    this.#rest = lines.pop()!;
    for (const line of lines) this.#line(line.replace(/\r$/, ""));
  }

  #line(line: string) {
    const times = TIMES.exec(line)?.slice(1);
    if (times) {
      this.#cue = { start: time(times.slice(0, 4)), end: time(times.slice(4)), text: "" };
    } else if (!line) {
      this.#cue = undefined;
    } else if (this.#cue) {
      const isNew = !this.#cue.text;
      this.#cue.text += isNew ? line : `\n${line}`;
      this.#onCue(this.#cue, isNew);
    }
  }
}
