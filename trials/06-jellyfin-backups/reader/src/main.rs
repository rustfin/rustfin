//! Command line for the trial 6 reader: prints users with their access rules and stage 5 password
//! case, every media file with its path, size and length, and per-user activity counts.
//! Usage: jf-backup-reader <backup.zip | data-folder> [--check-password <user> <password>]

use anyhow::{Result, bail};
use jf_backup_reader::{archive::Limits, model::*, open};
use std::collections::HashMap;
use std::path::PathBuf;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.first() else {
        bail!(
            "usage: jf-backup-reader <backup.zip | data-folder> [--check-password <user> <password>]"
        );
    };
    let ex = open(&PathBuf::from(path), Limits::default())?;

    if let Some(i) = args.iter().position(|a| a == "--check-password") {
        let (Some(name), Some(pw)) = (args.get(i + 1), args.get(i + 2)) else {
            bail!("--check-password <user> <password>")
        };
        let u = ex.users.iter().find(|u| &u.name == name);
        println!(
            "{name}: {}",
            if u.is_some_and(|u| u.password.verify(pw)) {
                "password matches"
            } else {
                "no match"
            }
        );
        return Ok(());
    }

    println!("Source: {}", ex.source);
    if let Some(v) = &ex.server_version {
        println!("Jellyfin version: {v}");
    }
    if let Some(o) = &ex.options {
        let ticked: Vec<_> = o.iter().map(|(k, v)| format!("{k}={v}")).collect();
        println!("Backup options: {}", ticked.join(" "));
    }

    println!("\nLibraries:");
    let lib_names: HashMap<String, &str> = ex
        .items
        .iter()
        .filter(|i| i.kind == "CollectionFolder")
        .map(|i| (i.id.clone(), i.name.as_str()))
        .collect();
    for l in &ex.libraries {
        println!("  {} [{}] {}", l.name, l.kind, l.paths.join(", "));
    }

    println!("\nUsers:");
    for u in &ex.users {
        let a = &u.access;
        let flag = |n: &str| a.flags.get(n).copied().unwrap_or(false);
        let mut role = vec![];
        if flag("IsAdministrator") {
            role.push("admin");
        }
        if flag("IsDisabled") {
            role.push("switched off");
        }
        let pw = match &u.password {
            PasswordState::Pbkdf2Sha512 {
                iterations,
                salt,
                hash,
            } => {
                format!(
                    "PBKDF2-SHA512, {iterations} rounds, {}-byte salt, {}-byte hash",
                    salt.len(),
                    hash.len()
                )
            }
            PasswordState::Empty => "none stored (empty password)".into(),
            PasswordState::Unknown(p) => format!("unknown format {p:?}"),
        };
        let folders = if flag("EnableAllFolders") {
            "all libraries".to_string()
        } else {
            let ids = a.lists.get("EnabledFolders").cloned().unwrap_or_default();
            let names: Vec<String> = ids
                .iter()
                .map(|id| {
                    lib_names
                        .get(&norm_id(id))
                        .map_or_else(|| id.clone(), |s| s.to_string())
                })
                .collect();
            format!("only {}", names.join(", "))
        };
        let v = access_verdict(a);
        // Stage 5 password cases: (a) keeps password, (b) admin, (c) empty/unknown/external.
        let case = if u.external_auth.is_some()
            || !matches!(u.password, PasswordState::Pbkdf2Sha512 { .. })
        {
            "c (no checkable password: reset link)"
        } else if flag("IsAdministrator") {
            "b (admin: must set a new password)"
        } else {
            "a (signs in with the old password)"
        };
        let mut off = vec![];
        if !case.starts_with('a') {
            off.push("password case");
        }
        if flag("IsDisabled") {
            off.push("switched off in Jellyfin");
        }
        if !v.cannot_copy.is_empty() {
            off.push("rules that cannot be copied");
        }
        println!(
            "  {} ({})",
            u.name,
            if role.is_empty() {
                "user".into()
            } else {
                role.join(", ")
            }
        );
        println!("    password: {pw}; stage 5 case {case}");
        println!(
            "    arrives: {}",
            if off.is_empty() {
                "switched on".to_string()
            } else {
                format!("switched off ({})", off.join(", "))
            }
        );
        if let Some(p) = &u.external_auth {
            println!("    signs in through: {p}");
        }
        println!(
            "    access: {folders}; rating cap: {}",
            a.max_rating.map_or("none".into(), |r| format!(
                "{r}{}",
                a.max_rating_sub.map_or(String::new(), |s| format!(".{s}"))
            ))
        );
        if v.cannot_copy.is_empty() {
            println!("    rules copy exactly");
        } else {
            println!("    cannot copy exactly: {}", v.cannot_copy.join("; "));
        }
        if !v.dropped_grants.is_empty() {
            println!(
                "    rights left out (only narrows): {}",
                v.dropped_grants.join(", ")
            );
        }
        if let Some(held) = u.profile_image {
            println!(
                "    profile image: {}",
                if held { "in backup" } else { "MISSING" }
            );
        }
    }

    println!("\nMedia files (path, bytes, seconds):");
    let mut media: Vec<&Item> = ex
        .items
        .iter()
        .filter(|i| i.size.is_some() && i.path.is_some())
        .collect();
    media.sort_by(|a, b| a.path.cmp(&b.path));
    let segs = |id: &str| ex.segments.iter().filter(|s| s.item_id == id).count();
    for i in &media {
        let secs = i
            .runtime_ticks
            .map_or("?".into(), |t| format!("{:.2}", t as f64 / 1e7));
        let mut extra = vec![];
        if !i.locked_fields.is_empty() {
            extra.push(format!("locked: {}", i.locked_fields.join("+")));
        }
        if i.locked {
            extra.push("whole item locked".into());
        }
        if let Some(r) = &i.rating {
            extra.push(format!("rated {r}"));
        }
        if !i.tags.is_empty() {
            extra.push(format!("tags {}", i.tags.join("+")));
        }
        for img in &i.images {
            extra.push(format!(
                "{} image {}",
                img.kind,
                if img.in_backup {
                    "in backup"
                } else {
                    "MISSING"
                }
            ));
        }
        if !i.chapters.is_empty() {
            let names: Vec<&str> = i.chapters.iter().map(|c| c.1.as_str()).collect();
            extra.push(format!("chapters {}", names.join("/")));
        }
        match segs(&i.id) {
            0 => {}
            n => extra.push(format!("{n} markers")),
        }
        println!(
            "  {} {} {}{}",
            i.path.as_deref().unwrap_or(""),
            i.size.unwrap_or(0),
            secs,
            if extra.is_empty() {
                String::new()
            } else {
                format!("  [{}]", extra.join("; "))
            }
        );
    }
    let other_images: usize = ex
        .items
        .iter()
        .filter(|i| i.size.is_none())
        .map(|i| i.images.len())
        .sum();
    println!(
        "  ({} media files; {} more images on folders, playlists and collections)",
        media.len(),
        other_images
    );

    println!(
        "\nActivity per user (watched / resume points / favorites / total plays / liked / last played):"
    );
    for u in &ex.users {
        let d: Vec<&UserData> = ex.user_data.iter().filter(|d| d.user_id == u.id).collect();
        if d.is_empty() {
            continue;
        }
        println!(
            "  {}: {} / {} / {} / {} / {} / {}",
            u.name,
            d.iter().filter(|x| x.played).count(),
            d.iter().filter(|x| x.position_ticks > 0).count(),
            d.iter().filter(|x| x.favorite).count(),
            d.iter().map(|x| x.play_count).sum::<i64>(),
            d.iter().filter(|x| x.likes == Some(true)).count(),
            d.iter()
                .filter_map(|x| x.last_played.as_deref())
                .max()
                .unwrap_or("never"),
        );
    }
    println!(
        "  history rows for missing items: {}",
        ex.detached_user_data
    );
    println!(
        "  history rows whose key names more than one item (10.10): {}",
        ex.ambiguous_user_data
    );

    println!("\nPlaylists:");
    let user_name = |id: &Option<String>| {
        id.as_ref()
            .and_then(|id| ex.users.iter().find(|u| &u.id == id))
            .map_or("?", |u| u.name.as_str())
    };
    for p in &ex.playlists {
        println!(
            "  {} (owner {}): {} items",
            p.name,
            user_name(&p.owner),
            p.paths.len()
        );
    }
    println!("Collections:");
    for c in &ex.collections {
        println!("  {}: {} items", c.name, c.paths.len());
    }
    println!("Intro/credit markers:");
    for s in &ex.segments {
        let item = ex
            .items
            .iter()
            .find(|i| i.id == s.item_id)
            .and_then(|i| i.path.as_deref())
            .unwrap_or("?");
        println!(
            "  {} {:.2}-{:.2}s from {} on {}",
            s.kind,
            s.start_ticks as f64 / 1e7,
            s.end_ticks as f64 / 1e7,
            s.provider,
            item.rsplit('/').next().unwrap_or(item)
        );
    }
    Ok(())
}
