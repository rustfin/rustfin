//! What the names of a film's file and its folder say: the film's name, year and part, and its ID at TMDb. And which
//! film a file with subtitles belongs to, and what its name says about them.

use std::{
    borrow::Cow,
    char::ToLowercase,
    collections::{HashMap, HashSet},
    ops::Range,
    path::Path,
    sync::LazyLock,
};

use regex::{Captures, Regex};
use sqlx::FromRow;
use unicode_normalization::UnicodeNormalization;

use crate::{languages, titles::fold};

#[derive(Clone, Debug, Default, FromRow, PartialEq)]
pub struct Name {
    /// Never empty.
    pub name: String,
    pub year: Option<i32>,
    /// Which part, for a film in several files such as CD1 and CD2.
    pub part: Option<u8>,
    /// Someone wrote it there on purpose, so it is right whatever the name says.
    pub tmdb_id: Option<i64>,
}

/// Films are older than this only by a few minutes.
pub const FIRST_YEAR: i32 = 1888;

macro_rules! pattern {
    ($vis:vis $name:ident, $($text:expr),+ $(,)?) => {
        $vis static $name: LazyLock<Regex> =
            // Only plain letters have an upper case: the crate is built without the tables for others.
            // `(?u-i:...)` is for what can be any sign.
            LazyLock::new(|| Regex::new(concat!("(?i-u)", $($text),+)).expect("it is tested"));
    };
}
pub(crate) use pattern;

/// Folders and endings of what comes beside a film.
pub const EXTRAS: [&str; 12] = [
    "behind the scenes",
    "bonus",
    "deleted scenes",
    "extra",
    "extras",
    "featurette",
    "featurettes",
    "sample",
    "samples",
    "special features",
    "trailer",
    "trailers",
];
/// The same, but someone can also keep films in one: only inside another folder.
pub const EXTRAS_INSIDE: [&str; 6] = ["interviews", "other", "others", "scenes", "short", "shorts"];
pattern!(
    pub EXTRA_FILE,
    r"^(?:trailers?|sample)[-._ ]?\d{0,2}$|-[-._ ]*(?:trailers?|sample)[-._ ]?\d{0,2}$|^sample-",
    r"|-(?:featurette|behindthescenes|deleted(?:scene)?)[-._ ]?\d{0,2}$"
);
// These are in the names of films too, such as "Free Sample" and "The.Big-Short": see `is_extra_file`. "The-Big-Short"
// is always one, because all its words are joined the same way.
pattern!(pub TRAILER_AT_END, r"[._ ](?:trailers?|sample)[-._ ]?\d{0,2}$");
pattern!(pub SAMPLE_FIRST, r"^sample[._ ]");
pattern!(
    pub SCENE_AT_END,
    r"[ .)_](?u-i:.*[^- ])-(?:interview|scene|short|other)[-._ ]?\d{0,2}$"
);

pattern!(
    pub IDS,
    r"[\[({]?\b(?:(tmdb)|imdb|tvdb)(?:id)?[-=: ]*(?:tt)?(\d{1,9})\b[\])}]?",
    r"|[\[({] *tt\d{7,9} *[\])}]|\{edition-(?u-i:[^}]*)\}"
);
// What only the makers of files write. None of it is in the name of a film, but for the start of a few.
pattern!(
    pub TECHNICAL,
    r"\b(?:",
    r"(?:480|576|720|1080|1440|2160|4320)[pi](?:\d\d)?|[48]k|uhd|fhd|full[-. ]?hd|\d{3,4}x\d{3,4}",
    r"|blu[- ]?ray|bd[-. ]?(?:rip|remux|25|50|66|100)|br[-. ]?rip|remux",
    r"|dvd[-. ]?(?:rip|scr|r|5|9)|hd[-. ]?(?:rip|cam|ts|tv|dvd)(?:rip)?|web[-. ]?(?:dl|rip|hd)|[pd]tv|tv[-. ]?rip|vhs[-. ]?rip",
    r"|cam[-. ]?rip|telesync|telecine|screener",
    r"|[xh][-. ]?26[456]|hevc|avc|xvid|divx|av1|vp9|vc-1|mpeg-?[24]|(?:8|10|12)[- ]?bits?|hi10p?",
    r"|hdr(?:10)?(?:\+|plus|\b)|dolby[-. ]?vision|dovi|sdr|hlg",
    r"|dts(?:-?(?:hd|x|es|ma))?|dd[p+]?[. ]?[1257][. ][01]|ddp|e?-?ac-?3|aac(?:[1257]?[. ][01])?|true-?hd|atmos|flac|mp3|lpcm",
    r"|amzn|dsnp|hmax|atvp",
    r")(?:\b|$)"
);
// Words that are in the names of films too. They only say where a year ends the name.
pattern!(
    pub LOOSE,
    r"^(?:the +)?(?:",
    r"extended|full movie|480|576|720|1080|2160|unrated|uncut|uncensored|remastered|restored|theatrical|director|final cut|special|ultimate|collector",
    r"|criterion|anniversary|\d+th anniversary|imax|open matte|colou?ri[sz]ed|proper|repack|rerip|multi|dual|internal|limited|complete",
    r"|(?:sub|dub)(?:s|bed|titulado)?\b|vost|hd|sd|dvd|bd|br|web|cam|ts|tc|r5|dl|dc|3d|h?-?sbs|nf|cd|part|pt|disc|disk|edition|cut|version|retail|read ?nfo",
    r"|german|french|truefrench|vff?|vostfr|italian|ita|spanish|castellano|latino|espa|esp|english|eng|en|hindi|tamil|telugu",
    r"|russian|rus|japanese|jpn|korean|kor|chinese|chi|cantonese|dutch|nl|nordic|swedish|danish|norwegian|finnish|polish|pl|czech|hungarian|turkish|portuguese|dublado|legendado",
    r")\b"
);
// Which cut of the film it is: the film stays the same.
pattern!(
    pub EDITION,
    r"[-(\[{:, ]*\b(?:the +)?(?:",
    r"director(?u-i:['’])?s(?u-i:['’])? +(?:cut|edition|version)|final +cut|(?:extended|theatrical|unrated)(?: +(?:director(?u-i:['’])?s +)?(?:cut|edition|version|release))?",
    r"|(?:digitally +)?(?:remastered|restored)(?: +(?:edition|version))?",
    r"|(?:\d+(?:st|nd|rd|th) +)?(?:special|ultimate|collector(?u-i:['’])?s|anniversary|limited|deluxe)(?: +(?:collector(?u-i:['’])?s|extended))? +edition",
    r"|criterion(?: +(?:collection|edition))?|imax(?: +(?:edition|enhanced))?|open +matte|proper|repack|rerip|multi|dual +audio",
    r")[)\]} ]*$"
);

// Behind a name without a year. In front of one, a number is a part of the name.
pattern!(
    LAST_WORDS,
    r"[-(\[{ ]+(?:full +movie|hd|1080|2160)[)\]} ]*$"
);

pattern!(pub YEARS, r"\b(18[89]\d|19\d\d|20\d\d)\b");
// A day, or the first and the last year of several films.
pattern!(
    pub DATES,
    r"\b(?:\d{4}[-. ][01]\d[-. ][0-3]\d|\d{4} ?- ?\d{4}|[0-3]\d[-.][01]\d[-.]\d{4})\b"
);
pattern!(YEAR_AND_DASH, r"^[\[( ]*\d{4}[\]) ]* - ");
pattern!(pub IN_BRACKETS, r"[\[({] *(?:18[89]|19\d|20\d)\d\b");
pattern!(OF, r"\bof[ ._-]+$");

pattern!(
    pub PART,
    r"[-. (\[]+(?:(?:cd|disc|disk)[-. ]?([1-9]\d?)|dvd[-. ]?([1-4]))\b[)\]]?"
);
// Also in the names of films, so only behind the year, or at the end and written like this.
pattern!(
    pub PART_AT_END,
    r"[-. (\[]+(?:part|pt)([1-9]\d?)[)\]]?$|[-. (\[]+(?:(?:part|pt)[-. ]?)?([1-9]) ?of ?[2-9][)\]]?$"
);
pattern!(
    pub PART_BEHIND,
    r"\b(?:part|pt)[-. ]?([1-9]\d?)\b|\b([1-9]) ?of ?[2-9]\b"
);
pattern!(
    pub PART_FOLDER,
    r"^(?:cd|disc|disk|dvd|part|pt)[-. ]?([1-9]\d?)$"
);
pattern!(PART_JOINED, r"\b(part)(\d{1,2})\b");

pattern!(
    WEBSITE,
    r"^[\[ ]*www\.(?u-i:[^ ]+)\.[a-z]{2,5}[\] ]*(?:- *)?"
);
pattern!(FIRST_GROUP, r"^ *\[((?u-i:[^\]]*))\][-. ]*");
// "300 - Rise of an Empire" is no number 300.
pattern!(
    NUMBER,
    r"^ *(?:0\d{1,2}(?: *- *|[. ]+)|\d{1,2}(?: +- +|\. +|\) *))"
);
pattern!(pub GROUPS, r"\[((?u-i:[^\]]*))\]|\{(?u-i:[^}]*)\}");
pattern!(ALSO_KNOWN_AS, r"^((?u-i:.+?))[ (]+(?:aka|a\.k\.a\.?) +");
pattern!(
    ARTICLE_LAST,
    r"^((?u-i:.+)), ?(the|an?|der|die|das|les?|la|el|los|las|il)$"
);
pattern!(INITIALS, r"\b[a-z](?:\.[a-z]\b)+\.?");

