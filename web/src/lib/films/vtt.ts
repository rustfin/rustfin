// Reads WebVTT as it comes. A cue counts at the empty line after it, which the server sends along with it.

export type Cue = { start: number; end: number; text: string };

const TIMES = /^(?:(\d+):)?(\d\d):(\d\d)\.(\d{3})[ \t]+-->[ \t]+(?:(\d+):)?(\d\d):(\d\d)\.(\d{3})(?:[ \t]|$)/;

/** In seconds. */
const time = (parts: (string | undefined)[]) => {
  const [hours, minutes, seconds, rest] = parts.map((part) => Number(part ?? 0));
  return hours! * 3600 + minutes! * 60 + seconds! + rest! / 1000;
};

export class VttReader {
  readonly #onCue: (cue: Cue) => void;
  #rest = "";
  #cue: Cue | undefined;

  constructor(onCue: (cue: Cue) => void) {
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
      if (this.#cue?.text) this.#onCue(this.#cue);
      this.#cue = undefined;
    } else if (this.#cue) {
      this.#cue.text += this.#cue.text ? `\n${line}` : line;
    }
  }
}
