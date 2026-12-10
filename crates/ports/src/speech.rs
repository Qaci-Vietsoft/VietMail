use vietmail_core_types::{DictationEvent, ErrorCode, ReadAloudStatus, SpeechLocale, SpeechRate};

/// OS speech with at most one playback and one dictation session. Operations return
/// promptly, even if the installed language, microphone or playback device is unavailable.
pub trait SpeechEngine: Send + Sync {
    /// Starts playing plain text with the requested installed voice.
    fn speak(&self, text: &str, locale: &SpeechLocale, rate: SpeechRate) -> Result<(), ErrorCode>;
    fn pause_speaking(&self) -> Result<(), ErrorCode>;
    fn resume_speaking(&self) -> Result<(), ErrorCode>;
    fn stop_speaking(&self) -> Result<(), ErrorCode>;
    fn read_aloud_status(&self) -> Result<ReadAloudStatus, ErrorCode>;

    /// Starts dictation with an installed recognizer. If paused, continues the session.
    fn start_dictation(&self, locale: &SpeechLocale) -> Result<(), ErrorCode>;
    /// Suspends microphone capture and drops the current hypothesis.
    fn pause_dictation(&self) -> Result<(), ErrorCode>;
    fn stop_dictation(&self) -> Result<(), ErrorCode>;
    /// Drains pending events without waiting for audio.
    fn poll_dictation(&self) -> Result<Vec<DictationEvent>, ErrorCode>;
}
