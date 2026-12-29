//! Dictation as a row of phrases. The macOS recognizer listens to one request for a minute at most
//! and settles its text only when the request ends, so each phrase gets a request of its own: at a
//! pause the next one starts listening while the last one settles. Their text comes out in the
//! order it was spoken.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use vietmail_core_types::{DictationChunk, DictationEvent, ErrorCode};

use super::{RECOGNITION, failure};

/// No new words for this long ends the phrase.
const PAUSE: Duration = Duration::from_millis(1200);
/// Below the recognizer's limit of one minute.
const LONGEST: Duration = Duration::from_secs(50);
/// How long an ended phrase may take to settle; then its last text counts.
const SETTLE: Duration = Duration::from_secs(5);
/// A request that ends without speech sooner than this did not listen at all.
const TOO_SOON: Duration = Duration::from_secs(1);

/// What the recognizer said about one phrase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Heard {
    /// The whole phrase so far; `last`: the recognizer is done with it.
    Text { text: String, last: bool },
    /// It ended without any speech.
    Silence,
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
enum End {
    Settled,
    Failed,
}

struct Phrase {
    id: u64,
    text: String,
    opened: Instant,
    /// When its text last changed.
    changed: Instant,
    /// When its audio was cut off.
    closed: Option<Instant>,
    end: Option<End>,
}

#[derive(Default)]
pub(super) struct Transcript {
    /// The oldest first; the last one is listening.
    phrases: VecDeque<Phrase>,
    /// The unsettled text last reported.
    shown: String,
}

impl Transcript {
    /// The phrase `id` listens from now on; the one before it hears nothing more.
    pub(super) fn open(&mut self, id: u64, now: Instant) {
        if let Some(last) = self.phrases.back_mut() {
            last.closed.get_or_insert(now);
        }
        self.phrases.push_back(Phrase { id, text: String::new(), opened: now, changed: now, closed: None, end: None });
    }

    pub(super) fn holds(&self, id: u64) -> bool {
        self.phrases.iter().any(|p| p.id == id)
    }

    pub(super) fn hear(&mut self, id: u64, heard: Heard, now: Instant) {
        let Some(phrase) = self.phrases.iter_mut().find(|p| p.id == id && p.end.is_none()) else { return };
        match heard {
            Heard::Text { text, last } => {
                // A blank last result does not take back the words already heard.
                if !text.trim().is_empty() && text != phrase.text {
                    phrase.text = text;
                    phrase.changed = now;
                }
                if last {
                    phrase.end = Some(End::Settled);
                }
            }
            Heard::Silence => {
                let at_once = phrase.text.is_empty()
                    && phrase.closed.is_none()
                    && now.saturating_duration_since(phrase.opened) < TOO_SOON;
                phrase.end = Some(if at_once { End::Failed } else { End::Settled });
            }
            // The words of a phrase whose audio is over are kept: the next one is listening already,
            // and fails as well when the recognizer is really gone.
            Heard::Failed => phrase.end = Some(if phrase.closed.is_some() { End::Settled } else { End::Failed }),
        }
    }

    /// Whether the next phrase has to start listening.
    pub(super) fn wants_next(&self, now: Instant) -> bool {
        self.phrases.back().is_none_or(|p| match p.end {
            Some(End::Settled) => true,
            Some(End::Failed) => false,
            None => {
                let paused = !p.text.is_empty() && now.saturating_duration_since(p.changed) >= PAUSE;
                paused || now.saturating_duration_since(p.opened) >= LONGEST
            }
        })
    }

    /// Moves what is settled, then the text of the phrase being spoken, to `events`.
    ///
    /// # Errors
    /// When the recognizer failed; the text heard before that is in `events`.
    pub(super) fn report(&mut self, now: Instant, events: &mut Vec<DictationEvent>) -> Result<(), ErrorCode> {
        let done = |p: &Phrase| {
            p.end.is_some() || p.closed.is_some_and(|at| now.saturating_duration_since(at) >= SETTLE)
        };
        while self.phrases.front().is_some_and(done) {
            let Some(phrase) = self.phrases.pop_front() else { break };
            if !phrase.text.is_empty() {
                let mut text = phrase.text;
                if !text.ends_with(char::is_whitespace) {
                    text.push(' ');
                }
                self.shown.clear();
                push(events, DictationChunk { text, is_final: true });
            }
            if phrase.end == Some(End::Failed) {
                return Err(failure(RECOGNITION));
            }
        }
        if let Some(phrase) = self.phrases.front()
            && phrase.text != self.shown
        {
            self.shown.clone_from(&phrase.text);
            push(events, DictationChunk { text: phrase.text.clone(), is_final: false });
        }
        Ok(())
    }
}