// The folder has several films, so its name is none of theirs.
pattern!(
    pub COLLECTION,
    r"\b(?:collection|trilogy|duology|dilogy|quadrilogy|tetralogy|pentalogy|hexalogy|saga|anthology|box ?set|filmography|complete)\b",
    r"|^(?:(?:my|new|old|all|best|top|hd|uhd|4k) )*(?:movies?|films?|filme|cinema|videos?|downloads?|watched|unwatched|classics|favou?rites)(?: (?:hd|uhd|4k))?$"
);
// What programs call a file when they don't know its name.
pattern!(
    NO_NAME,
    r"^(?:(?:main )?(?:movie|film|video|feature|title)(?: ?t?\d{1,3})?|main|untitled|unknown|index|[a-z] ?t\d\d|vts \d+ \d+|track ?\d+|avseq\d+|0\d{3,}|\d{5,})$"
);

/// What the paths of all video files in one folder of a library say, without that folder: a film can be known
/// by the folder it is in, and only the others in there tell whether that is so. None: it is no film, but
/// something that comes with one, such as a trailer. `this_year`: no film is from much later.
pub fn read(paths: &[&Path], this_year: i32) -> Vec<Option<Name>> {
    let mut folders = HashMap::new();
    let mut files = Vec::new();
    for path in paths {
        let folder = path.parent().unwrap_or(Path::new(""));
        if is_for_extras(folder) {
            files.push(None);
            continue;
        }
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let around = folders.entry(folder);
        let around = around.or_insert_with(|| Around::read(folder, this_year));
        let name = parse(&stem, this_year);
        let is_extra = is_extra_file(&stem, &name, around);
        files.push((!is_extra).then(|| (stem, name, around.clone())));
    }
    // For each folder of a film, what its files are called.
    let mut inside: HashMap<&Path, HashSet<String>> = HashMap::new();
    for (_, file, around) in files.iter().flatten() {
        let names = inside.entry(around.path).or_default();
        if !file.name.is_empty() {
            names.insert(fold(&file.name));
        }
    }
    let join = |(stem, file, around): (Cow<str>, Name, Around)| {
        let is_alone = inside[around.path].len() < 2;
        join(&stem, file, &around, is_alone, this_year)
    };
    files.into_iter().map(|file| file.map(join)).collect()
}

/// What the name of a file with subtitles says.
#[derive(Clone, Debug, Default, FromRow, PartialEq)]
pub struct Beside {
    /// As `languages::read` writes it.
    pub language: Option<String>,
    pub title: Option<String>,
    pub is_forced: bool,
    pub is_for_deaf: bool,
}

/// Folders for subtitles, beside the film they are for.
const SUBTITLE_FOLDERS: [&str; 3] = ["sub", "subs", "subtitles"];
/// Codes with three letters that count in the name of a file, beside those of languages that have one with two. There
/// are thousands, and many are common words.
const LONG_CODES: [&str; 7] = ["ast", "cmn", "fil", "gsw", "haw", "nds", "yue"];
/// Countries that people write behind a language. Others are more often a second language, as in "en.fr".
const COUNTRIES: [&str; 12] = [
    "at", "au", "br", "ca", "ch", "cn", "gb", "hk", "la", "mx", "tw", "us",
];
/// Codes that say how a film was made: Dolby Vision, from a TV or in a cinema.
const NO_LANGUAGES: [&str; 3] = ["dv", "sd", "ts"];
/// Which part of a series a film is.
const ROMAN: [&str; 9] = ["II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X"];

/// For each file with subtitles the videos it belongs to, by their place in `videos`, and what its name says. All paths
/// are without the folder of the library. `videos` are all in there, with what `read` says about each.
///
/// It belongs to the video whose name it has, with more behind it: `Film (2010).en.srt`. When several fit, the longest
/// name counts. Otherwise to all files of the film that is the only one in the folder, whatever it is called. From a
/// folder for subtitles that is the folder above, but only when no film is in it: some keep films in one called `Sub`.
pub fn subtitles(
    files: &[&Path],
    videos: &[(&Path, Option<Name>)],
    this_year: i32,
) -> Vec<(Vec<usize>, Beside)> {
    if files.is_empty() {
        return Vec::new();
    }
    let film = |name: &Name| (fold(&name.name), name.year, name.part);
    let films = videos
        .iter()
        .map(|(path, name)| (*path, name.as_ref().map(film)));
    let read_rest = |name: &str, rest: &str| read_rest(rest, YEARS.is_match(name));
    let read_any = |file: &str, film: &(String, Option<i32>, Option<u8>)| {
        let is_film = |parts: &[&str]| fold(&parse(&parts.join("."), this_year).name) == film.0;
        read_any(file, &film.0, is_film)
    };
    let films: Vec<_> = films.collect();
    belongs(files, &films, read_rest, read_any, |_| None)
}

/// The same for films and for episodes. `videos`: each with what is the same for all files of one film or episode.
/// `read_rest`: what is behind the name of a video says this, or that it is another one. `read_any`: what the whole name
/// says. `told`: the one that the name of a file with subtitles says by itself, and then it belongs to no other.
pub fn belongs<T: PartialEq>(
    files: &[&Path],
    videos: &[(&Path, Option<T>)],
    read_rest: impl Fn(&str, &str) -> Option<Beside>,
    read_any: impl Fn(&str, &T) -> Beside,
    told: impl Fn(&str) -> Option<T>,
) -> Vec<(Vec<usize>, Beside)> {
    let stem = |path: &Path| plain(&path.file_stem().unwrap_or_default().to_string_lossy());
    let mut inside: HashMap<&Path, Videos> = HashMap::new();
    for (at, (path, _)) in videos.iter().enumerate() {
        let folder = inside.entry(path.parent().unwrap_or(Path::new("")));
        let folder = folder.or_default();
        folder.all.push(at);
        let name = stem(path).chars().flat_map(comparable).collect();
        folder.by_name.entry(name).or_default().push(at);
    }
    let none = Videos::default();
    let videos_in = |folder: &Path| inside.get(folder).unwrap_or(&none);
    let is_film = |at: &usize| videos[*at].1.is_some();
    let find = |file: &&Path| {
        let mut folder = file.parent().unwrap_or(Path::new(""));
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        if SUBTITLE_FOLDERS.contains(&&*name.to_lowercase())
            && !videos_in(folder).all.iter().any(is_film)
        {
            folder = folder.parent().unwrap_or(folder);
        }
        let here = videos_in(folder);
        let file = stem(file);
        // Where the name of a video can end in it, and what is behind that.
        let (mut name, mut ends) = (String::new(), Vec::new());
        for (at, sign) in file.char_indices() {
            if !sign.is_alphanumeric() {
                ends.push((name.len(), &file[at..]));
            }
            name.extend(comparable(sign));
        }
        ends.push((name.len(), ""));
        let mut fits = ends.into_iter().rev().filter_map(|(end, rest)| {
            let same = here.by_name.get(&name[..end])?;
            Some((same, read_rest(&name[..end], rest)?))
        });
        if let Some((same, beside)) = fits.next() {
            // Nobody sees the subtitles of a trailer.
            return (same.iter().copied().filter(is_film).collect(), beside);
        }
        let films: Vec<usize> = here.all.iter().copied().filter(is_film).collect();
        if let Some(told) = told(&file) {
            let is_it = |at: &usize| videos[*at].1.as_ref() == Some(&told);
            let same = films.into_iter().filter(is_it).collect();
            return (same, read_any(&file, &told));
        }
        let film = |at: &usize| videos[*at].1.as_ref();
        match films.first().and_then(film) {
            Some(first) if films.iter().all(|at| film(at) == Some(first)) => {
                let beside = read_any(&file, first);
                (films, beside)
            }
            _ => (Vec::new(), Beside::default()),
        }
    };
    files.iter().map(find).collect()
}

/// The videos in one folder.
#[derive(Default)]
struct Videos {
    all: Vec<usize>,
    /// By their names in `comparable` signs.
    by_name: HashMap<String, Vec<usize>>,
}

/// Big and small letters are the same, and so are dots and spaces.
fn comparable(sign: char) -> ToLowercase {
    if sign == '.' { ' ' } else { sign }.to_lowercase()
}

/// What is behind the name of the video. None: that is only the start of another film's name, such as "Alien 3",
/// "Rocky II" or "Alien.Resurrection.1997" beside "Alien" or "Rocky". `has_year`: that name does, and then a number
/// behind it is no other film's.
pub fn read_rest(rest: &str, has_year: bool) -> Option<Beside> {
    let first = rest.split(|c: char| !c.is_alphanumeric());
    let first = first.into_iter().find(|word| !word.is_empty());
    let is_number = |word: &str| {
        word.bytes().all(|c| c.is_ascii_digit())
            // "vi" is most often Vietnamese.
            || word != "vi" && ROMAN.contains(&&*word.to_ascii_uppercase())
    };
    if !has_year && first.is_some_and(is_number) || YEARS.is_match(rest) {
        return None;
    }
    let mut words = Words::default();
    // A part that is only a language counts before one with other words, and the last of them: "Latin America.spa" is
    // in Spanish.
    let alone = |part: &Cow<str>| {
        let mut words = Words::default();
        let is_all = words.read(part, true).is_none();
        words.beside.language.filter(|_| is_all)
    };
    let parts = parts_of(rest);
    words.beside.language = parts.iter().rev().find_map(alone);
    let left = parts.iter().filter_map(|part| words.read(part, true));
    let left: Vec<String> = left.collect();
    // "Alien Covenant". But "Alien - Commentary" and "Alien.Commentary" say more about "Alien".
    let goes_on = rest.starts_with(' ') && rest.trim_start().starts_with(char::is_alphanumeric);
    (left.is_empty() || !goes_on).then(|| words.done(&left.join(" ")))
}

/// What the whole name of a file says that belongs to the only film in its folder. What is known is at its end: in front
/// is often the name of the film, or who released it. `is_film`: these parts have that name, and maybe more.
pub fn read_any(file: &str, film: &str, is_film: impl Fn(&[&str]) -> bool) -> Beside {
    let mut words = Words::default();
    let parts = parts_of(file);
    let mut parts: Vec<&str> = parts.iter().map(|part| &**part).collect();
    while let Some((last, before)) = parts.split_last()
        // "It" is Italian too.
        && fold(&parts.join(" ")) != film
    {
        // "French Connection 1971" isn't in French.
        let Some(left) = words.read(last, !is_film(&parts)) else {
            parts.truncate(before.len());
            continue;
        };
        let parts = [before, &[&*left]].concat();
        let title = if is_film(&parts) {
            String::new()
        } else {
            parts.join(" ")
        };
        return words.done(&title);
    }
    words.done("")
}

