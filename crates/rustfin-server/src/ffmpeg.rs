//! FFmpeg and ffprobe: finding good ones at the start, and the one way to start either with a film.

use std::{
    env,
    fs::File,
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use data_encoding::HEXLOWER;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::{process::Command, time::timeout};
use utoipa::ToSchema;

use crate::{decide::is_hdr, probe::Video, settings::Settings};

/// `libavutil` of FFmpeg 7.1. Every build says this number, also those between two versions.
const OLDEST: (u32, u32) = (59, 39);
/// What not every build has, of all that films are converted with.
const FILTERS: [&str; 12] = [
    "apad",
    "aresample",
    "blackframe",
    "bwdif",
    "crop",
    "fps",
    "metadata",
    "scale",
    "thumbnail",
    "tonemap",
    "tpad",
    "zscale",
];
const ENCODERS: [&str; 4] = ["aac", "ass", "libx264", "mjpeg"];
const LONGEST_LOOK: Duration = Duration::from_secs(30);
const STACK: u64 = 2 * 1024 * 1024;
const LOOK_MEMORY: u64 = 256 * 1024 * 1024;

/// The film, as each program gets it. What was opened, wherever its path leads by now.
const FILM: &str = "file:/proc/self/fd/0";
/// The kinds of file that films come in. None of them reads another file: `mov` could, and only does when it is
/// told to. All others are refused, because a "film" can be a playlist that names any file on this machine.
const FORMATS: &str = "asf,avi,dv,flv,matroska,mov,mpeg,mpegts,mxf,ogg,rm,wtv";
/// And those of subtitles beside a film, which are text and name no other file. Never for a film: a text file is none.
const SUBTITLES: &str = "ass,srt,webvtt";

/// Why this machine has no good FFmpeg.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = FfmpegProblem)]
pub enum Problem {
    /// There is no `ffmpeg` with an `ffprobe` beside it, or one of them doesn't start.
    NotFound,
    /// One of them is older than version 7.1.
    TooOld,
    /// It was built without something that films are converted with.
    Incomplete,
}

impl Problem {
    /// Says what to do. It goes in the log too.
    pub fn message(self) -> &'static str {
        match self {
            Self::NotFound => {
                "The server finds no FFmpeg that starts, so it can't look into films or convert them. Install FFmpeg 7.1 or newer, with ffprobe in the same folder, or set ffmpeg_path to it. Then restart the server."
            }
            Self::TooOld => {
                "The FFmpeg on this machine is older than version 7.1, so the server can't look into films or convert them. Install a newer one, or set ffmpeg_path to it. Then restart the server."
            }
            Self::Incomplete => {
                "The FFmpeg on this machine was built without parts that the server needs, such as the filters tonemap and zscale or the encoder libx264. Install a complete build, or set ffmpeg_path to it. Then restart the server."
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Program {
    Ffmpeg,
    Ffprobe,
}

/// What was found at the start. It stays the same until the next one.
pub struct Ffmpeg {
    found: Result<Programs, Problem>,
}

struct Programs {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    id: String,
}

impl Ffmpeg {
    /// The one that the setting names, or else the first in `PATH`.
    pub async fn find(settings: &Settings) -> Self {
        let in_path = || {
            let folders = env::var_os("PATH")?;
            let mut all = env::split_paths(&folders).map(|folder| folder.join("ffmpeg"));
            all.find(|program| program.is_file())
        };
        let ffmpeg = settings.ffmpeg_path.clone().or_else(in_path);
        let found = match ffmpeg {
            Some(ffmpeg) => check(ffmpeg).await,
            None => Err(Problem::NotFound),
        };
        Self { found }
    }

    #[cfg(test)]
    pub fn none() -> Self {
        Self {
            found: Err(Problem::NotFound),
        }
    }

    /// Whether films can be looked into and converted.
    pub fn is_found(&self) -> bool {
        self.found.is_ok()
    }

    /// Another one for every other build of ffprobe: what one can't read, the next maybe can.
    pub fn id(&self) -> Option<&str> {
        self.found.as_ref().ok().map(|programs| &*programs.id)
    }

    pub fn problem(&self) -> Option<Problem> {
        self.found.as_ref().err().copied()
    }

    /// The one way to start either program with a film, which comes from `titles::open_path`. Add what comes
    /// after the film, such as filters and where the result goes. `before` is what has to come before it, such
    /// as `-ss`. With more than `memory` bytes it fails.
    ///
    /// Both outputs go nowhere unless you say otherwise. Read no more of them than you need, and never log them:
    /// they can have names from inside the film. It ends when what you started is dropped.
    pub fn command(
        &self,
        program: Program,
        film: File,
        memory: u64,
        before: &[&str],
    ) -> Result<Command, Problem> {
        self.start(program, film, FORMATS, memory, before)
    }

    /// The same for `ffmpeg` with a file of subtitles from beside a film, which has to be in UTF-8.
    pub fn read_subtitles(&self, file: File, memory: u64) -> Result<Command, Problem> {
        self.start(Program::Ffmpeg, file, SUBTITLES, memory, &[])
    }

    fn start(
        &self,
        program: Program,
        file: File,
        formats: &str,
        memory: u64,
        before: &[&str],
    ) -> Result<Command, Problem> {
        let programs = self.found.as_ref().map_err(|problem| *problem)?;
        let mut command = match program {
            Program::Ffmpeg => bare(&programs.ffmpeg, memory),
            Program::Ffprobe => bare(&programs.ffprobe, memory),
        };
        if matches!(program, Program::Ffmpeg) {
            // Or it takes the film for keys that someone pressed. ffprobe reads none, and doesn't know this.
            command.arg("-nostdin");
        }
        command
            .args(["-protocol_whitelist", "file", "-format_whitelist", formats])
            .args(before)
            .args(["-i", FILM])
            .stdin(file);
        Ok(command)
    }
}

/// Filters that turn HDR, and other colors that few screens show, into normal ones. Each has a comma behind it.
/// Empty if the film has normal ones. Put them behind the one that makes the picture smaller: this is a lot of work.
pub fn normal_colors(video: &Video) -> String {
    let is_hdr = is_hdr(video);
    if !is_hdr && video.color_primaries.as_deref() != Some("bt2020") {
        return String::new();
    }
    // `zscale` refuses what isn't said, and many files leave some of it out.
    const KNOWN: [&str; 8] = [
        "bt2020",
        "bt2020nc",
        "bt2020c",
        "bt709",
        "smpte2084",
        "arib-std-b67",
        "bt2020-10",
        "bt2020-12",
    ];
    let or = |said: &Option<String>, usual| {
        let known = KNOWN
            .into_iter()
            .find(|known| said.as_deref() == Some(known));
        known.unwrap_or(usual)
    };
    let change = if is_hdr {
        "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,"
    } else {
        "zscale=p=bt709:t=bt709:m=bt709:r=tv,"
    };
    format!(
        "setparams=color_primaries={}:color_trc={}:colorspace={},{change}",
        or(&video.color_primaries, "bt2020"),
        or(&video.color_transfer, "bt2020-10"),
        or(&video.color_space, "bt2020nc"),
    )
}

/// With the limits that every start has.
fn bare(program: &Path, memory: u64) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Ctrl+C in a terminal is for the server, which then ends it in its own time.
        .process_group(0)
        .kill_on_drop(true);
    let limit = move || {
        for (what, most) in [
            // What it really takes. The limit on addresses would also count what is only set aside.
            (libc::RLIMIT_DATA, memory),
            // The stack of each thread counts too, and is 8 MiB otherwise: with many processors no limit fits.
            (libc::RLIMIT_STACK, STACK),
        ] {
            let most = libc::rlimit {
                rlim_cur: most,
                rlim_max: most,
            };
            // SAFETY: `most` is there during the call.
            if unsafe { libc::setrlimit(what, &most) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        // Everything else on this machine goes first. The kernel may refuse, and that is no reason to stop.
        // SAFETY: it only sets a number.
        let _ = unsafe { libc::nice(10) };
        Ok(())
    };
    // SAFETY: between the fork and the start of the program it only makes calls to the kernel.
    unsafe { command.pre_exec(limit) };
    command
}

async fn check(ffmpeg: PathBuf) -> Result<Programs, Problem> {
    let mut programs = Programs {
        ffprobe: ffmpeg.with_file_name("ffprobe"),
        ffmpeg,
        id: String::new(),
    };
    for program in [&programs.ffmpeg, &programs.ffprobe] {
        let said = ask(program, "-version").await?;
        if version(&said).ok_or(Problem::NotFound)? < OLDEST {
            return Err(Problem::TooOld);
        }
        // Also how it was built, and the versions of its libraries. In the end that of ffprobe.
        programs.id = HEXLOWER.encode(&Sha256::digest(&said)[..8]);
    }
    for (list, needed) in [("-filters", &FILTERS[..]), ("-encoders", &ENCODERS)] {
        let said = ask(&programs.ffmpeg, list).await?;
        // Letters that say what it can do, and then its name.
        let has = |name: &&str| {
            let mut names = said
                .lines()
                .filter_map(|line| line.split_whitespace().nth(1));
            names.any(|one| one == *name)
        };
        if !needed.iter().all(has) {
            return Err(Problem::Incomplete);
        }
    }
    Ok(programs)
}

async fn ask(program: &Path, what: &str) -> Result<String, Problem> {
    let mut command = bare(program, LOOK_MEMORY);
    let answer = timeout(LONGEST_LOOK, command.arg(what).output()).await;
    match answer {
        Ok(Ok(output)) if output.status.success() => {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        }
        _ => Err(Problem::NotFound),
    }
}

/// From the line `libavutil      59. 39.100 / 59. 39.100`.
fn version(said: &str) -> Option<(u32, u32)> {
    let line = said.lines().find_map(|line| line.strip_prefix("libavutil"));
    let mut numbers = line?.split('.').map(|number| number.trim().parse().ok());
    Some((numbers.next()??, numbers.next()??))
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt, process::Output};

    use data_encoding::BASE64;
    use tempfile::TempDir;
    use tokio::time::sleep;

    use super::*;
    use crate::{
        settings::Http,
        testing::{self, TestServer, run_ffmpeg},
    };

    const MIB: u64 = 1024 * 1024;

    struct Films {
        ffmpeg: Ffmpeg,
        folder: TempDir,
    }

    impl Films {
        /// With `film.mp4`, whose index is at its end, and the same in `film.mkv`. 40 seconds, and every 2 seconds
        /// a place to jump to.
        async fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let mut settings = testing::settings(folder.path(), &Http::default());
            settings.ffmpeg_path = Some(testing::ffmpeg());
            let films = Self {
                ffmpeg: Ffmpeg::find(&settings).await,
                folder,
            };
            assert_eq!(films.ffmpeg.problem(), None);
            let (mp4, mkv) = (films.path("film.mp4"), films.path("film.mkv"));
            #[rustfmt::skip]
            run_ffmpeg(&[
                "-f", "lavfi", "-i", "testsrc2=s=640x360:r=24:d=40", "-f", "lavfi", "-i", "sine=d=40",
                "-c:v", "libx264", "-preset", "ultrafast", "-g", "48", "-c:a", "aac", &mp4,
            ]);
            // As a player would show it, so that a title in the file is where the tests can change it.
            let title = format!("title={}", films.path("other.mp4"));
            run_ffmpeg(&["-i", &mp4, "-c", "copy", "-metadata", &title, &mkv]);
            #[rustfmt::skip]
            run_ffmpeg(&[
                "-f", "lavfi", "-i", "smptebars=s=640x360:r=24:d=4", "-c:v", "libx264", "-preset",
                "ultrafast", &films.path("other.mp4"),
            ]);
            films
        }

        fn path(&self, name: &str) -> String {
            self.folder.path().join(name).to_str().unwrap().to_owned()
        }

        fn open(&self, name: &str) -> File {
            File::open(self.path(name)).unwrap()
        }

        fn command(&self, program: Program, name: &str, before: &[&str]) -> Command {
            let command = self
                .ffmpeg
                .command(program, self.open(name), 512 * MIB, before);
            command.unwrap()
        }

        /// What ffprobe finds, and every file that it opened for that.
        async fn probe(&self, name: &str, before: &[&str]) -> (bool, Vec<String>) {
            let mut command = self.command(Program::Ffprobe, name, before);
            // `-show_packets`: a file that is only named is opened when something is read from it.
            command.args(["-v", "debug", "-show_streams", "-show_packets"]);
            let Output { status, stderr, .. } = command.output().await.unwrap();
            let said = String::from_utf8_lossy(&stderr);
            let opened = said.split("Opening '").skip(1);
            let opened = opened.map(|rest| rest.split_once("' for").unwrap().0.to_owned());
            (status.success(), opened.collect())
        }
    }

    /// The picture at a place, as a number.
    async fn picture(command: &mut Command) -> String {
        command.args(["-map", "0:v", "-frames:v", "1", "-f", "framemd5", "-"]);
        let output = command.output().await.unwrap();
        let said = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        said.rsplit(' ').next().unwrap().trim().to_owned()
    }

    #[tokio::test]
    async fn a_jump_lands_on_the_right_picture_also_after_the_file_was_replaced() {
        let films = Films::new().await;
        for name in ["film.mp4", "film.mkv"] {
            let mut seen = Vec::new();
            for (from, frame) in [("0", 0), ("13.25", 318), ("39", 936)] {
                // Without a jump: counting pictures from the start.
                let mut slow = films.command(Program::Ffmpeg, name, &[]);
                slow.args(["-vf", &format!("select=eq(n\\,{frame})")]);
                let expected = picture(&mut slow).await;
                let mut jump = films.command(Program::Ffmpeg, name, &["-ss", from]);
                assert_eq!(picture(&mut jump).await, expected, "{name} {from}");
                seen.push(expected);
            }
            assert!(seen[0] != seen[1] && seen[1] != seen[2]);

            // Opened, and then someone puts another film there, or a link.
            let mut jump = films.command(Program::Ffmpeg, name, &["-ss", "13.25"]);
            fs::remove_file(films.path(name)).unwrap();
            std::os::unix::fs::symlink(films.path("other.mp4"), films.path(name)).unwrap();
            assert_eq!(picture(&mut jump).await, seen[1], "{name}");
        }
    }

    /// Puts an entry that names `other` in the place of what says "the film is in this file". The index has to be
    /// at the end, so that nothing else moves.
    fn name_another(mp4: &[u8], other: &str) -> Vec<u8> {
        let mut made = Vec::new();
        let mut rest = mp4;
        while !rest.is_empty() {
            let size = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            let (part, after) = rest.split_at(size);
            rest = after;
            let inside = match &part[4..8] {
                b"moov" | b"trak" | b"mdia" | b"minf" | b"dinf" => name_another(&part[8..], other),
                b"dref" => {
                    // An "alias" of old Macs, with the full path as text of kind 2.
                    let mut entry = [b"alis".as_slice(), &[0; 154]].concat();
                    let mut text = other.as_bytes().to_vec();
                    text.resize(text.len().next_multiple_of(2), 0);
                    entry.extend([0, 2, 0, text.len() as u8]);
                    entry.extend(text);
                    entry.extend([0xff, 0xff, 0, 0]);
                    let size = (entry.len() as u32 + 4).to_be_bytes();
                    [&[0, 0, 0, 0, 0, 0, 0, 1], &size[..], &entry].concat()
                }
                _ => {
                    made.extend(part);
                    continue;
                }
            };
            made.extend((inside.len() as u32 + 8).to_be_bytes());
            made.extend(&part[4..8]);
            made.extend(inside);
        }
        made
    }

    #[tokio::test]
    async fn a_film_that_names_another_file_opens_only_itself() {
        let films = Films::new().await;
        let other = films.path("other.mp4");
        let write = |name: &str, what: &[u8]| fs::write(films.path(name), what).unwrap();
        let mp4 = fs::read(films.path("film.mp4")).unwrap();
        write("names.mp4", &name_another(&mp4, &other));
        // Its title becomes the name of the file that comes next.
        let mut mkv = fs::read(films.path("film.mkv")).unwrap();
        let title = [&[0x7b, 0xa9, 0x80 | other.len() as u8], other.as_bytes()].concat();
        let at = mkv.windows(title.len()).position(|part| part == title);
        let next = [0x3e, 0x83, 0xbb, 0x80 | (other.len() as u8 - 1)];
        mkv[at.unwrap()..][..4].copy_from_slice(&next);
        write("names.mkv", &mkv);
        for name in ["film.mp4", "film.mkv", "names.mp4", "names.mkv"] {
            let opened = films.probe(name, &[]).await;
            assert_eq!(opened, (true, vec![FILM.to_owned()]), "{name}");
        }
        // The MP4 is what it should be: with these it does open the other file.
        let follow = ["-enable_drefs", "1", "-use_absolute_path", "1"];
        let (_, opened) = films.probe("names.mp4", &follow).await;
        assert!(opened.contains(&other), "{opened:?}");

        let hls =
            format!("#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\nfile:{other}\n#EXT-X-ENDLIST\n");
        let mpd = format!(
            r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT4S"
                profiles="urn:mpeg:dash:profile:isoff-main:2011"><Period><AdaptationSet contentType="video">
                <Representation id="0" bandwidth="1"><BaseURL>file:{other}</BaseURL></Representation>
                </AdaptationSet></Period></MPD>"#
        );
        let list = format!("ffconcat version 1.0\nfile 'file:{other}'\n");
        for (name, what, kind) in [
            ("hls.mp4", &hls, "hls"),
            ("dash.mp4", &mpd, "dash"),
            ("list.mp4", &list, "concat"),
        ] {
            write(name, what.as_bytes());
            // Also when someone says what it is.
            for before in [&[][..], &["-f", kind]] {
                assert_eq!(
                    films.probe(name, before).await,
                    (false, vec![FILM.to_owned()]),
                    "{kind}"
                );
            }
        }
        // Without the list of formats this one does open the other file, by its content alone.
        let (_, opened) = films
            .probe("dash.mp4", &["-format_whitelist", "dash,mov"])
            .await;
        assert!(
            opened.iter().any(|path| path.ends_with(&other)),
            "{opened:?}"
        );
    }

    /// Nothing but files, also if a format that names something else gets in.
    #[tokio::test]
    async fn only_files_are_opened() {
        let films = Films::new().await;
        let ts = films.path("part.ts");
        run_ffmpeg(&["-i", &films.path("other.mp4"), "-c", "copy", &ts]);
        let part = BASE64.encode(&fs::read(ts).unwrap());
        let list = format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\ndata:video/mp2t;base64,{part}\n#EXT-X-ENDLIST\n"
        );
        fs::write(films.path("list.mp4"), list).unwrap();
        let hls = [
            "-format_whitelist",
            "hls,mpegts",
            "-f",
            "hls",
            "-extension_picky",
            "0",
            "-allowed_segment_extensions",
            "ALL",
            "-allowed_extensions",
            "ALL",
        ];
        assert!(!films.probe("list.mp4", &hls).await.0);
        let all = [&hls[..], &["-protocol_whitelist", "file,data"]].concat();
        assert!(films.probe("list.mp4", &all).await.0);
    }

    #[tokio::test]
    async fn it_runs_with_little_and_ends_when_it_is_dropped() {
        let films = Films::new().await;
        // So slow that it would go on for an hour.
        let mut command = films.command(Program::Ffmpeg, "film.mp4", &["-readrate", "0.01"]);
        let running = command.args(["-f", "null", "-"]).spawn().unwrap();
        let id = running.id().unwrap();
        let read = |what: &str| fs::read_to_string(format!("/proc/{id}/{what}")).unwrap();
        assert_eq!(read("environ"), "");
        let numbers = |of: &str| -> Vec<i64> {
            let stat = fs::read_to_string(format!("/proc/{of}/stat")).unwrap();
            // After its name, which can have spaces.
            let rest = stat.rsplit_once(") ").unwrap().1.split_whitespace().skip(1);
            rest.map(|number| number.parse().unwrap_or(0)).collect()
        };
        let (its, ours) = (numbers(&id.to_string()), numbers("self"));
        assert_eq!(its[1], i64::from(id), "a process group of its own");
        assert_eq!(its[15], (ours[15] + 10).min(19), "how far back it stands");
        drop(running);
        // A test that hangs here has failed.
        while Path::new(&format!("/proc/{id}")).exists() {
            sleep(Duration::from_millis(5)).await;
        }

        // The same with enough memory, and with too little for one picture.
        for (memory, works) in [(1024 * MIB, true), (16 * MIB, false)] {
            let film = films.open("film.mp4");
            let command = films
                .ffmpeg
                .command(Program::Ffmpeg, film, memory, &["-threads", "1"]);
            let mut command = command.unwrap();
            command.args(["-frames:v", "1", "-vf", "scale=3840:-2", "-f", "null", "-"]);
            assert_eq!(command.status().await.unwrap().success(), works, "{memory}");
        }
    }

    /// FFmpeg looks for a key with each line about how far it is, and would find these in the film: `q` ends it.
    #[tokio::test]
    async fn a_film_is_not_taken_for_keys() {
        let films = Films::new().await;
        #[rustfmt::skip]
        run_ffmpeg(&[
            "-i", &films.path("film.mp4"), "-c", "copy", "-t", "3", "-brand", "qqqq", &films.path("keys.mp4"),
        ]);
        let mut command = films.command(
            Program::Ffmpeg,
            "keys.mp4",
            &["-re", "-stats_period", "0.05"],
        );
        command.args(["-map", "0:v", "-f", "framemd5", "-"]);
        let said = command.output().await.unwrap().stdout;
        let said = String::from_utf8(said).unwrap();
        let pictures = said.lines().filter(|line| !line.starts_with('#'));
        assert_eq!(pictures.count(), 72);
    }

    #[tokio::test]
    async fn an_old_or_incomplete_one_is_a_problem_and_a_good_one_is_not() {
        let server = TestServer::with_ffmpeg().await;
        let admin = server.admin().await;
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);

        let folder = tempfile::tempdir().unwrap();
        let mut settings = testing::settings(folder.path(), &Http::default());
        settings.ffmpeg_path = Some(folder.path().join("ffmpeg"));
        let good = testing::ffmpeg();
        let write = |name: &str, script: &str| {
            let file = folder.path().join(name);
            fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
        };
        let good = good.display();
        let ffmpeg = format!("exec {good} \"$@\"");
        let ffprobe = format!(
            "exec {} \"$@\"",
            testing::ffmpeg().with_file_name("ffprobe").display()
        );
        let says = |version: &str| {
            format!("echo 'ffmpeg version x'; echo 'libavutil      {version} / {version}'")
        };
        let without = |name: &str| {
            format!(
                "exec 3>&1; {good} \"$@\" | while read -r line; do case \"$line\" in *' {name} '*) ;; *) echo \"$line\" ;; esac; done"
            )
        };
        for (ffmpeg, ffprobe, expected) in [
            (None, None, Some(Problem::NotFound)),
            (Some(&ffmpeg), None, Some(Problem::NotFound)),
            (
                Some(&"exit 1".to_owned()),
                Some(&ffprobe),
                Some(Problem::NotFound),
            ),
            (
                Some(&says("59.  8.100")),
                Some(&ffprobe),
                Some(Problem::TooOld),
            ),
            (
                Some(&says("58. 60.100")),
                Some(&ffprobe),
                Some(Problem::TooOld),
            ),
            (
                Some(&ffmpeg),
                Some(&says("58. 29.100")),
                Some(Problem::TooOld),
            ),
            (
                Some(&without("zscale")),
                Some(&ffprobe),
                Some(Problem::Incomplete),
            ),
            (
                Some(&without("libx264")),
                Some(&ffprobe),
                Some(Problem::Incomplete),
            ),
            (Some(&ffmpeg), Some(&ffprobe), None),
        ] {
            for (name, script) in [("ffmpeg", ffmpeg), ("ffprobe", ffprobe)] {
                let _ = fs::remove_file(folder.path().join(name));
                if let Some(script) = script {
                    write(name, script);
                }
            }
            let found = Ffmpeg::find(&settings).await;
            assert_eq!(found.problem(), expected, "{ffmpeg:?} {ffprobe:?}");
        }
        assert_eq!(
            version("libavutil      59. 39.100 / 59. 39.100"),
            Some(OLDEST)
        );
    }

    /// A name with a mistake in it would only mean that such films don't play.
    #[tokio::test]
    async fn every_format_is_one_that_ffmpeg_knows() {
        let known = ask(&testing::ffmpeg(), "-demuxers").await.unwrap();
        let known = known
            .lines()
            .filter_map(|line| line.split_whitespace().nth(1));
        let known: Vec<&str> = known.flat_map(|names| names.split(',')).collect();
        for format in FORMATS.split(',').chain(SUBTITLES.split(',')) {
            assert!(known.contains(&format), "{format}");
        }
    }
}
