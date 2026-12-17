//! The version-neutral picture of a Jellyfin server that the readers fill in, plus the two
//! judgements stage 5 needs from it: which password case a user is in, and whether a user's
//! access rules can be copied exactly.

use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub struct Export {
    pub source: String,
    pub server_version: Option<String>,
    /// Which optional parts were ticked when the backup was made (None for a data-folder copy).
    pub options: Option<BTreeMap<String, bool>>,
    pub libraries: Vec<Library>,
    pub users: Vec<User>,
    pub items: Vec<Item>,
    pub user_data: Vec<UserData>,
    /// Watch history rows Jellyfin keeps for items it can no longer find.
    pub detached_user_data: usize,
    /// 10.10 history rows whose key names more than one item; left out rather than guessed.
    pub ambiguous_user_data: usize,
    pub playlists: Vec<ItemList>,
    pub collections: Vec<ItemList>,
    pub segments: Vec<Segment>,
}

#[derive(Debug)]
pub struct Library {
    pub name: String,
    /// movies, tvshows, boxsets, ...
    pub kind: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Default)]
pub struct User {
    pub id: String,
    pub name: String,
    pub password: PasswordState,
    /// None when the built-in provider handles sign-in; Some(name) for LDAP and similar.
    pub external_auth: Option<String>,
    /// Some(true) when the user has a profile picture and the backup holds it.
    pub profile_image: Option<bool>,
    pub access: Access,
}

#[derive(Debug, Default, PartialEq)]
pub enum PasswordState {
    /// `$PBKDF2-SHA512$iterations=N$<salt hex>$<hash hex>`.
    Pbkdf2Sha512 {
        iterations: u32,
        salt: Vec<u8>,
        hash: Vec<u8>,
    },
    /// Jellyfin stores no password at all (NULL): signing in with an empty password works.
    #[default]
    Empty,
    /// Anything else, kept so stage 5 can report it.
    Unknown(String),
}

impl PasswordState {
    pub fn parse(stored: Option<&str>) -> Self {
        let Some(s) = stored.filter(|s| !s.is_empty()) else {
            return Self::Empty;
        };
        let parts: Vec<&str> = s.split('$').collect();
        if let ["", "PBKDF2-SHA512", params, salt, hash] = parts.as_slice()
            && let Some(Ok(iterations)) = params.strip_prefix("iterations=").map(str::parse)
            && let (Some(salt), Some(hash)) = (hex(salt), hex(hash))
            && iterations > 0
            && !salt.is_empty()
            && !hash.is_empty()
        {
            return Self::Pbkdf2Sha512 {
                iterations,
                salt,
                hash,
            };
        }
        Self::Unknown(s.split('$').nth(1).unwrap_or("?").to_string())
    }

    /// True when `candidate` is the password. Empty and unknown formats never match: stage 5
    /// treats them as "set a new password through a reset link".
    pub fn verify(&self, candidate: &str) -> bool {
        let Self::Pbkdf2Sha512 {
            iterations,
            salt,
            hash,
        } = self
        else {
            return false;
        };
        let mut out = vec![0u8; hash.len()];
        pbkdf2::pbkdf2_hmac::<sha2::Sha512>(candidate.as_bytes(), salt, *iterations, &mut out);
        // Constant-time compare: stage 5 runs this check on sign-ins over the network, where an
        // early exit would leak how much of the hash matched.
        out.iter().zip(hash).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
    }
}

fn hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Jellyfin's user policy, read from its Permissions and Preferences rows and Users columns.
#[derive(Debug, Default)]
pub struct Access {
    /// Permission flags by their policy name (see PERMISSION_KINDS).
    pub flags: BTreeMap<&'static str, bool>,
    /// List settings by their policy name (see PREFERENCE_KINDS).
    pub lists: BTreeMap<&'static str, Vec<String>>,
    pub max_rating: Option<i64>,
    pub max_rating_sub: Option<i64>,
    pub max_sessions: i64,
    pub bitrate_limit: Option<i64>,
    /// (day, start hour, end hour); day uses the API's DynamicDayOfWeek order.
    pub schedules: Vec<(i64, f64, f64)>,
}

