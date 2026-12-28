//! How a file is played: as it is, or converted, and why.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::probe::{Audio, Tracks, Video};

/// How a file is played. The first is the cheapest.
#[derive(
    Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize, sqlx::Type, ToSchema,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
#[schema(as = PlaybackWay)]
pub enum Way {
    /// The file itself.
    AsIs,
    /// The same picture. The sound is converted if it has to be.
    Sound,
    /// Picture and sound are converted.
    Both,
}

/// Why a file isn't played as it is.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[schema(as = ConversionReason)]
pub struct Reason {
    pub code: ReasonCode,
    /// The same in plain words, in English.
    pub message: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = ConversionReasonCode)]
pub enum ReasonCode {
    /// The kind of file, such as MKV.
    Container,
    /// The form of the picture, such as HEVC or 10-bit color, or that it is stored turned or stretched.
    PictureFormat,
    /// The picture is larger than 1080p.
    PictureSize,
    Interlaced,
    /// HDR becomes normal color.
    Hdr,
    /// The picture can't be cut in parts as it is.
    Keyframes,
    /// The form of the sound, such as DTS, or that some browsers would play another one of the file.
    SoundFormat,
}

/// What the player can take.
// ponytail: one fixed value, until apps test their device and say it.
#[derive(Clone, Copy)]
pub enum Device {
    AnyBrowser,
}

/// How to play a file with these tracks. `sound`: the one of them that is heard. `container`: as ffprobe names it.
/// No reasons for `AsIs`.
///
/// `Sound` also needs a picture that can be cut without converting it, which only its file can tell: see
/// `keyframes.rs`.
pub fn decide(
    tracks: &Tracks,
    sound: Option<&Audio>,
    container: &str,
    device: Device,
) -> (Way, Vec<Reason>) {
    let Device::AnyBrowser = device;
    let mut reasons = tracks.video.as_ref().map_or_else(Vec::new, picture_reasons);
    let has_to_convert_picture = !reasons.is_empty();
    let is_mp4 = container.split(',').any(|name| name == "mp4");
    let first = tracks.audio.first();
    let is_first = sound.map(|sound| sound.index) == first.map(|first| first.index);
    // Then the choice is why.
    let is_picked = !is_first && first.is_some_and(plays);
    // Chromium plays the one that the file prefers, Firefox and WebKit the first.
    let is_everywhere = is_first && sound.is_none_or(|sound| tracks.is_main(sound.index));
    let unplayable = sound.filter(|sound| !plays(sound));
    reasons.extend(unplayable.map(|sound| sound_reason(sound, is_picked)));
    if !is_mp4 {
        reasons.push(ReasonCode::Container.because(format!(
            "Browsers can't open {}.",
            container_name(container)
        )));
    }
    if has_to_convert_picture {
        return (Way::Both, reasons);
    }
    if reasons.is_empty() {
        if is_everywhere {
            return (Way::AsIs, reasons);
        }
        reasons.push(ReasonCode::SoundFormat.because(
            "The file has more than one sound track, and not every browser would play the right one.",
        ));
    }
    // What a player gets then has no place to say these.
    if let Some(video) = &tracks.video
        && (video.rotation != 0 || !has_square_pixels(video))
    {
        reasons.push(ReasonCode::PictureFormat.because(
            "The picture is stored turned or stretched, and only converting it keeps it right.",
        ));
        return (Way::Both, reasons);
    }
    (Way::Sound, reasons)
}

/// Whether every browser plays this sound, in an MP4 and in the parts of a playlist.
pub fn plays(sound: &Audio) -> bool {
    let profile = sound.profile.as_deref();
    match &*sound.codec {
        "aac" => profile.is_none_or(|is| ["LC", "HE-AAC", "HE-AACv2"].contains(&is)),
        "mp3" => true,
        _ => false,
    }
}

pub fn is_hdr(video: &Video) -> bool {
    let transfer = video.color_transfer.as_deref();
    matches!(transfer, Some("smpte2084" | "arib-std-b67"))
}

/// None or nonsense: square.
pub fn has_square_pixels(video: &Video) -> bool {
    let shape = video.pixel_shape.as_deref();
    let shape = shape.and_then(|shape| shape.split_once(':'));
    shape.is_none_or(|(width, height)| width == height || width == "0" || height == "0")
}

impl ReasonCode {
    pub fn because(self, message: impl Into<String>) -> Reason {
        let message = message.into();
        Reason {
            code: self,
            message,
        }
    }
}

