//! What the names of an episode's file and its folders say: the series, the season, the number and the name of the episode.
//! And which episode a file with subtitles belongs to.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::LazyLock,
};

use regex::{Captures, Regex};

use crate::{
    names::{
        self, Beside, DATES, EDITION, EXTRA_FILE, EXTRAS, EXTRAS_INSIDE, FIRST_YEAR, GROUPS, IDS,
        IN_BRACKETS, LOOSE, Name, PART, PART_AT_END, PART_BEHIND, PART_FOLDER, SAMPLE_FIRST,
        SCENE_AT_END, TECHNICAL, TRAILER_AT_END, YEARS, clean, has_word, number, parse, pattern,
        plain, read_any, read_rest, with_single_spaces,
    },
    titles::fold,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Episode {
    /// Of the series. Its name is never empty, and it has no part.
    pub series: Name,
    /// None: the names don't say it, or not clearly. A wrong number would be worse: two files with the same one are
    /// one episode, and people see only one of them.
    pub place: Option<Place>,
    /// Empty: it only has a number.
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    /// 0: the specials.
    pub season: u32,
    pub first: u32,
    /// One file can be several episodes. The same as `first` when it is one.
    pub last: u32,
}

impl Episode {
    /// The same for all files in a series that are this episode. One without a number is only the same as a file with
    /// another ending beside it.
    pub fn key(&self, path: &str) -> String {
        match &self.place {
            Some(Place {
                season,
                first,
                last,
            }) => format!("{season}x{first}-{last}"),
            None => Path::new(path).with_extension("").display().to_string(),
        }
    }
}

/// What people write in front of the number, in several languages.
macro_rules! season {
    () => {
        r"(?:seasons?|series|staffeln?|saisons?|temporadas?|stagion[ei]|seizoen(?:en)?|sezon(?:ul|a)?|sesong|s(?u-i:[äÄ])song|s(?u-i:[æÆ])son|kausi|(?u-i:[сС]езон))"
    };
}
macro_rules! episode {
    () => {
        r"(?:episodes?|episodios?|epis(?u-i:[óÓ])dios?|(?u-i:[éÉ])pisodes?|folgen?|cap(?:i|(?u-i:[íÍ]))tulos?|afleveringe?n?|avsnitt|eps?|afl|(?u-i:[сС]ерия))"
    };
}
/// `\b` doesn't know the letters of other languages.
macro_rules! start {
    () => {
        r"(?u-i:(?:^|[^A-Za-z0-9]))"
    };
}
/// More episodes in the same file, half of one, and that the file is a better version.
macro_rules! more {
    () => {
        r"((?:[ ._+&-]*ep?[ ._]?\d{1,4})*)([a-d])?(?:v\d)?\b"
    };
}

pattern!(
    NUMBERED,
    start!(),
    r"(?:",
    season!(),
    r"[ ._-]*|s[ ._]?)(\d{1,4})[ ._,-]*(?:",
    episode!(),
    r"[ ._-]*|e[ ._]?)(\d{1,4})",
    more!()
);
pattern!(
    CROSSED,
    start!(),
    r"(\d{1,2})x(\d{2,3})((?:[ ._+&-]*(?:\d{1,2})?x\d{2,3})*)([a-d])?(?:v\d)?\b"
);
// Behind what the maker of the file calls it: "grps01e02".
pattern!(JOINED, r"s(\d\d)e(\d\d)", more!());
// Without a season.
pattern!(
    ONLY_EPISODE,
    start!(),
    r"(?:",
    episode!(),
    r"[ ._-]*|e)(\d{1,4})",
    more!()
);
pattern!(AND_TO, r"^-(\d{1,4})\b");
pattern!(AGAIN, r"^[ ._+&-]*s(\d{1,4})[ ._]?e(\d{1,4})\b");

// The whole name of a folder.
pattern!(
    SEASON_FOLDER,
    r"^(?:(?:",
    season!(),
    r"[ ._-]*|s)(\d{1,4})|(\d{1,2})(?:st|nd|rd|th|\.)?[ ._-]*",
    season!(),
    r")(?u-i:($|[^A-Za-z0-9].*))$"
);
pattern!(
    SPECIALS,
    r"^(?:the )?(?:specials?|especiales|speciali|sonderfolgen|sp(?:e|(?u-i:[éÉ]))ciaux)$"
);
pattern!(
    SEASON,
    start!(),
    r"(?:",
    season!(),
    r"[ ._-]*(\d{1,2})|s(\d{1,4}))\b"
);
// More seasons behind the first.
pattern!(
    TO_SEASON,
    r"^[ ._]*(?:-|\+|&|to|and|bis|und)[ ._]*(?:",
    season!(),
    r"[ ._-]*|s)?\d{1,2}\b"
);
pattern!(COMPLETE, r"[-(\[{:,. ]+(?:the[ .]+)?complete\b(?u-i:.*)$");
pattern!(
    FROM_YEAR,
    r"\(((?:19|20)\d\d) ?(?u-i:[-–]) ?(?:\d{4}|present|today|now)? ?\)"
);
// The folder has several series, so its name is none of theirs.
pattern!(
    SHELF,
    r"^(?:(?:my|new|old|all|best|top|hd|uhd|4k|kids|family) )*(?:kids|tv|tv ?shows?|tv ?series|shows|series|serien|s(?u-i:[éÉ])ries",
    r"|animes?|cartoons?|documentaries|dokus|mini ?series|movies?|films?|videos?|media|library|downloads?|watched|unwatched|favou?rites)",
    r"(?: (?:hd|uhd|4k))?$"
);

// A number at the start, and what is behind it.
pattern!(BARE, r"^(\d{1,4})(?:-(\d{1,4}))?(?:v\d)?((?u-i:.*))$");
pattern!(APART, r"^(?: +-(?: |$)| *- +|\. +|\) *| *[(\[])");
pattern!(YEAR_FIRST, r"^[ .-]*\(\d{4}\)");
// "S01E02-scene" is something about the episode. "S01E02 - The Big-Short" is one.
pattern!(
    SCENE_OF,
    r"^ *-(?:interview|scene|short|other)[-._ ]?\d{0,2}$"
);

/// What a name says about the number of an episode.
#[derive(Clone, Debug)]
struct Number {
    season: Option<u32>,
    first: u32,
    last: u32,
    /// Half of an episode, as "S01E02a" or "S01E02 CD1".
    part: Option<u8>,
    /// Nothing but digits, which can mean something else too.
    is_bare: bool,
}

/// What all video files in one folder of a library are, by their paths without that folder. `root`: what that folder is
/// called, for files that say no series. None: it only comes with a series, such as a trailer. `this_year`: no series is
/// from much later.
///
/// The names of the folders count before those of the files. All files together say what is clear: a number is only one
/// when nothing beside it says otherwise.
pub fn read(paths: &[&Path], root: &str, this_year: i32) -> Vec<Option<Episode>> {
    let mut folders: HashMap<&Path, Around> = HashMap::new();
    let mut files: Vec<Option<File>> = Vec::new();
    for path in paths {
        let folder = path.parent().unwrap_or(Path::new(""));
        let around = folders.entry(folder);
        let around = around.or_insert_with(|| Around::read(folder, this_year));
        let file = File::read(path, folder, around.clone(), this_year);
        files.push(Some(file).filter(|file| !file.is_extra()));
    }
    let root = Root {
        name: parse(root, this_year),
        is_shelf: is_shelf(root),
        is_series: folders
            .values()
            .any(|around| around.series.is_empty() && around.season.is_some()),
    };
    // Folders that have seasons in them.
    let homes = folders.values().filter(|around| around.is_sure);
    let homes: HashSet<&Path> = homes.filter_map(|is| Some(is.series.first()?.0)).collect();
    let shelves = shelves(files.iter().flatten());
    for file in files.iter_mut().flatten() {
        file.find_series(&homes, &shelves, &root, this_year);
    }
    for file in &mut files {
        if file.as_ref().is_some_and(File::is_extra_without_number) {
            *file = None;
        }
    }
    doubt(&mut files);
    fill_in(&mut files);
    let done = |file: File| {
        let place = file.number.as_ref().and_then(|number| {
            Some(Place {
                season: number.season?,
                first: number.first,
                last: number.last,
            })
        });
        let name = match place {
            Some(_) => title(&file.behind, this_year),
            None => whole(&file.stem),
        };
        Episode {
            series: file.series,
            place,
            name,
        }
    };
    files.into_iter().map(|file| file.map(done)).collect()
}

/// For each file with subtitles the videos it belongs to, as `names::subtitles` does it for films. It also belongs to an
/// episode whose number it says, whatever else is in the names. And never to one with another number.
pub fn subtitles(
    files: &[&Path],
    videos: &[(&Path, Option<Episode>)],
) -> Vec<(Vec<usize>, Beside)> {
    let key = |(path, episode): &(&Path, Option<Episode>)| {
        Some(episode.as_ref()?.key(&path.to_string_lossy()))
    };
    let keys: Vec<_> = videos.iter().map(|video| (video.0, key(video))).collect();
    let says = |name: &str| find_number(name).map(|(number, ..)| number);
    let read_rest = |_: &str, rest: &str| {
        // "Name.en.srt", but not "Name.S01E02.srt" beside a video "Name", or "S01E02-E03.srt" beside "S01E02".
        read_rest(rest, false).filter(|_| says(rest).is_none())
    };
    let has_number = |parts: &[&str]| says(&parts.join(".")).is_some();
    let read_any = |file: &str, _: &String| read_any(file, "", has_number);
    let told = |file: &str| {
        let number = says(file)?;
        let place = Place {
            season: number.season?,
            first: number.first,
            last: number.last,
        };
        let episode = Episode {
            series: Name::default(),
            place: Some(place),
            name: String::new(),
        };
        Some(episode.key(""))
    };
    names::belongs(files, &keys, read_rest, read_any, told)
}

/// What the folder of the library says.
struct Root {
    name: Name,
    is_shelf: bool,
    /// It has seasons in it, so it is the folder of one series.
    is_series: bool,
}

/// What the folders of a file say.
#[derive(Clone, Default)]
struct Around<'a> {
    /// The folders that can be the one of the series, the innermost first.
    series: Vec<(&'a Path, Name)>,
    /// The first of those is.
    is_sure: bool,
    /// The folder of a season. The number is none when it doesn't say which one, or says several.
    season: Option<Option<u32>>,
    /// The folder is the one of an episode.
    number: Option<Number>,
    /// A folder that is nothing but a number, and so counts as a season. But a series can be called "24" too.
    digits: Option<(&'a Path, Name)>,
    /// There are folders inside of one season, such as "Disc 1", and the same numbers can be in each.
    is_split: bool,
}

/// What the name of one folder says.
enum Says {
    Nothing,
    /// Such as "Disc 1".
    Part,
    Season(Option<u32>),
    /// "Name.S01.1080p"
    SeasonOf(Name, Option<u32>, Option<Number>),
    Series(Name),
}

impl<'a> Around<'a> {
    fn read(folder: &'a Path, this_year: i32) -> Self {
        let mut around = Self::default();
        // A folder such as "Name.S01.1080p", and one like that inside of the folder of a season.
        let (mut release, mut inner) = (None, None);
        for path in folder.ancestors() {
            match says(path, around.is_sure, this_year) {
                Says::Nothing => {}
                Says::Part => around.is_split |= release.is_none(),
                Says::Season(season) => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    if name.bytes().all(|c| c.is_ascii_digit()) {
                        around.digits = Some((path, parse(&name, this_year)));
                    }
                    inner = inner.or(release.take());
                    // What is inside of it is no series.
                    around.is_split |= !around.series.is_empty();
                    around.series.clear();
                    if around.season.flatten().is_none() {
                        around.season = Some(season);
                    }
                    around.is_sure = true;
                }
                Says::SeasonOf(name, season, number) => {
                    around.is_split |= !around.series.is_empty();
                    around.series.clear();
                    if around.season.is_none() {
                        around.season = Some(season);
                    }
                    if path == folder {
                        around.number = number;
                    }
                    release = release.or(Some((path, name)));
                }
                Says::Series(name) => {
                    around.series.push((path, name));
                    // The one right above the season.
                    if around.is_sure && release.is_none() {
                        break;
                    }
                }
            }
        }
        if let Some((path, name)) = release {
            // The folder above can know more, such as the year. But it can also have many series in it.
            around.series.retain(|(_, above)| is_same(above, &name));
            around.series.push((path, name));
            around.is_sure = true;
        } else if around.series.is_empty() {
            around.series.extend(inner);
        }
        around
    }
}

/// `is_season_inside`: a folder in it is the one of a season.
fn says(folder: &Path, is_season_inside: bool, this_year: i32) -> Says {
    let name_of = |folder: &Path| {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        plain(&name).trim().to_owned()
    };
    let raw = name_of(folder);
    if raw.is_empty() || is_shelf(&raw) {
        return Says::Nothing;
    }
    if PART_FOLDER.is_match(&raw) {
        return Says::Part;
    }
    let without_ids = IDS.replace_all(&raw, " ");
    let text = without_ids.trim();
    if SPECIALS.is_match(text) {
        return Says::Season(Some(0));
    }
    if let Some(found) = SEASON_FOLDER.captures(text) {
        let season = found.get(1).or(found.get(2));
        let season = season.and_then(|season| season.as_str().parse().ok());
        return Says::Season(season.filter(|_| !TO_SEASON.is_match(&found[3])));
    }
    let above = folder.parent().map(name_of).unwrap_or_default();
    let is_nested = !above.is_empty() && !is_shelf(&above);
    if is_nested && !is_season_inside && text.bytes().all(|c| c.is_ascii_digit()) {
        // "Name/2", and "Name/2010", which can be anything.
        return Says::Season(text.parse().ok().filter(|_| text.len() < 3));
    }
    let name = |text: &str| {
        let text = FROM_YEAR.replace(text, "($1)");
        let before = COMPLETE
            .find(&text)
            .map_or(text.len(), |found| found.start());
        let before = if has_word(&text[..before]) {
            &text[..before]
        } else {
            &text
        };
        Name {
            part: None,
            tmdb_id: parse(&raw, this_year).tmdb_id,
            ..parse(before, this_year)
        }
    };
    if let Some((number, before, _)) = find_number(text).filter(|(number, ..)| !number.is_bare) {
        return match name(before) {
            name if name.name.is_empty() => Says::Nothing,
            name => Says::SeasonOf(name, number.season, Some(number)),
        };
    }
    if let Some((season, before, behind)) = find_season(text) {
        let season = (!TO_SEASON.is_match(behind)).then_some(season);
        return match name(before) {
            name if name.name.is_empty() => Says::Season(season),
            name => Says::SeasonOf(name, season, None),
        };
    }
    let name = name(text);
    let of = parse(&above, this_year);
    if is_nested
        && let Some(rest) = without_name(text, &of)
        && SPECIALS.is_match(rest.trim_matches(|c: char| !c.is_alphanumeric()))
    {
        return Says::Season(Some(0));
    }
    if name.name.is_empty() {
        return Says::Nothing;
    }
    Says::Series(name)
}

fn is_shelf(name: &str) -> bool {
    SHELF.is_match(&with_single_spaces(&plain(name).replace(['.', '-'], " ")))
}

/// "Name Season 2" and "Name S02": the season, and what is in front of and behind it.
fn find_season(text: &str) -> Option<(u32, &str, &str)> {
    let found = SEASON.captures(text)?;
    let season = found.get(1).or(found.get(2))?.as_str().parse().ok()?;
    let all = found.get(0)?;
    Some((season, &text[..all.start()], &text[all.end()..]))
}

/// A number that says that it is one, and what is in front of and behind it.
fn find_number(text: &str) -> Option<(Number, &str, &str)> {
    let digits = |found: &Captures, at: usize| Some(found.get(at)?.as_str().to_owned());
    // "x264" and the like.
    let is_codec = |found: &Captures| ["264", "265", "266"].contains(&&found[2]);
    let crossed = CROSSED.captures(text).filter(|found| !is_codec(found));
    let with_season = NUMBERED.captures(text).or(crossed);
    let with_season = with_season.or_else(|| JOINED.captures(text));
    let is_bare = with_season.is_none();
    // Where the number of the episode is, for the one without a season.
    let at = if is_bare { 1 } else { 2 };
    let found = with_season.or_else(|| ONLY_EPISODE.captures(text))?;
    let all = found.get(0)?;
    let season = digits(&found, 1).filter(|_| !is_bare);
    let mut before = &text[..all.start()];
    let first = digits(&found, at)?;
    let more = digits(&found, at + 1)?;
    let half = digits(&found, at + 2);
    let mut number = Number {
        season: season.and_then(|season| season.parse().ok()),
        first: first.parse().ok()?,
        last: first.parse().ok()?,
        part: half.and_then(|half| Some(half.to_ascii_lowercase().bytes().next()? - b'a' + 1)),
        is_bare,
    };
    let last = more.rsplit(|c: char| !c.is_ascii_digit()).next();
    let last = last.and_then(|last| last.parse().ok());
    number.last = number.last.max(last.unwrap_or(0));
    let mut behind = &text[all.end()..];
    while let Some(again) = AGAIN.captures(behind)
        && again[1].parse().ok() == number.season
    {
        number.last = number.last.max(again[2].parse().ok()?);
        behind = &behind[again[0].len()..];
    }
    if let Some(to) = AND_TO.captures(behind)
        && let Some(last) = up_to(&first, &to[1])
    {
        number.last = number.last.max(last);
        behind = &behind[to[0].len()..];
    }
    number.part = number.part.or_else(|| part_of(behind));
    // "Season 2, the end - Episode 3"
    if is_bare && let Some((season, name, _)) = find_season(before) {
        (number.season, before) = (Some(season), name);
    }
    Some((number, before, behind))
}

/// "02-03", and not "02-10 Days" or "02-1080".
fn up_to(first: &str, last: &str) -> Option<u32> {
    let is_alike = first.len() == last.len();
    let (first, last): (u32, u32) = (first.parse().ok()?, last.parse().ok()?);
    (is_alike && (first + 1..first + 5).contains(&last)).then_some(last)
}

fn part_of(behind: &str) -> Option<u8> {
    let patterns = [&PART, &PART_AT_END, &PART_BEHIND];
    let found = patterns.iter().find_map(|is| is.captures(behind));
    found.as_ref().and_then(number)
}

/// A number without a word that says what it is, at the start of the text. Only when it stands apart from what follows:
/// "10 Things", "2nd" and "5.1" are none.
fn bare(text: &str, this_year: i32) -> Option<(Number, &str)> {
    let text = text.trim_start_matches([' ', '.', '-', '#', '(']);
    let found = BARE.captures(text)?;
    let (digits, behind) = (found.get(1)?.as_str(), found.get(3)?.as_str());
    let first: u32 = digits.parse().ok()?;
    let is_year = (FIRST_YEAR..=this_year + 1).contains(&i32::try_from(first).ok()?);
    let mut signs = behind.chars();
    let next = signs.next();
    let goes_on = next.is_some_and(char::is_alphanumeric)
        || matches!(next, Some('.' | ',' | '-'))
            && signs.next().is_some_and(|c| c.is_ascii_digit());
    let is_padded = digits.len() > 1 && digits.starts_with('0');
    let is_apart = !has_word(behind)
        || APART.is_match(behind)
        || is_padded && behind.starts_with([' ', '.', '-']);
    // "02 - 03": which of them?
    let is_unclear = has_word(behind)
        && !behind.contains(['(', '['])
        && behind.chars().all(|c| !c.is_alphabetic());
    if is_year || goes_on || !is_apart || is_unclear {
        return None;
    }
    let last = match found.get(2) {
        Some(last) => up_to(digits, last.as_str())?,
        None => first,
    };
    let number = Number {
        season: None,
        first,
        last,
        part: part_of(behind),
        is_bare: true,
    };
    Some((number, behind))
}

/// The name of a series, which has no parts.
fn series(text: &str, this_year: i32) -> Name {
    Name {
        part: None,
        ..parse(text, this_year)
    }
}

/// Whether both are the name of one series.
fn is_same(one: &Name, other: &Name) -> bool {
    let fold = |name: &Name| {
        let name = fold(&name.name);
        name.strip_prefix("the ").map(str::to_owned).unwrap_or(name)
    };
    fold(one) == fold(other)
}

/// What is behind the name of the series, and its year, at the start of a text.
fn without_name<'a>(text: &'a str, series: &Name) -> Option<&'a str> {
    let name = fold(&series.name);
    if name.is_empty() {
        return None;
    }
    let ends = text.char_indices().filter(|(_, c)| !c.is_alphanumeric());
    let ends = ends.map(|(at, _)| at).chain([text.len()]);
    let end = ends.into_iter().find(|end| fold(&text[..*end]) == name)?;
    let rest = &text[end..];
    if let Some(year) = YEAR_FIRST.find(rest) {
        return Some(&rest[year.end()..]);
    }
    // "Name 2010 02"
    let year = series.year.map(|year| year.to_string());
    let without = rest.trim_start_matches([' ', '.', '-']);
    Some(
        year.and_then(|year| without.strip_prefix(&year))
            .unwrap_or(rest),
    )
}

