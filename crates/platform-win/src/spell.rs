//! `SpellChecker` on the Windows spell checker (`ISpellChecker`). Vietnamese works once the user
//! has added Vietnamese in Windows settings (Time & language › Language & region); until then
//! checking is refused as `capability_missing { spell_checker }` so the app can say how to add it.
//!
//! Windows checks one syllable at a time: it catches wrong or missing tone marks and Telex typing
//! slips (`viêt`, `tiêngs`, `qyý`), not a real word used in the wrong place (`đinh kèm`).

#![allow(unsafe_code)]

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;
use vietmail_core_types::{ErrorCode, LimitKind, PlatformService, RequiredCapability};
use vietmail_ports::{SpellChecker, SpellDiagnostic, SpellTier, TextSpan};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_OK};
use windows::Win32::Globalization::{
    CORRECTIVE_ACTION_GET_SUGGESTIONS, CORRECTIVE_ACTION_REPLACE, ISpellChecker, ISpellCheckerFactory,
    SpellCheckerFactory,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::{PCWSTR, PWSTR};

/// The longest text checked at once (the same bound as `vs-proof-vi`).
const MAX_TEXT: usize = 256 * 1024;
/// Suggestions kept per finding.
const MAX_SUGGESTIONS: usize = 5;
const MISSING: ErrorCode = ErrorCode::CapabilityMissing { capability: RequiredCapability::SpellChecker };
const FAILED: ErrorCode = ErrorCode::PlatformFailure { service: PlatformService::SpellChecker };

/// The Windows spell checker. Holds no COM object: each check runs on the calling thread.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsSpellChecker;

impl WindowsSpellChecker {
    /// Whether Windows can check `locale` on this machine (its language was added).
    #[must_use]
    pub fn supports(locale: &str) -> bool {
        let _com = Com::init();
        factory().is_ok_and(|f| supported(&f, locale))
    }
}

impl SpellChecker for WindowsSpellChecker {
    fn check(&self, text: &str, locale: &str) -> Result<Vec<SpellDiagnostic>, ErrorCode> {
        if text.len() > MAX_TEXT {
            return Err(ErrorCode::LimitExceeded { limit: LimitKind::SpellCheckSize });
        }
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let _com = Com::init();
        let factory = factory().map_err(|_| MISSING)?;
        if !supported(&factory, locale) {
            return Err(MISSING);
        }
        let tag = wide(locale);
        // SAFETY: `tag` is NUL-terminated and outlives the call.
        let checker = unsafe { factory.CreateSpellChecker(PCWSTR(tag.as_ptr())) }.map_err(|_| MISSING)?;
        let found = findings(&checker, text).map_err(|_| FAILED)?;
        Ok(found
            .into_iter()
            .filter_map(|(start16, len16, suggestions)| {
                let start = byte_offset(text, start16)?;
                let end = byte_offset(text, start16.checked_add(len16)?)?;
                let word = text.get(start..end)?;
                let tier = tier(word, &suggestions);
                Some(SpellDiagnostic { span: TextSpan { start, end }, tier, suggestions })
            })
            .collect())
    }
}

/// COM on this thread for one check; balanced on drop when this call initialised it.
struct Com(bool);

impl Com {
    fn init() -> Self {
        // SAFETY: plain COM initialisation of the calling thread; a thread already in a single
        // threaded apartment answers RPC_E_CHANGED_MODE and is used as it is.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok() && hr != RPC_E_CHANGED_MODE)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful CoInitializeEx of `Com::init` on this thread; every
            // COM object of the check was dropped before (declared after the guard).
            unsafe { CoUninitialize() };
        }
    }
}

fn factory() -> windows::core::Result<ISpellCheckerFactory> {
    // SAFETY: COM is initialised on this thread by the caller's `Com` guard.
    unsafe { CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER) }
}

fn supported(factory: &ISpellCheckerFactory, locale: &str) -> bool {
    let tag = wide(locale);
    // SAFETY: `tag` is NUL-terminated and outlives the call.
    unsafe { factory.IsSupported(PCWSTR(tag.as_ptr())) }.is_ok_and(|b| b.as_bool())
}

/// Each finding as (UTF-16 start, UTF-16 length, suggestions best first).
fn findings(checker: &ISpellChecker, text: &str) -> windows::core::Result<Vec<(u32, u32, Vec<String>)>> {
    let utf16 = wide(text);
    // SAFETY: `utf16` is NUL-terminated and outlives the enumeration below.
    let errors = unsafe { checker.Check(PCWSTR(utf16.as_ptr())) }?;
    let mut out = Vec::new();
    loop {
        let mut next = None;
        // SAFETY: `next` receives an owned interface pointer or stays `None` (S_FALSE at the end).
        if unsafe { errors.Next(&mut next) } != S_OK {
            break;
        }
        let Some(error) = next else { break };
        // SAFETY: plain getters on a live ISpellingError.
        let (start, len, action) = unsafe { (error.StartIndex()?, error.Length()?, error.CorrectiveAction()?) };
        let suggestions = if action == CORRECTIVE_ACTION_REPLACE {
            // SAFETY: the replacement is a CoTaskMem string owned by us after the call.
            unsafe { error.Replacement() }.ok().and_then(take_string).into_iter().collect()
        } else if action == CORRECTIVE_ACTION_GET_SUGGESTIONS {
            let from = usize::try_from(start).unwrap_or(usize::MAX);
            let to = from.saturating_add(usize::try_from(len).unwrap_or(0));
            let word: Vec<u16> = utf16.get(from..to).unwrap_or_default().iter().copied().chain([0]).collect();
            suggest(checker, &word)
        } else {
            Vec::new()
        };
        out.push((start, len, suggestions));
    }
    Ok(out)
}