/// Why not every browser plays this picture.
fn picture_reasons(video: &Video) -> Vec<Reason> {
    let mut reasons = Vec::new();
    let profile = video.profile.as_deref().unwrap_or("High");
    let pixels = video.pixel_format.as_deref().unwrap_or("yuv420p");
    let is_plain_h264 = ["Constrained Baseline", "Baseline", "Main", "High"].contains(&profile)
        && ["yuv420p", "yuvj420p"].contains(&pixels)
        && video.level.is_none_or(|level| level <= 51);
    if video.codec != "h264" {
        reasons.push(ReasonCode::PictureFormat.because(format!(
            "The picture is {}, which not every browser plays.",
            picture_name(&video.codec)
        )));
    } else if !is_plain_h264 {
        reasons.push(ReasonCode::PictureFormat.because(
            "The picture is a kind of H.264 that not every browser plays, such as one with 10-bit color.",
        ));
    }
    let (long, short) = (video.width.max(video.height), video.width.min(video.height));
    if long > 1920 || short > 1080 {
        reasons.push(
            ReasonCode::PictureSize
                .because("The picture is larger than 1080p, which not every device plays."),
        );
    }
    if video.is_interlaced {
        reasons.push(ReasonCode::Interlaced.because(
            "The picture is interlaced, as on old TVs, and browsers would show it with stripes.",
        ));
    }
    if is_hdr(video) {
        reasons.push(
            ReasonCode::Hdr
                .because("The picture is HDR, and most screens would show its colors wrong."),
        );
    }
    reasons
}

fn sound_reason(sound: &Audio, is_picked: bool) -> Reason {
    let name = match &*sound.codec {
        "aac" => "this kind of AAC",
        "ac3" => "Dolby Digital",
        "eac3" => "Dolby Digital Plus",
        "truehd" => "Dolby TrueHD",
        "dts" => "DTS",
        "flac" => "FLAC",
        "opus" => "Opus",
        "vorbis" => "Vorbis",
        "mp2" => "MP2",
        name if name.starts_with("pcm") => "uncompressed",
        _ => "this kind of",
    };
    ReasonCode::SoundFormat.because(if is_picked {
        format!("Not every browser plays {name} sound, which the picked track has.")
    } else {
        format!("Not every browser plays {name} sound.")
    })
}

fn picture_name(codec: &str) -> &str {
    match codec {
        "hevc" => "HEVC",
        "av1" => "AV1",
        "vp8" => "VP8",
        "vp9" => "VP9",
        "mpeg2video" => "MPEG-2",
        "mpeg4" => "MPEG-4 (such as DivX or Xvid)",
        "vc1" | "wmv3" => "VC-1",
        _ => "in a rare form",
    }
}