/// One video file, and what is known about it so far.
struct File<'a> {
    folder: &'a Path,
    depth_of_extras: Option<usize>,
    around: Around<'a>,
    stem: String,
    /// The name of a series that is in front of the number.
    own: Name,
    number: Option<Number>,
    behind: String,
    series: Name,
    /// The folder of the series.
    home: Option<PathBuf>,
    /// The number is behind a name that isn't the one of its series.
    named: Option<String>,
}

impl<'a> File<'a> {
    fn read(path: &Path, folder: &'a Path, around: Around<'a>, this_year: i32) -> Self {
        let stem = plain(&path.file_stem().unwrap_or_default().to_string_lossy());
        let found = find_number(&stem);
        let (own, behind) = match &found {
            // An ID behind the number can be the one of the episode.
            Some((_, before, behind)) => (series(before, this_year), (*behind).to_owned()),
            None => (Name::default(), String::new()),
        };
        Self {
            folder,
            depth_of_extras: depth_of_extras(folder),
            around,
            own,
            number: found.map(|(number, ..)| number),
            behind,
            stem: stem.clone(),
            series: Name::default(),
            home: None,
            named: None,
        }
    }

    /// Whether it only comes with a series. When that isn't sure it is an episode, as with films.
    fn is_extra(&self) -> bool {
        // A series can be called "Extras".
        let is_named = self.number.is_some() || self.around.season.is_some();
        if self.depth_of_extras.is_some_and(|at| at > 0 || !is_named)
            || EXTRA_FILE.is_match(&self.stem)
        {
            return true;
        }
        let is_sample = SAMPLE_FIRST.is_match(&self.stem)
            && !self.around.series.iter().any(|(_, name)| {
                let name = fold(&name.name);
                name.starts_with("sample")
            });
        self.number.is_some()
            && (SCENE_OF.is_match(&self.behind)
                || TRAILER_AT_END.is_match(&self.stem) && TECHNICAL.is_match(&self.behind)
                || is_sample && !self.around.series.is_empty())
    }

