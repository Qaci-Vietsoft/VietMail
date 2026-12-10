//! WinRT synthesis uses installed OneCore voices, with MediaPlayer for audio transport.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use vietmail_core_types::{ErrorCode, ReadAloudStatus, RequiredCapability, SpeechLocale, SpeechRate};
use windows::Foundation::TypedEventHandler;
use windows::Media::Core::MediaSource;
use windows::Media::Playback::MediaPlayer;
use windows::Media::SpeechSynthesis::{SpeechSynthesisStream, SpeechSynthesizer};
use windows::core::HSTRING;

use super::{SYNTHESIS, failure};

const SYNTHESIS_TIMEOUT: Duration = Duration::from_secs(15);
const PLAYING: u8 = 0;
const ENDED: u8 = 1;
const FAILED: u8 = 2;

pub(super) struct Playback {
    player: MediaPlayer,
    _synthesizer: SpeechSynthesizer,
    pending: Option<mpsc::Receiver<windows::core::Result<SpeechSynthesisStream>>>,
    cancel: Option<Box<dyn FnOnce()>>,
    started: Instant,
    paused: bool,
    outcome: Arc<AtomicU8>,
}

impl Playback {
    pub(super) fn start(text: &str, locale: &SpeechLocale, rate: SpeechRate) -> Result<Option<Self>, ErrorCode> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        let missing = ErrorCode::CapabilityMissing { capability: RequiredCapability::TextToSpeech };
        let voices = SpeechSynthesizer::AllVoices().map_err(|_| missing.clone())?;
        let mut voice = None;
        for index in 0..voices.Size().map_err(map_error)? {
            let entry = voices.GetAt(index).map_err(map_error)?;
            if entry.Language().map_err(map_error)?.to_string_lossy().eq_ignore_ascii_case(&locale.0) {
                voice = Some(entry);
                break;
            }
        }
        let voice = voice.ok_or(missing)?;
        let synthesizer = SpeechSynthesizer::new().map_err(map_error)?;
        synthesizer.SetVoice(&voice).map_err(map_error)?;
        synthesizer.Options().and_then(|options| options.SetSpeakingRate(rate.get())).map_err(map_error)?;
        let player = MediaPlayer::new().map_err(map_error)?;
        let outcome = Arc::new(AtomicU8::new(PLAYING));
        let ended = Arc::clone(&outcome);
        player
            .MediaEnded(&TypedEventHandler::new(move |_, _| {
                ended.store(ENDED, Ordering::Release);
                Ok(())
            }))
            .map_err(map_error)?;
        let failed = Arc::clone(&outcome);
        player
            .MediaFailed(&TypedEventHandler::new(move |_, _| {
                failed.store(FAILED, Ordering::Release);
                Ok(())
            }))
            .map_err(map_error)?;
        let operation = synthesizer.SynthesizeTextToStreamAsync(&HSTRING::from(text)).map_err(map_error)?;
        let (send, receive) = mpsc::sync_channel(1);
        operation
            .when(move |result| {
                let _ = send.send(result);
            })
            .map_err(map_error)?;
        Ok(Some(Self {
            player,
            _synthesizer: synthesizer,
            pending: Some(receive),
            cancel: Some(Box::new(move || {
                let _ = operation.Cancel();
            })),
            started: Instant::now(),
            paused: false,
            outcome,
        }))
    }

    pub(super) fn advance(&mut self) -> Result<bool, ErrorCode> {
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(result) => {
                    self.pending = None;
                    self.cancel = None;
                    let stream = result.map_err(map_error)?;
                    let source = MediaSource::CreateFromStream(&stream, &stream.ContentType().map_err(map_error)?)
                        .map_err(map_error)?;
                    self.player.SetSource(&source).map_err(map_error)?;
                    if !self.paused {
                        self.player.Play().map_err(map_error)?;
                    }
                }
                Err(mpsc::TryRecvError::Empty) if self.started.elapsed() < SYNTHESIS_TIMEOUT => {}
                Err(_) => return Err(failure(SYNTHESIS)),
            }
        }
        match self.outcome.load(Ordering::Acquire) {
            ENDED => Ok(false),
            FAILED => Err(failure(SYNTHESIS)),
            _ => Ok(true),
        }
    }

    pub(super) fn pause(&mut self) -> Result<(), ErrorCode> {
        if self.pending.is_none() {
            self.player.Pause().map_err(map_error)?;
        }
        self.paused = true;
        Ok(())
    }

    pub(super) fn resume(&mut self) -> Result<(), ErrorCode> {
        if self.pending.is_none() {
            self.player.Play().map_err(map_error)?;
        }
        self.paused = false;
        Ok(())
    }

    pub(super) fn status(&self) -> ReadAloudStatus {
        if self.paused { ReadAloudStatus::Paused } else { ReadAloudStatus::Speaking }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel();
        }
        let _ = self.player.Close();
    }
}

fn map_error(_: windows::core::Error) -> ErrorCode {
    failure(SYNTHESIS)
}
