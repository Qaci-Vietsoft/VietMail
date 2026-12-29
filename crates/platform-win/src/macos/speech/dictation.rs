//! Dictation: the microphone (`AVAudioEngine`) feeds `SFSpeechRecognizer`, one request per phrase.
//! Recognition stays on this Mac where macOS can do so for the language; otherwise the audio goes
//! to Apple's servers, which the permission text in Info.plist says.

use std::ptr::NonNull;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, Bool};
use objc2::{AnyThread, msg_send};
use objc2_avf_audio::{AVAudioEngine, AVAudioPCMBuffer, AVAudioTime};
use objc2_foundation::{NSBundle, NSError, NSInteger, NSLocale, NSOperationQueue, NSString, ns_string};
use objc2_speech::{
    SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognitionTask, SFSpeechRecognizer,
    SFSpeechRecognizerAuthorizationStatus,
};
use vietmail_core_types::{DictationEvent, ErrorCode, RequiredCapability, SpeechLocale};

use super::transcript::{Heard, Transcript};
use super::{RECOGNITION, failure};

/// Frames per microphone buffer (about a tenth of a second).
const BUFFER_FRAMES: u32 = 4096;
/// The recognizer's own error domain and its codes for "no speech detected".
const ASSISTANT_ERRORS: &str = "kAFAssistantErrorDomain";
const NO_SPEECH: [NSInteger; 2] = [203, 1110];

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: &'static NSString;
}

pub(super) struct Dictation {
    recognizer: Retained<SFSpeechRecognizer>,
    asked_speech: bool,
    asked_microphone: bool,
    /// Nothing until the user allowed both.
    listening: Option<Listening>,
}

impl Dictation {
    pub(super) fn start(locale: &SpeechLocale) -> Result<Self, ErrorCode> {
        let missing = ErrorCode::CapabilityMissing { capability: RequiredCapability::SpeechRecognition };
        if !recognizes(&locale.0) {
            return Err(missing);
        }
        // macOS ends a program that asks for these permissions without saying why.
        let info = NSBundle::mainBundle();
        for key in [ns_string!("NSSpeechRecognitionUsageDescription"), ns_string!("NSMicrophoneUsageDescription")] {
            if info.objectForInfoDictionaryKey(key).is_none() {
                return Err(failure(RECOGNITION));
            }
        }
        let locale = NSLocale::localeWithLocaleIdentifier(&NSString::from_str(&locale.0));
        // SAFETY: a new recognizer for a valid locale, used only on the speech thread. Its results
        // come on a queue of their own, so they need no run loop.
        let recognizer = unsafe {
            let recognizer = SFSpeechRecognizer::initWithLocale(SFSpeechRecognizer::alloc(), &locale).ok_or(missing)?;
            recognizer.setQueue(&NSOperationQueue::new());
            recognizer
        };
        let mut dictation = Self { recognizer, asked_speech: false, asked_microphone: false, listening: None };
        dictation.advance(&mut Vec::new())?;
        Ok(dictation)
    }

    /// `false` once macOS stopped the microphone (the device is gone or was changed).
    pub(super) fn advance(&mut self, events: &mut Vec<DictationEvent>) -> Result<bool, ErrorCode> {
        if let Some(listening) = &mut self.listening {
            return listening.advance(&self.recognizer, events);
        }
        if allowed(speech_permission(), &mut self.asked_speech, ask_for_speech)?
            && allowed(microphone_permission()?, &mut self.asked_microphone, ask_for_microphone)?
        {
            self.listening = Some(Listening::start(&self.recognizer)?);
        }
        Ok(true)
    }
}