    /// The same for one that got no number. One with a number can be an episode called "The Trailer".
    fn is_extra_without_number(&self) -> bool {
        if self.number.is_some() {
            return false;
        }
        let is_technical = TECHNICAL.is_match(&self.stem);
        let is_scene = SCENE_AT_END.is_match(&self.stem) && !is_technical;
        let is_one = is_scene || TRAILER_AT_END.is_match(&self.stem);
        is_one && (is_technical || YEARS.is_match(&self.stem))
            || (is_one || SAMPLE_FIRST.is_match(&self.stem))
                && self.home.is_some()
                && without_name(&self.stem, &self.series).is_none_or(has_word)
    }

    /// Says which series it is of, and looks for a number that nothing but digits says.
    fn find_series(
        &mut self,
        homes: &HashSet<&Path>,
        shelves: &HashSet<PathBuf>,
        root: &Root,
        this_year: i32,
    ) {
        let folders = &self.around.series;
        let has_own = !self.own.name.is_empty();
        let mut folders_and_digits = folders.iter().chain(&self.around.digits);
        let named_so = folders_and_digits.find(|(_, name)| is_same(name, &self.own));
        let of = match folders.first() {
            // The one that the file is called like, or that surely is the one of a series, or the innermost.
            Some(first) if !self.around.is_sure => {
                let is_series = |(path, name): &&(&Path, Name)| {
                    let raw = path.file_name().unwrap_or_default().to_string_lossy();
                    let has_year = IN_BRACKETS.is_match(&plain(&raw));
                    homes.contains(path) || name.tmdb_id.is_some() || has_year
                };
                let sure = named_so.or_else(|| folders.iter().find(is_series));
                let is_shelf = has_own && shelves.contains(first.0);
                sure.or((!is_shelf).then_some(first))
            }
            first => named_so.or(first),
        };
        if let Some((home, name)) = of {
            // The same numbers can be in each folder in there.
            self.around.is_split |= !self.around.is_sure && folders[0].0 != *home;
            self.home = Some(home.to_path_buf());
            self.series = name.clone();
        }
        // Of technical words, and what is in brackets, no digit counts.
        let text = IDS.replace_all(&self.stem, " ");
        let text = GROUPS.replace_all(&text, " ").into_owned();
        let mut ends = TECHNICAL.find_iter(&text).map(|found| found.start());
        let end = ends.find(|end| has_word(&text[..*end]));
        let text = &text[..end.unwrap_or(text.len())];
        let can_be_bare = self.number.is_none() && !DATES.is_match(text);
        if self.home.is_some() {
            if can_be_bare {
                self.find_bare(text, this_year);
            } else if self.number.as_ref().is_some_and(|number| number.is_bare)
                && let Some((other, _)) = bare(text, this_year)
                && self
                    .number
                    .as_ref()
                    .is_some_and(|number| number.first != other.first)
            {
                // "02 - Episode 4"
                self.number = None;
            }
            return self.add_season();
        }
        // A file without a folder that says a series.
        if has_own {
            let is_root = is_same(&self.own, &root.name);
            self.series = if is_root {
                root.name.clone()
            } else {
                self.own.clone()
            };
            return self.add_season();
        }
        self.series = root.name.clone();
        if can_be_bare {
            self.find_bare(text, this_year);
            if self.named.take().is_some() {
                self.series = self.own.clone();
                return self.add_season();
            }
        }
        let is_of_root = self.around.season.is_some()
            || root.is_series
            || self.number.is_some() && !root.is_shelf;
        if !is_of_root || root.name.name.is_empty() {
            self.number = self.number.take().filter(|number| !number.is_bare);
            self.series = series(&self.stem, this_year);
            if self.series.name.is_empty() {
                self.series.name = whole(&self.stem);
            }
        }
        self.add_season();
    }

