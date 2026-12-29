//! Reading aloud with an installed macOS voice.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_avf_audio::{
    AVSpeechBoundary, AVSpeechSynthesisVoice, AVSpeechSynthesizer, AVSpeechSynthesizerDelegate, AVSpeechUtterance,
    AVSpeechUtteranceDefaultSpeechRate, AVSpeechUtteranceMaximumSpeechRate,
};
use objc2_foundation::NSString;
use vietmail_core_types::{ErrorCode, ReadAloudStatus, RequiredCapability, SpeechLocale, SpeechRate};

use super::{SYNTHESIS, failure};

const START_TIMEOUT: Duration = Duration::from_secs(15);
const WAITING: u8 = 0;
const SPEAKING: u8 = 1;
const ENDED: u8 = 2;
/// How many times faster than the default rate the fastest macOS rate reads.
const FASTEST: f64 = 4.0;

pub(super) struct Playback {
    synthesizer: Retained<AVSpeechSynthesizer>,
    /// The synthesizer does not keep its delegate alive.
    _listener: Retained<Listener>,
    progress: Arc<AtomicU8>,
    asked: Instant,
    paused: bool,
}

impl Playback {
    pub(super) fn start(text: &str, locale: &SpeechLocale, rate: SpeechRate) -> Result<Option<Self>, ErrorCode> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        let missing = ErrorCode::CapabilityMissing { capability: RequiredCapability::TextToSpeech };
        let voice = voice(&locale.0).ok_or(missing)?;
        let progress = Arc::new(AtomicU8::new(WAITING));
        let listener = Listener::new(Arc::clone(&progress));
        // SAFETY: all objects are created and used on the speech thread. The voice is an installed
        // one, the rate lies in the framework's range, and the listener lives as long as the
        // synthesizer, which `Drop` detaches from it.
        let synthesizer = unsafe {
            let utterance = AVSpeechUtterance::speechUtteranceWithString(&NSString::from_str(text));
            utterance.setVoice(Some(&voice));
            utterance.setRate(platform_rate(rate));
            let synthesizer = AVSpeechSynthesizer::new();
            synthesizer.setDelegate(Some(ProtocolObject::from_ref(&*listener)));
            synthesizer.speakUtterance(&utterance);
            synthesizer
        };
        Ok(Some(Self { synthesizer, _listener: listener, progress, asked: Instant::now(), paused: false }))
    }

    /// `false` once the text was read to its end.
    pub(super) fn advance(&mut self) -> Result<bool, ErrorCode> {
        match self.progress.load(Ordering::Acquire) {
            ENDED => return Ok(false),
            // A pause asked for before the first word takes effect now.
            SPEAKING => self.follow(),
            _ if !self.paused && self.asked.elapsed() > START_TIMEOUT => return Err(failure(SYNTHESIS)),
            _ => {}
        }
        Ok(true)
    }

    pub(super) fn pause(&mut self) -> Result<(), ErrorCode> {
        self.paused = true;
        self.follow();
        Ok(())
    }

    pub(super) fn resume(&mut self) -> Result<(), ErrorCode> {
        self.paused = false;
        self.asked = Instant::now();
        self.follow();
        Ok(())
    }

    pub(super) fn status(&self) -> ReadAloudStatus {
        if self.paused { ReadAloudStatus::Paused } else { ReadAloudStatus::Speaking }
    }

    /// Brings the synthesizer to the state last asked for. It ignores a pause before it speaks.
    fn follow(&self) {
        // SAFETY: plain calls on the synthesizer from the thread that owns it.
        unsafe {
            if self.paused != self.synthesizer.isPaused() {
                if self.paused {
                    self.synthesizer.pauseSpeakingAtBoundary(AVSpeechBoundary::Immediate);
                } else {
                    self.synthesizer.continueSpeaking();
                }
            }
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        // SAFETY: plain calls on the synthesizer from the thread that owns it.
        unsafe {
            self.synthesizer.setDelegate(None);
            self.synthesizer.stopSpeakingAtBoundary(AVSpeechBoundary::Immediate);
        }
    }
}

/// The best installed voice for exactly `locale`.
fn voice(locale: &str) -> Option<Retained<AVSpeechSynthesisVoice>> {
    // SAFETY: reads the installed voices; voices are immutable.
    unsafe {
        AVSpeechSynthesisVoice::speechVoices()
            .iter()
            .filter(|voice| voice.language().to_string().eq_ignore_ascii_case(locale))
            .max_by_key(|voice| voice.quality())
    }
}

/// The multiplier (1 = normal) on the scale of `AVSpeechUtterance`.
fn platform_rate(rate: SpeechRate) -> f32 {
    // SAFETY: immutable constants of the framework.
    let (normal, fastest) = unsafe { (AVSpeechUtteranceDefaultSpeechRate, AVSpeechUtteranceMaximumSpeechRate) };
    scale(rate.get(), f64::from(normal), f64::from(fastest)) as f32
}

fn scale(rate: f64, normal: f64, fastest: f64) -> f64 {
    if rate < 1.0 {
        rate * normal
    } else {
        (normal + (rate - 1.0) / (FASTEST - 1.0) * (fastest - normal)).min(fastest)
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Arc<AtomicU8>]
    struct Listener;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for Listener {}

    // SAFETY: the methods have the protocol's signatures and only store to an atomic, so they may
    // be called on any thread.
    unsafe impl AVSpeechSynthesizerDelegate for Listener {
        #[unsafe(method(speechSynthesizer:didStartSpeechUtterance:))]
        fn did_start(&self, _: &AVSpeechSynthesizer, _: &AVSpeechUtterance) {
            self.ivars().store(SPEAKING, Ordering::Release);
        }

        #[unsafe(method(speechSynthesizer:didFinishSpeechUtterance:))]
        fn did_finish(&self, _: &AVSpeechSynthesizer, _: &AVSpeechUtterance) {
            self.ivars().store(ENDED, Ordering::Release);
        }

        #[unsafe(method(speechSynthesizer:didCancelSpeechUtterance:))]
        fn did_cancel(&self, _: &AVSpeechSynthesizer, _: &AVSpeechUtterance) {
            self.ivars().store(ENDED, Ordering::Release);
        }
    }
);

impl Listener {
    fn new(progress: Arc<AtomicU8>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(progress);
        // SAFETY: NSObject's `init` takes no arguments and returns the object.
        unsafe { msg_send![super(this), init] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_speed_multiplier_stays_on_the_scale_of_macos() {
        let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
        assert!(near(scale(0.5, 0.5, 1.0), 0.25));
        assert!(near(scale(1.0, 0.5, 1.0), 0.5));
        assert!(near(scale(2.0, 0.5, 1.0), 0.5 + 0.5 / 3.0));
        assert!(near(scale(9.0, 0.5, 1.0), 1.0));
        assert!((platform_rate(SpeechRate::default()) - 0.5).abs() < 1e-6, "the normal speed of macOS");
    }

    /// Lists the voices only: nothing is played.
    #[test]
    fn a_voice_is_picked_only_for_its_own_language() {
        assert!(voice("qaa-Qaaa-QM").is_none());
        match voice("vi-VN") {
            // SAFETY: reads an immutable voice.
            Some(voice) => assert_eq!(unsafe { voice.language() }.to_string(), "vi-VN"),
            None => println!("no Vietnamese voice on this machine"),
        }
    }
}