/// What is between the dots, but not those in brackets: "[YTS.LT]" says who made it, and not that it is Lithuanian. A
/// language and its country stay together, as "pt-br".
fn parts_of(name: &str) -> Vec<Cow<'_, str>> {
    let mut depth = 0_usize;
    let is_dot = |sign: char| {
        match sign {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        sign == '.' && depth == 0
    };
    let mut parts: Vec<Cow<str>> = Vec::new();
    for part in name.split(is_dot) {
        let is_country = parts.last().is_some_and(|before| {
            COUNTRIES.contains(&&*part.to_ascii_lowercase()) && language(&[before]).is_some()
        });
        match parts.last_mut() {
            Some(before) if is_country => *before = format!("{before}-{part}").into(),
            _ => parts.push(part.into()),
        }
    }
    parts
}

/// What was read so far in the name of a file with subtitles.
#[derive(Default)]
struct Words {
    beside: Beside,
    /// "hi" is for the hearing impaired, or Hindi if there is no other language.
    has_hi: bool,
}

impl Words {
    /// Reads one part between two dots, such as `en`, `2_English` or `pt-BR (SDH)`. Returns what it doesn't know. Beside
    /// that a language can be the last word, and the first if `can_begin`.
    fn read(&mut self, part: &str, can_begin: bool) -> Option<String> {
        let is_between = |c: char| c.is_whitespace() || "-_()[]{},+".contains(c);
        let mut words: Vec<&str> = part.split(is_between).filter(|is| !is.is_empty()).collect();
        // Only which of them it is.
        if let [first, _, ..] = words[..]
            && first.bytes().all(|c| c.is_ascii_digit())
        {
            words.remove(0);
        }
        words.retain(|word| match &*word.to_ascii_lowercase() {
            "forced" => {
                self.beside.is_forced = true;
                false
            }
            "sdh" | "cc" => {
                self.beside.is_for_deaf = true;
                false
            }
            _ => true,
        });
        let is_hi = |word: &&str| word.eq_ignore_ascii_case("hi");
        let others: Vec<&str> = words.iter().copied().filter(|word| !is_hi(word)).collect();
        if others.is_empty() || language(&others).is_some_and(|is| self.is_language(is)) {
            self.has_hi |= words.len() > others.len();
            return None;
        }
        // Beside other words only a name counts, as in "English Commentary": every code is a word too.
        let mut is_name = |at: &usize| {
            let name = words[*at];
            words.len() > 1
                && name.len() > 3
                && language(&[name]).is_some_and(|is| self.is_language(is))
        };
        let mut places = [words.len() - 1, 0].into_iter();
        if let Some(at) = places.find(|at| (*at > 0 || can_begin) && is_name(at)) {
            words.remove(at);
        }
        Some(words.join(" "))
    }

    /// Whether that is what they are in. Only the first counts.
    fn is_language(&mut self, language: String) -> bool {
        *self.beside.language.get_or_insert(language.clone()) == language
    }

    fn done(self, title: &str) -> Beside {
        let mut beside = self.beside;
        if self.has_hi && beside.language.is_none() {
            beside.language = Some("hi".to_owned());
        } else {
            beside.is_for_deaf |= self.has_hi;
        }
        beside.title = Some(title.to_owned()).filter(|title| !title.is_empty());
        beside
    }
}

/// The language that these words are, all together.
fn language(words: &[&str]) -> Option<String> {
    let is_known = |code: &str| code.len() == 2 || LONG_CODES.contains(&code);
    if let [word] = words {
        if NO_LANGUAGES.contains(&&*word.to_ascii_lowercase()) {
            return None;
        }
        return languages::read(word).filter(|code| word.len() > 3 || is_known(code));
    }
    // "pt-BR" and "zh-Hant", and not "The Long One", whose first word is a code too.
    let is_place = |word: &&str| {
        let scripts = ["cyrl", "hans", "hant", "latn"];
        word.len() < 4 || scripts.contains(&&*word.to_ascii_lowercase())
    };
    let with_country = languages::read(&words.join("-")).filter(|code| {
        let mut parts = code.split('-');
        parts.next().is_some_and(is_known)
            && parts.count() == words.len() - 1
            && words.iter().all(is_place)
    });
    with_country.or_else(|| languages::read(&words.join(" ")))
}

/// The folder of a file that says something.
#[derive(Clone)]
struct Around<'a> {
    path: &'a Path,
    name: Name,
    is_collection: bool,
    /// Its year is one, and not a part of "Kids 2015".
    is_year_sure: bool,
    /// From a folder for one part of the film.
    part: Option<u8>,
}

impl<'a> Around<'a> {
    fn read(folder: &'a Path, this_year: i32) -> Self {
        let mut part = None;
        for path in folder.ancestors() {
            let Some(raw) = path.file_name() else { break };
            let raw = raw.to_string_lossy();
            if let Some(found) = PART_FOLDER.captures(raw.trim()) {
                part = part.or(number(&found));
                continue;
            }
            let name = parse(&raw, this_year);
            // Nothing but "1080p", for example.
            if !name.name.is_empty() {
                let is_collection = COLLECTION.is_match(&raw) || COLLECTION.is_match(&name.name);
                return Self {
                    path,
                    name,
                    is_collection,
                    is_year_sure: IN_BRACKETS.is_match(&plain(&raw)) || TECHNICAL.is_match(&raw),
                    part,
                };
            }
        }
        Self {
            path: Path::new(""),
            name: Name::default(),
            is_collection: true,
            is_year_sure: false,
            part,
        }
    }
}

fn join(stem: &str, file: Name, around: &Around, is_alone: bool, this_year: i32) -> Name {
    let folder = &around.name;
    let part = file.part.or(around.part);
    let (folded, folder_folded) = (fold(&file.name), fold(&folder.name));
    let is_nameless = file.name.is_empty() || (file.year.is_none() && NO_NAME.is_match(&folded));
    let folder_words: HashSet<&str> = folder_folded.split(' ').collect();
    let is_same = !folded.is_empty() && folded.split(' ').all(|word| folder_words.contains(word));
    let is_known_by_folder = !around.is_collection
        && folder.year.is_some()
        && file.year.is_none()
        && (is_same || (is_alone && around.is_year_sure));
    let mut name = if !folder.name.is_empty() && (is_nameless || is_known_by_folder) {
        Name {
            tmdb_id: file.tmdb_id,
            ..folder.clone()
        }
    } else {
        file
    };
    if !around.is_collection && (is_alone || folded == folder_folded || is_nameless) {
        name.tmdb_id = name.tmdb_id.or(folder.tmdb_id);
    }
    // A folder for each year.
    if name.year.is_none() && name.name != folder.name {
        let year = folder.name.parse().ok();
        name.year = year.filter(|year| (FIRST_YEAR..=this_year + 1).contains(year));
    }
    if name.name.is_empty() {
        name.name = with_single_spaces(&plain(stem));
    }
    if name.name.is_empty() {
        name.name = "?".to_owned();
    }
    Name { part, ..name }
}

/// Whether everything in this folder comes with a film.
fn is_for_extras(folder: &Path) -> bool {
    folder.components().enumerate().any(|(depth, folder)| {
        let folder = folder.as_os_str().to_string_lossy().to_lowercase();
        let folder = folder.replace(['.', '_', '-'], " ");
        let is_one_of = |list: &[&str]| list.contains(&folder.trim());
        is_one_of(&EXTRAS) || (depth > 0 && is_one_of(&EXTRAS_INSIDE))
    })
}

/// Whether a file comes with a film. When that isn't sure it is a film: people see one too many, but don't see
/// that one is missing.
fn is_extra_file(stem: &str, file: &Name, around: &Around) -> bool {
    if EXTRA_FILE.is_match(stem) {
        return true;
    }
    let is_trailer = TRAILER_AT_END.is_match(stem);
    let is_scene = SCENE_AT_END.is_match(stem);
    let is_technical = TECHNICAL.is_match(stem);
    if is_scene && is_technical {
        // Who released it: "Heat.1995.1080p.x264-OTHER".
        return false;
    }
    if (is_trailer || is_scene) && (is_technical || YEARS.is_match(stem)) {
        // The name of the film is over by then.
        return true;
    }
    let is_in_folder_of_another =
        !around.is_collection && fold(&around.name.name) != fold(&file.name);
    (is_trailer || is_scene || SAMPLE_FIRST.is_match(stem)) && is_in_folder_of_another
}

/// With one kind of brackets and spaces, however it was typed.
pub fn plain(text: &str) -> String {
    let plain = text.nfc().map(|c| match c {
        '（' => '(',
        '）' => ')',
        '【' | '［' | '「' | '『' => '[',
        '】' | '］' | '」' | '』' => ']',
        '_' => ' ',
        c if c.is_whitespace() || c.is_control() => ' ',
        // These turn the text around them.
        '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2066}'..='\u{2069}'
        | '\u{feff}' => ' ',
        c => c,
    });
    plain.collect()
}

