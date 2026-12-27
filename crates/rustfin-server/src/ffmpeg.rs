//! FFmpeg and ffprobe: whether this machine has good ones.

use crate::settings::Settings;

/// What was found at the start. It stays the same until the next one.
pub struct Ffmpeg {
    is_found: bool,
}

impl Ffmpeg {
    // The part that converts looks for the programs here.
    pub fn find(_settings: &Settings) -> Self {
        Self { is_found: false }
    }

    /// Whether films can be converted.
    pub fn is_found(&self) -> bool {
        self.is_found
    }
}
