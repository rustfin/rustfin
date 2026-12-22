//! Reading the log files back, for admins: the newest lines first.

use std::{
    fs::File,
    io::{self, ErrorKind, Read, Seek, SeekFrom},
    path::Path,
};

use axum::{
    Json,
    extract::{Query, State},
};
use serde::{
    Deserialize, Serialize,
    de::{IntoDeserializer, value::Error as LevelError},
};
use serde_json::{Map, Value};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    api::{App, CommonErrors, ErrorCode, Failure, GuardErrors, QueryErrors},
    logging::{day_file, days, is_day},
    sessions::Admin,
    settings::LogLevel,
};

/// How many lines one answer has at most.
const PAGE: usize = 100;
/// How much is read, and held, at a time. A line longer than this is left out.
const PART: usize = 256 * 1024;
/// After so many parts a page ends as it is, or a search for a rare error could read for minutes.
const PARTS: usize = 40;
/// In characters. The file has the rest.
const LONGEST_TEXT: usize = 2000;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(list))
}

#[derive(Debug, Serialize, ToSchema)]
struct LogLine {
    /// Milliseconds since 1970.
    at: i64,
    level: LogLevel,
    /// The part of the program that wrote it.
    source: String,
    /// The message, and then its details as `name=value`. A very long one is cut.
    text: String,
}

