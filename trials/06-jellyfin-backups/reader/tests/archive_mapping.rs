//! A small archive in the shape Jellyfin 12.4 writes (keys and value types copied from a real
//! trial backup) goes through `open`, the same path the command line uses: users, permission rows,
//! items and watch history must land on the right user and item, episode rows must merge, and
//! history for a vanished item must be counted, not imported.

use jf_backup_reader::{archive::Limits, model::access_verdict, open};
use serde_json::json;
use std::io::Write;
use zip::{ZipWriter, write::SimpleFileOptions};

const KID: &str = "a0db00f9-0587-4a5d-8acd-049f2f2c5eb9";
const EPISODE: &str = "0366bed6-b6c9-7d8a-f5be-151ffc258992";
const GONE: &str = "11111111-2222-3333-4444-555555555555";
const DEFAULT_AUTH: &str = "Jellyfin.Server.Implementations.Users.DefaultAuthenticationProvider";

fn history(key: &str, item: &str, plays: i64, position: i64, favorite: bool) -> serde_json::Value {
    json!({
        "CustomDataKey": key, "Rating": null, "PlaybackPositionTicks": position, "PlayCount": plays,
        "IsFavorite": favorite, "LastPlayedDate": "2026-12-17T07:50:41Z", "Played": plays > 0,
        "Likes": null, "ItemId": item, "UserId": KID,
    })
}

#[test]
fn users_rules_and_history_land_on_the_right_user_and_item() {
    let tables = [
        (
            "manifest.json",
            json!({"ServerVersion": "12.4.0.0", "BackupEngineVersion": "0.2.0",
            "Options": {"Database": true, "Metadata": false, "Subtitles": false, "Trickplay": false}}),
        ),
        (
            "Database/Users.json",
            json!([{"Id": KID, "Username": "trial-kid", "Password": null,
            "AuthenticationProviderId": DEFAULT_AUTH, "MaxParentalRatingScore": 10,
            "MaxParentalRatingSubScore": null, "MaxActiveSessions": 0,
            "RemoteClientBitrateLimit": 0, "EnableUserPreferenceAccess": true}]),
        ),
        // Kind 4 is EnableRemoteAccess, kind 16 EnableAllFolders (scripts/probe-kinds.ts).
        (
            "Database/Permissions.json",
            json!([
            {"Id": 1, "UserId": KID, "Kind": 4, "Value": false},
            {"Id": 2, "UserId": KID, "Kind": 16, "Value": true}]),
        ),
        (
            "Database/BaseItems.json",
            json!([
            {"Id": EPISODE, "Type": "MediaBrowser.Controller.Entities.TV.Episode",
             "Name": "Test Show S01E01", "Path": "/media/shows/Test Show/Season 01/Test Show S01E01.mkv",
             "Size": 198565, "RunTimeTicks": 20230000, "IsLocked": false},
            {"Id": GONE, "Type": "PLACEHOLDER", "Name": null}]),
        ),
        // An episode has two history rows (its id and a series key); they must merge into one.
        (
            "Database/UserData.json",
            json!([
                history(EPISODE, EPISODE, 1, 0, true),
                history("series-key-s01e01", EPISODE, 2, 5_000_000, false),
                history(GONE, GONE, 1, 0, false)
            ]),
        ),
    ];
    let mut w = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, value) in &tables {
        w.start_file(*name, SimpleFileOptions::default()).unwrap();
        w.write_all(value.to_string().as_bytes()).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("backup.zip");
    std::fs::write(&path, w.finish().unwrap().into_inner()).unwrap();

    let ex = open(&path, Limits::default()).unwrap();

    let [kid] = &ex.users[..] else {
        panic!("{:?}", ex.users)
    };
    assert_eq!(kid.access.flags.get("EnableRemoteAccess"), Some(&false));
    assert_eq!(kid.access.max_rating, Some(10));
    assert_eq!(
        access_verdict(&kid.access).cannot_copy,
        vec!["home network only (EnableRemoteAccess)"]
    );

    let [row] = &ex.user_data[..] else {
        panic!("{:?}", ex.user_data)
    };
    assert_eq!((row.user_id.as_str(), row.item_id.as_str()), (KID, EPISODE));
    assert!(row.played && row.favorite);
    assert_eq!((row.play_count, row.position_ticks), (2, 5_000_000));
    assert_eq!(ex.detached_user_data, 1);
    assert_eq!(ex.items.len(), 1);
}
