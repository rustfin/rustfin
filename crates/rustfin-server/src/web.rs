//! The web app: the files built from `web/`, inside the program.

use axum::{
    http::{
        HeaderMap, HeaderName, HeaderValue, StatusCode, Uri,
        header::{
            ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_SECURITY_POLICY,
            CONTENT_TYPE, VARY,
        },
    },
    response::{IntoResponse, Response},
};
use rust_embed::Embed;

use crate::api::ApiError;

const START_PAGE: &str = "index.html";

/// On every file, because each could be opened on its own. SvelteKit writes the rest of the policy
/// into the page, with the hash of its script. Both count, so a rule on scripts here, without that
/// hash, would stop the app.
const HEADERS: [(HeaderName, HeaderValue); 3] = [
    (
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("frame-ancestors 'none'; object-src 'none'"),
    ),
    (
        HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    ),
    (VARY, HeaderValue::from_static("accept-encoding")),
];

/// A debug build reads the folder on every request instead, so it needs no web app to compile.
/// `build.rs` refuses a release build without one.
#[derive(Embed)]
#[folder = "../../web/build"]
#[allow_missing = true]
struct Files;

/// Answers every address that is neither `/v1` nor `/health`. One without a file gets the start
/// page: the app itself knows its pages, and says so when there is none.
pub async fn file(uri: Uri, headers: HeaderMap) -> Response {
    let asked = uri.path().trim_start_matches('/');
    let (path, plain) = match (Files::get(asked), Files::get(START_PAGE)) {
        (Some(file), _) => (asked, file),
        // A page in place of a missing script would only hide what is wrong.
        (None, _) if asked.starts_with("_app/") => return StatusCode::NOT_FOUND.into_response(),
        (None, Some(page)) => (START_PAGE, page),
        (None, None) => {
            let message = "The web app isn't built. Run `bun install` and `bun run build` in web/.";
            return ApiError::new(StatusCode::NOT_FOUND, Some(message)).into_response();
        }
    };
    let packed = [("br", ".br"), ("gzip", ".gz")]
        .into_iter()
        .filter(|(encoding, _)| accepts(&headers, encoding))
        .find_map(|(encoding, ending)| Some((encoding, Files::get(&format!("{path}{ending}"))?)));

    // These files have the hash of their content in their name.
    let cache = if path.starts_with("_app/immutable/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let headers = [
        (CONTENT_TYPE, plain.metadata.mimetype().to_owned()),
        (CACHE_CONTROL, cache.to_owned()),
    ];
    match packed {
        Some((encoding, file)) => {
            (HEADERS, headers, [(CONTENT_ENCODING, encoding)], file.data).into_response()
        }
        None => (HEADERS, headers, plain.data).into_response(),
    }
}

fn accepts(headers: &HeaderMap, encoding: &str) -> bool {
    let values = headers.get_all(ACCEPT_ENCODING).iter();
    let mut items = values
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','));
    items.any(|item| {
        let (name, weight) = item.split_once(';').unwrap_or((item, ""));
        let weight = weight.trim().strip_prefix("q=").unwrap_or("1");
        // Zero means "not this one".
        name.trim().eq_ignore_ascii_case(encoding)
            && weight.parse::<f32>().is_ok_and(|weight| weight > 0.0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // The files themselves are tested from web/e2e, against the running program.
    #[test]
    fn sends_a_packed_file_only_to_who_can_unpack_it() {
        for (value, expected) in [
            ("gzip, deflate, br, zstd", true),
            ("BR;q=0.5", true),
            ("gzip, br;q=0", false),
            ("gzip;q=1.0, br;q=0.0", false),
            ("brotli", false),
            ("", false),
        ] {
            let headers = [(ACCEPT_ENCODING, HeaderValue::from_static(value))];
            let headers = HeaderMap::from_iter(headers);
            assert_eq!(accepts(&headers, "br"), expected, "{value}");
        }
        assert!(!accepts(&HeaderMap::new(), "br"));
    }
}