pub fn with_single_spaces(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn has_word(text: &str) -> bool {
    text.chars().any(char::is_alphanumeric)
}

pub fn number(found: &Captures) -> Option<u8> {
    found.iter().skip(1).flatten().next()?.as_str().parse().ok()
}

/// What one name says. `name` is empty if there is nothing in it but technical words.
pub fn parse(text: &str, this_year: i32) -> Name {
    let text = plain(text);
    let mut tmdb_id = None;
    let text = IDS.replace_all(&text, |found: &Captures| {
        if found.get(1).is_some() {
            let id = found[2].parse().ok().filter(|id| *id > 0);
            tmdb_id = tmdb_id.or(id);
        }
        " "
    });
    // At the start it is what the film is called.
    let part = PART.captures_iter(&text).find_map(|found| {
        let at = found.get(0)?.range();
        has_word(&text[..at.start]).then_some((at, number(&found)))
    });
    let (text, part) = match part {
        Some((at, part)) => (format!("{} {}", &text[..at.start], &text[at.end..]), part),
        None => (text.into_owned(), None),
    };
    let text = WEBSITE.replace(&text, "");
    let mut name = without_start(&text, this_year);
    name.part = part.or(name.part);
    name.tmdb_id = tmdb_id;
    name
}

/// Leaves out who made the file and its number in a row of films, if there is a name behind.
fn without_start(text: &str, this_year: i32) -> Name {
    let group = FIRST_GROUP.captures(text).filter(|group| {
        let text = &group[1];
        !is_rec(text) && !YEARS.is_match(text)
    });
    let start = group.map(|group| group[0].len());
    let start = start.or_else(|| NUMBER.find(text).map(|number| number.end()));
    if let Some(start) = start {
        let name = without_start(&text[start..], this_year);
        if has_word(&name.name) {
            return name;
        }
    }
    split(text, this_year)
}

/// The one film whose name is in such brackets.
fn is_rec(text: &str) -> bool {
    text.trim().eq_ignore_ascii_case("rec")
}

/// Finds where the name ends: at the year, or else where the technical words begin.
fn split(text: &str, this_year: i32) -> Name {
    let is_named = |at: usize| has_word(&text[..at]);
    let mut technical = TECHNICAL.find_iter(text).map(|found| found.start());
    let end = technical.find(|at| is_named(*at)).unwrap_or(text.len());
    let dates: Vec<Range<usize>> = DATES.find_iter(text).map(|date| date.range()).collect();
    let years: Vec<(Range<usize>, i32)> = YEARS
        .find_iter(text)
        .filter(|year| !dates.iter().any(|date| date.contains(&year.start())))
        .filter_map(|year| Some((year.range(), year.as_str().parse().ok()?)))
        .filter(|(_, year)| (FIRST_YEAR..=this_year + 1).contains(year))
        .collect();
    let is_in_brackets = |at: &Range<usize>| text[..at.start].trim_end().ends_with(['(', '[', '{']);
    let in_brackets = years
        .iter()
        .find(|(at, _)| is_in_brackets(at) && is_named(at.start));
    let first = years.first().filter(|(at, _)| !is_named(at.start));
    let first = first.filter(|(at, _)| is_in_brackets(at) || YEAR_AND_DASH.is_match(text));
    let year = in_brackets
        .or_else(|| year_between(text, &years, end))
        .or(first)
        .or_else(|| years.iter().find(|(at, _)| at.start >= end));

    let (name, behind) = match year {
        Some((at, _)) if !is_named(at.start) => {
            let name = &text[at.end..end.max(at.end)];
            (name.trim_start_matches([')', ']', '}']), text.len())
        }
        Some((at, _)) => (&text[..at.start.min(end)], at.end),
        None => (&text[..end], end),
    };
    let is_cut = name.len() < text.len();
    let mut name = name.to_owned();
    let mut part = PART_BEHIND
        .captures(&text[behind..])
        .as_ref()
        .and_then(number);
    if year.is_none()
        && let Some(found) = PART_AT_END.captures(name.trim_end())
        && let Some(at) = found.get(0).map(|all| all.start())
        && has_word(&name[..at])
    {
        part = number(&found);
        name.truncate(at);
    }
    let mut name = clean(&name, is_cut);
    // The name is in front of the edition. Without a year, the edition alone is no name.
    while let Some(found) = EDITION
        .find(&name)
        .or_else(|| LAST_WORDS.find(&name).filter(|_| year.is_none()))
    {
        if !has_word(&name[..found.start()]) && year.is_some() {
            break;
        }
        name.truncate(found.start());
    }
    let only_technical = || !has_word(&TECHNICAL.replace_all(&name, ""));
    if year.is_none() && only_technical() {
        name.clear();
    }
    if let Some(found) = ALSO_KNOWN_AS.captures(&name) {
        name = found[1].trim_end().to_owned();
    }
    if let Some(found) = ARTICLE_LAST.captures(&name) {
        name = format!("{} {}", &found[2], &found[1]);
    }
    Name {
        name: with_single_spaces(&PART_JOINED.replace(&name, "$1 $2")),
        year: year.map(|(_, year)| *year),
        part,
        tmdb_id: None,
    }
}

/// The year of a name without brackets: the last one before the technical words, because the ones before it are
/// in the film's name. After a word such as "Remastered" comes the year of that.
fn year_between<'a>(
    text: &str,
    years: &'a [(Range<usize>, i32)],
    end: usize,
) -> Option<&'a (Range<usize>, i32)> {
    let mut found: Option<&(Range<usize>, i32)> = None;
    for year in years {
        let at = &year.0;
        if at.start >= end {
            break;
        }
        // "Class of 1984"
        if !has_word(&text[..at.start]) || OF.is_match(&text[..at.start]) {
            continue;
        }
        if found.is_some_and(|before| is_loose(&text[before.0.end..at.start])) {
            break;
        }
        found = Some(year);
    }
    found.filter(|(at, _)| {
        let rest = text[at.end..].trim_start_matches([' ', '.']);
        end < text.len()
            || !has_word(rest)
            || rest.starts_with(['-', '(', '[', '{', ')', ']', '}', '年', '년'])
            || is_loose(rest)
    })
}

fn is_loose(text: &str) -> bool {
    LOOSE.is_match(text.trim_start_matches(|c: char| !c.is_alphanumeric()))
}