/// Unsettled text replaces the unsettled text before it: nobody may be polling for a while.
fn push(events: &mut Vec<DictationEvent>, chunk: DictationChunk) {
    if matches!(events.last(), Some(DictationEvent::Chunk { chunk }) if !chunk.is_final) {
        events.pop();
    }
    events.push(DictationEvent::Chunk { chunk });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn text(text: &str, last: bool) -> Heard {
        Heard::Text { text: text.into(), last }
    }

    fn chunk(text: &str, is_final: bool) -> DictationEvent {
        DictationEvent::Chunk { chunk: DictationChunk { text: text.into(), is_final } }
    }

    fn report(transcript: &mut Transcript, now: Instant) -> Vec<DictationEvent> {
        let mut events = Vec::new();
        transcript.report(now, &mut events).unwrap();
        events
    }

    #[test]
    fn a_pause_starts_the_next_phrase_and_text_keeps_its_order() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut t = Transcript::default();
        assert!(t.wants_next(start));
        t.open(1, start);
        t.hear(1, text("xin", false), at(300));
        t.hear(1, text("xin chào", false), at(600));
        assert_eq!(report(&mut t, at(600)), [chunk("xin chào", false)]);
        assert!(report(&mut t, at(700)).is_empty(), "the same text is not repeated");
        assert!(!t.wants_next(at(1700)));
        assert!(t.wants_next(at(1800)));

        t.open(2, at(1800));
        t.hear(2, text("tôi", false), at(2000));
        assert!(report(&mut t, at(2000)).is_empty(), "the second phrase waits for the first");
        t.hear(1, text("Xin chào", true), at(2100));
        assert_eq!(report(&mut t, at(2100)), [chunk("Xin chào ", true), chunk("tôi", false)]);
        assert!(!t.holds(1) && t.holds(2));
    }

    #[test]
    fn an_ended_phrase_that_never_settles_keeps_its_last_text() {
        let start = Instant::now();
        let mut t = Transcript::default();
        t.open(1, start);
        t.hear(1, text("xin chào", false), start);
        t.open(2, start + PAUSE);
        assert_eq!(report(&mut t, start + PAUSE), [chunk("xin chào", false)]);
        assert_eq!(report(&mut t, start + PAUSE + SETTLE), [chunk("xin chào ", true)]);
    }

    #[test]
    fn silence_listens_on_but_a_request_that_ends_at_once_is_a_failure() {
        let start = Instant::now();
        let mut t = Transcript::default();
        t.open(1, start);
        assert!(t.wants_next(start + LONGEST), "before the limit of one minute");
        t.hear(1, Heard::Silence, start + Duration::from_secs(20));
        assert!(t.wants_next(start + Duration::from_secs(20)));
        assert!(report(&mut t, start + Duration::from_secs(20)).is_empty());

        let again = start + Duration::from_secs(21);
        t.open(2, again);
        t.hear(2, Heard::Silence, again);
        assert!(!t.wants_next(again));
        assert_eq!(t.report(again, &mut Vec::new()), Err(failure(RECOGNITION)));
    }

    #[test]
    fn a_failure_still_hands_over_the_words_heard_before_it() {
        let now = Instant::now();
        let mut t = Transcript::default();
        t.open(1, now);
        t.hear(1, text("xin chào", false), now);
        t.hear(1, Heard::Failed, now);
        let mut events = vec![chunk("xin", false)];
        assert!(t.report(now, &mut events).is_err());
        assert_eq!(events, [chunk("xin chào ", true)]);

        t.open(2, now);
        t.hear(2, text("tôi", false), now);
        t.open(3, now);
        t.hear(2, Heard::Failed, now);
        assert_eq!(report(&mut t, now), [chunk("tôi ", true)], "the third phrase listens on");
    }
}