#[derive(Debug, Default, Serialize, ToSchema)]
struct LogPage {
    /// The newest first. Can be fewer than 100, or none, although there is more.
    lines: Vec<LogLine>,
    /// Send it as `before` to get what is older. None: this was the last of it.
    next: Option<String>,
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct Wanted {
    /// The `next` of the page before.
    #[param(pattern = r"^\d{4}-\d{2}-\d{2}\.\d{1,18}$")]
    before: Option<String>,
    /// Only lines this bad or worse.
    level: Option<LogLevel>,
}

/// One line as `logging` writes it.
#[derive(Deserialize)]
struct Written {
    timestamp: String,
    level: String,
    target: String,
    fields: Map<String, Value>,
}

/// None for what is not a whole line of ours: one cut off by a crash, for example.
fn read_line(line: &[u8]) -> Option<LogLine> {
    let written: Written = serde_json::from_slice(line).ok()?;
    let at = OffsetDateTime::parse(&written.timestamp, &Rfc3339).ok()?;
    let level = written.level.to_ascii_lowercase();
    let level: Result<_, LevelError> = LogLevel::deserialize(level.into_deserializer());
    let plain = |value: &Value| value.as_str().map_or(value.to_string(), ToOwned::to_owned);
    let mut text = written.fields.get("message").map_or(String::new(), plain);
    for (name, value) in written.fields.iter().filter(|(name, _)| *name != "message") {
        text += &format!(" {name}={}", plain(value));
    }
    Some(LogLine {
        at: at.unix_timestamp() * 1000 + i64::from(at.millisecond()),
        level: level.ok()?,
        source: cut(&written.target),
        text: cut(&text),
    })
}

pub fn cut(text: &str) -> String {
    match text.char_indices().nth(LONGEST_TEXT) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// The page before a day and a place in that day's file, or the newest one. However large the files
/// are, it holds one part of one and what it answers.
fn page(folder: &Path, worst: LogLevel, before: Option<(&str, u64)>) -> io::Result<LogPage> {
    let mut lines = Vec::new();
    let mut part = vec![0; PART];
    let mut parts = 0;
    // The day only picks one of the files found here, so it can't lead anywhere else.
    for day in days(folder)? {
        if before.is_some_and(|(newest, _)| *day > *newest) {
            continue;
        }
        let mut file = match File::open(day_file(folder, &day)) {
            // An old one, taken away since the folder was read.
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            file => file?,
        };
        let mut end = file.metadata()?.len();
        if let Some((_, place)) = before.filter(|(newest, _)| *newest == day) {
            end = end.min(place);
        }
        while end > 0 {
            if lines.len() == PAGE || parts == PARTS {
                let next = Some(format!("{day}.{end}"));
                return Ok(LogPage { lines, next });
            }
            parts += 1;
            let start = end.saturating_sub(PART as u64);
            let part = &mut part[..(end - start) as usize];
            file.seek(SeekFrom::Start(start))?;
            file.read_exact(part)?;

            let mut left = part.len();
            while left > 0 && lines.len() < PAGE {
                let line_start = part[..left - 1].iter().rposition(|byte| *byte == b'\n');
                if line_start.is_none() && start > 0 {
                    // It starts before this part. The next one ends with it, unless it fills a whole
                    // part: then it is skipped.
                    if left == part.len() {
                        left = 0;
                    }
                    break;
                }
                let line_start = line_start.map_or(0, |end| end + 1);
                let line = read_line(&part[line_start..left]);
                lines.extend(line.filter(|line| line.level <= worst));
                left = line_start;
            }
            end = start + left as u64;
        }
    }
    Ok(LogPage { lines, next: None })
}

/// The server's log of the last days, the newest line first. For admins.
#[utoipa::path(
    get,
    path = "/logs",
    operation_id = "listLogs",
    params(Wanted),
    responses(
        (status = 200, description = "Up to 100 lines", body = LogPage),
        GuardErrors,
        QueryErrors,
        CommonErrors,
    )
)]
async fn list(
    _by: Admin,
    State(app): State<App>,
    Query(wanted): Query<Wanted>,
) -> Result<Json<LogPage>, Failure> {
    let before = match &wanted.before {
        Some(before) => {
            // Exactly the form in the description, which `parse` alone doesn't insist on.
            let is_place =
                |text: &str| text.len() <= 18 && text.bytes().all(|byte| byte.is_ascii_digit());
            let place = before.split_once('.');
            let place = place.filter(|(day, place)| is_day(day) && is_place(place));
            let place = place.and_then(|(day, place)| Some((day.to_owned(), place.parse().ok()?)));
            Some(place.ok_or_else(|| {
                Failure::from(ErrorCode::BadRequest)
                    .message("Send the `next` of the page before as `before`.")
            })?)
        }
        None => None,
    };
    let worst = wanted.level.unwrap_or(LogLevel::Trace);
    let read = tokio::task::spawn_blocking(move || {
        let before = before.as_ref().map(|(day, place)| (day.as_str(), *place));
        page(&app.log_folder, worst, before)
    });
    match read.await {
        Ok(Ok(page)) => Ok(Json(page)),
        Ok(Err(error)) => {
            tracing::error!(%error, "can't read the log files");
            Err(ErrorCode::InternalServerError.into())
        }
        // Its panic is in the log already.
        Err(_) => Err(ErrorCode::InternalServerError.into()),
    }
}

#[cfg(test)]
mod tests {
    use std::{fmt::Write, fs};

    use serde_json::json;

    use super::*;
    use crate::testing::TestServer;

    fn line(level: &str, message: &str) -> String {
        let fields = json!({"message": message, "status": 200});
        let time = "2026-12-20T10:00:00.250000Z";
        json!({"timestamp": time, "level": level, "target": "rustfin::http", "fields": fields})
            .to_string()
            + "\n"
    }

    /// Every page there is, and how many.
    fn all(folder: &Path, worst: LogLevel) -> (Vec<String>, usize) {
        let (mut texts, mut pages) = (Vec::new(), 0);
        let mut next: Option<String> = None;
        loop {
            let before = next.as_deref().map(|next| {
                let (day, place) = next.rsplit_once('.').unwrap();
                (day, place.parse().unwrap())
            });
            let page = page(folder, worst, before).unwrap();
            assert!(page.lines.len() <= PAGE);
            pages += 1;
            texts.extend(page.lines.into_iter().map(|line| line.text));
            next = page.next;
            if next.is_none() {
                return (texts, pages);
            }
        }
    }