/// The name as people write it. `is_cut`: something came behind it.
pub fn clean(name: &str, is_cut: bool) -> String {
    let without = GROUPS.replace_all(name, |group: &Captures| {
        let text = group.get(1).map_or("", |text| text.as_str());
        if is_rec(text) {
            group[0].to_owned()
        } else {
            " ".to_owned()
        }
    });
    let mut name = if has_word(&without) { &*without } else { name };
    for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
        if let Some(at) = name.rfind(open)
            && !name[at..].contains(close)
        {
            // Only what is in front, unless there is nothing.
            name = if has_word(&name[..at]) {
                &name[..at]
            } else {
                &name[at + 1..]
            };
        }
    }
    if is_cut && let Some(before) = name.strip_suffix('.') {
        name = before;
    }
    let is_sign = |c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '-' | '\u{2013}' | '\u{2014}' | ',' | '+' | '~' | ':' | ';' | '|'
            )
    };
    let name = name.trim_matches(is_sign);
    let name = if name.contains(' ') {
        name.to_owned()
    } else if name.contains('.') {
        // "S.W.A.T." keeps its dots.
        let kept = INITIALS.replace_all(name, |found: &Captures| {
            let dots = found[0].trim_end_matches('.').replace('.', "\0");
            format!("{dots}\0 ")
        });
        kept.replace('.', " ").replace('\0', ".")
    } else if name.matches('-').count() > 1 {
        name.replace('-', " ")
    } else {
        name.to_owned()
    };
    with_single_spaces(&name).trim_matches(is_sign).to_owned()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// The file, the videos in the library, to which it belongs, and what it says: the language, `forced`, `deaf`, and
    /// the title in quotes.
    #[rustfmt::skip]
    const SUBTITLES: &[(&str, &[&str], &[usize], &str)] = &[
        // The name of the video, and more.
        ("Film (2010).srt", &["Film (2010).mkv", "Other.mkv"], &[0], ""),
        ("Film (2010).en.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en"),
        ("film (2010).EN.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en"),
        ("Film (2010).en.forced.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en forced"),
        ("Film (2010).forced.ger.ass", &["Film (2010).mkv", "Other.mkv"], &[0], "de forced"),
        ("Film (2010).eng.sdh.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en deaf"),
        ("Film (2010).en.cc.vtt", &["Film (2010).mkv", "Other.mkv"], &[0], "en deaf"),
        ("Film (2010).pt-BR.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "pt-BR"),
        ("Film (2010).pt_br.forced.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "pt-BR forced"),
        ("Film (2010)_en.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en"),
        ("Film (2010) English.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en"),
        ("Film (2010).English (SDH).srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en deaf"),
        ("Film (2010).Brazilian Portuguese.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "pt-BR"),
        ("Film (2010).fil.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "fil"),
        ("Film (2010).en.2.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en '2'"),
        ("Film (2010).en.English.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en"),
        ("Film.2010.1080p.x264-GRP.eng.srt", &["Film.2010.1080p.x264-GRP.mkv", "Other.mkv"], &[0], "en"),
        // Hindi, or for the hearing impaired.
        ("Film (2010).hi.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "hi"),
        ("Film (2010).hi.forced.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "hi forced"),
        ("Film (2010).en.hi.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en deaf"),
        ("Film (2010).en-hi.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en deaf"),
        ("Film (2010).hi.en.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en deaf"),
        ("Film (2010).hi.sdh.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "hi deaf"),
        // The rest is the title. Most codes with three letters are words.
        ("Film (2010).en.Director's Commentary.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en 'Director's Commentary'"),
        ("Film (2010).Commentary.en.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en 'Commentary'"),
        ("Film (2010).English Commentary.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en 'Commentary'"),
        ("Film (2010) - Commentary.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "'Commentary'"),
        ("Film (2010).Spanish (Latin America).srt", &["Film (2010).mkv", "Other.mkv"], &[0], "es 'Latin America'"),
        ("Film (2010).Latin America.spa.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "es 'Latin America'"),
        ("Film (2010).Latin American.spa.forced.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "es forced 'Latin American'"),
        ("Film (2010).spa.Latin America.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "es 'Latin America'"),
        ("Film (2010).en.fr.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "fr 'en'"),
        ("Film (2010).pt.br.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "pt-BR"),
        ("Film (2010).zh.TW.forced.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "zh-TW forced"),
        ("Film (2010).es.la.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "es-419"),
        ("Film (2010).2.en.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "en '2'"),
        ("Film (2010).HDR.DV.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "'HDR DV'"),
        ("Film (2010).zh-Hant.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "zh-Hant"),
        ("Film (2010).So Long.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "'So Long'"),
        ("Film (2010).The Long One.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "'The Long One'"),
        ("Film (2010).max.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "'max'"),
        ("Film (2010).say hi.srt", &["Film (2010).mkv", "Other.mkv"], &[0], "'say hi'"),
        // The longest name counts, and both when only the endings are different.
        ("Film.Two.en.srt", &["Film.mkv", "Film.Two.mkv"], &[1], "en"),
        ("Film (2010) - 2160p.en.srt", &["Film (2010).mkv", "Film (2010) - 2160p.mkv"], &[1], "en"),
        ("Film.Two.en.srt", &["Film.mkv", "Film Two.mkv"], &[1], "en"),
        ("Film (2010).en.srt", &["Film (2010).mkv", "Film (2010) - 2160p.mkv"], &[0], "en"),
        ("Film.en.srt", &["Film.avi", "Film.mkv", "Other.mkv"], &[0, 1], "en"),
        ("Heat (1995) CD2.srt", &["Heat (1995) CD1.avi", "Heat (1995) CD2.avi"], &[1], ""),
        // Of another film, or of none that is here.
        ("Alien 3.srt", &["Alien.mkv", "Other.mkv"], &[], ""),
        ("Alien.3.en.srt", &["Alien.mkv", "Other.mkv"], &[], ""),
        ("Alien.Resurrection.1997.eng.srt", &["Alien.mkv", "Other.mkv"], &[], ""),
        ("Rocky II.srt", &["Rocky.mkv", "Other.mkv"], &[], ""),
        ("rocky.ii.en.srt", &["Rocky.mkv", "Other.mkv"], &[], ""),
        ("Rocky.VI.srt", &["Rocky.mkv", "Other.mkv"], &[], ""),
        ("Rocky.vi.srt", &["Rocky.mkv", "Other.mkv"], &[0], "vi"),
        ("Alien Covenant.srt", &["Alien.mkv", "Other.mkv"], &[], ""),
        ("Aliens.srt", &["Alien.mkv", "Other.mkv"], &[], ""),
        ("English.srt", &["Alien.mkv", "Other.mkv"], &[], ""),
        ("English.srt", &[], &[], ""),
        ("Heat.srt", &["Heat (1995) CD1.avi", "Heat (1995) CD2.avi"], &[], ""),
        ("deep/Film.srt", &["Film.mkv"], &[], ""),
        ("Film.srt", &["deep/Film.mkv"], &[], ""),
        ("Film/Film-trailer.en.srt", &["Film/Film.mkv", "Film/Film-trailer.mkv"], &[], "en"),
        // Any name, when the folder has only one film.
        ("Film (2010)/English.srt", &["Film (2010)/Film (2010).mkv", "Other.mkv"], &[0], "en"),
        ("Film (2010)/en.srt", &["Film (2010)/Film (2010).mkv", "Film (2010)/Film (2010)-trailer.mkv"], &[0], "en"),
        ("Film (2010)/hi.srt", &["Film (2010)/Film (2010).mkv"], &[0], "hi"),
        ("Film (2010)/2_English.srt", &["Film (2010)/Film (2010).mkv"], &[0], "en"),
        ("Film (2010)/3_English SDH.srt", &["Film (2010)/Film (2010).mkv"], &[0], "en deaf"),
        ("Film (2010)/Latin America.spa.srt", &["Film (2010)/Film (2010).mkv"], &[0], "es 'Latin America'"),
        ("Film (2010)/Signs & Songs.eng.ass", &["Film (2010)/Film (2010).mkv"], &[0], "en 'Signs & Songs'"),
        ("Film (2010)/film.srt", &["Film (2010)/Film (2010).mkv"], &[0], ""),
        ("Film (2010)/Film.2010.720p.BluRay.x264-GRP.srt", &["Film (2010)/Film (2010).mkv"], &[0], ""),
        ("Film (2010)/Film.2010.1080p.x264-[YTS.LT].srt", &["Film (2010)/Film (2010).mkv"], &[0], ""),
        ("Film (2010)/Film.2010.1080p.x264-[YTS.LT].pt.br.srt", &["Film (2010)/Film (2010).mkv"], &[0], "pt-BR"),
        ("Film (2010)/Film.2010.720p.BluRay.x264-GRP.eng.forced.srt", &["Film (2010)/Film (2010).mkv"], &[0], "en forced"),
        ("Film (2010)/Film English.srt", &["Film (2010)/Film (2010).mkv"], &[0], "en"),
        ("It (2017)/It.srt", &["It (2017)/It (2017).mkv"], &[0], ""),
        ("It (2017)/It.en.srt", &["It (2017)/It (2017).mkv"], &[0], "en"),
        ("It (2017)/It.it.srt", &["It (2017)/It (2017).mkv"], &[0], "it"),
        ("French Connection (1971)/French Connection 1971.srt", &["French Connection (1971)/French Connection (1971).mkv"], &[0], ""),
        ("Film (2010)/Film (2010) English.srt", &["Film (2010)/Film (2010).avi", "Film (2010)/Film.mkv"], &[0], "en"),
        ("Film (2010)/Film 2010 English.srt", &["Film (2010)/Film (2010).mkv"], &[0], "en"),
        ("Film (2010)/English Signs.srt", &["Film (2010)/Film (2010).mkv"], &[0], "en 'Signs'"),
        ("Forced Entry (1973)/Forced Entry.srt", &["Forced Entry (1973)/Forced Entry (1973).mkv"], &[0], ""),
        ("Film (2010)/de.srt", &["Film (2010)/Film (2010) - 2160p.mkv", "Film (2010)/Film (2010) - 1080p.mkv"], &[0, 1], "de"),
        // In a folder of their own.
        ("Film (2010)/Subs/2_English.srt", &["Film (2010)/Film (2010).mkv"], &[0], "en"),
        ("Film (2010)/subtitles/Film (2010).fr.srt", &["Film (2010)/Film (2010).mkv", "Film (2010)/Other.mkv"], &[0], "fr"),
        ("Sub/Film.nl.srt", &["Film.mkv", "Other.mkv"], &[0], "nl"),
        ("Subs/English.srt", &["Film.mkv", "Other.mkv"], &[], ""),
        ("Subs/Film.en.srt", &["Film.mkv", "Subs/Film-trailer.mkv"], &[0], "en"),
        // But a folder with that name can also have the films themselves in it.
        ("Sub/Akira (1988).en.ass", &["Sub/Akira (1988).mkv"], &[0], "en"),
        ("Sub/Akira (1988).en.ass", &["Akira (1988).mkv", "Sub/Akira (1988).mkv"], &[1], "en"),
        ("Film (2010)/Songs/English.srt", &["Film (2010)/Film (2010).mkv"], &[], ""),
    ];

    #[test]
    fn a_file_with_subtitles_belongs_to_the_right_film_and_says_what_it_is() {
        for (file, videos, expected, says) in SUBTITLES {
            let paths: Vec<&Path> = videos.iter().map(Path::new).collect();
            let videos: Vec<_> = paths.iter().copied().zip(read(&paths, 2026)).collect();
            let (belongs, beside) = subtitles(&[Path::new(file)], &videos, 2026).remove(0);
            assert_eq!(belongs, *expected, "{file}");
            let title = beside.title.map(|title| format!("'{title}'"));
            let words = [
                beside.language,
                beside.is_forced.then(|| "forced".to_owned()),
                beside.is_for_deaf.then(|| "deaf".to_owned()),
                title,
            ];
            let words: Vec<String> = words.into_iter().flatten().collect();
            assert_eq!(words.join(" "), *says, "{file}");
        }
    }

    fn one(path: &str) -> Option<Name> {
        read(&[Path::new(path)], 2026).remove(0)
    }

    /// Path, name, year, part, ID at TMDb.
    #[rustfmt::skip]
    const NAMES: &[(&str, &str, i32, u8, i64)] = &[
        // As the guides of media servers say.
        ("The Matrix (1999).mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix (1999)/The Matrix (1999).mkv", "The Matrix", 1999, 0, 0),
        ("Films/The Matrix (1999)/The Matrix (1999).mp4", "The Matrix", 1999, 0, 0),
        ("The Matrix [1999].mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix {1999}.mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix 1999.mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix, 1999.mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix - 1999.mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix(1999).mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix  ( 1999 ) .mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix.mkv", "The Matrix", 0, 0, 0),
        ("The_Matrix_(1999).avi", "The Matrix", 1999, 0, 0),
        ("The_Matrix_1999_1080p.avi", "The Matrix", 1999, 0, 0),
        ("the.matrix.1999.mkv", "the matrix", 1999, 0, 0),
        ("the-matrix-1999.mkv", "the-matrix", 1999, 0, 0),
        ("the-matrix-reloaded-2003-1080p-bluray.mkv", "the matrix reloaded", 2003, 0, 0),
        ("THE MATRIX (1999).MKV", "THE MATRIX", 1999, 0, 0),
        ("1999 - The Matrix.mkv", "The Matrix", 1999, 0, 0),
        ("(1999) The Matrix.mkv", "The Matrix", 1999, 0, 0),
        ("[1999] The Matrix [1080p].mkv", "The Matrix", 1999, 0, 0),
        ("(1999) - The Matrix.mkv", "The Matrix", 1999, 0, 0),
        ("Matrix, The (1999).mkv", "The Matrix", 1999, 0, 0),
        ("American in Paris, An (1951).mkv", "An American in Paris", 1951, 0, 0),
        ("Boot, Das (1981).mkv", "Das Boot", 1981, 0, 0),
        ("Misérables, Les (2012).mkv", "Les Misérables", 2012, 0, 0),
        ("Matrix,.The.1999.1080p.mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix (1999, remastered).mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix [1999, USA, Action, BDRip].mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix (US 1999).mkv", "The Matrix", 1999, 0, 0),
        // As release tools do.
        ("The.Matrix.1999.1080p.BluRay.x264-MADEUP.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.2160p.UHD.BluRay.REMUX.HDR.HEVC.TrueHD.7.1.Atmos-MADEUP.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.REMASTERED.1080p.BluRay.DTS-HD.MA.5.1.x265.10bit.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.Remastered.2019.1080p.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.PROPER.DVDRip.XviD.avi", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.GERMAN.DL.1080p.BluRay.AVC-MADEUP.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.MULTi.TRUEFRENCH.1080p.WEB-DL.H264.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.GERMAN.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.(1999).[1080p].[BluRay].[5.1].mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1080p.1999.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1080p.(1999).mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1080p.BluRay.mkv", "The Matrix", 0, 0, 0),
        ("The.Matrix.REMASTERED.1080p.BluRay.mkv", "The Matrix", 0, 0, 0),
        ("The Matrix 4K HDR.mkv", "The Matrix", 0, 0, 0),
        ("The Matrix - 720p.mkv", "The Matrix", 0, 0, 0),
        ("The Matrix [1080p].mkv", "The Matrix", 0, 0, 0),
        ("The Matrix (1080p BluRay x265 10bit).mkv", "The Matrix", 0, 0, 0),
        ("The Matrix (1999) (1080p BluRay x265 HEVC 10bit AAC 7.1 Made Up).mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix 1999 1920x1080.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.BDRip.AC3.avi", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.AMZN.WEB-DL.DDP5.1.H.264-MADEUP.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.WEBRip.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.HDTV.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.AV1.Opus.webm", "The Matrix", 1999, 0, 0),
        ("[MadeUp] The Matrix (1999) [1080p].mkv", "The Matrix", 1999, 0, 0),
        ("[MadeUp][BD] The Matrix [1080p].mkv", "The Matrix", 0, 0, 0),
        ("[1080p] The Matrix (1999).mkv", "The Matrix", 1999, 0, 0),
        ("www.example.com - The Matrix (1999).mkv", "The Matrix", 1999, 0, 0),
        ("[ www.example.com ] - The.Matrix.1999.1080p.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.1080.mkv", "The Matrix", 1999, 0, 0),
        ("the matrix 1999 full movie hd.mp4", "the matrix", 1999, 0, 0),
        ("The Matrix (HD).mp4", "The Matrix", 0, 0, 0),
        ("The Matrix 1080.mkv", "The Matrix", 0, 0, 0),
        ("Number 1080 (1999).mkv", "Number 1080", 1999, 0, 0),
        ("THX 2160 HD (1999).mkv", "THX 2160 HD", 1999, 0, 0),
        ("Movie Title.2010.1080p.BluRay.mkv", "Movie Title", 2010, 0, 0),
        ("Sneakers.1992.mkv", "Sneakers", 1992, 0, 0),
        // Editions are the same film.
        ("Blade Runner (1982) - The Final Cut.mkv", "Blade Runner", 1982, 0, 0),
        ("Blade Runner (1982) {edition-The Final Cut}.mkv", "Blade Runner", 1982, 0, 0),
        ("Blade.Runner.The.Final.Cut.1982.1080p.mkv", "Blade Runner", 1982, 0, 0),
        ("Blade Runner [Final Cut] (1982).mkv", "Blade Runner", 1982, 0, 0),
        ("Blade Runner Director's Cut (1982).mkv", "Blade Runner", 1982, 0, 0),
        ("Blade Runner Director’s Cut (1982).mkv", "Blade Runner", 1982, 0, 0),
        ("Blade.Runner.Directors.Cut.1982.mkv", "Blade Runner", 1982, 0, 0),
        ("Aliens (Special Edition) (1986).mkv", "Aliens", 1986, 0, 0),
        ("Aliens.1986.Special.Edition.mkv", "Aliens", 1986, 0, 0),
        ("Alien 40th Anniversary Edition (1979).mkv", "Alien", 1979, 0, 0),
        ("The.Fellowship.of.the.Ring.EXTENDED.2001.mkv", "The Fellowship of the Ring", 2001, 0, 0),
        ("The Fellowship of the Ring - Extended Edition.mkv", "The Fellowship of the Ring", 0, 0, 0),
        ("Final Cut (2022).mkv", "Final Cut", 2022, 0, 0),
        ("The Final Cut (2004).mkv", "The Final Cut", 2004, 0, 0),
        ("Uncut Gems (2019).mkv", "Uncut Gems", 2019, 0, 0),
        ("South Park Bigger Longer & Uncut (1999).mkv", "South Park Bigger Longer & Uncut", 1999, 0, 0),
        ("The Darjeeling Limited (2007).mkv", "The Darjeeling Limited", 2007, 0, 0),
        ("Batman v Superman (2016) Ultimate Edition 4K.mkv", "Batman v Superman", 2016, 0, 0),
        // Years and numbers in the name.
        ("2001 A Space Odyssey (1968).mkv", "2001 A Space Odyssey", 1968, 0, 0),
        ("2001.A.Space.Odyssey.1968.1080p.mkv", "2001 A Space Odyssey", 1968, 0, 0),
        ("2001 A Space Odyssey.mkv", "2001 A Space Odyssey", 0, 0, 0),
        ("1917 (2019).mkv", "1917", 2019, 0, 0),
        ("1917.2019.1080p.BluRay.mkv", "1917", 2019, 0, 0),
        ("1917 2019.mkv", "1917", 2019, 0, 0),
        ("1917.mkv", "1917", 0, 0, 0),
        ("1917.1080p.mkv", "1917", 0, 0, 0),
        ("2012 (2009)/2012.mkv", "2012", 2009, 0, 0),
        ("2012 (2009).mkv", "2012", 2009, 0, 0),
        ("2012.2009.720p.mkv", "2012", 2009, 0, 0),
        ("1984 (1984).mkv", "1984", 1984, 0, 0),
        ("1984.1984.720p.mkv", "1984", 1984, 0, 0),
        ("1941 (1979)/1941 (1979).mkv", "1941", 1979, 0, 0),
        ("Blade Runner 2049 2017.mkv", "Blade Runner 2049", 2017, 0, 0),
        ("Blade Runner 2049 (2017).mkv", "Blade Runner 2049", 2017, 0, 0),
        ("Blade.Runner.2049.2017.2160p.mkv", "Blade Runner 2049", 2017, 0, 0),
        ("Blade Runner 2049.mkv", "Blade Runner 2049", 0, 0, 0),
        ("Death Race 2000 (1975).mkv", "Death Race 2000", 1975, 0, 0),
        ("Death.Race.2000.1975.1080p.mkv", "Death Race 2000", 1975, 0, 0),
        ("Wonder Woman 1984 (2020).mkv", "Wonder Woman 1984", 2020, 0, 0),
        ("Wonder.Woman.1984.2020.1080p.mkv", "Wonder Woman 1984", 2020, 0, 0),
        ("Class of 1984.mkv", "Class of 1984", 0, 0, 0),
        ("Class.of.1984.1982.720p.mkv", "Class of 1984", 1982, 0, 0),
        ("Class.of.1984.720p.mkv", "Class of 1984", 0, 0, 0),
        ("Blues Brothers 2000 The Movie.mkv", "Blues Brothers 2000 The Movie", 0, 0, 0),
        ("2046 (2004).mkv", "2046", 2004, 0, 0),
        ("300 (2006).mkv", "300", 2006, 0, 0),
        ("300.mkv", "300", 0, 0, 0),
        ("300 - Rise of an Empire (2014).mkv", "300 - Rise of an Empire", 2014, 0, 0),
        ("1408.2007.mkv", "1408", 2007, 0, 0),
        ("(500) Days of Summer (2009).mkv", "(500) Days of Summer", 2009, 0, 0),
        ("12 Angry Men (1957).mkv", "12 Angry Men", 1957, 0, 0),
        ("12.Angry.Men.1957.1080p.mkv", "12 Angry Men", 1957, 0, 0),
        ("9 (2009).mkv", "9", 2009, 0, 0),
        ("Se7en (1995).mkv", "Se7en", 1995, 0, 0),
        ("U-571 (2000).mkv", "U-571", 2000, 0, 0),
        ("Apollo.13.1995.720p.mkv", "Apollo 13", 1995, 0, 0),
        ("THX 1138 (1971).mkv", "THX 1138", 1971, 0, 0),
        ("8½ (1963).mkv", "8½", 1963, 0, 0),
        ("8-Bit Christmas (2021).mkv", "8-Bit Christmas", 2021, 0, 0),
        ("Metropolis 1927.mkv", "Metropolis", 1927, 0, 0),
        ("Roundhay Garden Scene (1888).mkv", "Roundhay Garden Scene", 1888, 0, 0),
        ("Holiday 2019-05-12.mp4", "Holiday 2019-05-12", 0, 0, 0),
        ("2019-05-12 Beach.mp4", "2019-05-12 Beach", 0, 0, 0),
        ("20190512_143000.mp4", "20190512 143000", 0, 0, 0),
        ("50.50.2011.1080p.mkv", "50 50", 2011, 0, 0),
        ("28 Days Later (2002).mkv", "28 Days Later", 2002, 0, 0),
        ("10.Cloverfield.Lane.2016.1080p.mkv", "10 Cloverfield Lane", 2016, 0, 0),
        ("2.Fast.2.Furious.2003.mkv", "2 Fast 2 Furious", 2003, 0, 0),
        ("Fantasia 2000 (1999).mkv", "Fantasia 2000", 1999, 0, 0),
        ("Star.Wars.Episode.4.A.New.Hope.1977.DC.mkv", "Star Wars Episode 4 A New Hope", 1977, 0, 0),
        // Signs.
        ("Spider-Man (2002).mkv", "Spider-Man", 2002, 0, 0),
        ("Spider-Man.2002.1080p.mkv", "Spider-Man", 2002, 0, 0),
        ("Spider-Man-2002.mkv", "Spider-Man", 2002, 0, 0),
        ("Spider-Man.No.Way.Home.2021.mkv", "Spider-Man No Way Home", 2021, 0, 0),
        ("X-Men (2000).mkv", "X-Men", 2000, 0, 0),
        ("WALL-E (2008).mkv", "WALL-E", 2008, 0, 0),
        ("WALL·E (2008).mkv", "WALL·E", 2008, 0, 0),
        ("S.W.A.T.2003.1080p.mkv", "S.W.A.T.", 2003, 0, 0),
        ("S.W.A.T. (2003).mkv", "S.W.A.T.", 2003, 0, 0),
        ("E.T.the.Extra-Terrestrial.1982.mkv", "E.T. the Extra-Terrestrial", 1982, 0, 0),
        ("A.I.Artificial.Intelligence.2001.mkv", "A.I. Artificial Intelligence", 2001, 0, 0),
        ("Monsters, Inc. (2001).mkv", "Monsters, Inc.", 2001, 0, 0),
        ("Dr. Strangelove (1964).mkv", "Dr. Strangelove", 1964, 0, 0),
        ("Dr.Strangelove.1964.mkv", "Dr Strangelove", 1964, 0, 0),
        ("L.A.Confidential.1997.mkv", "L.A. Confidential", 1997, 0, 0),
        ("V.for.Vendetta.2005.mkv", "V for Vendetta", 2005, 0, 0),
        ("Fast.&.Furious.6.2013.mkv", "Fast & Furious 6", 2013, 0, 0),
        ("I, Robot (2004).mkv", "I, Robot", 2004, 0, 0),
        ("M (1931).mkv", "M", 1931, 0, 0),
        ("Mr. & Mrs. Smith (2005).mkv", "Mr. & Mrs. Smith", 2005, 0, 0),
        ("Kill Bill Vol. 1 (2003).mkv", "Kill Bill Vol. 1", 2003, 0, 0),
        ("Kill.Bill.Vol.1.2003.1080p.mkv", "Kill Bill Vol 1", 2003, 0, 0),
        ("Ocean's Eleven (2001).mkv", "Ocean's Eleven", 2001, 0, 0),
        ("If.... (1968).mkv", "If", 1968, 0, 0),
        ("What's Up, Doc (1972).mkv", "What's Up, Doc", 1972, 0, 0),
        ("Tár (2022).mkv", "Tár", 2022, 0, 0),
        ("[REC] (2007).mkv", "[REC]", 2007, 0, 0),
        ("[REC] 2 (2009).mkv", "[REC] 2", 2009, 0, 0),
        ("[REC].2007.1080p.mkv", "[REC]", 2007, 0, 0),
        ("Birdman or (The Unexpected Virtue of Ignorance) (2014).mkv", "Birdman or (The Unexpected Virtue of Ignorance)", 2014, 0, 0),
        ("Charlotte's.Web.2006.1080p.WEB-DL.mkv", "Charlotte's Web", 2006, 0, 0),
        ("Mr. Holland's Opus (1995).mkv", "Mr. Holland's Opus", 1995, 0, 0),
        ("The.Good.German.2006.1080p.mkv", "The Good German", 2006, 0, 0),
        ("The.Good.German.1080p.mkv", "The Good German", 0, 0, 0),
        ("The English Patient.mkv", "The English Patient", 0, 0, 0),
        ("Piranha 3D (2010).mkv", "Piranha 3D", 2010, 0, 0),
        ("Cam (2018).mkv", "Cam", 2018, 0, 0),
        ("Seven Samurai AKA Shichinin no Samurai (1954).mkv", "Seven Samurai", 1954, 0, 0),
        // Several scripts.
        ("千と千尋の神隠し (2001).mkv", "千と千尋の神隠し", 2001, 0, 0),
        ("千と千尋の神隠し（2001）.mkv", "千と千尋の神隠し", 2001, 0, 0),
        ("千と千尋の神隠し.2001.1080p.mkv", "千と千尋の神隠し", 2001, 0, 0),
        ("千と千尋の神隠し 2001年.mkv", "千と千尋の神隠し", 2001, 0, 0),
        ("【1080P】英雄（2002）.mkv", "英雄", 2002, 0, 0),
        ("기생충 (2019).mkv", "기생충", 2019, 0, 0),
        ("기생충.2019.1080p.BluRay.mkv", "기생충", 2019, 0, 0),
        ("Броненосец Потёмкин (1925).mkv", "Броненосец Потёмкин", 1925, 0, 0),
        ("Сталкер.1979.BDRip.avi", "Сталкер", 1979, 0, 0),
        ("Ζ (1969).mkv", "Ζ", 1969, 0, 0),
        ("كفرناحوم (2018).mkv", "كفرناحوم", 2018, 0, 0),
        ("लगान (2001).mkv", "लगान", 2001, 0, 0),
        ("ואלס עם באשיר (2008).mkv", "ואלס עם באשיר", 2008, 0, 0),
        ("ฉลาดเกมส์โกง (2017).mkv", "ฉลาดเกมส์โกง", 2017, 0, 0),
        ("Le Fabuleux Destin d'Amélie Poulain (2001).mkv", "Le Fabuleux Destin d'Amélie Poulain", 2001, 0, 0),
        ("Ame\u{301}lie (2001).mkv", "Amélie", 2001, 0, 0),
        ("Der Untergang (2004) German.mkv", "Der Untergang", 2004, 0, 0),
        // A folder that knows more than the file.
        ("The Matrix (1999)/matrix.mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix (1999)/mdp-mtrx-1080.mkv", "The Matrix", 1999, 0, 0),
        ("The.Matrix.1999.1080p.BluRay.x264-MADEUP/madeup-tm-1080p.mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix (1999)/1080p.mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix (1999)/1080p/movie.mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix (1999)/Director's Cut.mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix/movie.mkv", "The Matrix", 0, 0, 0),
        ("The Matrix/title_t00.mkv", "The Matrix", 0, 0, 0),
        ("The Matrix/00001.mkv", "The Matrix", 0, 0, 0),
        ("The Matrix (1999)/The Matrix.mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix (1999)/The Matrix (1999) - 2160p.mkv", "The Matrix", 1999, 0, 0),
        // A folder that doesn't.
        ("Action/The Matrix.mkv", "The Matrix", 0, 0, 0),
        ("The Matrix Collection/The Matrix Reloaded (2003).mkv", "The Matrix Reloaded", 2003, 0, 0),
        ("The Matrix Trilogy (1999)/The Matrix Reloaded.mkv", "The Matrix Reloaded", 0, 0, 0),
        ("The Matrix (1999-2003)/The Matrix Reloaded.mkv", "The Matrix Reloaded", 0, 0, 0),
        ("The Matrix Collection {tmdb-2344}/The Matrix (1999).mkv", "The Matrix", 1999, 0, 0),
        ("Matrix/01 - The Matrix (1999).mkv", "The Matrix", 1999, 0, 0),
        ("Matrix/01. The Matrix.mkv", "The Matrix", 0, 0, 0),
        ("Matrix/2) The Matrix Reloaded (2003).mkv", "The Matrix Reloaded", 2003, 0, 0),
        ("Bond/007 - Goldfinger (1964).mkv", "Goldfinger", 1964, 0, 0),
        ("1999/The Matrix.mkv", "The Matrix", 1999, 0, 0),
        ("2049/The Matrix.mkv", "The Matrix", 0, 0, 0),
        ("Movies 2019/Parasite.mkv", "Parasite", 0, 0, 0),
        ("Kids 2015/Frozen.mkv", "Frozen", 0, 0, 0),
        ("Movies (2019)/Parasite.mkv", "Parasite", 0, 0, 0),
        ("The Matrix 1999/matrix.mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix (1999) [1080p] [BluRay]/The.Matrix.1999.mp4", "The Matrix", 1999, 0, 0),
        ("Movie 43 (2013)/Movie 43.mkv", "Movie 43", 2013, 0, 0),
        ("Shorts/Bao (2018).mkv", "Bao", 2018, 0, 0),
        ("Shorts (2009)/Shorts (2009).mkv", "Shorts", 2009, 0, 0),
        ("Film (1965).mkv", "Film", 1965, 0, 0),
        // IDs.
        ("The Matrix (1999) {tmdb-603}.mkv", "The Matrix", 1999, 0, 603),
        ("The Matrix (1999) [tmdbid=603].mkv", "The Matrix", 1999, 0, 603),
        ("The Matrix (1999) [tmdbid-603]/The Matrix (1999).mkv", "The Matrix", 1999, 0, 603),
        ("The Matrix (1999) {tmdb-603}/matrix.mkv", "The Matrix", 1999, 0, 603),
        ("The Matrix {tmdb-603}.mkv", "The Matrix", 0, 0, 603),
        ("The.Matrix.1999.{tmdb-603}.1080p.mkv", "The Matrix", 1999, 0, 603),
        ("The Matrix (1999) {imdb-tt0133093}.mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix (1999) [imdbid-tt0133093] [tmdb-603].mkv", "The Matrix", 1999, 0, 603),
        ("The Matrix (1999) [tt0133093].mkv", "The Matrix", 1999, 0, 0),
        ("The Matrix (1999) {tmdb-0}.mkv", "The Matrix", 1999, 0, 0),
        // Parts.
        ("Das Boot (1981) CD1.avi", "Das Boot", 1981, 1, 0),
        ("Das Boot (1981) - cd2.avi", "Das Boot", 1981, 2, 0),
        ("Das.Boot.1981.CD2.DVDRip.avi", "Das Boot", 1981, 2, 0),
        ("Das Boot CD 1.avi", "Das Boot", 0, 1, 0),
        ("Das Boot (1981) (Disc 2).avi", "Das Boot", 1981, 2, 0),
        ("Das Boot (1981)/CD1/movie.avi", "Das Boot", 1981, 1, 0),
        ("Das Boot (1981)/Disc 2/Das Boot.avi", "Das Boot", 1981, 2, 0),
        ("Das Boot (1981) - part1.mkv", "Das Boot", 1981, 1, 0),
        ("Das Boot (1981) pt 2.mkv", "Das Boot", 1981, 2, 0),
        ("Das Boot-part2.mkv", "Das Boot", 0, 2, 0),
        ("Das Boot (1981) (1 of 2).mkv", "Das Boot", 1981, 1, 0),
        ("Das Boot Part 1 of 2.avi", "Das Boot", 0, 1, 0),
        ("Das Boot 2of2.avi", "Das Boot", 0, 2, 0),
        ("Dune Part Two (2024).mkv", "Dune Part Two", 2024, 0, 0),
        ("Deathly Hallows Part 1 (2010).mkv", "Deathly Hallows Part 1", 2010, 0, 0),
        ("Deathly.Hallows.Part1.2010.1080p.mkv", "Deathly Hallows Part 1", 2010, 0, 0),
        ("Das Boot 1981 DVD9.mkv", "Das Boot", 1981, 0, 0),
        // Words that mean something else elsewhere.
        ("The Interview (2014).mkv", "The Interview", 2014, 0, 0),
        ("The-Big-Short.mkv", "The Big Short", 0, 0, 0),
        ("The Big Short.mkv", "The Big Short", 0, 0, 0),
        // Words that also end the names of extras, and who released a film can be called like that.
        ("The.Big-Short.mkv", "The Big-Short", 0, 0, 0),
        ("The Big Short (2015)/The.Big-Short.mkv", "The Big Short", 2015, 0, 0),
        ("Heat.1995.1080p.BluRay.x264-OTHER.mkv", "Heat", 1995, 0, 0),
        ("Alien.1979.720p.WEB.h264-SCENE.mkv", "Alien", 1979, 0, 0),
        ("Dune.1984.1080p.x265-SHORT/Dune.1984.1080p.x265-SHORT.mkv", "Dune", 1984, 0, 0),
        ("Free Sample.mkv", "Free Sample", 0, 0, 0),
        ("Films/Free.Sample.mkv", "Free Sample", 0, 0, 0),
        ("The Trailer.mkv", "The Trailer", 0, 0, 0),
        ("The Trailer (2010)/The Trailer.mkv", "The Trailer", 2010, 0, 0),
        ("Sample.People.2000.1080p.mkv", "Sample People", 2000, 0, 0),
        ("Sample People (2000)/Sample.People.2000.1080p.mkv", "Sample People", 2000, 0, 0),
        ("Trailer Park Boys The Movie (2006).mkv", "Trailer Park Boys The Movie", 2006, 0, 0),
        ("The Others (2001)/The Others (2001).mkv", "The Others", 2001, 0, 0),
        ("Free Sample (2012).mkv", "Free Sample", 2012, 0, 0),
        // Nothing to go by.
        ("1080p.mkv", "1080p", 0, 0, 0),
        ("movie.mkv", "movie", 0, 0, 0),
        ("Unrated.mkv", "Unrated", 0, 0, 0),
        ("....mkv", "...", 0, 0, 0),
        ("???.mkv", "???", 0, 0, 0),
        ("asdf_qwer-12.mkv", "asdf qwer-12", 0, 0, 0),
    ];

    #[test]
    fn films_have_the_names_that_people_gave_them() {
        let mut wrong = Vec::new();
        for &(path, name, year, part, id) in NAMES {
            let expected = Name {
                name: name.to_owned(),
                year: (year > 0).then_some(year),
                part: (part > 0).then_some(part),
                tmdb_id: (id > 0).then_some(id),
            };
            let found = one(path);
            if found.as_ref() != Some(&expected) {
                wrong.push(format!(
                    "{path}\n    is       {found:?}\n    expected {expected:?}"
                ));
            }
        }
        assert!(NAMES.len() >= 150);
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    #[test]
    fn what_comes_with_a_film_is_none() {
        for path in [
            "The Matrix (1999)/Trailers/one.mkv",
            "The Matrix (1999)/trailer.mkv",
            "The Matrix (1999)/The Matrix (1999)-trailer.mkv",
            "The Matrix (1999)/The Matrix (1999) - Trailer.mkv",
            "The Matrix (1999)/The Matrix (1999)-trailer2.mkv",
            "The.Matrix.1999.trailer.mkv",
            "The.Matrix.1999.1080p/Sample/sample.mkv",
            "The.Matrix.1999.1080p/the.matrix.1999.1080p-sample.mkv",
            "The.Matrix.1999.1080p/sample-the.matrix.mkv",
            "The Matrix (1999)/Extras/Making of.mkv",
            "The Matrix (1999)/extras/deep/Making of.mkv",
            "The Matrix (1999)/Featurettes/Making of.mkv",
            "The Matrix (1999)/Behind The Scenes/Making of.mkv",
            "The Matrix (1999)/behind.the.scenes/Making of.mkv",
            "The Matrix (1999)/Deleted Scenes/1.mkv",
            "The Matrix (1999)/Interviews/1.mkv",
            "The Matrix (1999)/Scenes/1.mkv",
            "The Matrix (1999)/Shorts/1.mkv",
            "The Matrix (1999)/Other/1.mkv",
            "The Matrix (1999)/Making of-featurette.mkv",
            "The Matrix (1999)/Making of-behindthescenes.mkv",
            "The Matrix (1999)/Lobby (1999)-deleted.mkv",
            "The Matrix (1999)/The cast (1999)-interview.mkv",
            "The Matrix (1999)/The lobby (1999)-scene.mkv",
            "The Matrix (1999)/A cartoon (1999)-short.mkv",
            "The Matrix (1999)/Something (1999)-other.mkv",
            "The Matrix (1999)/The lobby-scene.mkv",
            "The Matrix (1999)/The Matrix trailer.mkv",
            "The.Matrix.1999.1080p/sample.the.matrix.mkv",
            "The Matrix-trailer.mkv",
            "The.Matrix.1080p.trailer.mkv",
            "The Matrix (1999)-short.mkv",
            "sample.mkv",
        ] {
            assert_eq!(one(path), None, "{path}");
        }
    }

    /// The others in a folder tell whether it is the folder of one film.
    #[test]
    fn files_together_say_more_than_each_alone() {
        #[rustfmt::skip]
        let together: &[(&[&str], &[&str])] = &[
            // All of them one film.
            (&["The Matrix (1999)/The Matrix (1999) - 1080p.mkv", "The Matrix (1999)/The Matrix (1999) - 2160p.mkv",
               "The Matrix (1999)/matrix.720p.avi", "The Matrix (1999)/4K.mkv"],
             &["The Matrix 1999"; 4]),
            // A folder with a year in it and different films.
            (&["Best (1999)/The Matrix.mkv", "Best (1999)/Fight Club.mkv"], &["The Matrix", "Fight Club"]),
            // Beside the film something that nobody named after it.
            (&["The Matrix (1999)/The Matrix.mkv", "The Matrix (1999)/Making of.mkv"], &["The Matrix 1999", "Making of"]),
            // A trailer doesn't count.
            (&["The Matrix (1999)/mtrx.mkv", "The Matrix (1999)/mtrx-trailer.mkv"], &["The Matrix 1999", "-"]),
            // All films in one folder.
            (&["The Matrix (1999).mkv", "Alien.1979.1080p.mkv", "Heat.mkv"], &["The Matrix 1999", "Alien 1979", "Heat"]),
            (&["The Matrix (1999)/CD1/a.avi", "The Matrix (1999)/CD2/a.avi"], &["The Matrix 1999 #1", "The Matrix 1999 #2"]),
            (&["The Matrix (1999)/matrix-cd1.avi", "The Matrix (1999)/matrix-cd2.avi"], &["The Matrix 1999 #1", "The Matrix 1999 #2"]),
        ];
        for (paths, expected) in together {
            let paths: Vec<&Path> = paths.iter().map(Path::new).collect();
            let show = |name: Option<Name>| {
                let Some(Name {
                    name, year, part, ..
                }) = name
                else {
                    return "-".to_owned();
                };
                let year = year.map_or_else(String::new, |year| format!(" {year}"));
                name + &year + &part.map_or_else(String::new, |part| format!(" #{part}"))
            };
            let found: Vec<String> = read(&paths, 2026).into_iter().map(show).collect();
            assert_eq!(found, *expected);
        }
    }

    proptest! {
        /// Out of pieces that mean something, and anything else.
        #[test]
        fn any_name_gives_one_that_can_be_shown(
            pieces in prop::collection::vec(prop_oneof![
                prop::sample::select(vec![
                    "(", ")", "[", "]", "{", "}", ".", "-", " ", "_", "/", "1999", "2049", "1080p", "The", ", The",
                    "cd1", "part2", "tmdb-603", "{tmdb-", "aka", "Final Cut", "Director\u{2019}s", "[REC]", "sample",
                    "trailer", "ß", "İ", "\u{301}", "千", "www.", "99999999999999999999", "1 of 2", "of", "01. ",
                ]).prop_map(str::to_owned),
                any::<String>(),
            ], 1..12),
            more in any::<Vec<u8>>(),
        ) {
            let random = String::from_utf8_lossy(&more).into_owned();
            let path = pieces.concat() + ".mkv";
            let (paths, files) = ([Path::new(&path)], [Path::new(&random), Path::new(&path)]);
            let videos: Vec<_> = paths.into_iter().zip(read(&paths, 2026)).collect();
            for (_, beside) in subtitles(&files, &videos, 2026) {
                prop_assert!(beside.title.is_none_or(|title| !title.is_empty()));
            }
            for name in read(&[Path::new(&path), Path::new(&random)], 2026).into_iter().flatten() {
                prop_assert!(!name.name.trim().is_empty());
                prop_assert_eq!(name.name.trim(), &name.name);
                prop_assert!(!name.name.contains(char::is_control));
                prop_assert!(name.part.is_none_or(|part| (1..=99).contains(&part)));
                prop_assert!(name.year.is_none_or(|year| (FIRST_YEAR..=2027).contains(&year)));
                prop_assert!(name.tmdb_id.is_none_or(|id| id > 0));
            }
        }
    }
}