/// Permission Kind number -> policy name. Worked out by flipping each setting through the API and
/// watching which row changed (scripts/probe-kinds.ts); the same on 10.10.7, 10.11.11 and 12.4.
pub const PERMISSION_KINDS: [&str; 24] = [
    "IsAdministrator",
    "IsHidden",
    "IsDisabled",
    "EnableSharedDeviceControl",
    "EnableRemoteAccess",
    "EnableLiveTvManagement",
    "EnableLiveTvAccess",
    "EnableMediaPlayback",
    "EnableAudioPlaybackTranscoding",
    "EnableVideoPlaybackTranscoding",
    "EnableContentDeletion",
    "EnableContentDownloading",
    "EnableSyncTranscoding",
    "EnableMediaConversion",
    "EnableAllDevices",
    "EnableAllChannels",
    "EnableAllFolders",
    "EnablePublicSharing",
    "EnableRemoteControlOfOtherUsers",
    "EnablePlaybackRemuxing",
    "ForceRemoteSourceTranscoding",
    "EnableCollectionManagement",
    "EnableSubtitleManagement",
    "EnableLyricManagement",
];

/// Preference Kind number -> policy list name, found the same way. Other Kind numbers hold
/// display preferences, not access rules.
pub fn preference_kind(kind: i64) -> Option<&'static str> {
    Some(match kind {
        0 => "BlockedTags",
        3 => "EnabledDevices",
        4 => "EnabledChannels",
        5 => "EnabledFolders",
        6 => "EnableContentDeletionFromFolders",
        10 => "BlockUnratedItems",
        12 => "AllowedTags",
        _ => return None,
    })
}

/// What happens to a user's access on the move, per the stage 5 plan.
#[derive(Debug, Default)]
pub struct AccessVerdict {
    /// Restrictions Rustfin cannot hold yet; any one of these means the user arrives switched off.
    pub cannot_copy: Vec<String>,
    /// Extra rights Rustfin will not give; leaving them out only narrows access.
    pub dropped_grants: Vec<String>,
}

/// Restrictions Rustfin is assumed to hold exactly: admin, switched off, library list and an
/// age-rating cap (the rules the plan's stage 1 names). Everything else that narrows access is
/// "cannot copy". This list is the trial's proposal, for stage 1 to confirm.
pub fn access_verdict(a: &Access) -> AccessVerdict {
    let mut v = AccessVerdict::default();
    let flag = |n: &str| a.flags.get(n).copied();
    let list = |n: &str| a.lists.get(n).map(|l| !l.is_empty()).unwrap_or(false);
    // Flags that narrow access when false (all default to true for a new user).
    for (name, what) in [
        ("EnableRemoteAccess", "home network only"),
        ("EnableMediaPlayback", "playback turned off"),
        (
            "EnableAudioPlaybackTranscoding",
            "audio conversion turned off",
        ),
        (
            "EnableVideoPlaybackTranscoding",
            "video conversion turned off",
        ),
        ("EnablePlaybackRemuxing", "remuxing turned off"),
        ("EnableContentDownloading", "downloads turned off"),
        ("EnableMediaConversion", "media conversion turned off"),
        ("EnableSyncTranscoding", "sync conversion turned off"),
        ("EnableUserPreferenceAccess", "cannot change own settings"),
    ] {
        if flag(name) == Some(false) {
            v.cannot_copy.push(format!("{what} ({name})"));
        }
    }
    if flag("ForceRemoteSourceTranscoding") == Some(true) {
        v.cannot_copy
            .push("remote playback always converted (ForceRemoteSourceTranscoding)".into());
    }
    if flag("EnableAllDevices") == Some(false) || list("EnabledDevices") {
        v.cannot_copy
            .push("limited to some devices (EnabledDevices)".into());
    }
    for (name, what) in [
        ("BlockedTags", "blocked tags"),
        ("AllowedTags", "allowed tags only"),
        ("BlockUnratedItems", "unrated items blocked"),
    ] {
        if list(name) {
            v.cannot_copy
                .push(format!("{what} ({name}: {})", a.lists[name].join(", ")));
        }
    }
    if !a.schedules.is_empty() {
        v.cannot_copy
            .push(format!("{} access schedule(s)", a.schedules.len()));
    }
    if a.max_rating_sub.is_some_and(|s| s > 0) {
        v.cannot_copy
            .push("rating cap with a sub-rating (MaxParentalRatingSubScore)".into());
    }
    if a.max_sessions > 0 {
        v.cannot_copy
            .push(format!("at most {} streams at once", a.max_sessions));
    }
    if a.bitrate_limit.is_some_and(|b| b > 0) {
        v.cannot_copy.push("outside-the-home bitrate limit".into());
    }
    // Rights that widen access when true. Live TV, channels and watch-together (SyncPlay) have no
    // Rustfin counterpart, so their restrictions (EnableLiveTvAccess, EnableAllChannels, the
    // SyncPlayAccess column) guard nothing and are ignored.
    for name in [
        "EnableContentDeletion",
        "EnableCollectionManagement",
        "EnableSubtitleManagement",
        "EnableLyricManagement",
        "EnableLiveTvManagement",
        "EnableRemoteControlOfOtherUsers",
        "EnableSharedDeviceControl",
        "EnablePublicSharing",
    ] {
        if flag(name) == Some(true) {
            v.dropped_grants.push(name.into());
        }
    }
    if list("EnableContentDeletionFromFolders") {
        v.dropped_grants
            .push("EnableContentDeletionFromFolders".into());
    }
    v
}