    /// `text`: its name without technical words.
    fn find_bare(&mut self, text: &str, this_year: i32) {
        // "Name S2 - 05"
        if let Some((season, before, behind)) = find_season(text) {
            if let Some((number, behind)) = bare(behind, this_year) {
                let season = Some(season);
                self.number = Some(Number { season, ..number });
                self.behind = behind.to_owned();
                self.own = series(before, this_year);
                let is_loose = self.home.is_none() && !self.own.name.is_empty();
                self.named = is_loose.then(|| fold(&self.own.name));
            }
            return;
        }
        let rest = without_name(text, &self.series);
        if let Some(rest) = rest {
            self.own = series(&text[..text.len() - rest.len()], this_year);
        }
        if let Some((number, behind)) = bare(rest.unwrap_or(text), this_year) {
            (self.number, self.behind) = (Some(number), behind.to_owned());
            return;
        }
        // "[Group] Another Name - 02"
        let named = text.match_indices(" - ").find_map(|(at, _)| {
            let (number, behind) = bare(&text[at + 3..], this_year)?;
            let name = series(&text[..at], this_year);
            (!name.name.is_empty()).then_some((number, behind, name))
        });
        if let Some((number, behind, name)) = named.filter(|_| rest.is_none()) {
            (self.number, self.behind) = (Some(number), behind.to_owned());
            self.named = Some(fold(&name.name));
            self.own = name;
        }
    }

    /// Of the folder, when the file says none.
    fn add_season(&mut self) {
        let Some(number) = &mut self.number else {
            return;
        };
        match (self.around.season, number.season) {
            // Beside the first season's episode 5, it would count as a copy of that.
            (Some(Some(0)), Some(season)) if season > 0 => self.number = None,
            (Some(season), None) => {
                number.season = season;
                if season.is_none() || self.around.is_split {
                    self.number = None;
                }
            }
            (None, None) if self.around.is_split => self.number = None,
            // `doubt` looks whether the series has seasons.
            _ => {}
        }
    }
}

/// How deep the folder is that says that everything in it only comes with something else.
fn depth_of_extras(folder: &Path) -> Option<usize> {
    let is_for_extras = |(depth, folder): (usize, std::path::Component)| {
        let folder = folder.as_os_str().to_string_lossy().to_lowercase();
        let folder = folder.replace(['.', '_', '-'], " ");
        let is_one_of = |list: &[&str]| list.contains(&folder.trim());
        (is_one_of(&EXTRAS) || (depth > 0 && is_one_of(&EXTRAS_INSIDE))).then_some(depth)
    };
    folder
        .components()
        .enumerate()
        .filter_map(is_for_extras)
        .last()
}

/// Folders whose files say different series, none of which is called like the folder. The same when two of them have the
/// same number: people would see only one.
fn shelves<'a>(files: impl Iterator<Item = &'a File<'a>>) -> HashSet<PathBuf> {
    type Own = (String, Option<(Option<u32>, u32)>);
    let mut inside: HashMap<&Path, (bool, HashSet<Own>)> = HashMap::new();
    for file in files {
        let Some((folder, name)) = file.around.series.first() else {
            continue;
        };
        if file.around.is_sure || file.own.name.is_empty() {
            continue;
        }
        let (has_same, own) = inside.entry(folder).or_default();
        *has_same |= is_same(name, &file.own);
        let number = file.number.as_ref();
        let number = number.map(|number| (number.season, number.first));
        own.insert((fold(&file.own.name), number));
    }
    let is_shelf = |(has_same, own): &(bool, HashSet<Own>)| {
        let names: HashSet<&String> = own.iter().map(|(name, _)| name).collect();
        let numbers: HashSet<_> = own.iter().map(|(_, number)| number).collect();
        names.len() > 1 && (!has_same || numbers.len() < own.len())
    };
    let shelves = inside.into_iter().filter(|(_, own)| is_shelf(own));
    shelves.map(|(folder, _)| folder.to_path_buf()).collect()
}