/// Up to [`MAX_SUGGESTIONS`] replacements for the NUL-terminated `word`.
fn suggest(checker: &ISpellChecker, word: &[u16]) -> Vec<String> {
    // SAFETY: `word` is NUL-terminated and outlives the call.
    let Ok(found) = (unsafe { checker.Suggest(PCWSTR(word.as_ptr())) }) else { return Vec::new() };
    let mut out = Vec::new();
    while out.len() < MAX_SUGGESTIONS {
        let mut one = [PWSTR::null()];
        let mut fetched = 0_u32;
        // SAFETY: room for one string; on success it is a CoTaskMem string we now own.
        let hr = unsafe { found.Next(&mut one, Some(&raw mut fetched)) };
        if hr.is_err() || fetched == 0 {
            break;
        }
        if let Some(s) = take_string(one[0]) {
            out.push(s);
        }
    }
    out
}

/// Reads and frees a CoTaskMem string.
fn take_string(p: PWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    // SAFETY: `p` is a NUL-terminated string allocated by COM; it is freed exactly once here.
    unsafe {
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The byte offset of the UTF-16 index `index16` in `text`; `None` inside a surrogate pair or past
/// the end.
#[must_use]
pub fn byte_offset(text: &str, index16: u32) -> Option<usize> {
    let mut units = 0_u32;
    for (byte, c) in text.char_indices() {
        if units == index16 {
            return Some(byte);
        }
        if units > index16 {
            return None;
        }
        units += u32::try_from(c.len_utf16()).ok()?;
    }
    (units == index16).then_some(text.len())
}

/// A finding whose best suggestion differs only in tone marks or diacritics is
/// [`SpellTier::ToneDiacritic`]; anything else is a [`SpellTier::Typo`].
#[must_use]
pub fn tier(word: &str, suggestions: &[String]) -> SpellTier {
    match suggestions.first() {
        Some(best) if fold(best) == fold(word) && best != word => SpellTier::ToneDiacritic,
        _ => SpellTier::Typo,
    }
}

fn fold(s: &str) -> String {
    s.to_lowercase().nfd().filter(|c| !is_combining_mark(*c)).map(|c| if c == 'đ' { 'd' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn utf16_indices_map_to_utf8_byte_offsets() {
        let text = "Tôi viêt 😀 thư";
        assert_eq!(byte_offset(text, 0), Some(0));
        assert_eq!(byte_offset(text, 4), Some("Tôi ".len()));
        // The emoji is two UTF-16 units: its middle is not a character boundary.
        let emoji16 = u32::try_from("Tôi viêt ".encode_utf16().count()).unwrap();
        assert_eq!(byte_offset(text, emoji16 + 1), None);
        assert_eq!(byte_offset(text, emoji16 + 2), Some("Tôi viêt 😀".len()));
        let all = u32::try_from(text.encode_utf16().count()).unwrap();
        assert_eq!(byte_offset(text, all), Some(text.len()));
        assert_eq!(byte_offset(text, all + 1), None);
    }

    #[test]
    fn a_missing_tone_mark_is_told_apart_from_a_typo() {
        assert_eq!(tier("viêt", &["viết".into()]), SpellTier::ToneDiacritic);
        assert_eq!(tier("Dong", &["Đông".into()]), SpellTier::ToneDiacritic);
        assert_eq!(tier("tiêngs", &["tiếng".into()]), SpellTier::Typo);
        assert_eq!(tier("abc", &[]), SpellTier::Typo);
    }

    /// Runs only where Windows has the Vietnamese dictionary (added in Windows settings).
    #[test]
    fn windows_finds_vietnamese_typos_when_the_language_is_installed() {
        if !WindowsSpellChecker::supports("vi-VN") {
            assert_eq!(WindowsSpellChecker.check("Tôi viêt thư", "vi-VN"), Err(MISSING));
            return;
        }
        let ok = WindowsSpellChecker.check("Em gửi báo cáo quý IV đính kèm. Cảm ơn chị Bình.", "vi-VN").unwrap();
        assert!(ok.is_empty(), "{ok:?}");
        let text = "Tôi viêt thư bằng tiêngs Việt";
        let found = WindowsSpellChecker.check(text, "vi-VN").unwrap();
        let words: Vec<&str> = found.iter().map(|d| &text[d.span.start..d.span.end]).collect();
        assert!(words.contains(&"viêt") && words.contains(&"tiêngs"), "{words:?}");
        assert!(found.iter().any(|d| d.suggestions.iter().any(|s| s == "tiếng")), "{found:?}");
    }
}
