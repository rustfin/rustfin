//! Which sound and which subtitles a film starts with, when nobody asked for one.

use sqlx::{SqliteConnection, types};

use crate::{
    languages,
    probe::{Audio, Tracks},
    subtitles::Subtitle,
};

/// The settings in which an app keeps the language that someone picked last (`account_settings.rs`). The description
/// of `startPlayback` names them.
pub const SOUND_LANGUAGE: &str = "playback.sound_language";
pub const SUBTITLE_LANGUAGE: &str = "playback.subtitle_language";

/// The language that a person has in this setting. None: there is none, or it isn't a language.
pub async fn language(
    db: &mut SqliteConnection,
    person: &str,
    setting: &str,
) -> sqlx::Result<Option<String>> {
    let value: Option<types::Json<serde_json::Value>> =
        sqlx::query_scalar("SELECT value FROM account_settings WHERE account_id = ? AND name = ?")
            .bind(person)
            .bind(setting)
            .fetch_optional(db)
            .await?;
    Ok(value.and_then(|value| languages::read(value.as_str()?)))
}

/// The sound for someone who wants to hear this language. A commentary, or a description for people who can't see, only
/// when there is nothing else.
pub fn sound<'a>(tracks: &'a Tracks, wanted: Option<&str>) -> Option<&'a Audio> {
    // The smallest is the best, and the first of those.
    tracks.audio.iter().min_by_key(|sound| {
        let fits = wanted.filter(|_| !sound.is_extra());
        let fits = fits.and_then(|wanted| languages::fit(sound.language().as_deref(), wanted));
        (sound.is_extra(), fits.unwrap_or(u8::MAX), !sound.is_default)
    })
}

/// The subtitles to show by themselves. `wanted`: the language of the person's subtitles, none when they are off.
/// `heard`: that of the sound.
pub fn subtitle<'a>(
    all: &'a [Subtitle],
    wanted: Option<&str>,
    heard: Option<&str>,
) -> Option<&'a Subtitle> {
    let best = |language: Option<&str>, is_forced| {
        let right = all.iter().filter(move |is| is.is_forced == is_forced);
        let fitting = right.filter_map(|is| {
            let fits = languages::fit(is.language.as_deref(), language?)?;
            Some(((fits, is.is_for_deaf), is))
        });
        fitting.min_by_key(|(order, _)| *order).map(|(_, is)| is)
    };
    best(wanted, false).or_else(|| best(heard, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each is its language, and then words for what else it is.
    fn words(text: &str) -> (Option<String>, impl Fn(&str) -> bool) {
        let (language, rest) = text.split_once(' ').unwrap_or((text, ""));
        let language = Some(language.to_owned()).filter(|is| is != "?");
        (language, move |word: &str| rest.contains(word))
    }

    #[test]
    fn the_sound_is_in_the_persons_language_and_no_commentary() {
        for (sounds, wanted, expected) in [
            (vec![], Some("en"), None),
            (vec!["eng"], None, Some(0)),
            (vec!["eng", "ger"], None, Some(0)),
            (vec!["eng", "ger default"], None, Some(1)),
            (vec!["eng", "ger default"], Some("en"), Some(0)),
            (vec!["eng default", "ger", "ger"], Some("de"), Some(1)),
            (vec!["eng", "ger", "ger default"], Some("de"), Some(2)),
            (vec!["eng", "ger default"], Some("fr"), Some(1)),
            (vec!["? default", "ger"], Some("en"), Some(0)),
            // The same country first, and then the same language.
            (vec!["eng default", "por", "pt-BR"], Some("pt-BR"), Some(2)),
            (vec!["eng default", "por"], Some("pt-BR"), Some(1)),
            // Never a commentary, whatever else says for it.
            (vec!["eng commentary default", "ger"], Some("en"), Some(1)),
            (vec!["eng commentary", "ger"], None, Some(1)),
            (vec!["eng commentary", "eng"], Some("en"), Some(1)),
            (vec!["eng (AD) default", "eng"], Some("en"), Some(1)),
            (vec!["eng Audio Description", "ger"], Some("en"), Some(1)),
            (vec!["eng Descriptive Audio", "ger"], None, Some(1)),
            // "AD" only as a word.
            (vec!["eng ADR", "eng"], Some("en"), Some(0)),
            // Unless there is nothing else. Then the language doesn't count.
            (
                vec!["eng commentary", "ger commentary default"],
                Some("en"),
                Some(1),
            ),
        ] {
            let audio = sounds.iter().zip(0..).map(|(text, index)| {
                let (language, is) = words(text);
                Audio {
                    index,
                    language,
                    title: text.split_once(' ').map(|(_, title)| title.to_owned()),
                    is_default: is("default"),
                    ..Audio::default()
                }
            });
            let tracks = Tracks {
                audio: audio.collect(),
                ..Tracks::default()
            };
            let picked = sound(&tracks, wanted).map(|sound| sound.index);
            assert_eq!(picked, expected, "{sounds:?} for {wanted:?}");
        }
    }

    #[test]
    fn subtitles_show_when_the_person_wants_them_or_when_they_are_forced() {
        for (subtitles, wanted, heard, expected) in [
            (vec!["en", "de"], None, Some("en"), None),
            (vec!["en", "de"], Some("de"), Some("en"), Some(1)),
            (vec!["en", "de"], Some("fr"), Some("en"), None),
            // A full one before one for the hard of hearing, and that before none.
            (vec!["de deaf", "de"], Some("de"), Some("en"), Some(1)),
            (vec!["en", "de deaf"], Some("de"), Some("en"), Some(1)),
            (vec!["pt", "pt-BR deaf"], Some("pt-BR"), None, Some(1)),
            (vec!["en", "pt"], Some("pt-BR"), None, Some(1)),
            // Never only a forced one of the language they want.
            (vec!["de forced"], Some("de"), Some("en"), None),
            (vec!["de forced", "de"], Some("de"), Some("de"), Some(1)),
            // Forced ones for the sound that is heard.
            (
                vec!["en", "de forced", "en forced"],
                None,
                Some("en"),
                Some(2),
            ),
            (vec!["en forced"], Some("de"), Some("en"), Some(0)),
            (vec!["en forced"], None, Some("de"), None),
            (
                vec!["en deaf forced", "en forced"],
                None,
                Some("en"),
                Some(1),
            ),
            // What nobody knows is no match.
            (vec!["? forced", "?"], None, None, None),
            (vec!["?"], Some("en"), None, None),
        ] {
            let all = subtitles.iter().enumerate().map(|(index, text)| {
                let (language, is) = words(text);
                Subtitle {
                    id: index.to_string(),
                    language,
                    title: None,
                    is_forced: is("forced"),
                    is_for_deaf: is("deaf"),
                }
            });
            let all: Vec<_> = all.collect();
            let picked = subtitle(&all, wanted, heard).map(|is| is.id.clone());
            let expected = expected.map(|index: usize| index.to_string());
            assert_eq!(picked, expected, "{subtitles:?} for {wanted:?}, {heard:?}");
        }
    }
}