/// Takes away every number that can be wrong, now that all files are known.
fn doubt(files: &mut [Option<File>]) {
    #[derive(Default)]
    struct Folder {
        files: usize,
        /// How many have a number behind this name.
        named: HashMap<String, usize>,
        has_other_numbers: bool,
        bare: Vec<u32>,
    }
    let mut folders: HashMap<&Path, Folder> = HashMap::new();
    let mut with_seasons: HashSet<Option<PathBuf>> = HashSet::new();
    for file in files.iter().flatten() {
        let folder = folders.entry(file.folder).or_default();
        folder.files += 1;
        match (&file.named, &file.number) {
            (Some(name), Some(_)) => *folder.named.entry(name.clone()).or_default() += 1,
            (_, number) => folder.has_other_numbers |= number.is_some(),
        }
        let number = file.number.as_ref();
        folder
            .bare
            .extend(number.filter(|is| is.is_bare).map(|is| is.first));
        let season = number.and_then(|number| number.season);
        // The specials can be in a folder, and the only season isn't.
        let has_folder = file.around.season.is_some_and(|season| season != Some(0));
        if file.home.is_some() && (has_folder || season > Some(1)) {
            with_seasons.insert(file.home.clone());
        }
    }
    for file in files.iter_mut().flatten() {
        let folder = &folders[file.folder];
        let Some(number) = &mut file.number else {
            // Whatever the file is called, its folder says which episode it is.
            if folder.files == 1 {
                file.number = file.around.number.clone();
            }
            continue;
        };
        // "Interview - 2" isn't the second episode, but all files can be called "Another Name - 02".
        let is_named_alike = file.named.as_ref().is_none_or(|name| {
            let alike = folder.named[name];
            alike > 1 && alike * 2 >= folder.files && !folder.has_other_numbers
        });
        // "102" is one of many, or the second episode of the first season. By itself nobody knows.
        let mut is_clear = true;
        if number.is_bare && number.first >= 100 && !folder.bare.iter().any(|is| *is < 100) {
            let start = number.season.unwrap_or(0) * 100;
            let is_in_season = |is: &u32| (start + 1..start + 100).contains(is);
            is_clear =
                start > 0 && number.last < start + 100 && folder.bare.iter().all(is_in_season);
            if is_clear {
                number.first -= start;
                number.last -= start;
            }
        }
        // Nor is it of the first season when the others are in folders.
        let has_season = number.season.is_some() || !with_seasons.contains(&file.home);
        number.season = number.season.or(Some(1));
        if !(is_named_alike && is_clear && has_season) {
            file.number = None;
        }
    }
    // Two halves of one episode have the same number, and only one of them would be seen.
    let place = |file: &File| {
        let number = file.number.as_ref()?;
        let series = (fold(&file.series.name), file.home.clone());
        let place = (number.season, number.first, number.last);
        Some(((file.folder.to_path_buf(), series, place), number.part))
    };
    let mut parts: HashMap<_, HashSet<u8>> = HashMap::new();
    for (place, part) in files.iter().flatten().filter_map(place) {
        parts.entry(place).or_default().extend(part);
    }
    for file in files.iter_mut().flatten() {
        if place(file).is_some_and(|(place, part)| part.is_some() && parts[&place].len() > 1) {
            file.number = None;
        }
    }
}

/// The year and the ID that the folder of a series doesn't say, and all of its files that do say the same.
fn fill_in(files: &mut [Option<File>]) {
    let mut told: HashMap<PathBuf, (HashSet<i32>, HashSet<i64>)> = HashMap::new();
    for file in files.iter().flatten() {
        if let Some(home) = &file.home
            && is_same(&file.series, &file.own)
        {
            let (years, ids) = told.entry(home.clone()).or_default();
            years.extend(file.own.year);
            ids.extend(file.own.tmdb_id);
        }
    }
    fn only<T: Copy>(all: &HashSet<T>) -> Option<T> {
        all.iter().next().copied().filter(|_| all.len() == 1)
    }
    for file in files.iter_mut().flatten() {
        if let Some((years, ids)) = file.home.as_ref().and_then(|home| told.get(home)) {
            file.series.year = file.series.year.or(only(years));
            file.series.tmdb_id = file.series.tmdb_id.or(only(ids));
        }
    }
}

/// The name of an episode, from what is behind its number. Empty if there is none.
fn title(behind: &str, this_year: i32) -> String {
    let behind = IDS.replace_all(behind, " ");
    let end = TECHNICAL.find(&behind).map(|found| found.start());
    let is_cut = end.is_some();
    let before = &behind[..end.unwrap_or(behind.len())];
    let before = before.trim_start_matches(|c: char| " .-:,_)]}".contains(c));
    let mut name = clean(before, is_cut);
    while is_cut && let Some(found) = EDITION.find(&name) {
        name.truncate(found.start());
    }
    // "GERMAN DL" in front of "1080p", and the year of the season.
    let is_year = |word: &str| {
        let year = word.parse().ok();
        year.is_some_and(|year| (FIRST_YEAR..=this_year + 1).contains(&year))
    };
    let mut words = name.split([' ', '.']);
    if !has_word(&name) || is_cut && words.all(|word| LOOSE.is_match(word) || is_year(word)) {
        name.clear();
    }
    name.trim().to_owned()
}

