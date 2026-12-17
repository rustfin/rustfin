// Measures a throwaway Jellyfin for Rustfin's target numbers: memory at idle, during and after a
// full scan, scan time, and how fast a library browse call answers with 1, 10 and 50 clients.
// The container must already be running with the large made-up library at /media (see
// gen-big-library.sh and run-jellyfin.sh). Internet metadata is turned off for every library.
// Usage: bun baseline.ts <base-url> <container-name> [path-to-oha]
// Needs: docker (run through sudo when DOCKER="sudo docker"), oha (https://github.com/hatoo/oha).

const [base, container, oha = "oha"] = process.argv.slice(2);
if (!base || !container) throw new Error("usage: bun baseline.ts <base-url> <container-name> [oha]");
const docker = (process.env.DOCKER ?? "docker").split(" ");
const client = 'MediaBrowser Client="rustfin-trial", Device="baseline", DeviceId="rustfin-trial-baseline", Version="0.0.1"';
let token = "";
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

async function api(method: string, path: string, body?: unknown) {
  const headers: Record<string, string> = { Authorization: token ? `${client}, Token="${token}"` : client };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const res = await fetch(base + path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  const text = await res.text();
  if (!res.ok) throw new Error(`${method} ${path} -> ${res.status} ${text.slice(0, 200)}`);
  return text ? JSON.parse(text) : null;
}

/** Container memory in MiB, as docker stats reports it (the cgroup's usage, page cache excluded). */
function memMiB(): number {
  const out = Bun.spawnSync([...docker, "stats", "--no-stream", "--format", "{{.MemUsage}}", container]).stdout.toString();
  const m = out.match(/([\d.]+)\s*([KMG]i?B)/);
  if (!m) throw new Error(`cannot read memory: ${out}`);
  const n = Number(m[1]);
  return m[2].startsWith("G") ? n * 1024 : m[2].startsWith("K") ? n / 1024 : n;
}
const median = (xs: number[]) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];
async function settledMem(seconds: number) {
  await sleep(seconds * 1000);
  const xs: number[] = [];
  for (let i = 0; i < 5; i++) xs.push(memMiB());
  return Math.round(median(xs));
}

const out: Record<string, unknown> = {};
out.idleAfterStartMiB = await settledMem(60);

// Setup wizard, then sign in.
const info = await api("GET", "/System/Info/Public");
out.version = info.Version;
if (!info.StartupWizardCompleted) {
  await api("POST", "/Startup/Configuration", { UICulture: "en-US", MetadataCountryCode: "US", PreferredMetadataLanguage: "en" });
  await api("GET", "/Startup/User");
  await api("POST", "/Startup/User", { Name: "trial-admin", Password: "admin-pass-1" });
  await api("POST", "/Startup/RemoteAccess", { EnableRemoteAccess: false });
  await api("POST", "/Startup/Complete");
}
const auth = await api("POST", "/Users/AuthenticateByName", { Username: "trial-admin", Pw: "admin-pass-1" });
token = auth.AccessToken;
const userId = auth.User.Id;

const offline = (types: string[]) =>
  types.map((Type) => ({ Type, MetadataFetchers: [], MetadataFetcherOrder: [], ImageFetchers: [], ImageFetcherOrder: [] }));
for (const [name, type, path, types] of [
  ["Movies", "movies", "/media/movies", ["Movie"]],
  ["Shows", "tvshows", "/media/shows", ["Series", "Season", "Episode"]],
] as const) {
  await api("POST", `/Library/VirtualFolders?name=${name}&collectionType=${type}&refreshLibrary=false`, {
    LibraryOptions: {
      PathInfos: [{ Path: path }],
      EnableRealtimeMonitor: false,
      EnableChapterImageExtraction: false,
      ExtractChapterImagesDuringLibraryScan: false,
      EnableTrickplayImageExtraction: false,
      ExtractTrickplayImagesDuringLibraryScan: false,
      SaveLocalMetadata: false,
      MetadataSavers: [],
      TypeOptions: offline([...types]),
    },
  });
}
out.idleEmptyLibraryMiB = await settledMem(30);

/** Starts a library scan and waits for it to finish; returns seconds and peak memory. */
async function scan() {
  const t0 = performance.now();
  await api("POST", "/Library/Refresh");
  let seenRunning = false;
  let peak = 0;
  for (;;) {
    peak = Math.max(peak, memMiB());
    const tasks: { Key: string; State: string }[] = await api("GET", "/ScheduledTasks");
    const state = tasks.find((t) => t.Key === "RefreshLibrary")?.State;
    if (state === "Running") seenRunning = true;
    if (seenRunning && state === "Idle") break;
    if (!seenRunning && performance.now() - t0 > 30_000) throw new Error("scan never started");
    await sleep(1000);
  }
  return { seconds: Math.round((performance.now() - t0) / 100) / 10, peakMiB: Math.round(peak) };
}
out.fullScan = await scan();
const count = async (t: string) =>
  (await api("GET", `/Items?userId=${userId}&recursive=true&includeItemTypes=${t}&limit=0`)).TotalRecordCount;
out.itemsAfterScan = { movies: await count("Movie"), episodes: await count("Episode"), series: await count("Series") };
out.afterScanMiB = await settledMem(60);
out.rescanNoChanges = await scan();
out.afterRescanMiB = await settledMem(30);

// The call the web app makes to show the first page of the movie library.
const folders: { Name: string; ItemId: string }[] = await api("GET", "/Library/VirtualFolders");
const movies = folders.find((f) => f.Name === "Movies")!.ItemId;
const browse =
  `${base}/Items?userId=${userId}&parentId=${movies}&includeItemTypes=Movie&recursive=true` +
  "&sortBy=SortName&sortOrder=Ascending&startIndex=0&limit=100" +
  "&fields=PrimaryImageAspectRatio,SortName,Path&imageTypeLimit=1&enableImageTypes=Primary,Backdrop,Thumb";
out.browseUrl = browse.replace(base, "").replace(userId, "<user>").replace(movies, "<library>");
const load: Record<string, unknown> = {};
for (const c of [1, 10, 50]) {
  let peak = 0;
  const watcher = setInterval(() => (peak = Math.max(peak, memMiB())), 2000);
  const p = Bun.spawn([oha, "-z", "20s", "-c", String(c), "--no-tui", "--output-format", "json", "-H", `Authorization: ${client}, Token="${token}"`, browse], { stdout: "pipe" });
  const text = await new Response(p.stdout).text();
  await p.exited;
  clearInterval(watcher);
  const r = JSON.parse(text);
  const pct = r.latencyPercentiles;
  load[`clients_${c}`] = {
    rps: Math.round(r.summary.requestsPerSec * 10) / 10,
    successRate: r.summary.successRate,
    p50ms: Math.round(pct.p50 * 1000),
    p95ms: Math.round(pct.p95 * 1000),
    p99ms: Math.round(pct.p99 * 1000),
    statusCodes: r.statusCodeDistribution,
    peakMiB: Math.round(peak),
  };
}
out.browse = load;
out.afterLoadMiB = await settledMem(30);
console.log(JSON.stringify(out, null, 2));