    #[test]
    fn reads_every_line_once_over_all_files_whatever_they_hold() {
        let folder = tempfile::tempdir().unwrap();
        let write = |day: &str, text: String| {
            fs::write(day_file(folder.path(), day), text).unwrap();
        };
        let mut expected = Vec::new();
        let mut number = 0;
        for day in ["2026-12-18", "2026-12-19"] {
            let mut text = String::new();
            for n in 0..150 {
                number += 1;
                // Long enough that parts end in the middle of lines.
                let filler = "é".repeat(n * 13);
                text += &line("INFO", &format!("{number} {filler}"));
                expected.push(number);
                match n {
                    20 => text += "not JSON\n\n{}\n",
                    // Longer than a part.
                    40 => text += &line("INFO", &"x".repeat(PART * 2)),
                    // A crash in the middle of a line.
                    60 => text += "{\"timestamp\": \"2026\n",
                    _ => {}
                }
            }
            write(day, text);
        }
        write("2026-12-20", String::new());
        fs::write(folder.path().join("other.log"), line("INFO", "0 not ours")).unwrap();

        let (texts, _) = all(folder.path(), LogLevel::Trace);
        let numbers = texts.iter().map(|text| {
            assert!(text.chars().count() <= LONGEST_TEXT + 1);
            text.split(' ').next().unwrap().parse::<i32>().unwrap()
        });
        expected.reverse();
        assert_eq!(numbers.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn a_page_reads_only_so_much_of_a_huge_file() {
        let folder = tempfile::tempdir().unwrap();
        let mut text = line("ERROR", "the only one");
        let other = line("INFO", &"x".repeat(1000));
        while text.len() < PART * PARTS + PART {
            text += &other;
        }
        fs::write(day_file(folder.path(), "2026-12-20"), text).unwrap();
        let first = page(folder.path(), LogLevel::Error, None).unwrap();
        assert!(first.lines.is_empty() && first.next.is_some());
        let (texts, pages) = all(folder.path(), LogLevel::Error);
        assert_eq!((texts, pages), (vec!["the only one status=200".into()], 2));
    }

    #[tokio::test]
    async fn admins_filter_by_level_and_go_back_page_by_page() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let mut text = String::new();
        for level in ["TRACE", "DEBUG", "INFO", "WARN", "ERROR"].repeat(30) {
            write!(text, "{}", line(level, level)).unwrap();
        }
        fs::write(day_file(&server.app.log_folder, "2026-12-20"), text).unwrap();
        let get = async |query: &str| {
            let what = format!("GET /v1/logs{query}");
            let answer = server.ask(&admin, &what, Value::Null).await;
            (answer.status, answer.body)
        };
        let (_, first) = get("").await;
        let expected = json!({"at": 1_797_760_800_250_i64, "level": "error", "source": "rustfin::http", "text": "ERROR status=200"});
        assert_eq!(first["lines"][0], expected);
        assert_eq!(first["lines"].as_array().unwrap().len(), 100);
        let next = first["next"].as_str().unwrap();
        let (_, second) = get(&format!("?before={next}")).await;
        assert_eq!(second["lines"].as_array().unwrap().len(), 50);
        assert_eq!(second["next"], Value::Null);
        for (level, count) in [("error", 30), ("warn", 60), ("info", 90)] {
            let (_, page) = get(&format!("?level={level}")).await;
            assert_eq!(page["lines"].as_array().unwrap().len(), count, "{level}");
        }
        for wrong in [
            "?before=x",
            "?before=0.5",
            "?before=2026-12-20.x",
            "?before=2026-12-20.%2B5",
            "?before=%2E%2E%2Fsecret.9",
            "?level=bad",
            "?lines=9",
        ] {
            assert_eq!(get(wrong).await.0, 400, "{wrong}");
        }
    }
}
