//! How a file is played: as it is, or converted, and why.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::probe::Tracks;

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
    /// The form of the picture, such as HEVC or 10-bit color.
    PictureFormat,
    /// The picture is larger than 1080p.
    PictureSize,
    Interlaced,
    /// HDR becomes normal color.
    Hdr,
    /// The picture can't be cut in parts as it is.
    Keyframes,
    /// The form of the sound, such as DTS.
    SoundFormat,
}

/// What the player can take.
// ponytail: one fixed value, until apps test their device and say it.
#[derive(Clone, Copy)]
pub enum Device {
    AnyBrowser,
}

/// How to play a file with these tracks. `container`: as ffprobe names it. No reasons for `AsIs`.
// The part that converts takes the place of what is in here.
pub fn decide(_tracks: &Tracks, _container: &str, device: Device) -> (Way, Vec<Reason>) {
    match device {
        Device::AnyBrowser => (Way::AsIs, Vec::new()),
    }
}