#[derive(Debug, Default)]
pub struct Item {
    pub id: String,
    /// Movie, Episode, Series, ... (the last part of Jellyfin's type name).
    pub kind: String,
    pub name: String,
    pub path: Option<String>,
    pub size: Option<i64>,
    /// 100-nanosecond ticks.
    pub runtime_ticks: Option<i64>,
    pub rating: Option<String>,
    pub tags: Vec<String>,
    /// Fields the admin locked against metadata refreshes (MetadataField names).
    pub locked_fields: Vec<String>,
    /// "Lock this item" (no refresh at all).
    pub locked: bool,
    pub images: Vec<ImageRef>,
    pub chapters: Vec<(i64, String)>,
}

#[derive(Debug)]
pub struct ImageRef {
    pub kind: String,
    pub in_backup: bool,
}

#[derive(Debug, Default)]
pub struct UserData {
    pub user_id: String,
    pub item_id: String,
    pub played: bool,
    pub play_count: i64,
    pub position_ticks: i64,
    pub favorite: bool,
    pub likes: Option<bool>,
    pub last_played: Option<String>,
}

#[derive(Debug)]
pub struct ItemList {
    pub name: String,
    pub owner: Option<String>,
    /// Members by media file path (Jellyfin's own XML stores paths, not ids).
    pub paths: Vec<String>,
}

#[derive(Debug)]
pub struct Segment {
    pub item_id: String,
    /// Intro, Outro, ... (MediaSegmentType names).
    pub kind: String,
    pub start_ticks: i64,
    pub end_ticks: i64,
    pub provider: String,
}

pub const METADATA_FIELDS: [&str; 9] = [
    "Cast",
    "Genres",
    "ProductionLocations",
    "Studios",
    "Tags",
    "Name",
    "Overview",
    "Runtime",
    "OfficialRating",
];
pub const IMAGE_TYPES: [&str; 13] = [
    "Primary",
    "Art",
    "Backdrop",
    "Banner",
    "Logo",
    "Thumb",
    "Disc",
    "Box",
    "Screenshot",
    "Menu",
    "Chapter",
    "BoxRear",
    "Profile",
];
pub const SEGMENT_TYPES: [&str; 6] = [
    "Unknown",
    "Commercial",
    "Preview",
    "Recap",
    "Outro",
    "Intro",
];

pub fn name_of(table: &[&str], n: i64) -> String {
    usize::try_from(n)
        .ok()
        .and_then(|i| table.get(i))
        .map_or_else(|| format!("#{n}"), |s| s.to_string())
}