fn container_name(container: &str) -> &str {
    match container.split(',').next().unwrap_or_default() {
        "matroska" => "MKV files",
        "avi" => "AVI files",
        "asf" => "WMV files",
        "mpeg" => "MPEG files",
        "mpegts" => "TS files",
        "ogg" => "every OGG file",
        _ => "this kind of file",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Film;

    const MP4: &str = "mov,mp4,m4a,3gp,3g2,mj2";
    const MKV: &str = "matroska,webm";

    fn way(container: &str, change: impl FnOnce(&mut Tracks)) -> (Way, Vec<ReasonCode>) {
        let mut tracks = Film::default().tracks;
        change(&mut tracks);
        let (way, reasons) = decide(&tracks, tracks.sound(), container, Device::AnyBrowser);
        for reason in &reasons {
            assert!(reason.message.ends_with('.'), "{}", reason.message);
        }
        (way, reasons.iter().map(|reason| reason.code).collect())
    }

    #[test]
    fn the_cheapest_way_that_every_browser_plays() {
        use ReasonCode::*;
        use Way::*;
        let video = |change: fn(&mut Video)| {
            move |tracks: &mut Tracks| change(tracks.video.as_mut().unwrap())
        };
        let audio =
            |change: fn(&mut Audio)| move |tracks: &mut Tracks| change(&mut tracks.audio[0]);

        for (container, change, expected) in [
            (MP4, video(|_| ()), (AsIs, vec![])),
            (
                MP4,
                video(|v| v.profile = Some("Main".into())),
                (AsIs, vec![]),
            ),
            (
                MP4,
                video(|v| (v.width, v.height) = (1080, 1920)),
                (AsIs, vec![]),
            ),
            // Browsers follow both in an MP4.
            (MP4, video(|v| v.rotation = 90), (AsIs, vec![])),
            (
                MP4,
                video(|v| v.pixel_shape = Some("64:45".into())),
                (AsIs, vec![]),
            ),
            (MKV, video(|_| ()), (Sound, vec![Container])),
            (
                MKV,
                video(|v| v.pixel_shape = Some("1:1".into())),
                (Sound, vec![Container]),
            ),
            (
                MKV,
                video(|v| v.pixel_shape = Some("0:1".into())),
                (Sound, vec![Container]),
            ),
            (
                MKV,
                video(|v| v.rotation = 90),
                (Both, vec![Container, PictureFormat]),
            ),
            (
                MKV,
                video(|v| v.pixel_shape = Some("64:45".into())),
                (Both, vec![Container, PictureFormat]),
            ),
            (
                MP4,
                video(|v| v.codec = "hevc".into()),
                (Both, vec![PictureFormat]),
            ),
            (
                MKV,
                video(|v| v.codec = "av1".into()),
                (Both, vec![PictureFormat, Container]),
            ),
            (
                MP4,
                video(|v| v.profile = Some("High 10".into())),
                (Both, vec![PictureFormat]),
            ),
            (
                MP4,
                video(|v| v.pixel_format = Some("yuv422p".into())),
                (Both, vec![PictureFormat]),
            ),
            (
                MP4,
                video(|v| v.level = Some(52)),
                (Both, vec![PictureFormat]),
            ),
            (
                MP4,
                video(|v| (v.width, v.height) = (1920, 1440)),
                (Both, vec![PictureSize]),
            ),
            (
                MP4,
                video(|v| (v.width, v.height) = (2560, 1080)),
                (Both, vec![PictureSize]),
            ),
            (
                MP4,
                video(|v| v.is_interlaced = true),
                (Both, vec![Interlaced]),
            ),
            (
                MP4,
                video(|v| v.color_transfer = Some("smpte2084".into())),
                (Both, vec![Hdr]),
            ),
            (
                MP4,
                video(|v| v.color_transfer = Some("arib-std-b67".into())),
                (Both, vec![Hdr]),
            ),
        ] {
            assert_eq!(way(container, change), expected);
        }
        for (container, change, expected) in [
            (MP4, audio(|a| a.codec = "mp3".into()), (AsIs, vec![])),
            (
                MP4,
                audio(|a| a.profile = Some("HE-AAC".into())),
                (AsIs, vec![]),
            ),
            (
                MP4,
                audio(|a| a.profile = Some("xHE-AAC".into())),
                (Sound, vec![SoundFormat]),
            ),
            (
                MP4,
                audio(|a| a.codec = "ac3".into()),
                (Sound, vec![SoundFormat]),
            ),
            (
                MKV,
                audio(|a| a.codec = "dts".into()),
                (Sound, vec![SoundFormat, Container]),
            ),
        ] {
            assert_eq!(way(container, change), expected);
        }
        // As it is only with the one that every browser takes.
        let second = |tracks: &mut Tracks| {
            let another = tracks.audio[0].clone();
            tracks.audio.push(Audio {
                index: 2,
                ..another
            });
        };
        assert_eq!(way(MP4, second), (AsIs, vec![]));
        let chosen = |tracks: &mut Tracks| {
            second(tracks);
            tracks.audio[1].is_default = true;
        };
        assert_eq!(way(MP4, chosen), (Sound, vec![SoundFormat]));
        let mut tracks = Film::default().tracks;
        chosen(&mut tracks);
        let first = decide(&tracks, tracks.numbered(1), MP4, Device::AnyBrowser);
        assert_eq!(first.0, Sound, "Chromium would play the second");
        tracks.audio[0].is_default = true;
        for (sound, expected) in [(1, AsIs), (2, Sound)] {
            let way = decide(&tracks, tracks.numbered(sound), MP4, Device::AnyBrowser);
            assert_eq!(way.0, expected);
        }
        // Someone picks the second, which would have to be converted in any file. Then that is why.
        let mut tracks = Film::default().tracks;
        second(&mut tracks);
        tracks.audio[1].codec = "ac3".into();
        for (first, expected) in [
            (
                "aac",
                "Not every browser plays Dolby Digital sound, which the picked track has.",
            ),
            ("dts", "Not every browser plays Dolby Digital sound."),
        ] {
            tracks.audio[0].codec = first.into();
            let (way, reasons) = decide(&tracks, tracks.numbered(2), MP4, Device::AnyBrowser);
            assert_eq!((way, &*reasons[0].message), (Sound, expected));
        }
        let silent = |tracks: &mut Tracks| tracks.audio.clear();
        assert_eq!(way(MP4, silent), (AsIs, vec![]));
        assert_eq!(way("mpegts", silent), (Sound, vec![Container]));
        let everything = |tracks: &mut Tracks| {
            let video = tracks.video.as_mut().unwrap();
            video.codec = "hevc".into();
            (video.width, video.height) = (3840, 2160);
            video.color_transfer = Some("smpte2084".into());
            tracks.audio[0].codec = "truehd".into();
        };
        let all = vec![PictureFormat, PictureSize, Hdr, SoundFormat, Container];
        assert_eq!(way(MKV, everything), (Both, all));
    }
}
