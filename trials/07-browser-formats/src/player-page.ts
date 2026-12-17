// Playback page: plays one clip by a chosen route (?clip=...&route=...), or by the route the
// device test picked (route=auto, needs the device test run first in this tab).
import { play, ROUTES, unlockAudio, type Route } from "./play";
import { CLIPS, plan, type Capabilities } from "./plan";

declare global {
  interface Window {
    __result?: unknown;
  }
}

const q = new URLSearchParams(location.search);
const sel = document.getElementById("clip") as HTMLSelectElement;
const routeSel = document.getElementById("route") as HTMLSelectElement;
for (const c of CLIPS) sel.append(new Option(c.file.replace("clips/", ""), c.file));
for (const r of ["auto", ...ROUTES]) routeSel.append(new Option(r, r));
sel.value = q.get("clip") ?? CLIPS[0].file;
routeSel.value = q.get("route") ?? "auto";
const out = document.getElementById("out")!;

document.getElementById("start")!.addEventListener("click", async () => {
  unlockAudio();
  const clip = CLIPS.find((c) => c.file === sel.value)!;
  let route = routeSel.value as Route | "auto";
  let why = "chosen by hand";
  if (route === "auto") {
    const saved = sessionStorage.getItem("deviceTest");
    if (!saved) {
      out.textContent = "Run the device test first (probe.html), in this tab.";
      return;
    }
    const p = plan((JSON.parse(saved) as { capabilities: Capabilities }).capabilities, clip);
    if (p.route === "server") {
      out.textContent = `This browser needs the server to convert this file: ${p.why}`;
      window.__result = { route: "server", ok: false, why: p.why };
      return;
    }
    route = p.route;
    why = p.why;
  }
  out.textContent = `playing by ${route} (${why})...`;
  const maxSeconds = Number(q.get("max") ?? 10);
  const r = await play(clip.file, route, document.getElementById("host")!, { maxSeconds, hasVideo: !!clip.video, hasAudio: !!clip.audio });
  window.__result = { clip: clip.file, why, ...r };
  out.textContent = JSON.stringify(window.__result, null, 2);
});
