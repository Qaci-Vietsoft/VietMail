//! Reading aloud (`AVSpeechSynthesizer`) and dictation (`SFSpeechRecognizer`) on macOS. One
//! demand-started thread owns the native objects; the microphone is opened only on request.
#![allow(unsafe_code)]

#[path = "speech/dictation.rs"]
mod dictation;
#[path = "speech/playback.rs"]
mod playback;
#[path = "speech/transcript.rs"]
mod transcript;

use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use vietmail_core_types::{DictationEvent, ErrorCode, PlatformService, ReadAloudStatus, SpeechLocale, SpeechRate};
use vietmail_ports::SpeechEngine;

use dictation::Dictation;
use playback::Playback;

const CALL_TIMEOUT: Duration = Duration::from_secs(3);
/// How often a running session is looked after between calls.
const TICK: Duration = Duration::from_millis(50);

type Job = Box<dyn FnOnce(&mut State) + Send>;

/// macOS speech recognition and synthesis.
#[derive(Default)]
pub struct MacSpeech {
    worker: Mutex<Option<mpsc::Sender<Job>>>,
}

#[derive(Default)]
struct State {
    dictation: Option<Dictation>,
    /// What the next poll reports.
    events: Vec<DictationEvent>,
    playback: Option<Playback>,
    playback_error: Option<ErrorCode>,
}

impl State {
    fn advance(&mut self) {
        if let Some(playback) = &mut self.playback {
            match playback.advance() {
                Ok(true) => {}
                Ok(false) => self.playback = None,
                Err(error) => {
                    self.playback = None;
                    self.playback_error = Some(error);
                }
            }
        }
        if let Some(dictation) = &mut self.dictation {
            match dictation.advance(&mut self.events) {
                Ok(true) => {}
                Ok(false) => {
                    self.dictation = None;
                    self.events.push(DictationEvent::Stopped);
                }
                Err(error) => {
                    self.dictation = None;
                    self.events.push(DictationEvent::Error { error });
                }
            }
        }
    }
}

fn failure(service: PlatformService) -> ErrorCode {
    ErrorCode::PlatformFailure { service }
}

fn run(jobs: mpsc::Receiver<Job>) {
    let mut state = State::default();
    loop {
        let next = if state.playback.is_some() || state.dictation.is_some() {
            jobs.recv_timeout(TICK)
        } else {
            jobs.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        };
        let open = autoreleasepool(|_| {
            match next {
                Ok(job) => job(&mut state),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return false,
            }
            state.advance();
            true
        });
        if !open {
            break;
        }
    }
}

impl MacSpeech {
    fn call<T: Send + 'static>(
        &self,
        service: PlatformService,
        job: impl FnOnce(&mut State) -> Result<T, ErrorCode> + Send + 'static,
    ) -> Result<T, ErrorCode> {
        self.dispatch(service, false, job)
    }

    fn dispatch<T: Send + 'static>(
        &self,
        service: PlatformService,
        stop: bool,
        job: impl FnOnce(&mut State) -> Result<T, ErrorCode> + Send + 'static,
    ) -> Result<T, ErrorCode> {
        let (reply, result) = mpsc::sync_channel(1);
        let deadline = Instant::now() + CALL_TIMEOUT;
        {
            let mut worker = self.worker.lock().map_err(|_| failure(service))?;
            if worker.is_none() {
                let (send, receive) = mpsc::channel();
                std::thread::Builder::new()
                    .name("vietmail-speech".into())
                    .spawn(move || run(receive))
                    .map_err(|_| failure(service))?;
                *worker = Some(send);
            }
            let send = worker.as_ref().ok_or_else(|| failure(service))?;
            send.send(Box::new(move |state| {
                if stop || Instant::now() < deadline {
                    let response = job(state);
                    if reply.send(response).is_err() {
                        // Release any session whose caller already timed out during OS setup.
                        match service {
                            PlatformService::SpeechRecognition => state.dictation = None,
                            _ => state.playback = None,
                        }
                    }
                }
            }))
            .map_err(|_| failure(service))?;
        }
        result.recv_timeout(deadline.saturating_duration_since(Instant::now())).map_err(|_| failure(service))?
    }
}

const RECOGNITION: PlatformService = PlatformService::SpeechRecognition;
const SYNTHESIS: PlatformService = PlatformService::TextToSpeech;

