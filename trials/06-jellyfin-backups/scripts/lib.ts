// Shared helpers for the trial scripts: a small client for Jellyfin's public HTTP API, the setup
// wizard and sign-in, library options with internet metadata off, and id formatting.

export const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** Jellyfin's database stores ids as upper-case dashed GUIDs; the API uses lower case without dashes. */
export const dashed = (id: string) =>
  id.replace(/-/g, "").replace(/^(.{8})(.{4})(.{4})(.{4})(.{12})$/, "$1-$2-$3-$4-$5").toUpperCase();

export function connect(base: string, device: string) {
  const client = `MediaBrowser Client="rustfin-trial", Device="${device}", DeviceId="rustfin-trial-${device}", Version="0.0.1"`;
  let token = "";
  const authHeader = () => (token ? `${client}, Token="${token}"` : client);

  async function api(method: string, path: string, body?: unknown, contentType = "application/json") {
    const headers: Record<string, string> = { Authorization: authHeader() };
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

  /** Finishes the setup wizard if needed (admin trial-admin), signs in, returns the server version and admin id. */
  async function signIn() {
    // A server that was just started answers once, then 503 "is loading" for a few seconds, so
    // wait for three answers in a row.
    for (let i = 0, ok = 0; i < 120 && ok < 3; i++) {
      ok = (await fetch(base + "/System/Info/Public").catch(() => null))?.ok ? ok + 1 : 0;
      await sleep(1000);
    }
    const info = await api("GET", "/System/Info/Public");
    if (!info.StartupWizardCompleted) {
      await api("POST", "/Startup/Configuration", { UICulture: "en-US", MetadataCountryCode: "US", PreferredMetadataLanguage: "en" });
      await api("GET", "/Startup/User");
      await api("POST", "/Startup/User", { Name: "trial-admin", Password: "admin-pass-1" });
      await api("POST", "/Startup/RemoteAccess", { EnableRemoteAccess: false });
      await api("POST", "/Startup/Complete");
    }
    const auth = await api("POST", "/Users/AuthenticateByName", { Username: "trial-admin", Pw: "admin-pass-1" });
    token = auth.AccessToken;
    return { version: info.Version as string, adminId: auth.User.Id as string };
  }

  return { api, signIn, authHeader };
}

/** Options for a new library: internet metadata, image extraction and local metadata files all off. */
export const libraryOptions = (path: string, types: readonly string[]) => ({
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
    TypeOptions: types.map((Type) => ({ Type, MetadataFetchers: [], MetadataFetcherOrder: [], ImageFetchers: [], ImageFetcherOrder: [] })),
  },
});
