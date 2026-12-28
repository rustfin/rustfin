//! Which files are one episode, and which episodes are one series: what `group` in `scan.rs` does for a library of series.

use std::collections::{HashMap, HashSet};

use sqlx::{FromRow, SqliteConnection};

use crate::{
    db, jobs,
    names::Name,
    pictures,
    scan::{InSeries, forget, leave, name_title},
    titles::{self, fold, sort_name},
    tmdb,
};

/// A file, and the episode it is until now.
#[derive(FromRow)]
struct Filed {
    id: String,
    path: String,
    /// Of the series.
    #[sqlx(flatten)]
    name: Name,
    /// Which episode of its series it is.
    key: String,
    #[sqlx(flatten)]
    of: InSeries,
    known_key: Option<String>,
    known_id: Option<i64>,
    is_missing: bool,
    #[sqlx(default)]
    is_here: bool,
    /// None: it is new.
    title_id: Option<String>,
    title_key: Option<String>,
    title_name: Option<String>,
    added_at: Option<i64>,
    is_shown: bool,
    is_matched: bool,
    series_id: Option<String>,
}

impl Filed {
    /// Of several episodes the first counts: one that people see, and then the oldest.
    fn order(&self) -> impl Ord {
        let title = (self.added_at, self.title_id.clone());
        (!self.is_here, !self.is_shown, title)
    }

    fn series_key(&self) -> &str {
        self.of.series_key.as_deref().unwrap_or_default()
    }

    /// Whether its series is still the one that it was put in with this name.
    fn is_known(&self) -> bool {
        self.known_key.is_some() && self.known_key == self.of.series_key
    }
}

/// A series as it is until now.
#[derive(FromRow)]
struct Series {
    id: String,
    name: String,
    search_name: String,
    year: Option<i32>,
    tmdb_id: Option<i64>,
    key: String,
    is_matched: bool,
    is_shown: bool,
    added_at: i64,
}

impl Series {
    /// Whether what TMDb says about it is about a series with this name too. `file` is of it until now.
    fn is_called(&self, name: &Name, file: &Filed) -> bool {
        let folded = fold(&name.name);
        let is_same = || {
            let mut names = self.search_name.lines();
            fold(&self.name) == folded || names.any(|is| is == folded)
        };
        self.is_matched
            && match name.tmdb_id {
                Some(told) => self.tmdb_id == Some(told),
                // Someone who takes an ID out of a name most often does it because it was wrong.
                None => {
                    file.known_key.is_some()
                        && file.known_id.is_none()
                        && self.year == name.year
                        && is_same()
                }
            }
    }
}

/// `group` in `scan.rs`, for a library of series. The rule:
///
/// 1. Files with the same `series_key` are one series, in whatever folders they are. In it, files with the same `key` are
///    one episode: the season with the first and the last number, or the path for a file whose name says no number.
/// 2. A key stays in the series that its files are in with it already (`files.known_key`). Otherwise it takes over the
///    series that its files come from, if no other key that is there is left in that. What is known about it stays when
///    TMDb calls it by the new name too, and else goes and is asked for again. Otherwise it gets a new one.
/// 3. An episode stays in the title that is this episode of its series already. Otherwise it takes over the title that its
///    files come from, with everyone's place in it, if no file that is there is left in that as another episode. What
///    TMDb said about it was about another number, and goes. Otherwise it gets the title of the same episode whose files
///    are missing, or a new one.
/// 4. A series and its seasons are there because of the episodes in them.
///
/// Two keys are in one series only when TMDb says that both are the same. All others are as a first look at the same files
/// would find them, whatever happened before: the test `series_are_the_same_whatever_happened_before` compares.
pub async fn group(
    db: &mut SqliteConnection,
    library: &str,
    gone: &HashMap<String, String>,
    now: i64,
) -> sqlx::Result<bool> {
    let mut files: Vec<Filed> = sqlx::query_as(
        "SELECT f.id, f.path, f.name, f.year, f.part, f.tmdb_id, f.key, f.series_key, f.season, f.episode,
             f.last_episode, f.episode_name, f.known_key, f.known_id, f.missing_since IS NOT NULL AS is_missing,
             f.title_id, t.key AS title_key, t.name AS title_name, t.added_at, t.missing_since IS NULL AS is_shown,
             t.match IS 'matched' AS is_matched, t.series_id
         FROM files f LEFT JOIN titles t ON t.id = f.title_id WHERE f.library_id = ? ORDER BY f.path",
    )
    .bind(library)
    .fetch_all(&mut *db)
    .await?;
    for file in &mut files {
        file.is_here = !file.is_missing && gone.get(&file.id) != Some(&file.path);
    }
    let mut grouping = Grouping {
        library,
        now,
        files: &files,
        forgotten: HashSet::new(),
        has_changed: false,
    };
    let series = grouping.find_series(db).await?;
    grouping.find_episodes(db, &series).await?;
    let has_changed = grouping.has_changed;
    remove_empty(db, library).await?;
    for query in [
        // A picture from an episode that is of another series now.
        "UPDATE titles SET poster = NULL, poster_from = NULL WHERE library_id = ?1 AND kind = 'series'
             AND EXISTS (SELECT 1 FROM files f JOIN titles e ON e.id = f.title_id
                 WHERE f.id = titles.poster_from AND e.series_id IS NOT titles.id)",
        "UPDATE titles SET backdrop = NULL, backdrop_from = NULL WHERE library_id = ?1 AND kind = 'series'
             AND EXISTS (SELECT 1 FROM files f JOIN titles e ON e.id = f.title_id
                 WHERE f.id = titles.backdrop_from AND e.series_id IS NOT titles.id)",
    ] {
        sqlx::query(query).bind(library).execute(&mut *db).await?;
    }
    titles::follow_files(db, library, now).await?;
    if has_changed {
        for job in [tmdb::JOB, pictures::JOB] {
            jobs::want(&mut *db, job).await?;
        }
    }
    Ok(has_changed)
}

