//! Desktop speech on a demand-started Windows MTA. Native devices are opened only on request.
#![allow(unsafe_code)]

mod dictation;
mod playback;

use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use vietmail_core_types::{DictationEvent, ErrorCode, PlatformService, ReadAloudStatus, SpeechLocale, SpeechRate};
use vietmail_ports::SpeechEngine;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

use dictation::Dictation;
use playback::Playback;

const CALL_TIMEOUT: Duration = Duration::from_secs(3);
const PLAYBACK_POLL: Duration = Duration::from_millis(25);

type Job = Box<dyn FnOnce(&mut State) + Send>;

/// Native Windows speech recognition and synthesis.
#[derive(Default)]
pub struct WindowsSpeech {
    worker: Mutex<Option<mpsc::Sender<Job>>>,
}

#[derive(Default)]
struct State {
    dictation: Option<Dictation>,
    stopped: bool,
    playback: Option<Playback>,
    playback_error: Option<ErrorCode>,
}

fn failure(service: PlatformService) -> ErrorCode {
    ErrorCode::PlatformFailure { service }
}

fn run(jobs: mpsc::Receiver<Job>) {
    // SAFETY: This new thread has no COM apartment yet. State and all COM interfaces are
    // released on this thread before the matching RoUninitialize.
    if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
        return;
    }
    {
        let mut state = State::default();
        loop {
            let next = if state.playback.is_some() {
                jobs.recv_timeout(PLAYBACK_POLL)
            } else {
                jobs.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
            };
            match next {
                Ok(job) => job(&mut state),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if let Some(playback) = &mut state.playback {
                match playback.advance() {
                    Ok(true) => {}
                    Ok(false) => state.playback = None,
                    Err(error) => {
                        state.playback = None;
                        state.playback_error = Some(error);
                    }
                }
            }
        }
    }
    // SAFETY: This matches the successful initialization on this thread above.
    unsafe { RoUninitialize() };
}

impl WindowsSpeech {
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

impl SpeechEngine for WindowsSpeech {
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

    fn start_dictation(&self, locale: &SpeechLocale) -> Result<(), ErrorCode> {
        let locale = locale.clone();
        self.call(RECOGNITION, move |state| {
            state.dictation = None;
            state.stopped = false;
            state.dictation = Some(Dictation::start(&locale)?);
            Ok(())
        })
    }

    fn pause_dictation(&self) -> Result<(), ErrorCode> {
        self.dispatch(RECOGNITION, true, |state| {
            state.dictation = None;
            Ok(())
        })
    }

    fn stop_dictation(&self) -> Result<(), ErrorCode> {
        self.dispatch(RECOGNITION, true, |state| {
            state.dictation = None;
            state.stopped = true;
            Ok(())
        })
    }

    fn poll_dictation(&self) -> Result<Vec<DictationEvent>, ErrorCode> {
        self.call(RECOGNITION, |state| {
            if let Some(dictation) = &state.dictation {
                let events = dictation.poll().unwrap_or_else(|error| vec![DictationEvent::Error { error }]);
                if events.iter().any(|e| matches!(e, DictationEvent::Stopped | DictationEvent::Error { .. })) {
                    state.dictation = None;
                }
                Ok(events)
            } else if std::mem::take(&mut state.stopped) {
                Ok(vec![DictationEvent::Stopped])
            } else {
                Ok(Vec::new())
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vietmail_core_types::RequiredCapability;

    #[test]
    fn unavailable_languages_are_reported_without_opening_audio_devices() {
        let speech = WindowsSpeech::default();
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
    }
}