/// The name of a file without technical words, if something is left. Never empty.
fn whole(stem: &str) -> String {
    let text = IDS.replace_all(stem, " ");
    let mut ends = TECHNICAL.find_iter(&text).map(|found| found.start());
    let end = ends.find(|end| has_word(&text[..*end]));
    let name = clean(&text[..end.unwrap_or(text.len())], end.is_some());
    let name = if has_word(&name) {
        name
    } else {
        with_single_spaces(stem)
    };
    if name.is_empty() {
        "?".to_owned()
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn all(paths: &[&str]) -> Vec<String> {
        let paths: Vec<&Path> = paths.iter().map(Path::new).collect();
        let show = |episode: Option<Episode>| {
            let Some(Episode {
                series,
                place,
                name,
            }) = episode
            else {
                return "-".to_owned();
            };
            let place = place.map(|is| match (is.first, is.last) {
                (first, last) if first == last => format!("{}x{first}", is.season),
                (first, last) => format!("{}x{first}-{last}", is.season),
            });
            let name = Some(name).filter(|name| !name.is_empty());
            let parts = [
                Some(series.name),
                series.year.map(|year| format!("({year})")),
                series.tmdb_id.map(|id| format!("#{id}")),
                Some(place.unwrap_or("?".to_owned())),
                name.map(|name| format!("'{name}'")),
            ];
            parts.into_iter().flatten().collect::<Vec<_>>().join(" ")
        };
        read(&paths, "TV", 2026).into_iter().map(show).collect()
    }

    /// The path, and the series with its year and ID, the season and the number, and the name.
    #[rustfmt::skip]
    const NAMES: &[(&str, &str)] = &[
        // As the guides of media servers say.
        ("Orbit/Season 1/Orbit S01E02.mkv", "Orbit 1x2"),
        ("Orbit (2010)/Season 01/Orbit (2010) - s01e02 - The Moon.mkv", "Orbit (2010) 1x2 'The Moon'"),
        ("Orbit (2010) {tmdb-123}/Season 01/Orbit S01E02.mkv", "Orbit (2010) #123 1x2"),
        ("Orbit (2010) [tmdbid-123]/S01E02.mkv", "Orbit (2010) #123 1x2"),
        ("Orbit (2010)/1x02 - The Moon.mkv", "Orbit (2010) 1x2 'The Moon'"),
        ("Orbit (2010-2015)/Season 1/1x02.mkv", "Orbit (2010) 1x2"),
        ("Orbit (2010-)/Season 1/1x02.mkv", "Orbit (2010) 1x2"),
        ("Orbit (2010–2015)/Season 1/1x02.mkv", "Orbit (2010) 1x2"),
        ("Orbit/S01/E02.mkv", "Orbit 1x2"),
        ("Orbit/Season 01/02 - The Moon.mkv", "Orbit 1x2 'The Moon'"),
        ("Orbit/Season 1 (2010)/02. The Moon.mkv", "Orbit 1x2 'The Moon'"),
        ("Orbit/2/03.mkv", "Orbit 2x3"),
        ("Series/Orbit/Season 1/Orbit S01E02.mkv", "Orbit 1x2"),
        ("Comedy/Orbit/Season 1/02.mkv", "Orbit 1x2"),
        ("Season 1/Orbit S01E02.mkv", "Orbit 1x2"),
        ("Orbit S01E02.mkv", "Orbit 1x2"),
        ("Orbit (2010) S01E02 The Moon.mkv", "Orbit (2010) 1x2 'The Moon'"),
        // The year that only the files say.
        ("Orbit/Season 1/Orbit (2010) S01E02.mkv", "Orbit (2010) 1x2"),
        ("Orbit/Orbit (2010) - 02.mkv", "Orbit (2010) 1x2"),
        // As release tools do.
        ("Orbit.S01E02.1080p.WEB-DL.x264-GRP.mkv", "Orbit 1x2"),
        ("Orbit.2010.S01E02.The.Moon.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv", "Orbit (2010) 1x2 'The Moon'"),
        ("Orbit.S01E02.GERMAN.DL.1080p.WEB.x264-GRP.mkv", "Orbit 1x2"),
        ("Orbit.S01E02.The.Moon.PROPER.1080p.WEB.mkv", "Orbit 1x2 'The Moon'"),
        ("Orbit.S01.1080p.WEB-DL.x264-GRP/Orbit.S01E02.1080p.WEB-DL.x264-GRP.mkv", "Orbit 1x2"),
        ("Orbit.S01.1080p.WEB-DL.x264-GRP/grp-orb102.mkv", "Orbit ? 'grp-orb102'"),
        ("Orbit.S01E02.1080p.WEB-GRP/grp-orb102.mkv", "Orbit 1x2"),
        ("Orbit.S01E02.1080p.WEB-GRP/grporbs01e02.mkv", "Orbit 1x2"),
        ("Orbit (2010)/Orbit.S01.1080p.WEB-GRP/Orbit.S01E02.1080p.mkv", "Orbit (2010) 1x2"),
        ("Orbit (2010)/Season 1/Orbit.S01E02.1080p.WEB-GRP/abc.mkv", "Orbit (2010) 1x2"),
        ("Films/Orbit.S01.1080p/Orbit.S01E02.mkv", "Orbit 1x2"),
        ("Stuff/Orbit.S01.1080p/Orbit.S01E02.mkv", "Orbit 1x2"),
        ("Orbit.S01-S05.COMPLETE.1080p/Season 1/02.mkv", "Orbit 1x2"),
        ("Orbit The Complete Series (2010) 1080p/Season 1/02.mkv", "Orbit 1x2"),
        ("[Group] Orbit - 02 [1080p].mkv", "Orbit 1x2"),
        ("[Group] Orbit S2 - 05v2 [1080p].mkv", "Orbit 2x5"),
        ("[Group] Orbit S2 - 05 (1080p HEVC 10bit).mkv", "Orbit 2x5"),
        // Several episodes in one file.
        ("Orbit/Orbit S01E02E03.mkv", "Orbit 1x2-3"),
        ("Orbit/Orbit S01E02-E03 - Two of Them.mkv", "Orbit 1x2-3 'Two of Them'"),
        ("Orbit/Orbit S01E02-03.mkv", "Orbit 1x2-3"),
        ("Orbit/Orbit S01E02E03E04.1080p.mkv", "Orbit 1x2-4"),
        ("Orbit/Orbit S01E02-S01E03.mkv", "Orbit 1x2-3"),
        ("Orbit/Orbit 1x02-03.mkv", "Orbit 1x2-3"),
        ("Orbit/Orbit 1x02-1x03.mkv", "Orbit 1x2-3"),
        ("Orbit/Season 1/02-03 - The Moon.mkv", "Orbit 1x2-3 'The Moon'"),
        ("Orbit/Orbit S01E02-10 Days.mkv", "Orbit 1x2 '10 Days'"),
        ("Orbit/Orbit S01E02-1080p.mkv", "Orbit 1x2"),
        // Other ways to write it.
        ("Orbit/orbit s1 e2.mkv", "Orbit 1x2"),
        ("Orbit/Orbit Season 1 Episode 2.mkv", "Orbit 1x2"),
        ("Orbit/Orbit - Season 1, Episode 2 - The Moon.mkv", "Orbit 1x2 'The Moon'"),
        ("Orbit/Orbit S01.E02.The.Moon.mkv", "Orbit 1x2 'The Moon'"),
        ("Orbit/Orbit_S01_E02.mkv", "Orbit 1x2"),
        ("Orbit/Orbit S01EP02.mkv", "Orbit 1x2"),
        ("Orbit/Orbit [S01E02] The Moon.mkv", "Orbit 1x2 'The Moon'"),
        ("Orbit/Orbit (S01E02).mkv", "Orbit 1x2"),
        ("Orbit/Season 2/Episode 3.mkv", "Orbit 2x3"),
        ("Orbit/Season 2/Ep03 The Moon.mkv", "Orbit 2x3 'The Moon'"),
        ("Orbit/Orbit Season 2 - 05.mkv", "Orbit 2x5"),
        ("Orbit/Season 2 - 05.mkv", "Orbit 2x5"),
        ("Orbit/Season 2 The End Episode 3.mkv", "Orbit 2x3"),
        ("Orbit/S2010E05.mkv", "Orbit 2010x5"),
        ("Orbit/Orbit S01E00.mkv", "Orbit 1x0"),
        ("Orbit/Orbit S01E123.mkv", "Orbit 1x123"),
        // Other languages.
        ("Orbit/Staffel 1/Folge 2.mkv", "Orbit 1x2"),
        ("Orbit/2. Staffel/02 - Der Mond.mkv", "Orbit 2x2 'Der Mond'"),
        ("Orbit/Saison 1/Épisode 2.mkv", "Orbit 1x2"),
        ("Orbit/Orbit Saison 1 Épisode 2.mkv", "Orbit 1x2"),
        ("Orbit/Temporada 1/Orbit Capítulo 2.mkv", "Orbit 1x2"),
        ("Orbit/Stagione 1/Orbit Episodio 2.mkv", "Orbit 1x2"),
        ("Orbit/Seizoen 1/Aflevering 2.mkv", "Orbit 1x2"),
        ("Orbit/Säsong 1/Avsnitt 2.mkv", "Orbit 1x2"),
        ("Орбита/Сезон 1/Серия 2.mkv", "Орбита 1x2"),
        // No seasons.
        ("Orbit/02.mkv", "Orbit 1x2"),
        ("Orbit/02.1080p.mkv", "Orbit 1x2"),
        ("Orbit/02 [1080p].mkv", "Orbit 1x2"),
        ("Orbit/2 - The Moon.mkv", "Orbit 1x2 'The Moon'"),
        ("Orbit/Orbit - 02 - The Moon.mkv", "Orbit 1x2 'The Moon'"),
        ("Orbit/Orbit 02.mkv", "Orbit 1x2"),
        ("Orbit/Orbit.02.The.Moon.720p.mkv", "Orbit 1x2 'The Moon'"),
        ("Orbit/E02.mkv", "Orbit 1x2"),
        ("Orbit/Orbit Episode 2.mkv", "Orbit 1x2"),
        ("Orbit - 02 - The Moon.mkv", "Orbit 1x2 'The Moon'"),
        // The specials.
        ("Orbit/Specials/Orbit S00E03 The Making.mkv", "Orbit 0x3 'The Making'"),
        ("Orbit/Specials/03 - The Making.mkv", "Orbit 0x3 'The Making'"),
        ("Orbit/Season 0/03.mkv", "Orbit 0x3"),
        ("Orbit/Season 00/Orbit S00E03.mkv", "Orbit 0x3"),
        ("Orbit/Orbit Specials/03.mkv", "Orbit 0x3"),
        ("Orbit/Specials/Christmas.mkv", "Orbit ? 'Christmas'"),
        ("Orbit/Specials/Orbit S01E05.mkv", "Orbit ? 'Orbit S01E05'"),
        // Names with numbers.
        ("Orbit 2049/Orbit 2049 - 02.mkv", "Orbit 2049 1x2"),
        ("Orbit 2049/Season 1/Orbit.2049.S01E02.mkv", "Orbit 2049 1x2"),
        ("Orbit.2049.S01E02.mkv", "Orbit 2049 1x2"),
        ("24/Season 1/24 S01E02.mkv", "24 1x2"),
        ("24/Season 1/02.mkv", "24 1x2"),
        ("24/24 - 05.mkv", "24 1x5"),
        ("24.S01E02.1080p.mkv", "24 1x2"),
        ("24 - 1x02.mkv", "24 1x2"),
        ("24/24.mkv", "24 ? '24'"),
        ("1923/S01/02.mkv", "1923 1x2"),
        ("1923 (2022)/1923 S01E02.mkv", "1923 (2022) 1x2"),
        ("1923.S01E02.mkv", "1923 1x2"),
        ("Drama/1923/Season 1/1923 S01E02.mkv", "1923 1x2"),
        ("Drama/24/24 S01E02.mkv", "24 1x2"),
        ("Extras/Season 1/Extras S01E02.mkv", "Extras 1x2"),
        ("Extras/Extras S01E02.mkv", "Extras 1x2"),
        ("S.O.S/S.O.S S01E02.mkv", "S.O.S. 1x2"),
        // Doubt, and numbers that are something else.
        ("Orbit/Interview.mkv", "Orbit ? 'Interview'"),
        ("Orbit/Interview.1080p.x264-GRP.mkv", "Orbit ? 'Interview'"),
        ("Orbit/Season 1/Interview about 5 stars.mkv", "Orbit ? 'Interview about 5 stars'"),
        ("Orbit/Interview - 2.mkv", "Orbit ? 'Interview - 2'"),
        ("Orbit/1080p.mkv", "Orbit ? '1080p'"),
        ("Orbit/Orbit 1080p x264.mkv", "Orbit ? 'Orbit'"),
        ("Orbit/Orbit 5.1.mkv", "Orbit ? 'Orbit 5.1'"),
        ("Orbit/Orbit 10bit.mkv", "Orbit ? 'Orbit'"),
        ("Orbit/Orbit 2010.mkv", "Orbit ? 'Orbit 2010'"),
        ("Orbit/2010.mkv", "Orbit ? '2010'"),
        ("Orbit/10 Things.mkv", "Orbit ? '10 Things'"),
        ("Orbit/02.5 - Recap.mkv", "Orbit ? '02.5 - Recap'"),
        ("Orbit/2nd Interview.mkv", "Orbit ? '2nd Interview'"),
        ("Orbit/02 - 03.mkv", "Orbit ? '02 - 03'"),
        ("Orbit/02 - Episode 4.mkv", "Orbit ? '02 - Episode 4'"),
        ("Orbit/Orbit 2010-05-12.mkv", "Orbit ? 'Orbit 2010-05-12'"),
        ("Orbit/05.12.2010.mkv", "Orbit ? '05 12 2010'"),
        ("Orbit/102 - The Moon.mkv", "Orbit ? '102 - The Moon'"),
        ("Orbit/2010/02.mkv", "Orbit ? '02'"),
        ("Orbit/Season 1-3/02.mkv", "Orbit ? '02'"),
        ("Orbit/Season 1/Disc 2/01.mkv", "Orbit ? '01'"),
        ("Orbit/Season 1/Disc 2/Orbit S01E02.mkv", "Orbit 1x2"),
        ("Orbit/Orbit S01E02x.mkv", "Orbit ? 'Orbit S01E02x'"),
        ("Interview.mkv", "Interview ? 'Interview'"),
        ("24.mkv", "24 ? '24'"),
        ("S01E02.mkv", "S01E02 1x2"),
        ("???.mkv", "??? ? '???'"),
        // An episode can be called like something else.
        ("Orbit/Season 1/Orbit S01E02 - The Trailer.mkv", "Orbit 1x2 'The Trailer'"),
        ("Orbit/Season 1/02 - The Trailer.mkv", "Orbit 1x2 'The Trailer'"),
        ("Orbit/Season 1/Orbit S01E02 - Free Sample.mkv", "Orbit 1x2 'Free Sample'"),
        ("Orbit/Season 1/Orbit S01E02 The Big-Short.mkv", "Orbit 1x2 'The Big-Short'"),
        ("Orbit/Season 1/Orbit.S01E02.1080p.x264-OTHER.mkv", "Orbit 1x2"),
        ("Orbit/Season 1/Orbit S01E02 Limited.mkv", "Orbit 1x2 'Limited'"),
        ("Orbit/Season 1/Orbit S01E02 {tmdb-99}.mkv", "Orbit 1x2"),
        ("Sample People/Sample People S01E02.mkv", "Sample People 1x2"),
        // What only comes with a series.
        ("Orbit/Trailers/one.mkv", "-"),
        ("Orbit/Season 1/Extras/Orbit S01E02 Making of.mkv", "-"),
        ("Orbit/Extras/Making of.mkv", "-"),
        ("Orbit/trailer.mkv", "-"),
        ("Orbit/Orbit Trailer.mkv", "-"),
        ("Orbit/Season 1/Orbit S01E02-trailer.mkv", "-"),
        ("Orbit/Season 1/Orbit S01E02-scene.mkv", "-"),
        ("Orbit.S01E02.1080p-GRP/Sample/orbit.s01e02.1080p-grp.mkv", "-"),
        ("Orbit.S01E02.1080p-GRP/orbit.s01e02.1080p.sample.mkv", "-"),
        ("Orbit.S01E02.1080p-GRP/sample-orbit.s01e02.mkv", "-"),
        ("Orbit.S01E02.1080p-GRP/sample.mkv", "-"),
    ];

    #[test]
    fn episodes_have_the_numbers_that_people_gave_them() {
        let mut wrong = Vec::new();
        for (path, expected) in NAMES {
            let found = all(&[path]).remove(0);
            if found != *expected {
                wrong.push(format!(
                    "{path}\n    is       {found}\n    expected {expected}"
                ));
            }
        }
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    /// The others in the folder tell what a number is.
    #[test]
    fn files_together_say_more_than_each_alone() {
        #[rustfmt::skip]
        let together: &[(&[&str], &[&str])] = &[
            // With another name than the folder, but all of them alike.
            (&["Orbit/[Group] Kidou - 01 [1080p].mkv", "Orbit/[Group] Kidou - 02 [1080p].mkv"], &["Orbit 1x1", "Orbit 1x2"]),
            (&["Orbit/Orbit - 01.mkv", "Orbit/Orbit - 02.mkv", "Orbit/Interview - 1.mkv", "Orbit/Interview - 2.mkv"],
             &["Orbit 1x1", "Orbit 1x2", "Orbit ? 'Interview - 1'", "Orbit ? 'Interview - 2'"]),
            // More than a hundred, or the season in front.
            (&["Orbit/99.mkv", "Orbit/100.mkv", "Orbit/101 - The Moon.mkv"], &["Orbit 1x99", "Orbit 1x100", "Orbit 1x101 'The Moon'"]),
            (&["Orbit/Season 1/101.mkv", "Orbit/Season 1/102 - The Moon.mkv"], &["Orbit 1x1", "Orbit 1x2 'The Moon'"]),
            (&["Orbit/Season 1/101.mkv", "Orbit/Season 1/202.mkv"], &["Orbit ? '101'", "Orbit ? '202'"]),
            (&["Orbit/101.mkv", "Orbit/201.mkv"], &["Orbit ? '101'", "Orbit ? '201'"]),
            // Beside the seasons a number says nothing.
            (&["Orbit/Season 1/02.mkv", "Orbit/02 - Interview.mkv"], &["Orbit 1x2", "Orbit ? '02 - Interview'"]),
            (&["Orbit/Orbit S02E02.mkv", "Orbit/02.mkv"], &["Orbit 2x2", "Orbit ? '02'"]),
            (&["Orbit/Specials/02.mkv", "Orbit/02.mkv"], &["Orbit 0x2", "Orbit 1x2"]),
            // The same numbers inside of one season.
            (&["Orbit/Season 1/Moon/01.mkv", "Orbit/Season 1/Sun/01.mkv"], &["Orbit ? '01'", "Orbit ? '01'"]),
            // Halves of one episode, and two files of it.
            (&["Orbit/Orbit S01E02 CD1.avi", "Orbit/Orbit S01E02 CD2.avi"], &["Orbit ? 'Orbit S01E02 CD1'", "Orbit ? 'Orbit S01E02 CD2'"]),
            (&["Orbit/Orbit S01E02a.avi", "Orbit/Orbit S01E02b.avi"], &["Orbit ? 'Orbit S01E02a'", "Orbit ? 'Orbit S01E02b'"]),
            (&["Orbit/Orbit S01E02 Moon Part 1.avi", "Orbit/Orbit S01E03 Moon Part 2.avi"],
             &["Orbit 1x2 'Moon Part 1'", "Orbit 1x3 'Moon Part 2'"]),
            (&["Orbit/Orbit S01E02.avi", "Orbit/Orbit S01E02 1080p.mkv"], &["Orbit 1x2", "Orbit 1x2"]),
            // Several series in a folder that nobody knows.
            (&["Stuff/Orbit S01E02.mkv", "Stuff/Comet S01E02.mkv"], &["Orbit 1x2", "Comet 1x2"]),
            (&["Orbit/Orbit S01E02.mkv", "Orbit/Orbit Deep S01E02.mkv"], &["Orbit 1x2", "Orbit Deep 1x2"]),
            (&["Orbit/Orbit S01E02.mkv", "Orbit/orb.s01e03.mkv"], &["Orbit 1x2", "Orbit 1x3"]),
            // Only when they agree.
            (&["Orbit/Orbit (2010) S01E02.mkv", "Orbit/Orbit S01E03.mkv"], &["Orbit (2010) 1x2", "Orbit (2010) 1x3"]),
            (&["Orbit/Orbit 2010 S01E02.mkv", "Orbit/Orbit 2011 S02E03.mkv"], &["Orbit 1x2", "Orbit 2x3"]),
            // Folders in the one of the series.
            (&["Orbit/Season 1/02.mkv", "Orbit/more/Interview.mkv", "Orbit/more/03.mkv"], &["Orbit 1x2", "Orbit ? 'Interview'", "Orbit ? '03'"]),
            (&["Orbit (2010)/Moon/01.mkv", "Orbit (2010)/Sun/01.mkv"], &["Orbit (2010) ? '01'", "Orbit (2010) ? '01'"]),
            (&["Comedy/Orbit/01.mkv", "Comedy/Comet/01.mkv"], &["Orbit 1x1", "Comet 1x1"]),
            // The folder of an episode with more in it.
            (&["Orbit.S01E02.1080p/a.mkv", "Orbit.S01E02.1080p/b.mkv"], &["Orbit ? 'a'", "Orbit ? 'b'"]),
        ];
        for (paths, expected) in together {
            assert_eq!(all(paths), *expected, "{paths:?}");
        }
        // The folder of the library is the one of a series.
        let paths = [
            "Season 1/02.mkv",
            "Interview.mkv",
            "Season 1/Orbit S01E03.mkv",
        ];
        let paths = paths.map(Path::new);
        for (root, paths) in [
            ("Orbit (2010)", &paths[..]),
            ("Orbit (2010)", &[Path::new("02.mkv")]),
        ] {
            for episode in read(paths, root, 2026) {
                let series = episode.unwrap().series;
                assert_eq!((&*series.name, series.year), ("Orbit", Some(2010)));
            }
        }
    }

    #[test]
    fn a_file_with_subtitles_belongs_to_its_episode_and_to_no_other() {
        #[rustfmt::skip]
        let cases: &[(&str, &[&str], &[usize], &str)] = &[
            ("Orbit/Orbit S01E02.en.srt", &["Orbit/Orbit S01E02.mkv", "Orbit/Orbit S01E03.mkv"], &[0], "en"),
            ("Orbit/Orbit S01E02.en.srt", &["Orbit/Orbit S01E02 1080p.mkv", "Orbit/Orbit S01E03 1080p.mkv"], &[0], "en"),
            ("Orbit/orbit.1x02.The.Moon.720p.GRP.ger.srt", &["Orbit/Orbit S01E02 1080p.mkv", "Orbit/Orbit S01E03.mkv"], &[0], "de"),
            ("Orbit/Subs/Orbit S01E02.en.srt", &["Orbit/Orbit S01E02.mkv", "Orbit/Orbit S01E03.mkv"], &[0], "en"),
            ("Orbit/Season 1/02 - The Moon.en.srt", &["Orbit/Season 1/02 - The Moon.mkv", "Orbit/Season 1/03.mkv"], &[0], "en"),
            ("Orbit/Orbit S01E02.en.srt", &["Orbit/Orbit S01E02.mkv", "Orbit/Orbit S01E02 720p.mkv"], &[0], "en"),
            ("Orbit/English.srt", &["Orbit/Orbit S01E02.mkv", "Orbit/Orbit S01E02 720p.mkv"], &[0, 1], "en"),
            ("Orbit.S01E02.1080p-GRP/Subs/2_English.srt", &["Orbit.S01E02.1080p-GRP/Orbit.S01E02.1080p-GRP.mkv"], &[0], "en"),
            // Of another episode, or nobody knows of which.
            ("Orbit/English.srt", &["Orbit/Orbit S01E02.mkv", "Orbit/Orbit S01E03.mkv"], &[], ""),
            ("Orbit/English.srt", &["Orbit/one.mkv", "Orbit/two.mkv"], &[], ""),
            ("Orbit/Orbit S01E03.en.srt", &["Orbit/Orbit S01E02.mkv"], &[], "en"),
            ("Orbit/Orbit S01E02-E03.srt", &["Orbit/Orbit S01E02.mkv", "Orbit/Orbit S01E04.mkv"], &[], ""),
            ("Orbit/Orbit S01E02-03.srt", &["Orbit/Orbit S01E02.mkv", "Orbit/Orbit S01E04.mkv"], &[], ""),
            ("Orbit/Orbit S01E02.srt", &["Orbit/Orbit.mkv", "Orbit/Orbit S01E03.mkv"], &[], ""),
            ("Orbit/Orbit 02.srt", &["Orbit/Orbit.mkv", "Orbit/Orbit 03.mkv"], &[], ""),
            ("Orbit (2010) 02.srt", &["Orbit (2010).mkv", "Orbit (2010) 03.mkv"], &[], ""),
            ("Orbit/Orbit 1.srt", &["Orbit/Orbit 10.mkv", "Orbit/Orbit 11.mkv"], &[], ""),
        ];
        for (file, videos, expected, language) in cases {
            let paths: Vec<&Path> = videos.iter().map(Path::new).collect();
            let videos: Vec<_> = paths
                .iter()
                .copied()
                .zip(read(&paths, "TV", 2026))
                .collect();
            let (belongs, beside) = subtitles(&[Path::new(file)], &videos).remove(0);
            assert_eq!(belongs, *expected, "{file} {videos:?}");
            assert_eq!(beside.language.unwrap_or_default(), *language, "{file}");
            assert_eq!(beside.title, None, "{file}");
        }
    }

    proptest! {
        /// Out of pieces that mean something, and anything else.
        #[test]
        fn any_name_gives_an_episode_that_can_be_saved(
            pieces in prop::collection::vec(prop_oneof![
                4 => prop::sample::select(vec![
                    "(", ")", "[", "]", "{", " ", ".", "-", " - ", "/", "/", "2010", "1080p", "Orbit", "Season 1",
                    "S01", "E02", "S9999E9999", "s1e", "x264", "1x02", "-03", "02", "102", "é", "Folge ", "Specials",
                    "{tmdb-1}", "a", "CD1", "trailer", "24", "Staffel 2", "99999", "İ", "\u{301}", "v2",
                ]).prop_map(str::to_owned),
                1 => any::<String>(),
            ], 1..12),
            root in any::<String>(),
        ) {
            let path = pieces.concat() + ".mkv";
            let paths = [Path::new(&path), Path::new("Orbit/Orbit S01E02.mkv"), Path::new("Orbit/02.mkv")];
            let videos: Vec<_> = paths.into_iter().zip(read(&paths, &root, 2026)).collect();
            subtitles(&paths, &videos);
            for episode in videos.into_iter().filter_map(|(_, episode)| episode) {
                prop_assert!(!episode.series.name.trim().is_empty());
                prop_assert_eq!(episode.series.part, None);
                prop_assert_eq!(episode.name.trim(), &episode.name);
                match episode.place {
                    Some(place) => prop_assert!(place.season <= 9999 && place.first <= place.last && place.last <= 99_999),
                    None => prop_assert!(!episode.name.is_empty()),
                }
            }
        }
    }
}