/// Whether macOS has a recognizer for `locale`.
pub(super) fn recognizes(locale: &str) -> bool {
    // SAFETY: reads the recognizer's fixed list of languages; needs no permission.
    let locales = unsafe { SFSpeechRecognizer::supportedLocales() };
    locales.iter().any(|l| l.localeIdentifier().to_string().replace('_', "-").eq_ignore_ascii_case(locale))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Permission {
    NotAsked,
    Refused,
    Granted,
}

/// `true` when granted; asks the first time and is `false` until the user answered.
fn allowed(permission: Permission, asked: &mut bool, ask: fn()) -> Result<bool, ErrorCode> {
    match permission {
        Permission::Granted => Ok(true),
        Permission::Refused => Err(ErrorCode::MicrophonePermissionDenied),
        Permission::NotAsked => {
            if !std::mem::replace(asked, true) {
                ask();
            }
            Ok(false)
        }
    }
}

fn speech_permission() -> Permission {
    // SAFETY: reads this app's permission.
    match unsafe { SFSpeechRecognizer::authorizationStatus() } {
        SFSpeechRecognizerAuthorizationStatus::Authorized => Permission::Granted,
        SFSpeechRecognizerAuthorizationStatus::NotDetermined => Permission::NotAsked,
        _ => Permission::Refused,
    }
}

fn ask_for_speech() {
    let answered = RcBlock::new(|_: SFSpeechRecognizerAuthorizationStatus| {});
    // SAFETY: Info.plist has the usage text (checked at the start). The answer is read from
    // `authorizationStatus`, so the block does nothing on whichever thread it runs.
    unsafe { SFSpeechRecognizer::requestAuthorization(&answered) };
}

fn microphone_permission() -> Result<Permission, ErrorCode> {
    let device = AnyClass::get(c"AVCaptureDevice").ok_or_else(|| failure(RECOGNITION))?;
    // SAFETY: a class method that takes a media type and returns an AVAuthorizationStatus, an
    // NSInteger enumeration.
    let status: NSInteger = unsafe { msg_send![device, authorizationStatusForMediaType: AVMediaTypeAudio] };
    Ok(match status {
        0 => Permission::NotAsked,
        3 => Permission::Granted,
        _ => Permission::Refused,
    })
}

fn ask_for_microphone() {
    let Some(device) = AnyClass::get(c"AVCaptureDevice") else { return };
    let answered = RcBlock::new(|_: Bool| {});
    // SAFETY: a class method that takes a media type and a block with one BOOL, which it copies.
    // Info.plist has the usage text (checked at the start).
    let () = unsafe {
        msg_send![device, requestAccessForMediaType: AVMediaTypeAudio, completionHandler: &*answered]
    };
}

/// The request that gets the microphone's audio now.
#[derive(Default)]
struct Feed(Mutex<Option<Retained<SFSpeechAudioBufferRecognitionRequest>>>);

// SAFETY: a request is made to be filled from the audio thread while another thread owns it (the
// use Apple documents for `appendAudioPCMBuffer:` in a tap); the slot is behind a lock.
unsafe impl Send for Feed {}
// SAFETY: as above.
unsafe impl Sync for Feed {}

impl Feed {
    fn append(&self, buffer: &AVAudioPCMBuffer) {
        if let Ok(request) = self.0.lock()
            && let Some(request) = &*request
        {
            // SAFETY: the buffer is the live one the tap was given; the request copies it.
            unsafe { request.appendAudioPCMBuffer(buffer) };
        }
    }

    /// Swaps in the next request (`None`: the audio goes nowhere) and ends the last one.
    fn turn_to(&self, next: Option<Retained<SFSpeechAudioBufferRecognitionRequest>>) {
        let last = self.0.lock().ok().and_then(|mut slot| std::mem::replace(&mut *slot, next));
        if let Some(last) = last {
            // SAFETY: no audio reaches this request any more; ending it settles its text.
            unsafe { last.endAudio() };
        }
    }
}

struct Listening {
    engine: Retained<AVAudioEngine>,
    tapped: bool,
    feed: Arc<Feed>,
    tasks: Vec<(u64, Retained<SFSpeechRecognitionTask>)>,
    transcript: Transcript,
    results: mpsc::Receiver<(u64, Heard)>,
    sender: mpsc::Sender<(u64, Heard)>,
    next_id: u64,
}

impl Listening {
    fn start(recognizer: &SFSpeechRecognizer) -> Result<Self, ErrorCode> {
        // SAFETY: reads whether the recognizer can work now (offline, it may need the network).
        if !unsafe { recognizer.isAvailable() } {
            return Err(failure(RECOGNITION));
        }
        let feed = Arc::new(Feed::default());
        let (sender, results) = mpsc::channel();
        // SAFETY: a new engine, used only on this thread.
        let engine = unsafe { AVAudioEngine::new() };
        let mut listening = Self {
            engine,
            tapped: false,
            feed: Arc::clone(&feed),
            tasks: Vec::new(),
            transcript: Transcript::default(),
            results,
            sender,
            next_id: 0,
        };
        let tap = RcBlock::new(move |buffer: NonNull<AVAudioPCMBuffer>, _: NonNull<AVAudioTime>| {
            // SAFETY: the engine passes a live buffer for the duration of the call.
            feed.append(unsafe { buffer.as_ref() });
        });
        // SAFETY: the user allowed the microphone. The input's format is checked first: a tap on an
        // input without a device raises an exception. No format is asked for, so none can differ
        // from the device's; the engine copies the block, which only touches the locked feed.
        unsafe {
            let input = listening.engine.inputNode();
            let format = input.outputFormatForBus(0);
            if format.sampleRate() <= 0.0 || format.channelCount() == 0 {
                return Err(failure(RECOGNITION));
            }
            input.installTapOnBus_bufferSize_format_block(0, BUFFER_FRAMES, None, RcBlock::as_ptr(&tap));
            listening.tapped = true;
            listening.engine.prepare();
        }
        listening.open_phrase(recognizer);
        // SAFETY: the engine is prepared, with its tap in place.
        unsafe { listening.engine.startAndReturnError() }.map_err(|_| failure(RECOGNITION))?;
        Ok(listening)
    }

    /// Turns the microphone to a new request; the one before it settles.
    fn open_phrase(&mut self, recognizer: &SFSpeechRecognizer) {
        let id = self.next_id;
        self.next_id += 1;
        let sender = self.sender.clone();
        let handler = RcBlock::new(move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
            // SAFETY: each is null or an object that lives for the duration of the call.
            let heard = unsafe { heard(result.as_ref(), error.as_ref()) };
            if let Some(heard) = heard {
                // The session may be over already.
                let _ = sender.send((id, heard));
            }
        });
        // SAFETY: a new request, set up before its task starts; the recognizer copies the handler,
        // which only sends plain data to this thread.
        let (request, task) = unsafe {
            let request = SFSpeechAudioBufferRecognitionRequest::new();
            request.setShouldReportPartialResults(true);
            if recognizer.supportsOnDeviceRecognition() {
                request.setRequiresOnDeviceRecognition(true);
            }
            let task = recognizer.recognitionTaskWithRequest_resultHandler(&request, &handler);
            (request, task)
        };
        self.transcript.open(id, Instant::now());
        self.tasks.push((id, task));
        self.feed.turn_to(Some(request));
    }

    fn advance(
        &mut self,
        recognizer: &SFSpeechRecognizer,
        events: &mut Vec<DictationEvent>,
    ) -> Result<bool, ErrorCode> {
        let now = Instant::now();
        while let Ok((id, heard)) = self.results.try_recv() {
            self.transcript.hear(id, heard, now);
        }
        // SAFETY: reads the state of the engine on the thread that owns it.
        let running = unsafe { self.engine.isRunning() };
        if running && self.transcript.wants_next(now) {
            self.open_phrase(recognizer);
        }
        self.transcript.report(now, events)?;
        let transcript = &self.transcript;
        self.tasks.retain(|(id, task)| {
            let open = transcript.holds(*id);
            if !open {
                // SAFETY: does nothing to a finished task; stops one that never settled.
                unsafe { task.cancel() };
            }
            open
        });
        Ok(running)
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        // SAFETY: the engine belongs to this thread; stopping it releases the microphone. Only a tap
        // that was installed is removed.
        unsafe {
            self.engine.stop();
            if self.tapped {
                self.engine.inputNode().removeTapOnBus(0);
            }
        }
        self.feed.turn_to(None);
        for (_, task) in &self.tasks {
            // SAFETY: a task of this thread; the rest of its text is not wanted.
            unsafe { task.cancel() };
        }
    }
}

