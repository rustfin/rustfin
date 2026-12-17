// Seeds a fresh throwaway Jellyfin through its public HTTP API: finishes the setup wizard, adds
// libraries with internet metadata off, scans, adds made-up users with different access rules, and
// makes activity (watched, resume points, play counts, favorites, a playlist, a collection, a manual
// edit with locked fields, a custom image). Prints the ids it made as JSON.
// Usage: bun seed.ts <base-url>

const base = process.argv[2] ?? "http://127.0.0.1:18611";
const client = 'MediaBrowser Client="rustfin-trial", Device="seed", DeviceId="rustfin-trial-seed", Version="0.0.1"';
let token = "";

async function api(method: string, path: string, body?: unknown, contentType = "application/json") {
  const headers: Record<string, string> = {
    Authorization: token ? `${client}, Token="${token}"` : client,
  };
  let payload: BodyInit | undefined;
  if (body !== undefined) {
    headers["Content-Type"] = contentType;
    payload = typeof body === "string" ? body : JSON.stringify(body);
  }
  const res = await fetch(base + path, { method, headers, body: payload });
  const text = await res.text();
  if (!res.ok) throw new Error(`${method} ${path} -> ${res.status} ${text.slice(0, 300)}`);
  return text ? JSON.parse(text) : null;
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

// --- setup wizard ---
const info = await api("GET", "/System/Info/Public");
const version: string = info.Version;
if (!info.StartupWizardCompleted) {
  await api("POST", "/Startup/Configuration", {
    UICulture: "en-US",
    MetadataCountryCode: "US",
    PreferredMetadataLanguage: "en",
  });
  await api("GET", "/Startup/User");
  await api("POST", "/Startup/User", { Name: "trial-admin", Password: "admin-pass-1" });
  await api("POST", "/Startup/RemoteAccess", { EnableRemoteAccess: false });
  await api("POST", "/Startup/Complete");
}
const auth = await api("POST", "/Users/AuthenticateByName", { Username: "trial-admin", Pw: "admin-pass-1" });
token = auth.AccessToken;
const adminId: string = auth.User.Id;

// --- libraries, internet metadata off ---
const offline = (types: string[]) =>
  types.map((Type) => ({ Type, MetadataFetchers: [], MetadataFetcherOrder: [], ImageFetchers: [], ImageFetcherOrder: [] }));
const libOptions = (path: string, types: string[]) => ({
  LibraryOptions: {
    PathInfos: [{ Path: path }],
    EnableRealtimeMonitor: false,
    EnableChapterImageExtraction: false,
    ExtractChapterImagesDuringLibraryScan: false,
    EnableTrickplayImageExtraction: false,
    ExtractTrickplayImagesDuringLibraryScan: false,
    SaveLocalMetadata: false,
    MetadataSavers: [],
    DisabledLocalMetadataReaders: [],
    TypeOptions: offline(types),
  },
});
const existing: { Name: string }[] = await api("GET", "/Library/VirtualFolders");
const libs: [string, string, string, string[]][] = [
  ["Movies", "movies", "/media/movies", ["Movie"]],
  ["Shows", "tvshows", "/media/shows", ["Series", "Season", "Episode"]],
  ["Kids", "movies", "/media/kids", ["Movie"]],
];
for (const [name, type, path, types] of libs) {
  if (existing.some((l) => l.Name === name)) continue;
  await api(
    "POST",
    `/Library/VirtualFolders?name=${encodeURIComponent(name)}&collectionType=${type}&refreshLibrary=false`,
    libOptions(path, types),
  );
}
await api("POST", "/Library/Refresh");
// Wait for the scan: the library-scan task goes back to Idle.
for (let i = 0; i < 600; i++) {
  await sleep(1000);
  const tasks: { Key: string; State: string }[] = await api("GET", "/ScheduledTasks");
  const scan = tasks.find((t) => t.Key === "RefreshLibrary");
  if (i > 2 && scan?.State === "Idle") break;
}
const folders: { Name: string; ItemId: string }[] = await api("GET", "/Library/VirtualFolders");
const folderId = (n: string) => folders.find((f) => f.Name === n)!.ItemId;

const items = async (q: string) =>
  (await api("GET", `/Items?userId=${adminId}&recursive=true&fields=Path,Tags,LockedFields&${q}`)).Items as {
    Id: string;
    Name: string;
  }[];
const movies = await items("includeItemTypes=Movie&sortBy=SortName");
const episodes = await items("includeItemTypes=Episode&sortBy=SortName");
const byName = (n: string) => {
  // With metadata fetching off, a movie keeps its folder name, year included.
  const hit = (x: { Name: string }) => x.Name === n || x.Name.startsWith(`${n} (`);
  const m = movies.find(hit) ?? episodes.find(hit);
  if (!m) throw new Error(`item not found after scan: ${n}`);
  return m.Id;
};

// --- ratings and tags (manual edits), one with locked fields ---
async function editItem(id: string, change: (dto: Record<string, unknown>) => void) {
  const dto = await api("GET", `/Items/${id}?userId=${adminId}`);
  change(dto);
  await api("POST", `/Items/${id}`, dto);
}
const one = byName("Test Movie One");
await editItem(one, (d) => {
  d.Name = "Test Movie One (Edited)";
  d.Overview = "A hand-written overview for the trial.";
  d.OfficialRating = "PG-13";
  d.LockedFields = ["Name", "Overview"];
});
await editItem(byName("Test Movie Three"), (d) => {
  d.OfficialRating = "R";
  d.Tags = ["scary"];
});
await editItem(byName("Test Movie Four"), (d) => {
  d.OfficialRating = "PG";
  d.LockData = true;
});
const kidsItems = await items(`parentId=${folderId("Kids")}&includeItemTypes=Movie`);
for (const k of kidsItems) await editItem(k.Id, (d) => (d.OfficialRating = "G"));

// --- custom image (a test-pattern PNG made by FFmpeg) ---
const png = Bun.spawnSync([
  "ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "smptebars=size=200x300", "-frames:v", "1",
  "-f", "image2pipe", "-vcodec", "png", "-",
]).stdout;
await api("POST", `/Items/${byName("Test Movie Two")}/Images/Primary`, Buffer.from(png).toString("base64"), "image/png");

// --- users ---
const ratings: { Name: string; Value: number }[] = await api("GET", "/Localization/ParentalRatings");
const ratingValue = (n: string) => ratings.find((r) => r.Name === n)?.Value;

async function user(name: string, password: string, policy: (p: Record<string, unknown>) => void) {
  const all: { Name: string; Id: string }[] = await api("GET", "/Users");
  let u = all.find((x) => x.Name === name);
  if (!u) u = await api("POST", "/Users/New", { Name: name, Password: password });
  const full = await api("GET", `/Users/${u!.Id}`);
  policy(full.Policy);
  await api("POST", `/Users/${u!.Id}/Policy`, full.Policy);
  return u!.Id;
}
const users = {
  admin: adminId,
  admin2: await user("trial-admin2", "admin2-pass", (p) => (p.IsAdministrator = true)),
  regular: await user("trial-regular", "regular-pass", () => {}),
  nopass: await user("trial-nopass", "", () => {}),
  kid: await user("trial-kid", "kid-pass", (p) => {
    p.EnableAllFolders = false;
    p.EnabledFolders = [folderId("Kids")];
    p.MaxParentalRating = ratingValue("PG") ?? ratingValue("TV-PG");
    p.BlockUnratedItems = ["Movie", "Series"];
    p.EnableContentDownloading = false;
    p.EnableRemoteAccess = false;
  }),
  teen: await user("trial-teen", "teen-pass", (p) => {
    p.MaxParentalRating = ratingValue("PG-13");
    p.BlockedTags = ["scary"];
    p.AllowedTags = [];
    p.AccessSchedules = [{ DayOfWeek: "Everyday", StartHour: 7, EndHour: 21 }];
    p.EnableAllDevices = true;
    p.MaxActiveSessions = 1;
  }),
  disabled: await user("trial-disabled", "disabled-pass", (p) => (p.IsDisabled = true)),
  hidden: await user("trial-hidden", "hidden-pass", (p) => {
    p.IsHidden = true;
    p.EnableAllFolders = false;
    p.EnabledFolders = [folderId("Movies"), folderId("Shows")];
    p.BlockedMediaFolders = [];
  }),
};
// User profile image for one user.
await api("POST", `/UserImage?userId=${users.regular}`, Buffer.from(png).toString("base64"), "image/png");

// --- activity ---
async function userData(uid: string, id: string, data: Record<string, unknown>) {
  await api("POST", `/UserItems/${id}/UserData?userId=${uid}`, data);
}
const r = users.regular;
await api("POST", `/UserPlayedItems/${one}?userId=${r}`);
await userData(r, byName("Test Movie Two"), { Played: true, PlayCount: 3, LastPlayedDate: "2026-01-02T03:04:05Z" });
await userData(r, byName("Test Movie Four"), { PlaybackPositionTicks: 25_000_000, Played: false, LastPlayedDate: "2026-02-03T04:05:06Z" });
await api("POST", `/UserFavoriteItems/${byName("Test Movie Three")}?userId=${r}`);
await api("POST", `/UserFavoriteItems/${one}?userId=${r}`);
await api("POST", `/UserItems/${byName("Test Movie Five")}/Rating?userId=${r}&likes=true`);
for (const e of episodes.slice(0, 2)) await api("POST", `/UserPlayedItems/${e.Id}?userId=${r}`);
await userData(r, episodes[2].Id, { PlaybackPositionTicks: 10_000_000 });
await api("POST", `/UserPlayedItems/${byName("Test Movie Five")}?userId=${adminId}`);
await api("POST", `/UserFavoriteItems/${kidsItems[0].Id}?userId=${users.kid}`);

const playlist = await api("POST", "/Playlists", {
  Name: "Trial Playlist",
  Ids: [one, byName("Test Movie Two"), episodes[0].Id],
  UserId: r,
  MediaType: "Video",
});
const collection = await api(
  "POST",
  `/Collections?name=${encodeURIComponent("Trial Collection")}&ids=${[one, byName("Test Movie Four")].join(",")}`,
);

const out = {
  version,
  users,
  libraries: Object.fromEntries(folders.map((f) => [f.Name, f.ItemId])),
  playlist: playlist.Id,
  collection: collection.Id,
  movies: movies.length,
  episodes: episodes.length,
};

console.log(JSON.stringify(out, null, 2));
