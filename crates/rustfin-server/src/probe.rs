//! What is in a video file.

use serde::{Deserialize, Serialize};

/// What `files.tracks` holds, as JSON. Never remove or rename a field: old rows have it.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Tracks {
    /// The film itself, not a cover picture. None: only sound.
    pub video: Option<Video>,
    /// In the order of the file.
    pub audio: Vec<Audio>,
    pub subtitles: Vec<Subtitles>,
}

/// Names and numbers as ffprobe gives them, except where it says otherwise.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Video {
    /// The number of the stream in the file.
    pub index: u32,
    /// Such as `h264` or `hevc`.
    pub codec: String,
    /// Such as `High` or `Main 10`.
    pub profile: Option<String>,
    /// H.264 level 4.1 is 41. HEVC level 4.1 is 123.
    pub level: Option<i32>,
    pub width: u32,
    pub height: u32,
    /// Such as `yuv420p` or `yuv420p10le`.
    pub pixel_format: Option<String>,
    pub is_interlaced: bool,
    pub frames_per_second: Option<f64>,
    /// How far to turn it clockwise to see it upright: 0, 90, 180 or 270.
    pub rotation: u16,
    /// The shape of one pixel, such as `1:1` or `64:45`.
    pub pixel_shape: Option<String>,
    /// `color_transfer`, such as `bt709`, `smpte2084` or `arib-std-b67`. The last two are HDR.
    pub color_transfer: Option<String>,
    pub color_primaries: Option<String>,
    pub color_space: Option<String>,
    pub dolby_vision_profile: Option<u8>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Audio {
    /// The number of the stream in the file.
    pub index: u32,
    /// Such as `aac`, `mp3`, `ac3` or `dts`.
    pub codec: String,
    pub profile: Option<String>,
    pub channels: u32,
    /// Such as `eng`.
    pub language: Option<String>,
    pub title: Option<String>,
    pub is_default: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Subtitles {
    /// The number of the stream in the file.
    pub index: u32,
    /// Such as `subrip`, `ass` or `hdmv_pgs_subtitle`.
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub is_default: bool,
    pub is_forced: bool,
}