/// Removes episodes without files, and seasons and series without episodes. Nothing brings them back.
pub async fn remove_empty(db: &mut SqliteConnection, library: &str) -> sqlx::Result<()> {
    for query in [
        "DELETE FROM titles WHERE library_id = ?1 AND kind = 'episode'
             AND id NOT IN (SELECT title_id FROM files WHERE library_id = ?1)",
        "DELETE FROM titles WHERE library_id = ?1 AND kind = 'season' AND NOT EXISTS (SELECT 1 FROM titles e
             WHERE e.series_id = titles.series_id AND e.kind = 'episode' AND e.season IS titles.season)",
        "DELETE FROM titles WHERE library_id = ?1 AND kind = 'series' AND NOT EXISTS (SELECT 1 FROM titles e
             WHERE e.series_id = titles.id AND e.kind = 'episode')",
    ] {
        sqlx::query(query).bind(library).execute(&mut *db).await?;
    }
    Ok(())
}

struct Grouping<'a> {
    library: &'a str,
    now: i64,
    /// By their paths, so that the first is always the same one.
    files: &'a [Filed],
    /// Series about which nothing is known any more, and so about their episodes neither.
    forgotten: HashSet<String>,
    has_changed: bool,
}

impl<'a> Grouping<'a> {
    fn here(&self) -> impl Iterator<Item = &'a Filed> + use<'a> {
        self.files.iter().filter(|file| file.is_here)
    }

    /// The ID of the series for each key.
    async fn find_series(
        &mut self,
        db: &mut SqliteConnection,
    ) -> sqlx::Result<HashMap<&'a str, String>> {
        let known: Vec<Series> = sqlx::query_as(
            "SELECT id, name, search_name, year, tmdb_id, key, match = 'matched' AS is_matched,
                 missing_since IS NULL AS is_shown, added_at
             FROM titles WHERE library_id = ? AND kind = 'series'",
        )
        .bind(self.library)
        .fetch_all(&mut *db)
        .await?;
        let known: HashMap<&str, &Series> = known.iter().map(|is| (&*is.id, is)).collect();
        let series_of = |file: &Filed| known.get(file.series_id.as_deref()?).copied();
        let by_age = |series: &&Series| (!series.is_shown, series.added_at, series.id.clone());

        let all = in_order(self.here().map(|file| (file.series_key(), file)));
        // Where each key is, by files that are there and by missing ones.
        let mut is_in: HashMap<(&str, bool), &Series> = HashMap::new();
        for file in self.files.iter().filter(|file| file.is_known()) {
            let Some(series) = series_of(file) else {
                continue;
            };
            let first = is_in.entry((file.series_key(), file.is_here));
            let first = first.or_insert(series);
            if by_age(&series) < by_age(first) {
                *first = series;
            }
        }
        let stays = |key| is_in.get(&(key, true)).copied();
        let mut kept: HashSet<&str> = all
            .iter()
            .filter_map(|(key, _)| stays(key))
            .map(|is| &*is.id)
            .collect();
        let mut found = HashMap::new();
        for (key, files) in all {
            let first = files[0];
            let mut series = stays(key);
            if series.is_none() {
                let free = files
                    .iter()
                    .filter_map(|file| Some((series_of(file)?, *file)));
                let free = free.filter(|(series, _)| !kept.contains(&*series.id));
                let free = free.min_by_key(|(series, _)| by_age(series));
                if let Some((taken, file)) = free {
                    if !taken.is_called(&first.name, file) {
                        forget(db, &taken.id).await?;
                        self.forgotten.insert(taken.id.clone());
                    }
                    series = Some(taken);
                } else {
                    let missing = is_in.get(&(key, false)).copied();
                    series = missing.filter(|series| !self.forgotten.contains(&series.id));
                }
            }
            let id = match series {
                Some(series) => {
                    kept.insert(&series.id);
                    series.id.clone()
                }
                None => self.add_title(db, "series", None, None).await?,
            };
            // One that is matched has its name from TMDb.
            let is_named = series.is_some_and(|is| {
                let is_forgotten = self.forgotten.contains(&is.id);
                let told = (&is.name, &*is.key, is.year, is.tmdb_id);
                let expected = (&first.name.name, key, first.name.year, first.name.tmdb_id);
                !is_forgotten && (is.is_matched || told == expected)
            });
            if !is_named {
                name_title(db, &id, &first.name, key, first.name.tmdb_id).await?;
                self.has_changed = true;
            }
            found.insert(key, id);
        }
        Ok(found)
    }

    async fn find_episodes(
        &mut self,
        db: &mut SqliteConnection,
        series: &HashMap<&str, String>,
    ) -> sqlx::Result<()> {
        type Which<'a> = (&'a str, &'a str);
        let here = self
            .here()
            .map(|file| ((&*series[file.series_key()], &*file.key), file));
        let all: Vec<(Which, Vec<&Filed>)> = in_order(here);
        // Which episode each title is until now, and the first file of it.
        let titled = |file: &'a Filed| -> Option<(Which<'a>, &'a str)> {
            let which = (file.series_id.as_deref()?, file.title_key.as_deref()?);
            Some((which, file.title_id.as_deref()?))
        };
        let stays = |which: Which, files: &[&'a Filed]| {
            let still = files.iter().copied();
            let still = still.filter(|file| titled(file).is_some_and(|(is, _)| is == which));
            still.min_by_key(|file| file.order())
        };
        let mut missing: HashMap<Which, &str> = HashMap::new();
        for file in self.files.iter().filter(|file| !file.is_here) {
            if let Some((which, title)) = titled(file) {
                missing.entry(which).or_insert(title);
            }
        }
        let kept = all.iter().filter_map(|(which, files)| stays(*which, files));
        let mut kept: HashSet<&str> = kept.filter_map(|file| file.title_id.as_deref()).collect();
        // Seasons that TMDb has to be asked about again.
        let mut seasons: HashMap<(&str, Option<u32>), bool> = HashMap::new();
        for ((series, key), files) in all {
            let first = files[0];
            let season = first.of.season;
            let stay = stays((series, key), &files);
            let is_free = |file: &&Filed| {
                let title = file.title_id.as_deref();
                title.is_some_and(|title| !kept.contains(title))
            };
            let free = files.iter().copied().filter(is_free);
            let free = free
                .min_by_key(|file| file.order())
                .filter(|_| stay.is_none());
            let missing = missing.get(&(series, key)).copied();
            let missing = missing.filter(|title| !kept.contains(title));
            let of = stay.or(free).and_then(|file| file.title_id.as_deref());
            let of = of.or(missing);
            kept.extend(of);
            let title = match of {
                Some(title) => title.to_owned(),
                None => self.add_title(db, "episode", Some(series), None).await?,
            };
            if free.is_some() {
                // A missing file of it can be of another series, and must not lead there from now on.
                forget(db, &title).await?;
            }
            let is_new = free.is_some() || of.is_none();
            *seasons.entry((series, season)).or_default() |= is_new;
            if is_new {
                self.has_changed = true;
                sqlx::query(
                    "UPDATE titles SET series_id = ?, season = ?, episode = ?, last_episode = ?, key = ? WHERE id = ?",
                )
                .bind(series)
                .bind(season)
                .bind(first.of.episode)
                .bind(first.of.last_episode)
                .bind(key)
                .bind(&title)
                .execute(&mut *db)
                .await?;
            }
            let names = files
                .iter()
                .filter_map(|file| file.of.episode_name.as_deref());
            let name = names
                .into_iter()
                .find(|name| !name.is_empty())
                .unwrap_or_default();
            // One that is matched has its name from TMDb.
            let is_named = stay.is_some_and(|file| {
                let is_matched = file.is_matched && !self.forgotten.contains(series);
                is_matched || file.title_name.as_deref() == Some(name)
            });
            if !is_named {
                self.has_changed |= name_episode(db, &title, name).await?;
            }
            self.put(db, &title, &files, free.is_some()).await?;
        }
        for ((series, season), is_due) in seasons {
            let ask = "UPDATE titles SET tmdb_at = iif(?3, NULL, tmdb_at)
                 WHERE series_id = ?1 AND kind = 'season' AND season IS ?2";
            let ask = sqlx::query(ask).bind(series).bind(season).bind(is_due);
            if ask.execute(&mut *db).await?.rows_affected() == 0 {
                self.add_title(db, "season", Some(series), season).await?;
                self.has_changed = true;
            }
        }
        Ok(())
    }

    /// These files are this title. `is_forgotten`: it was one of theirs until now, and everything about it is gone.
    async fn put(
        &mut self,
        db: &mut SqliteConnection,
        title: &str,
        files: &[&Filed],
        is_forgotten: bool,
    ) -> sqlx::Result<()> {
        for file in files {
            let before = file.title_id.as_deref();
            let has_moved = before != Some(title);
            if !has_moved && !is_forgotten && file.is_known() && file.known_id == file.name.tmdb_id
            {
                continue;
            }
            self.has_changed |= has_moved;
            sqlx::query("UPDATE files SET title_id = ?, known_key = ?, known_id = ? WHERE id = ?")
                .bind(title)
                .bind(file.series_key())
                .bind(file.name.tmdb_id)
                .bind(&file.id)
                .execute(&mut *db)
                .await?;
            if let Some(before) = before.filter(|_| has_moved) {
                leave(db, &file.id, before, title).await?;
            }
        }
        Ok(())
    }

    async fn add_title(
        &self,
        db: &mut SqliteConnection,
        kind: &str,
        series: Option<&str>,
        season: Option<u32>,
    ) -> sqlx::Result<String> {
        let id = db::random_id();
        sqlx::query(
            "INSERT INTO titles (id, library_id, kind, series_id, season, name, sort_name, search_name, key, added_at)
             VALUES (?, ?, ?, ?, ?, '', '', '', '', ?)",
        )
        .bind(&id)
        .bind(self.library)
        .bind(kind)
        .bind(series)
        .bind(season)
        .bind(self.now)
        .execute(db)
        .await?;
        Ok(id)
    }
}