/// One answer of the recognizer.
fn heard(result: Option<&SFSpeechRecognitionResult>, error: Option<&NSError>) -> Option<Heard> {
    if let Some(error) = error {
        let silent = error.domain().to_string() == ASSISTANT_ERRORS && NO_SPEECH.contains(&error.code());
        return Some(if silent { Heard::Silence } else { Heard::Failed });
    }
    // SAFETY: reads an immutable result.
    result.map(|r| unsafe {
        Heard::Text { text: r.bestTranscription().formattedString().to_string(), last: r.isFinal() }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permission_is_asked_for_once_and_a_refusal_is_reported() {
        let mut asked = false;
        assert_eq!(allowed(Permission::NotAsked, &mut asked, || ()), Ok(false));
        assert!(asked);
        assert_eq!(allowed(Permission::NotAsked, &mut asked, || panic!("asked twice")), Ok(false));
        assert_eq!(allowed(Permission::Granted, &mut asked, || ()), Ok(true));
        let refused = Err(ErrorCode::MicrophonePermissionDenied);
        assert_eq!(allowed(Permission::Refused, &mut asked, || ()), refused);
    }

    /// Reads the state only: no question is shown.
    #[test]
    fn the_microphone_permission_can_be_read() {
        assert!(microphone_permission().is_ok());
    }

    #[test]
    fn no_speech_is_told_apart_from_a_failure() {
        let error = |domain: &str, code| NSError::new(code, &NSString::from_str(domain));
        assert_eq!(heard(None, Some(&error(ASSISTANT_ERRORS, 1110))), Some(Heard::Silence));
        assert_eq!(heard(None, Some(&error("kLSRErrorDomain", 201))), Some(Heard::Failed));
        assert_eq!(heard(None, None), None);
    }
}