/// Ids in lower case with dashes, whatever form the source used.
pub fn norm_id(id: &str) -> String {
    let h: String = id
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect::<String>()
        .to_lowercase();
    if h.len() != 32 {
        return id.to_lowercase();
    }
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// Maps an image path Jellyfin stored to its place in a backup. Jellyfin writes the full server
/// path (or a %MetadataPath% placeholder on 10.10); the backup keeps everything under
/// metadata/ as Data/metadata/.
pub fn metadata_entry(stored: &str) -> Option<String> {
    // ponytail: finds the "/metadata/" folder by name. A server with a custom metadata folder
    // that is not called "metadata" would miss; stage 5 should read the metadata path from
    // Config/system.xml instead.
    // Windows servers store backslash paths.
    let stored = stored.replace('\\', "/");
    let rest = stored
        .strip_prefix("%MetadataPath%/")
        .or_else(|| stored.split_once("/metadata/").map(|(_, r)| r))?;
    (!rest.split('/').any(|p| p == "..")).then(|| format!("Data/metadata/{rest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    // A hash Jellyfin 10.10.7 wrote for the made-up password "regular-pass" in the trial.
    const STORED: &str = "$PBKDF2-SHA512$iterations=210000$BAFD59539C9C96615612CC4D49730EBE$11437947FCA145B7E4E6C24337AB4A6C87AB8DCC2590D2D6E7EB71DB093EF41FC4DADBBC0FDCFADF67047FF06AD01527C939DD3D639959A1C7ED9E8A8EB5C22B";

    #[test]
    fn jellyfin_password_hash_checks_the_right_password_only() {
        let p = PasswordState::parse(Some(STORED));
        assert!(matches!(
            p,
            PasswordState::Pbkdf2Sha512 {
                iterations: 210_000,
                ..
            }
        ));
        assert!(p.verify("regular-pass"));
        assert!(!p.verify("regular-pass "));
        assert!(!p.verify(""));
    }

    #[test]
    fn empty_and_odd_passwords_never_sign_in() {
        assert_eq!(PasswordState::parse(None), PasswordState::Empty);
        assert_eq!(PasswordState::parse(Some("")), PasswordState::Empty);
        assert!(!PasswordState::parse(None).verify(""));
        let odd = PasswordState::parse(Some("$SHA1$ABCDEF"));
        assert_eq!(odd, PasswordState::Unknown("SHA1".into()));
        assert!(!odd.verify(""));
        // Broken hex or zero iterations must not parse as a checkable hash.
        assert!(matches!(
            PasswordState::parse(Some("$PBKDF2-SHA512$iterations=0$AA$BB")),
            PasswordState::Unknown(_)
        ));
        assert!(matches!(
            PasswordState::parse(Some("$PBKDF2-SHA512$iterations=5$AZ$BB")),
            PasswordState::Unknown(_)
        ));
    }

    #[test]
    fn narrowing_rules_rustfin_lacks_are_flagged_and_core_ones_are_not() {
        let mut a = Access::default();
        a.flags.insert("EnableAllFolders", false);
        a.lists.insert("EnabledFolders", vec!["x".into()]);
        a.max_rating = Some(10);
        a.flags.insert("IsDisabled", true);
        assert!(
            access_verdict(&a).cannot_copy.is_empty(),
            "library list, rating cap and disabled are copyable"
        );

        a.lists.insert("BlockedTags", vec!["scary".into()]);
        a.schedules.push((7, 7.0, 21.0));
        a.flags.insert("EnableRemoteAccess", false);
        let v = access_verdict(&a);
        assert_eq!(v.cannot_copy.len(), 3, "{:?}", v.cannot_copy);

        let mut g = Access::default();
        g.flags.insert("EnableContentDeletion", true);
        let v = access_verdict(&g);
        assert!(v.cannot_copy.is_empty());
        assert_eq!(v.dropped_grants, vec!["EnableContentDeletion"]);
    }

    #[test]
    fn image_paths_map_into_the_backup_and_nowhere_else() {
        assert_eq!(
            metadata_entry("/config/metadata/library/50/abc/poster.png").as_deref(),
            Some("Data/metadata/library/50/abc/poster.png")
        );
        assert_eq!(
            metadata_entry("%MetadataPath%/library/50/abc/poster.png").as_deref(),
            Some("Data/metadata/library/50/abc/poster.png")
        );
        assert_eq!(metadata_entry("/media/movies/poster.jpg"), None);
        assert_eq!(metadata_entry("/config/metadata/../../etc/passwd"), None);
    }

    #[test]
    fn windows_image_paths_map_into_the_backup() {
        assert_eq!(
            metadata_entry(r"C:\ProgramData\Jellyfin\Server\metadata\library\50\abc\poster.png")
                .as_deref(),
            Some("Data/metadata/library/50/abc/poster.png")
        );
    }
}
