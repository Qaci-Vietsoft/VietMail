//! Accessibility contracts shared by frontends, the engine and speech adapters.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{ErrorCode, InputField};

/// Playback multiplier in the inclusive range 0.5–2.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeechRate(u64);

impl SpeechRate {
    pub const MIN: f64 = 0.5;
    pub const MAX: f64 = 2.0;

    /// # Errors
    /// `invalid_input { speech_rate }` when the multiplier is outside the supported range.
    pub fn new(rate: f64) -> Result<Self, ErrorCode> {
        if !(Self::MIN..=Self::MAX).contains(&rate) {
            return Err(ErrorCode::InvalidInput { field: InputField::SpeechRate });
        }
        // The valid range contains neither NaN nor signed zero, so storing bits preserves the
        // exact multiplier and gives the command DTO a sound Eq implementation.
        Ok(Self(rate.to_bits()))
    }

    #[must_use]
    pub const fn get(self) -> f64 {
        f64::from_bits(self.0)
    }
}

impl Default for SpeechRate {
    fn default() -> Self {
        Self(1.0_f64.to_bits())
    }
}

impl Serialize for SpeechRate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.get())
    }
}

impl<'de> Deserialize<'de> for SpeechRate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(f64::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// An OS speech language tag such as `vi-VN`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SpeechLocale(pub String);

impl Default for SpeechLocale {
    fn default() -> Self {
        Self("vi-VN".into())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DictationTarget {
    Subject,
    Body,
}

/// The latest hypothesis for a phrase, or its committed recognition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DictationChunk {
    pub text: String,
    pub is_final: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DictationEvent {
    Chunk {
        chunk: DictationChunk,
    },
    /// Speech was rejected. Drop the current hypothesis and keep listening.
    ClearInterim,
    Stopped,
    Error {
        error: ErrorCode,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadAloudStatus {
    #[default]
    Idle,
    Speaking,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImmersiveReaderConfig {
    pub font_scale_percent: u16,
    pub line_spacing_percent: u16,
}

impl Default for ImmersiveReaderConfig {
    fn default() -> Self {
        Self { font_scale_percent: 125, line_spacing_percent: 150 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImmersiveReaderDocument {
    pub text: String,
    pub config: ImmersiveReaderConfig,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_playback_multiplier() {
        for valid in [0.5, 1.0, 1.25, 2.0] {
            assert_eq!(SpeechRate::new(valid).unwrap().get(), valid);
        }
        for invalid in [0.499, 2.001, f64::NAN, f64::INFINITY] {
            assert_eq!(SpeechRate::new(invalid), Err(ErrorCode::InvalidInput { field: InputField::SpeechRate }));
        }
        assert_eq!(SpeechRate::default().get(), 1.0);
    }
}
