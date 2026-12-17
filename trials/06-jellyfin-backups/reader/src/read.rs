//! Fills the version-neutral Export from a Source. Field names are the column names Jellyfin's
//! data uses; the archive's JSON and the SQLite tables share them (10.11 and later). 10.10 keeps
//! items and watch history in a second database, library.db, with different tables.

use crate::model::*;
use crate::source::{FolderSource, Source, sqlite_rows, strip_bom};
use anyhow::Result;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// Accepts JSON true/false (archive) or 0/1 (SQLite).
fn any_bool<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(opt_bool(d)?.unwrap_or(false))
}
fn opt_bool<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Null => None,
        Value::Bool(b) => Some(b),
        Value::Number(n) => Some(n.as_i64().unwrap_or(0) != 0),
        _ => None,
    })
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JUser {
    id: String,
    username: String,
    password: Option<String>,
    authentication_provider_id: String,
    #[serde(alias = "MaxParentalAgeRating")]
    max_parental_rating_score: Option<i64>,
    max_parental_rating_sub_score: Option<i64>,
    max_active_sessions: i64,
    remote_client_bitrate_limit: Option<i64>,
    /// A Users column, not a Permissions row (found with probe-kinds.ts). True for a new user.
    #[serde(default = "yes", deserialize_with = "any_bool")]
    enable_user_preference_access: bool,
    /// 10.10 only: the number UserDatas rows use for this user.
    internal_id: Option<i64>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JPerm {
    user_id: Option<String>,
    kind: i64,
    #[serde(deserialize_with = "any_bool")]
    value: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JPref {
    user_id: Option<String>,
    kind: i64,
    value: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JSched {
    user_id: String,
    day_of_week: i64,
    start_hour: f64,
    end_hour: f64,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JUserImage {
    user_id: Option<String>,
    path: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JSegment {
    item_id: String,
    #[serde(rename = "Type")]
    kind: i64,
    start_ticks: i64,
    end_ticks: i64,
    segment_provider_id: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JItem {
    #[serde(alias = "guid")]
    id: String,
    #[serde(alias = "type")]
    r#type: String,
    name: Option<String>,
    path: Option<String>,
    size: Option<i64>,
    run_time_ticks: Option<i64>,
    official_rating: Option<String>,
    tags: Option<String>,
    #[serde(default, deserialize_with = "any_bool")]
    is_locked: bool,
    // 10.10 only: pipe-separated names and a packed image list. Later versions use the same
    // names for related-table fields that the archive writes as null, so take strings only.
    locked_fields: Option<Value>,
    images: Option<Value>,
    user_data_key: Option<String>,
    /// 10.10 only: "Tmdb=123|Imdb=tt123".
    provider_ids: Option<Value>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JMetaField {
    id: i64,
    item_id: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JImage {
    item_id: String,
    image_type: i64,
    path: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JChapter {
    item_id: String,
    start_position_ticks: i64,
    name: Option<String>,
}
#[derive(Deserialize)]
struct JUserData {
    #[serde(alias = "ItemId", default)]
    item_id: Option<String>,
    /// 10.10: the watch-history key, not an item id.
    #[serde(default)]
    key: Option<String>,
    #[serde(alias = "UserId", alias = "userId")]
    user_id: Value,
    #[serde(alias = "Played", deserialize_with = "any_bool")]
    played: bool,
    #[serde(alias = "PlayCount", alias = "playCount")]
    play_count: i64,
    #[serde(alias = "PlaybackPositionTicks", alias = "playbackPositionTicks")]
    position: i64,
    #[serde(
        alias = "IsFavorite",
        alias = "isFavorite",
        deserialize_with = "any_bool"
    )]
    favorite: bool,
    #[serde(alias = "Likes", default, deserialize_with = "opt_bool")]
    likes: Option<bool>,
    /// 10.10 has no Likes column; a like is stored as Rating 10 (seen in the trial).
    #[serde(alias = "Rating", default)]
    rating: Option<f64>,
    #[serde(alias = "LastPlayedDate", alias = "lastPlayedDate", default)]
    last_played: Option<String>,
}

const DEFAULT_AUTH: &str = "Jellyfin.Server.Implementations.Users.DefaultAuthenticationProvider";

fn users<S: Source>(src: &mut S, ex: &mut Export) -> Result<HashMap<i64, String>> {
    let mut perms: HashMap<String, Vec<JPerm>> = HashMap::new();
    for p in src.table::<JPerm>("Permissions")? {
        perms
            .entry(norm_id(p.user_id.as_deref().unwrap_or("")))
            .or_default()
            .push(p);
    }
    let mut prefs: HashMap<String, Vec<JPref>> = HashMap::new();
    for p in src.table::<JPref>("Preferences")? {
        prefs
            .entry(norm_id(p.user_id.as_deref().unwrap_or("")))
            .or_default()
            .push(p);
    }
    let mut scheds: HashMap<String, Vec<JSched>> = HashMap::new();
    for s in src.table::<JSched>("AccessSchedules")? {
        scheds.entry(norm_id(&s.user_id)).or_default().push(s);
    }
    let images: HashMap<String, String> = src
        .table::<JUserImage>("ImageInfos")?
        .into_iter()
        .filter_map(|i| Some((norm_id(&i.user_id?), i.path)))
        .collect();
    let mut internal = HashMap::new();
    for u in src.table::<JUser>("Users")? {
        let id = norm_id(&u.id);
        if let Some(n) = u.internal_id {
            internal.insert(n, id.clone());
        }
        let mut access = Access {
            max_rating: u.max_parental_rating_score,
            max_rating_sub: u.max_parental_rating_sub_score,
            max_sessions: u.max_active_sessions,
            bitrate_limit: u.remote_client_bitrate_limit,
            ..Default::default()
        };
        access.flags.insert(
            "EnableUserPreferenceAccess",
            u.enable_user_preference_access,
        );
        for p in perms.remove(&id).unwrap_or_default() {
            if let Some(name) = usize::try_from(p.kind)
                .ok()
                .and_then(|k| PERMISSION_KINDS.get(k))
            {
                access.flags.insert(name, p.value);
            }
        }
        for p in prefs.remove(&id).unwrap_or_default() {
            if let Some(name) = preference_kind(p.kind) {
                let vals = p
                    .value
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                access.lists.insert(name, vals);
            }
        }
        access.schedules = scheds
            .remove(&id)
            .unwrap_or_default()
            .into_iter()
            .map(|s| (s.day_of_week, s.start_hour, s.end_hour))
            .collect();
        let profile_image = images.get(&id).map(|p| in_backup(src, config_entry(p)));
        ex.users.push(User {
            id,
            name: u.username,
            password: PasswordState::parse(u.password.as_deref()),
            external_auth: (u.authentication_provider_id != DEFAULT_AUTH)
                .then_some(u.authentication_provider_id),
            profile_image,
            access,
        });
    }
    Ok(internal)
}

/// User profile pictures live in the config folder's users/<name>/ (Config/users/ in a backup).
/// Matched on the last three parts, not the folder's full path, because the config folder is
/// /config in Docker, /etc/jellyfin in a package install and a backslash path on Windows.
fn config_entry(stored: &str) -> Option<String> {
    let stored = stored.replace('\\', "/");
    let parts: Vec<&str> = stored.rsplit('/').take(3).collect();
    let [file, name, "users"] = parts[..] else {
        return None;
    };
    // Kept even though SafeZip refuses ".." too: stage 5 will copy the picture to this path.
    (![file, name].contains(&"..")).then(|| format!("Config/users/{name}/{file}"))
}

fn in_backup<S: Source>(src: &S, entry: Option<String>) -> bool {
    entry.is_some_and(|e| src.has(&e))
}

fn segments<S: Source>(src: &mut S, ex: &mut Export) -> Result<()> {
    for s in src.table::<JSegment>("MediaSegments")? {
        ex.segments.push(Segment {
            item_id: norm_id(&s.item_id),
            kind: name_of(&SEGMENT_TYPES, s.kind),
            start_ticks: s.start_ticks,
            end_ticks: s.end_ticks,
            provider: s.segment_provider_id,
        });
    }
    Ok(())
}

fn short_type(t: &str) -> String {
    t.rsplit('.').next().unwrap_or(t).to_string()
}

fn split(s: Option<&str>, sep: char) -> Vec<String> {
    s.unwrap_or("")
        .split(sep)
        .filter(|x| !x.is_empty())
        .map(str::to_string)
        .collect()
}

/// Libraries from Root/default/<Name>/: *.mblink files hold folder paths, the *.collection file's
/// name is the library type.
fn libraries<S: Source>(src: &mut S, ex: &mut Export) -> Result<()> {
    let mut libs: BTreeMap<String, Library> = BTreeMap::new();
    for f in src.files_under("Root/default/") {
        let Some((lib, file)) = f
            .strip_prefix("Root/default/")
            .and_then(|r| r.split_once('/'))
        else {
            continue;
        };
        let l = libs.entry(lib.to_string()).or_insert_with(|| Library {
            name: lib.into(),
            kind: String::new(),
            paths: vec![],
        });
        if let Some(kind) = file.strip_suffix(".collection") {
            l.kind = kind.to_string();
        } else if file.ends_with(".mblink")
            && let Some(b) = src.file(&f)?
        {
            l.paths
                .push(String::from_utf8_lossy(strip_bom(&b)).trim().to_string());
        }
    }
    ex.libraries = libs.into_values().collect();
    Ok(())
}

/// Playlists and collections are XML files that list members by media file path.
fn item_lists<S: Source>(
    src: &mut S,
    dir: &str,
    file: &str,
    member: &str,
) -> Result<Vec<ItemList>> {
    let mut out = Vec::new();
    for f in src
        .files_under(dir)
        .into_iter()
        .filter(|f| f.ends_with(file))
    {
        let Some(b) = src.file(&f)? else { continue };
        let text = String::from_utf8_lossy(strip_bom(&b)).into_owned();
        let doc = roxmltree::Document::parse(&text)?;
        let child = |n: &str| {
            doc.descendants()
                .find(|e| e.has_tag_name(n))
                .and_then(|e| e.text())
                .map(str::to_string)
        };
        out.push(ItemList {
            name: child("LocalTitle").unwrap_or_else(|| f.clone()),
            owner: child("OwnerUserId").map(|o| norm_id(&o)),
            paths: doc
                .descendants()
                .filter(|e| e.has_tag_name(member))
                .filter_map(|e| {
                    e.children()
                        .find(|c| c.has_tag_name("Path"))
                        .and_then(|c| c.text())
                        .map(str::to_string)
                })
                .collect(),
        });
    }
    Ok(out)
}

fn lists<S: Source>(src: &mut S, ex: &mut Export) -> Result<()> {
    ex.playlists = item_lists(src, "Data/playlists/", "/playlist.xml", "PlaylistItem")?;
    ex.collections = item_lists(
        src,
        "Data/collections/",
        "/collection.xml",
        "CollectionItem",
    )?;
    Ok(())
}

/// Folds duplicate history rows (an episode has one per key) into one per user and item.
fn merge_user_data(rows: Vec<UserData>) -> Vec<UserData> {
    let mut m: BTreeMap<(String, String), UserData> = BTreeMap::new();
    for r in rows {
        let e = m
            .entry((r.user_id.clone(), r.item_id.clone()))
            .or_insert_with(|| UserData {
                user_id: r.user_id.clone(),
                item_id: r.item_id.clone(),
                ..Default::default()
            });
        e.played |= r.played;
        e.play_count = e.play_count.max(r.play_count);
        e.position_ticks = e.position_ticks.max(r.position_ticks);
        e.favorite |= r.favorite;
        e.likes = e.likes.or(r.likes);
        if r.last_played > e.last_played {
            e.last_played = r.last_played;
        }
    }
    m.into_values().collect()
}

/// 10.11 and later: a backup archive or a stopped data-folder copy.
pub fn read_current<S: Source>(src: &mut S, ex: &mut Export) -> Result<()> {
    users(src, ex)?;
    let mut locked: HashMap<String, Vec<String>> = HashMap::new();
    for f in src.table::<JMetaField>("BaseItemMetadataFields")? {
        locked
            .entry(norm_id(&f.item_id))
            .or_default()
            .push(name_of(&METADATA_FIELDS, f.id));
    }
    let mut images: HashMap<String, Vec<JImage>> = HashMap::new();
    for i in src.table::<JImage>("BaseItemImageInfos")? {
        images.entry(norm_id(&i.item_id)).or_default().push(i);
    }
    let mut chapters: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    for c in src.table::<JChapter>("Chapters")? {
        chapters
            .entry(norm_id(&c.item_id))
            .or_default()
            .push((c.start_position_ticks, c.name.unwrap_or_default()));
    }
    let mut placeholders = Vec::new();
    for it in src.table::<JItem>("BaseItems")? {
        let id = norm_id(&it.id);
        if it.r#type == "PLACEHOLDER" {
            placeholders.push(id);
            continue;
        }
        let imgs = images
            .remove(&id)
            .unwrap_or_default()
            .into_iter()
            .map(|i| ImageRef {
                kind: name_of(&IMAGE_TYPES, i.image_type),
                in_backup: in_backup(src, metadata_entry(&i.path)),
            })
            .collect();
        ex.items.push(Item {
            kind: short_type(&it.r#type),
            name: it.name.unwrap_or_default(),
            path: it.path,
            size: it.size,
            runtime_ticks: it.run_time_ticks,
            rating: it.official_rating,
            tags: split(it.tags.as_deref(), '|'),
            locked_fields: locked.remove(&id).unwrap_or_default(),
            locked: it.is_locked,
            images: imgs,
            chapters: chapters.remove(&id).unwrap_or_default(),
            id,
        });
    }
    let mut rows = Vec::new();
    for u in src.table::<JUserData>("UserData")? {
        let item = norm_id(u.item_id.as_deref().unwrap_or(""));
        if placeholders.contains(&item) {
            ex.detached_user_data += 1;
            continue;
        }
        rows.push(UserData {
            user_id: norm_id(u.user_id.as_str().unwrap_or("")),
            item_id: item,
            played: u.played,
            play_count: u.play_count,
            position_ticks: u.position,
            favorite: u.favorite,
            likes: u.likes,
            last_played: u.last_played,
        });
    }
    ex.user_data = merge_user_data(rows);
    segments(src, ex)?;
    libraries(src, ex)?;
    lists(src, ex)
}

/// 10.10 history key -> item. Rows are keyed by the item's id, its UserDataKey and, once metadata
/// is fetched, each provider id (a TMDb number, an IMDb "tt" id); 10.10 writes a row under every
/// one, and only the first is in UserDataKey. A key other than an item id can name more than one
/// item (TMDb numbers movies and shows separately; the same film can sit in two libraries), so it
/// maps to None then and the row is reported, not given to whichever item came last.
fn history_keys(items: &[JItem]) -> HashMap<String, Option<String>> {
    let mut others: HashMap<String, Vec<String>> = HashMap::new();
    for it in items {
        let id = norm_id(&it.id);
        let providers = split(it.provider_ids.as_ref().and_then(Value::as_str), '|');
        let provider_keys = providers
            .iter()
            .filter_map(|p| p.split_once('=').map(|(_, v)| v.to_string()));
        for k in it.user_data_key.iter().cloned().chain(provider_keys) {
            let ids = others.entry(k).or_default();
            if !ids.contains(&id) {
                ids.push(id.clone());
            }
        }
    }
    let mut map: HashMap<String, Option<String>> = others
        .into_iter()
        .map(|(k, ids)| (k, (ids.len() == 1).then(|| ids[0].clone())))
        .collect();
    // An item's own id is never shared, so it wins over any other key.
    for it in items {
        let id = norm_id(&it.id);
        map.insert(id.clone(), Some(id));
    }
    map
}

/// 10.10 data folder: users and markers in jellyfin.db, items and history in library.db.
pub fn read_10_10(src: &mut FolderSource, ex: &mut Export) -> Result<()> {
    let internal = users(src, ex)?;
    let lib = src
        .library_db
        .as_ref()
        .expect("10.10 layout has library.db");
    let items: Vec<JItem> = sqlite_rows(lib, "TypedBaseItems")?
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()?;
    let mut chapters: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    for c in sqlite_rows(lib, "Chapters2")? {
        let c: JChapter = serde_json::from_value(c)?;
        chapters
            .entry(norm_id(&c.item_id))
            .or_default()
            .push((c.start_position_ticks, c.name.unwrap_or_default()));
    }
    let key_to_item = history_keys(&items);
    for it in items {
        let id = norm_id(&it.id);
        // Images: "path*ticks*Type*width*height*blurhash" joined with "|".
        let imgs = split(it.images.as_ref().and_then(Value::as_str), '|')
            .into_iter()
            .filter_map(|s| {
                let f: Vec<&str> = s.split('*').collect();
                let path = (*f.first()?).to_string();
                Some(ImageRef {
                    kind: f.get(2).unwrap_or(&"?").to_string(),
                    in_backup: in_backup(src, metadata_entry(&path)),
                })
            })
            .collect();
        ex.items.push(Item {
            kind: short_type(&it.r#type),
            name: it.name.unwrap_or_default(),
            path: it.path,
            size: it.size,
            runtime_ticks: it.run_time_ticks,
            rating: it.official_rating,
            tags: split(it.tags.as_deref(), '|'),
            locked_fields: split(it.locked_fields.as_ref().and_then(Value::as_str), '|'),
            locked: it.is_locked,
            images: imgs,
            chapters: chapters.remove(&id).unwrap_or_default(),
            id,
        });
    }
    let mut rows = Vec::new();
    for v in sqlite_rows(lib, "UserDatas")? {
        let u: JUserData = serde_json::from_value(v)?;
        let item = match u.key.as_ref().and_then(|k| key_to_item.get(k)) {
            Some(None) => {
                ex.ambiguous_user_data += 1;
                continue;
            }
            found => found.cloned().flatten(),
        };
        let user = u.user_id.as_i64().and_then(|n| internal.get(&n));
        let (Some(item), Some(user)) = (item, user) else {
            ex.detached_user_data += 1;
            continue;
        };
        rows.push(UserData {
            user_id: user.clone(),
            item_id: item,
            played: u.played,
            play_count: u.play_count,
            position_ticks: u.position,
            favorite: u.favorite,
            // ponytail: only "like" (Rating 10) was observed; a dislike's stored value is a guess.
            likes: u.likes.or(u.rating.map(|r| r >= 5.0)),
            last_played: u.last_played,
        });
    }
    ex.user_data = merge_user_data(rows);
    segments(src, ex)?;
    libraries(src, ex)?;
    lists(src, ex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_pictures_are_found_whatever_the_config_folder() {
        for stored in [
            "/config/users/kid/profile.png",
            "/etc/jellyfin/users/kid/profile.png",
            "C:\\ProgramData\\Jellyfin\\Server\\config\\users\\kid\\profile.png",
        ] {
            let got = config_entry(stored);
            assert_eq!(
                got.as_deref(),
                Some("Config/users/kid/profile.png"),
                "{stored}"
            );
        }
        assert_eq!(config_entry("/config/users/../profile.png"), None);
        assert_eq!(config_entry("/config/metadata/kid/profile.png"), None);
    }

    fn item(id: &str, key: Option<&str>, providers: &str) -> JItem {
        serde_json::from_value(serde_json::json!({
            "guid": id, "type": "MediaBrowser.Controller.Entities.Movies.Movie",
            "UserDataKey": key, "ProviderIds": providers,
        }))
        .unwrap()
    }

    #[test]
    fn a_history_key_shared_by_two_items_names_neither() {
        let a = "0000000000000000000000000000000a";
        let b = "0000000000000000000000000000000b";
        // A movie and a show with the same TMDb number; only b has an IMDb id.
        let map = history_keys(&[
            item(a, Some("550"), "Tmdb=550"),
            item(b, None, "Tmdb=550|Imdb=tt1"),
        ]);
        assert_eq!(map["550"], None);
        assert_eq!(map["tt1"], Some(norm_id(b)));
        assert_eq!(map[&norm_id(a)], Some(norm_id(a)));
    }
}