/// By the first of each, in the order they come in.
fn in_order<K: Copy + Eq + std::hash::Hash, T>(
    all: impl Iterator<Item = (K, T)>,
) -> Vec<(K, Vec<T>)> {
    let mut places = HashMap::new();
    let mut found: Vec<(K, Vec<T>)> = Vec::new();
    for (key, one) in all {
        let at = *places.entry(key).or_insert(found.len());
        if at == found.len() {
            found.push((key, Vec::new()));
        }
        found[at].1.push(one);
    }
    found
}

/// Returns whether that is another name than before.
async fn name_episode(db: &mut SqliteConnection, title: &str, name: &str) -> sqlx::Result<bool> {
    let set = "UPDATE titles SET name = ?1, sort_name = ?2, search_name = ?3
         WHERE id = ?4 AND match <> 'matched' AND (name, sort_name) IS NOT (?1, ?2)";
    let set = sqlx::query(set).bind(name).bind(sort_name(name, None));
    let set = set.bind(fold(name)).bind(title).execute(db).await?;
    Ok(set.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf, time::Duration};

    use super::*;
    use crate::{scan, testing::TestServer};

    /// Real files in a library of series.
    struct Room {
        server: TestServer,
        library: String,
        folder: PathBuf,
    }

    impl Room {
        async fn new() -> Self {
            let server = TestServer::new().await;
            let admin = server.admin().await;
            let library = server.add_library(&admin, "Series").await;
            let folder = server.folder_of(&library).await;
            let room = Self {
                server,
                library,
                folder,
            };
            room.sql("UPDATE libraries SET kind = 'series'").await;
            room
        }

        /// As if it was copied here an hour ago.
        fn add(&self, name: &str, bytes: &[u8]) {
            let path = self.folder.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            let file = fs::File::options().write(true).open(path).unwrap();
            let before = std::time::SystemTime::now() - Duration::from_secs(60 * 60);
            file.set_modified(before).unwrap();
        }

        /// Each is what is in it too.
        fn add_all(&self, names: &[&str]) {
            for name in names {
                self.add(name, name.as_bytes());
            }
        }

        fn rename(&self, from: &str, to: &str) {
            let to = self.folder.join(to);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::rename(self.folder.join(from), to).unwrap();
        }

        fn remove(&self, name: &str) {
            fs::remove_file(self.folder.join(name)).unwrap();
        }

        async fn look(&self) {
            scan::look_through_all(self.server.app.clone())
                .await
                .unwrap();
        }

        async fn sql(&self, query: &str) {
            let query = sqlx::AssertSqlSafe(query.to_owned());
            sqlx::raw_sql(query)
                .execute(&self.server.app.db)
                .await
                .unwrap();
        }

        async fn list(&self, query: &str) -> Vec<String> {
            sqlx::query_scalar(sqlx::AssertSqlSafe(query.to_owned()))
                .fetch_all(&self.server.app.db)
                .await
                .unwrap()
        }

        /// Everyone is this many minutes into the episode of this file.
        async fn watch(&self, file: &str, minutes: i64) {
            self.sql(&format!(
                "INSERT INTO progress SELECT a.id, f.title_id, {minutes}, 0, {minutes}, 1 FROM accounts a, files f
                 WHERE f.path LIKE '%/{file}'"
            ))
            .await;
        }

        /// What TMDb would say about the only series.
        async fn match_all(&self) {
            self.sql(
                "UPDATE titles SET match = 'matched', tmdb_id = 7, tmdb_at = 1, age_rating = 6, name = 'Orbit',
                     year = 2010, search_name = 'orbit' || char(10) || 'umlauf' WHERE kind = 'series';
                 UPDATE titles SET tmdb_at = 1, name = 'one season' WHERE kind = 'season';
                 UPDATE titles SET match = 'matched', tmdb_id = 9, name = 'from TMDb', description = 'x'
                     WHERE kind = 'episode'",
            )
            .await;
        }

        async fn is_wanted(&self) -> bool {
            let wanted = self.list("SELECT name FROM jobs WHERE is_wanted").await;
            wanted.iter().any(|name| name == tmdb::JOB)
        }
    }

    /// The series, their seasons, and the episodes with their numbers, names and files. `-`: people don't see it.
    const ALL: &str = "SELECT concat_ws(' ', kind, name, year, season, episode, iif(last_episode > episode, last_episode, NULL),
             (SELECT count(*) || ' files' FROM files WHERE title_id = t.id HAVING count(*) > 1),
             iif(missing_since IS NULL, NULL, '-'))
         FROM titles t ORDER BY kind DESC, season IS NULL, season, episode, last_episode, name";
    const PLACES: &str = "SELECT concat_ws(' ', s.name, t.season || 'x' || t.episode, t.name, position_ms)
         FROM progress JOIN titles t ON t.id = title_id JOIN titles s ON s.id = t.series_id ORDER BY position_ms";

    #[tokio::test]
    async fn a_look_finds_series_with_their_seasons_and_episodes() {
        let room = Room::new().await;
        room.add_all(&[
            "Orbit (2010)/Season 1/Orbit S01E01 - The Moon.mkv",
            "Orbit (2010)/Season 1/Orbit S01E01 1080p.mkv",
            "Orbit (2010)/Season 1/Orbit S01E02E03.mkv",
            "Orbit (2010)/Season 2/Orbit S02E01.mkv",
            "Orbit (2010)/Specials/01.mkv",
            "Orbit (2010)/Interview.mkv",
            "Orbit (2010)/more/Interview.mkv",
            "Orbit (2010)/Trailers/one.mkv",
            // The same series, from somewhere else.
            "Orbit.2010.S02E02.1080p.mkv",
        ]);
        room.add("Orbit (2010)/Season 1/Orbit S01E02E03.en.srt", b"text");
        room.look().await;
        let expected = [
            "series Orbit 2010",
            "season 0",
            "season 1",
            "season 2",
            "season",
            "episode 0 1",
            "episode The Moon 1 1 2 files",
            "episode 1 2 3",
            "episode 2 1",
            "episode 2 2",
            "episode Interview",
            "episode Interview",
        ]
        .map(|line| line.replace("season", "season ").trim().to_owned());
        // A name that is empty leaves a space.
        let all = async || {
            let all = room.list(ALL).await.into_iter();
            let one = |line: String| line.split_whitespace().collect::<Vec<_>>().join(" ");
            all.map(one).collect::<Vec<_>>()
        };
        let expected = expected.map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "));
        assert_eq!(all().await, expected);
        let beside =
            "SELECT substr(f.path, -20) FROM subtitle_files s JOIN files f ON f.id = file_id";
        assert_eq!(room.list(beside).await, ["/Orbit S01E02E03.mkv"]);

        // The next look has nothing to do, also after a start.
        let ids = "SELECT id || ifnull(series_id, '') FROM titles ORDER BY id";
        let first = room.list(ids).await;
        room.sql("DELETE FROM jobs").await;
        for is_start in [false, true] {
            if is_start {
                scan::GROUPED
                    .lock()
                    .unwrap()
                    .retain(|is| *is != room.library);
            }
            room.look().await;
            assert_eq!(room.list(ids).await, first);
            assert!(!room.is_wanted().await);
        }

        // All files of a season are gone, and then all of the series. After 90 days so is the rest.
        for file in [
            "Orbit (2010)/Season 2/Orbit S02E01.mkv",
            "Orbit.2010.S02E02.1080p.mkv",
        ] {
            room.remove(file);
        }
        room.look().await;
        let missing =
            "SELECT concat_ws(' ', kind, season) FROM titles WHERE missing_since > 0 ORDER BY 1";
        assert_eq!(
            room.list(missing).await,
            ["episode 2", "episode 2", "season 2"]
        );
        fs::remove_dir_all(room.folder.join("Orbit (2010)")).unwrap();
        room.add_all(&["Comet/01.mkv"]);
        room.look().await;
        assert_eq!(room.list(missing).await.len(), 12);
        assert_eq!(room.list(ids).await.len(), 15);
        let days = Duration::from_secs(91 * 24 * 60 * 60);
        room.server.app.clock.move_on(days);
        room.look().await;
        assert_eq!(all().await, ["series Comet", "season 1", "episode 1 1"]);
    }

    #[tokio::test]
    async fn everyone_stays_in_their_episode_whatever_happens_to_its_file() {
        let room = Room::new().await;
        let season = |n: u32| format!("Orbit/Season 1/Orbit S01E0{n}.mkv");
        for n in 1..=4 {
            room.add(&season(n), &[n as u8]);
        }
        room.look().await;
        for n in 1..=4 {
            room.watch(&format!("Orbit S01E0{n}.mkv"), n.into()).await;
        }
        let ids = "SELECT id FROM titles WHERE kind = 'episode' ORDER BY id";
        let first = room.list(ids).await;
        // Another name and folder, a better copy in its place and then the other one gone, and a new file.
        room.rename(&season(1), "Orbit/Orbit.1x01.The.Moon.1080p.mkv");
        room.add("Orbit/Season 1/Orbit S01E02 1080p.mkv", b"better");
        room.look().await;
        room.remove(&season(2));
        room.remove(&season(3));
        room.add("Orbit/Season 1/03.mkv", b"new");
        room.look().await;
        assert_eq!(room.list(ids).await, first);
        let expected = [
            "Orbit 1x1 The Moon 1",
            "Orbit 1x2  2",
            "Orbit 1x3  3",
            "Orbit 1x4  4",
        ];
        assert_eq!(room.list(PLACES).await, expected);

        // Two change their numbers with each other, and one gets a new one.
        room.rename("Orbit/Season 1/03.mkv", "away");
        room.rename(&season(4), "Orbit/Season 1/03 - Four.mkv");
        room.rename("away", "Orbit/Season 1/04 - Three.mkv");
        room.rename(
            "Orbit/Orbit.1x01.The.Moon.1080p.mkv",
            "Orbit/Season 2/Orbit S02E07.mkv",
        );
        room.look().await;
        assert_eq!(room.list(ids).await, first);
        let expected = [
            "Orbit 2x7  1",
            "Orbit 1x2  2",
            "Orbit 1x4 Three 3",
            "Orbit 1x3 Four 4",
        ];
        assert_eq!(room.list(PLACES).await, expected);

        // The name of the series was wrong, and then only that of one episode.
        room.rename("Orbit", "Comet");
        room.look().await;
        assert_eq!(room.list(ids).await, first);
        room.rename("Comet/Season 1/03 - Four.mkv", "Orbit/Season 1/03.mkv");
        room.look().await;
        let expected = [
            "Comet 2x7  1",
            "Comet 1x2  2",
            "Comet 1x4 Three 3",
            "Orbit 1x3  4",
        ];
        assert_eq!(room.list(PLACES).await, expected);
        // It becomes a copy of an episode that is there.
        room.rename("Orbit/Season 1/03.mkv", "Comet/Season 1/Comet S01E02.mkv");
        room.look().await;
        let expected = ["Comet 2x7  1", "Comet 1x4 Three 3", "Comet 1x2  4"];
        assert_eq!(room.list(PLACES).await, expected);
        // One of the two is another episode after all. Whoever watched stays with the one that is left.
        room.rename(
            "Comet/Season 1/Comet S01E02.mkv",
            "Comet/Season 1/Comet S01E09.mkv",
        );
        room.look().await;
        assert_eq!(room.list(PLACES).await, expected);
        // A number that nobody understands loses nothing.
        room.rename(
            "Comet/Season 2/Orbit S02E07.mkv",
            "Comet/Season 2/Seven.mkv",
        );
        room.look().await;
        room.rename("Comet/Season 2/Seven.mkv", "Comet/Season 2/Eight.mkv");
        room.look().await;
        assert_eq!(room.list(PLACES).await[0], "Comet Eight 1");
    }

    #[tokio::test]
    async fn what_is_known_stays_only_when_it_is_still_that_series_and_that_episode() {
        let room = Room::new().await;
        room.add_all(&[
            "Umlauf/Season 1/01.mkv",
            "Umlauf/Season 1/02.mkv",
            "Umlauf/Season 2/01.mkv",
        ]);
        room.look().await;
        room.match_all().await;
        const KNOWN: &str = "SELECT concat_ws(' ', name, year, tmdb_id, age_rating, season, episode, description, tmdb_at)
             FROM titles ORDER BY kind DESC, season, episode";
        let known = room.list(KNOWN).await;
        assert_eq!(known[0], "Orbit 2010 7 6 1");
        // It is what TMDb calls it, in either language.
        for (from, to) in [
            ("Umlauf", "Orbit (2010)"),
            ("Orbit (2010)", "Umlauf (2010)"),
            ("Umlauf (2010)", "Orbit (2010) {tmdb-7}"),
        ] {
            room.rename(from, to);
            room.look().await;
            assert_eq!(room.list(KNOWN).await, known, "{to}");
        }

        // A new episode: TMDb is asked about its season, and nothing else.
        room.sql("DELETE FROM jobs").await;
        room.add_all(&["Orbit (2010) {tmdb-7}/Season 1/03.mkv"]);
        room.look().await;
        assert!(room.is_wanted().await);
        let due = "SELECT concat_ws(' ', kind, season, episode) FROM titles WHERE tmdb_at IS NULL AND kind <> 'episode'";
        assert_eq!(room.list(due).await, ["season 1"]);
        let count = "SELECT kind || count(*) FROM titles WHERE match = 'matched' GROUP BY kind";
        assert_eq!(room.list(count).await, ["episode3", "series1"]);
        // Another copy of one is no news for it.
        room.match_all().await;
        room.add_all(&["Orbit (2010) {tmdb-7}/Season 1/03.1080p.mkv"]);
        room.look().await;
        assert_eq!(room.list(due).await, [""; 0]);
        // Another number.
        room.rename(
            "Orbit (2010) {tmdb-7}/Season 2/01.mkv",
            "Orbit (2010) {tmdb-7}/Season 2/04 - Four.mkv",
        );
        room.look().await;
        assert_eq!(room.list(due).await, ["season 2"]);
        let four = "SELECT concat_ws(' ', name, match, tmdb_id, description) FROM titles WHERE episode = 4";
        assert_eq!(room.list(four).await, ["Four none"]);

        // Another ID, none any more, and another year: it can be another series.
        for (from, to, expected) in [
            (
                "Orbit (2010) {tmdb-7}",
                "Orbit (2010) {tmdb-8}",
                "Orbit 2010 8 none",
            ),
            (
                "Orbit (2010) {tmdb-8}",
                "Orbit (2010) {tmdb-7}",
                "Orbit 2010 7 matched 6 1",
            ),
            ("Orbit (2010) {tmdb-7}", "Orbit (2010)", "Orbit 2010 none"),
            ("Orbit (2010)", "Orbit (2011)", "Orbit 2011 none"),
            ("Orbit (2011)", "Comet", "Comet none"),
        ] {
            room.match_all().await;
            let id = room
                .list("SELECT id FROM titles WHERE kind = 'series'")
                .await;
            room.rename(from, to);
            room.look().await;
            let about = "SELECT concat_ws(' ', name, year, tmdb_id, match, age_rating, tmdb_at) FROM titles WHERE kind = 'series'";
            assert_eq!(room.list(about).await, [expected], "{to}");
            assert_eq!(
                room.list("SELECT id FROM titles WHERE kind = 'series'")
                    .await,
                id
            );
            let is_forgotten = expected.contains("none");
            let left = "SELECT kind FROM titles WHERE kind <> 'series' AND (match = 'matched' OR kind = 'season' AND (name <> '' OR tmdb_at > 0))";
            assert_eq!(room.list(left).await.is_empty(), is_forgotten, "{to}");
        }
    }

    /// As `merge` in `tmdb.rs` leaves two that are one series, and `drop_match` when TMDb has none of them any more.
    #[tokio::test]
    async fn two_names_stay_one_series_until_tmdb_takes_that_back() {
        let room = Room::new().await;
        room.add_all(&["Orbit/01.mkv", "Umlauf/01.mkv", "Umlauf/02.mkv"]);
        room.look().await;
        const SERIES: &str =
            "SELECT s.name || ' ' || group_concat(replace(f.path, f.folder || '/', ''), ' + ')
             FROM (SELECT * FROM files ORDER BY path) f JOIN titles t ON t.id = f.title_id
             JOIN titles s ON s.id = t.series_id GROUP BY t.id ORDER BY 1";
        let apart = [
            "Orbit Orbit/01.mkv",
            "Umlauf Umlauf/01.mkv",
            "Umlauf Umlauf/02.mkv",
        ];
        assert_eq!(room.list(SERIES).await, apart);
        room.sql(
            "UPDATE titles SET series_id = (SELECT id FROM titles WHERE name = 'Orbit') WHERE kind = 'episode';
             UPDATE files SET title_id = (SELECT title_id FROM files WHERE path LIKE '%Orbit/01.mkv') WHERE path LIKE '%/01.mkv';
             DELETE FROM titles WHERE name = 'Umlauf' OR kind = 'episode' AND id NOT IN (SELECT title_id FROM files)",
        )
        .await;
        room.match_all().await;
        let together = ["Orbit Orbit/01.mkv + Umlauf/01.mkv", "Orbit Umlauf/02.mkv"];
        for _ in 0..2 {
            scan::GROUPED
                .lock()
                .unwrap()
                .retain(|is| *is != room.library);
            room.look().await;
            assert_eq!(room.list(SERIES).await, together);
            room.add_all(&["Zebra/01.mkv"]);
            room.look().await;
            fs::remove_dir_all(room.folder.join("Zebra")).unwrap();
            room.look().await;
            room.sql("DELETE FROM titles WHERE name = 'Zebra'").await;
        }
        let mut db = db::change(&room.server.app.db).await.unwrap();
        let series = room
            .list("SELECT id FROM titles WHERE kind = 'series'")
            .await;
        forget(&mut db, &series[0]).await.unwrap();
        scan::group(&mut db, &room.library, &HashMap::new(), 1)
            .await
            .unwrap();
        db.commit().await.unwrap();
        assert_eq!(room.list(SERIES).await, apart);
        assert_eq!(
            room.list("SELECT id FROM titles WHERE match = 'matched' OR name LIKE '%TMDb'")
                .await,
            [""; 0]
        );
    }

    /// A look of a large library saves what it finds in between, and until its end some files are nowhere.
    #[tokio::test]
    async fn a_series_whose_files_move_one_after_the_other_stays_the_same() {
        let room = Room::new().await;
        let names = [
            "Umlauf/Season 1/01.mkv",
            "Umlauf/Season 1/02.mkv",
            "Umlauf/Season 1/03.mkv",
        ];
        room.add_all(&names);
        room.look().await;
        room.match_all().await;
        let all = "SELECT concat_ws(' ', id, name, match, series_id, season, episode, tmdb_at) FROM titles ORDER BY id";
        let before = room.list(all).await;
        let files: Vec<(String, String)> =
            sqlx::query_as("SELECT id, path FROM files ORDER BY path")
                .fetch_all(&room.server.app.db)
                .await
                .unwrap();
        for (at, (file, _)) in files.iter().enumerate() {
            let set = format!(
                "UPDATE files SET path = 'new' || path, name = 'Orbit', year = 2010, series_key = 'orbit|2010|' WHERE id = '{file}'"
            );
            room.sql(&set).await;
            let gone = files[at + 1..].iter().cloned().collect();
            let mut db = db::change(&room.server.app.db).await.unwrap();
            group(&mut db, &room.library, &gone, 1).await.unwrap();
            db.commit().await.unwrap();
            assert_eq!(room.list(all).await, before, "{at}");
        }
        // All at once get the name of another series. Nothing of the one before may be seen even for a moment.
        room.sql("UPDATE files SET name = 'Comet', year = NULL, series_key = 'comet||'")
            .await;
        let mut db = db::change(&room.server.app.db).await.unwrap();
        group(&mut db, &room.library, &HashMap::new(), 1)
            .await
            .unwrap();
        db.commit().await.unwrap();
        let about = "SELECT concat_ws(' ', kind, name, year, match, tmdb_id, age_rating, description) FROM titles GROUP BY 1 ORDER BY 1";
        let expected = ["episode  none", "season  none", "series Comet none"];
        assert_eq!(room.list(about).await, expected);
    }

    /// xorshift64*, so that a seed always gives the same.
    struct Dice(u64);

    impl Dice {
        fn below(&mut self, end: usize) -> usize {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % end
        }

        fn pick<T: Copy>(&mut self, all: &[T]) -> T {
            all[self.below(all.len())]
        }

        /// Few enough names that they often are the same episode, or change what a number beside them means.
        fn path(&mut self) -> String {
            let folder = self.pick(&[
                "",
                "Orbit (2001)/",
                "Orbit (2001)/Season 1/",
                "Orbit (2001) {tmdb-101}/Season 1/",
                "Orbit (2001) {tmdb-202}/",
                "Comet (2005)/",
                "Comet (2005)/Season 2/",
                "Comet/Season 1/",
                "Comet (2005)/Specials/",
                "Hafenlichter (1994)/Season 1/",
                "Hafenlichter (1994)/",
                "Stuff/",
            ]);
            let name = self.pick(&[
                "S01E01",
                "S01E02",
                "S01E01E02",
                "S01E02 CD1",
                "S01E02 CD2",
                "01",
                "02 - The Moon",
                "Orbit (2001) S01E01",
                "Comet.2005.S01E02.The.Moon",
                "Comet - 02",
                "Interview",
            ]);
            let more = self.pick(&["", "", ".1080p", ".720p"]);
            format!("{folder}{name}{more}.mkv")
        }
    }

    /// A file that is there, with everything about its episode, season and series.
    #[derive(Clone, Debug, FromRow, PartialEq)]
    struct Shown {
        path: String,
        series: String,
        episode: String,
        about: String,
        is_known: bool,
    }

    impl Room {
        async fn shown(&self, library: &str) -> Vec<Shown> {
            sqlx::query_as(
                "SELECT substr(f.path, length(f.folder) + 2) AS path, s.id AS series, t.id AS episode,
                     concat_ws('|', s.name, s.year, ifnull(s.tmdb_id, '-'), s.match, s.age_rating, 'season', n.season, n.name,
                         'episode', t.season, t.episode, t.last_episode, t.name, t.match, t.description,
                         n.missing_since, s.missing_since, t.missing_since) AS about,
                     s.match = 'matched' AND (t.match = 'matched' OR t.season IS NULL) AS is_known
                 FROM files f LEFT JOIN titles t ON t.id = f.title_id LEFT JOIN titles s ON s.id = t.series_id
                     LEFT JOIN titles n ON n.series_id = s.id AND n.kind = 'season' AND n.season IS t.season
                 WHERE f.library_id = ? AND f.missing_since IS NULL ORDER BY 1",
            )
            .bind(library)
            .fetch_all(&self.server.app.db)
            .await
            .unwrap()
        }

        /// As the job for TMDb: the series that nobody asked about yet, and then the seasons.
        async fn ask_tmdb(&self) {
            for (id, name, year, rating, names) in [
                (
                    1,
                    "Harbour Lights",
                    1994,
                    13,
                    "harbour lights\nhafenlichter",
                ),
                (2, "Comet", 2005, 17, "comet"),
                (101, "Orbit", 2001, 0, "orbit"),
                (202, "Orbit", 2001, 18, "orbit"),
            ] {
                // Orbit is two series, and only an ID says which. None has two names here: to make one series of
                // those is up to `merge` in `tmdb.rs`.
                let by_name = id < 100;
                let set = format!(
                    "UPDATE titles SET match = 'matched', tmdb_id = {id}, name = '{name}', year = {year},
                         age_rating = {rating}, search_name = '{names}'
                     WHERE kind = 'series' AND tmdb_at IS NULL AND match = 'none' AND (tmdb_id = {id} OR {by_name}
                         AND tmdb_id IS NULL AND year = {year}
                         AND instr(char(10) || '{names}' || char(10), char(10) || search_name || char(10)))"
                );
                self.sql(&set).await;
            }
            self.sql(
                "UPDATE titles SET tmdb_at = 1 WHERE kind = 'series';
                 UPDATE titles AS t SET match = 'matched', name = concat_ws(' ', s.tmdb_id, t.season, t.episode, t.last_episode),
                     description = 'about ' || s.tmdb_id
                 FROM titles s, titles n WHERE t.kind = 'episode' AND t.season IS NOT NULL AND s.id = t.series_id
                     AND s.match = 'matched' AND n.series_id = s.id AND n.kind = 'season' AND n.season = t.season
                     AND n.tmdb_at IS NULL;
                 UPDATE titles AS n SET tmdb_at = 1, name = s.tmdb_id || ' ' || n.season FROM titles s
                 WHERE n.kind = 'season' AND n.season IS NOT NULL AND s.id = n.series_id AND s.match = 'matched'",
            )
            .await;
        }
    }

    /// The paths that are one series, and those that are one episode, with each.
    fn together(shown: &[Shown]) -> Vec<(Vec<&str>, Vec<&str>)> {
        let with = |of: fn(&Shown) -> &str, file| -> Vec<&str> {
            let same = shown.iter().filter(|other| of(other) == of(file));
            same.map(|file| &*file.path).collect()
        };
        let both = |file| (with(|is| &is.series, file), with(|is| &is.episode, file));
        shown.iter().map(both).collect()
    }

    /// Changes files at random, and after each look compares with what a new library finds in the same files. So it
    /// doesn't matter what happened before, and nothing of another series or episode stays.
    async fn change_at_random(seed: u64, steps: usize, done: &std::sync::Mutex<Vec<String>>) {
        let room = Room::new().await;
        let db = &room.server.app.db;
        let media = room.server.media();
        let mut dice = Dice(seed);
        // So that the folder is never empty.
        room.add("Zero (1990)/Season 1/01.mkv", b"zero");
        let mut here: Vec<String> = Vec::new();
        let mut away: Vec<(PathBuf, String)> = Vec::new();
        for step in 0..steps {
            let is_free = |path: &str| !room.folder.join(path).exists();
            // Sometimes nothing happens at all.
            for change in 0..dice.below(5) {
                let to = dice.path();
                let bytes = vec![b'x'; 1 + step * 5 + change];
                let at = dice.below(here.len().max(1));
                let what = match dice.below(12) {
                    0..4 if is_free(&to) => {
                        room.add(&to, &bytes);
                        here.push(to.clone());
                        format!("add {to}")
                    }
                    4..8 if is_free(&to) && !here.is_empty() => {
                        room.rename(&here[at], &to);
                        let from = std::mem::replace(&mut here[at], to.clone());
                        format!("rename {from} to {to}")
                    }
                    8 if !here.is_empty() => {
                        let from = here.swap_remove(at);
                        let place = media.join(format!("away {step} {change}"));
                        fs::rename(room.folder.join(&from), &place).unwrap();
                        away.push((place, from.clone()));
                        format!("remove {from}")
                    }
                    9 if !away.is_empty() && is_free(&away[0].1) => {
                        let (place, to) = away.remove(0);
                        fs::create_dir_all(room.folder.join(&to).parent().unwrap()).unwrap();
                        fs::rename(place, room.folder.join(&to)).unwrap();
                        here.push(to.clone());
                        format!("return {to}")
                    }
                    10 if !here.is_empty() => {
                        room.add(&here[at], &bytes);
                        format!("replace {}", here[at])
                    }
                    11 if dice.below(4) == 0 => {
                        let days = Duration::from_secs(91 * 24 * 60 * 60);
                        room.server.app.clock.move_on(days);
                        "wait for 91 days".to_owned()
                    }
                    _ => continue,
                };
                done.lock().unwrap().push(what);
            }
            done.lock().unwrap().push("look".to_owned());
            // What the folder of the library is called counts too.
            let around = media.join(format!("fresh {step}"));
            let fresh = around.join(room.folder.file_name().unwrap());
            for path in here
                .iter()
                .map(|path| &**path)
                .chain(["Zero (1990)/Season 1/01.mkv"])
            {
                let to = fresh.join(path);
                fs::create_dir_all(to.parent().unwrap()).unwrap();
                fs::hard_link(room.folder.join(path), to).unwrap();
            }
            room.sql("INSERT INTO libraries (id, name, kind) VALUES ('fresh', 'Fresh', 'series')")
                .await;
            sqlx::query(
                "INSERT INTO library_folders (library_id, path, confirmed) VALUES ('fresh', ?, 1)",
            )
            .bind(fresh.to_str())
            .execute(db)
            .await
            .unwrap();
            if dice.below(4) == 0 {
                // As after a start of the server.
                let mut grouped = scan::GROUPED.lock().unwrap();
                grouped.retain(|library| *library != room.library);
            }
            room.look().await;
            let looked = room.shown(&room.library).await;
            let first = room.shown("fresh").await;
            room.ask_tmdb().await;
            let now = room.shown(&room.library).await;
            let expected = room.shown("fresh").await;
            assert_eq!(looked.len(), here.len() + 1);
            assert_eq!(together(&looked), together(&first));
            for (at, file) in looked.iter().enumerate() {
                // Before TMDb is asked again, it is already nothing but what it is.
                if file.is_known {
                    assert_eq!(
                        file.about, expected[at].about,
                        "after the look: {}",
                        file.path
                    );
                }
                assert_eq!(
                    now[at].about, expected[at].about,
                    "after TMDb: {}",
                    file.path
                );
            }
            for (wrong, query) in [
                (
                    "whoever is watching a file is watching its title",
                    "SELECT f.path FROM playbacks p JOIN files f ON f.id = p.file_id WHERE p.title_id <> f.title_id",
                ),
                (
                    "a picture is from one of its own files",
                    "SELECT f.path FROM titles t JOIN files f ON f.id = t.still_from WHERE f.title_id <> t.id UNION ALL
                     SELECT f.path FROM titles t JOIN files f ON f.id = t.poster_from
                     JOIN titles e ON e.id = f.title_id WHERE t.id <> e.series_id",
                ),
                (
                    "each season is there once, and none without episodes",
                    "SELECT kind || ifnull(season, '') FROM titles t WHERE kind = 'episode' AND 1 <> (SELECT count(*) FROM titles n
                         WHERE n.kind = 'season' AND n.series_id = t.series_id AND n.season IS t.season)
                     OR kind = 'season' AND NOT EXISTS (SELECT 1 FROM titles e
                         WHERE e.kind = 'episode' AND e.series_id = t.series_id AND e.season IS t.season)
                     OR kind = 'series' AND NOT EXISTS (SELECT 1 FROM titles e WHERE e.series_id = t.id)
                     OR kind = 'series' AND missing_since IS NULL AND NOT EXISTS (SELECT 1 FROM titles e
                         WHERE e.kind = 'episode' AND e.series_id = t.id AND e.missing_since IS NULL)",
                ),
            ] {
                assert_eq!(room.list(query).await, [""; 0], "{wrong}");
            }
            room.sql(
                "DELETE FROM libraries WHERE id = 'fresh';
                 INSERT INTO playbacks (id, session_id, signed_in_by, person_id, title_id, file_id,
                     on_chromecast, started_at, pass_hash, pass_made_at, used_at)
                 SELECT id, '', '', '', title_id, id, 0, 0, CAST(id AS BLOB), 0, 0 FROM files
                 WHERE id NOT IN (SELECT file_id FROM playbacks);
                 UPDATE titles SET still = 'v1', still_from = (SELECT id FROM files WHERE title_id = titles.id)
                 WHERE kind = 'episode' AND still IS NULL;
                 UPDATE titles SET poster = 'v1', poster_from = (SELECT f.id FROM files f
                     JOIN titles e ON e.id = f.title_id WHERE e.series_id = titles.id)
                 WHERE kind = 'series' AND poster IS NULL",
            )
            .await;
            fs::remove_dir_all(around).unwrap();
        }
    }

    /// With a few seeds, because each keeps a processor busy for seconds. Take hundreds after a change of the rule, at
    /// most 20 at once: more need too many open files.
    #[test]
    fn series_are_the_same_whatever_happened_before() {
        std::thread::scope(|scope| {
            for seed in 1..=6 {
                scope.spawn(move || {
                    let done = std::sync::Mutex::new(Vec::new());
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build();
                    let run = std::panic::AssertUnwindSafe(|| {
                        runtime.unwrap().block_on(change_at_random(seed, 20, &done))
                    });
                    if let Err(why) = std::panic::catch_unwind(run) {
                        eprintln!("seed {seed}: {:#?}", done.lock().unwrap());
                        std::panic::resume_unwind(why);
                    }
                });
            }
        });
    }

    #[tokio::test]
    async fn a_library_with_many_series_and_seasons_is_no_trouble() {
        let room = Room::new().await;
        for series in 0..10 {
            for season in 1..=7 {
                let folder = format!("Series number {series} (2001)/Season {season}");
                fs::create_dir_all(room.folder.join(&folder)).unwrap();
                for episode in 1..=10 {
                    let name = format!("{folder}/S{season:02}E{episode:02} - The Moon.1080p.mkv");
                    fs::write(room.folder.join(&name), name).unwrap();
                }
            }
        }
        room.look().await;
        let count = "SELECT kind || ' ' || count(*) FROM titles GROUP BY kind ORDER BY 1";
        assert_eq!(
            room.list(count).await,
            ["episode 700", "season 70", "series 10"]
        );
        room.remove("Series number 5 (2001)/Season 1/S01E05 - The Moon.1080p.mkv");
        room.look().await;
        let missing = "SELECT kind || season || episode FROM titles WHERE missing_since > 0";
        assert_eq!(room.list(missing).await, ["episode15"]);
    }
}