impl SpeechEngine for MacSpeech {
    fn speak(&self, text: &str, locale: &SpeechLocale, rate: SpeechRate) -> Result<(), ErrorCode> {
        let (text, locale) = (text.to_owned(), locale.clone());
        self.call(SYNTHESIS, move |state| {
            state.playback = None;
            state.playback_error = None;
            state.playback = Playback::start(&text, &locale, rate)?;
            Ok(())
        })
    }

    fn pause_speaking(&self) -> Result<(), ErrorCode> {
        self.call(SYNTHESIS, |state| {
            if let Some(playback) = &mut state.playback {
                playback.pause()?;
            }
            Ok(())
        })
    }

    fn resume_speaking(&self) -> Result<(), ErrorCode> {
        self.call(SYNTHESIS, |state| {
            if let Some(playback) = &mut state.playback {
                playback.resume()?;
            }
            Ok(())
        })
    }

    fn stop_speaking(&self) -> Result<(), ErrorCode> {
        self.dispatch(SYNTHESIS, true, |state| {
            state.playback = None;
            state.playback_error = None;
            Ok(())
        })
    }

    fn read_aloud_status(&self) -> Result<ReadAloudStatus, ErrorCode> {
        self.call(SYNTHESIS, |state| {
            if let Some(error) = state.playback_error.take() {
                return Err(error);
            }
            Ok(state.playback.as_ref().map_or(ReadAloudStatus::Idle, Playback::status))
        })
    }

    /// Returns before the user answers a permission question asked for the first time; a refusal
    /// then arrives as an event.
    fn start_dictation(&self, locale: &SpeechLocale) -> Result<(), ErrorCode> {
        let locale = locale.clone();
        self.call(RECOGNITION, move |state| {
            state.dictation = None;
            state.events.clear();
            state.dictation = Some(Dictation::start(&locale)?);
            Ok(())
        })
    }

    fn pause_dictation(&self) -> Result<(), ErrorCode> {
        self.dispatch(RECOGNITION, true, |state| {
            state.dictation = None;
            state.events.clear();
            Ok(())
        })
    }

    fn stop_dictation(&self) -> Result<(), ErrorCode> {
        self.dispatch(RECOGNITION, true, |state| {
            state.dictation = None;
            state.events = vec![DictationEvent::Stopped];
            Ok(())
        })
    }

    fn poll_dictation(&self) -> Result<Vec<DictationEvent>, ErrorCode> {
        self.call(RECOGNITION, |state| Ok(std::mem::take(&mut state.events)))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use vietmail_core_types::RequiredCapability;

    #[test]
    fn unavailable_languages_are_reported_without_opening_audio_devices() {
        let speech = MacSpeech::default();
        let locale = SpeechLocale("qaa-Qaaa-QM".into());
        assert_eq!(
            speech.start_dictation(&locale),
            Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::SpeechRecognition }),
        );
        assert_eq!(
            speech.speak("Xin chào", &locale, SpeechRate::default()),
            Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::TextToSpeech }),
        );
        assert_eq!(speech.read_aloud_status(), Ok(ReadAloudStatus::Idle));
        assert_eq!(speech.poll_dictation(), Ok(Vec::new()));
        assert_eq!(speech.stop_dictation(), Ok(()));
        assert_eq!(speech.poll_dictation(), Ok(vec![DictationEvent::Stopped]));
    }

    /// The test program has no usage texts: macOS would end it at the permission question.
    #[test]
    fn without_the_usage_texts_dictation_is_refused_not_fatal() {
        if !dictation::recognizes("vi-VN") {
            println!("no Vietnamese recognizer on this machine");
            return;
        }
        let speech = MacSpeech::default();
        assert_eq!(speech.start_dictation(&SpeechLocale::default()), Err(failure(RECOGNITION)));
        assert_eq!(speech.poll_dictation(), Ok(Vec::new()));
    }

    #[test]
    #[ignore = "speaks aloud; run manually"]
    fn reads_aloud_pauses_and_stops() {
        let speech = MacSpeech::default();
        speech.speak("Xin chào", &SpeechLocale::default(), SpeechRate::default()).unwrap();
        assert_eq!(speech.read_aloud_status(), Ok(ReadAloudStatus::Speaking));
        speech.pause_speaking().unwrap();
        assert_eq!(speech.read_aloud_status(), Ok(ReadAloudStatus::Paused));
        speech.resume_speaking().unwrap();
        speech.stop_speaking().unwrap();
        assert_eq!(speech.read_aloud_status(), Ok(ReadAloudStatus::Idle));
    }
}
