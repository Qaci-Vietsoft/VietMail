//! In-process SAPI recognition, usable by the unpackaged desktop with an installed recognizer.

use std::ffi::c_void;

use vietmail_core_types::{DictationChunk, DictationEvent, ErrorCode, RequiredCapability, SpeechLocale};
use windows::Devices::Enumeration::{DeviceAccessInformation, DeviceAccessStatus, DeviceClass};
use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::Globalization::LocaleNameToLCID;
use windows::Win32::Media::Speech::{
    ISpMMSysAudio, ISpObjectTokenCategory, ISpRecoContext, ISpRecoGrammar, ISpRecoResult, ISpRecognizer,
    SPCAT_RECOGNIZERS, SPEI_END_SR_STREAM, SPEI_FALSE_RECOGNITION, SPEI_HYPOTHESIS, SPEI_RECOGNITION, SPEI_RESERVED1,
    SPEI_RESERVED2, SPET_LPARAM_IS_OBJECT, SPET_LPARAM_IS_POINTER, SPET_LPARAM_IS_STRING, SPET_LPARAM_IS_TOKEN,
    SPEVENT, SPEVENTENUM, SPLO_STATIC, SPRS_ACTIVE, SPRST_INACTIVE_WITH_PURGE, SpInprocRecognizer, SpMMAudioIn,
    SpObjectTokenCategory,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::core::{HSTRING, IUnknown, Interface, PCWSTR, PWSTR};

use super::{RECOGNITION, failure};

pub(super) struct Dictation {
    recognizer: ISpRecognizer,
    context: ISpRecoContext,
    _grammar: ISpRecoGrammar,
}

impl Dictation {
    pub(super) fn start(locale: &SpeechLocale) -> Result<Self, ErrorCode> {
        let language = HSTRING::from(&locale.0);
        let missing = ErrorCode::CapabilityMissing { capability: RequiredCapability::SpeechRecognition };
        // SAFETY: HSTRING supplies a live, NUL-terminated locale name for the duration of the call.
        let lcid = unsafe { LocaleNameToLCID(PCWSTR(language.as_ptr()), 0) };
        if lcid == 0 || locale.0.is_empty() || locale.0.contains('\0') {
            return Err(missing);
        }
        let filter = HSTRING::from(format!("Language={:x}", lcid & 0xffff));
        // SAFETY: This runs in the initialized speech MTA. COM initializes the returned
        // interfaces, and both category and attribute strings are valid for each call.
        let token = unsafe {
            let category: ISpObjectTokenCategory =
                CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_INPROC_SERVER).map_err(map_error)?;
            category.SetId(SPCAT_RECOGNIZERS, false).map_err(|_| missing.clone())?;
            let tokens = category.EnumTokens(PCWSTR(filter.as_ptr()), PCWSTR::null()).map_err(map_error)?;
            let mut count = 0;
            tokens.GetCount(&mut count).map_err(map_error)?;
            if count == 0 {
                return Err(missing);
            }
            tokens.Item(0).map_err(map_error)?
        };
        check_microphone()?;
        // SAFETY: All interfaces were created or retrieved in this MTA and remain live during
        // their calls. The null topic selects generic dictation; no custom grammar is loaded.
        unsafe {
            let recognizer: ISpRecognizer =
                CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_INPROC_SERVER).map_err(map_error)?;
            recognizer.SetRecognizer(&token).map_err(map_error)?;
            let input: ISpMMSysAudio = CoCreateInstance(&SpMMAudioIn, None, CLSCTX_INPROC_SERVER).map_err(map_error)?;
            // SpMMAudioIn initially uses WAVE_MAPPER, the default capture device.
            recognizer.SetInput(&input, true).map_err(map_error)?;
            let context = recognizer.CreateRecoContext().map_err(map_error)?;
            context.SetNotifyWin32Event().map_err(map_error)?;
            let interests = speech_events();
            context.SetInterest(interests, interests).map_err(map_error)?;
            let grammar = context.CreateGrammar(1).map_err(map_error)?;
            grammar
                .LoadDictation(PCWSTR::null(), SPLO_STATIC)
                .map_err(|error| if error.code() == E_ACCESSDENIED { map_error(error) } else { missing })?;
            grammar.SetDictationState(SPRS_ACTIVE).map_err(map_error)?;
            Ok(Self { recognizer, context, _grammar: grammar })
        }
    }

    pub(super) fn poll(&self) -> Result<Vec<DictationEvent>, ErrorCode> {
        let mut events = Vec::new();
        // Bound work even if the microphone produces events faster than the UI consumes them.
        for _ in 0..64 {
            let mut event = Event(SPEVENT::default());
            let mut fetched = 0;
            // SAFETY: GetEvents may write exactly one SPEVENT and a count, both valid out pointers.
            unsafe { self.context.GetEvents(1, &mut event.0, &mut fetched) }.map_err(map_error)?;
            if fetched == 0 {
                break;
            }
            match event.id() {
                SPEI_HYPOTHESIS | SPEI_RECOGNITION => {
                    let text = event.recognized_text()?;
                    events.push(DictationEvent::Chunk {
                        chunk: DictationChunk { text, is_final: event.id() == SPEI_RECOGNITION },
                    });
                }
                SPEI_FALSE_RECOGNITION => events.push(DictationEvent::ClearInterim),
                SPEI_END_SR_STREAM => {
                    events.push(DictationEvent::Stopped);
                    break;
                }
                _ => {}
            }
        }
        Ok(events)
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        // SAFETY: The recognizer is live on its owning MTA. Deactivating it releases capture
        // and purges stale recognition before its COM references are dropped.
        let _ = unsafe { self.recognizer.SetRecoState(SPRST_INACTIVE_WITH_PURGE) };
    }
}

struct Event(SPEVENT);

impl Event {
    fn id(&self) -> SPEVENTENUM {
        SPEVENTENUM(self.0._bitfield & 0xffff)
    }

    fn parameter_type(&self) -> i32 {
        self.0._bitfield >> 16
    }

    fn recognized_text(&self) -> Result<String, ErrorCode> {
        if self.parameter_type() != SPET_LPARAM_IS_OBJECT.0 || self.0.lParam.0 == 0 {
            return Err(failure(RECOGNITION));
        }
        let raw = self.0.lParam.0 as *mut c_void;
        // SAFETY: The SAPI recognition event owns a live COM interface pointer. The borrowed
        // wrapper does not consume it; QueryInterface acquires a separate owned result reference.
        let unknown = unsafe { IUnknown::from_raw_borrowed(&raw) }.ok_or_else(|| failure(RECOGNITION))?;
        let result: ISpRecoResult = unknown.cast().map_err(map_error)?;
        let mut text = PWSTR::null();
        let mut spacing = 0;
        // SAFETY: Both out pointers are live. SAPI returns a COM-allocated, NUL-terminated string.
        unsafe { result.GetText(0, u32::MAX, true, &mut text, Some(&mut spacing)) }.map_err(map_error)?;
        // SAFETY: A successful GetText yielded a live wide string (or null for no text).
        // CoTaskMemFree releases the buffer even if UTF-16 conversion fails.
        let mut decoded = unsafe {
            let decoded = if text.is_null() { Ok(String::new()) } else { text.to_string() };
            CoTaskMemFree(Some(text.0.cast()));
            decoded
        }
        .map_err(|_| failure(RECOGNITION))?;
        if !decoded.is_empty() && !decoded.ends_with(char::is_whitespace) {
            // SPDISPLAYATTRIBUTES exposes one or two trailing spaces between separate phrases.
            const ONE_SPACE: u8 = 2;
            const TWO_SPACES: u8 = 4;
            if spacing & TWO_SPACES != 0 {
                decoded.push_str("  ");
            } else if spacing & ONE_SPACE != 0 {
                decoded.push(' ');
            }
        }
        Ok(decoded)
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        let raw = self.0.lParam.0 as *mut c_void;
        if raw.is_null() {
            return;
        }
        match self.parameter_type() {
            kind if kind == SPET_LPARAM_IS_OBJECT.0 || kind == SPET_LPARAM_IS_TOKEN.0 => {
                // SAFETY: GetEvents transferred one owned COM reference for this parameter.
                drop(unsafe { IUnknown::from_raw(raw) });
            }
            kind if kind == SPET_LPARAM_IS_POINTER.0 || kind == SPET_LPARAM_IS_STRING.0 => {
                // SAFETY: These SAPI event payloads are allocated with the COM task allocator.
                unsafe { CoTaskMemFree(Some(raw.cast_const())) };
            }
            _ => {}
        }
    }
}

fn speech_events() -> u64 {
    // SAPI's SPFEI macro includes both reserved bits in every interest mask.
    [SPEI_RESERVED1, SPEI_RESERVED2, SPEI_HYPOTHESIS, SPEI_RECOGNITION, SPEI_FALSE_RECOGNITION, SPEI_END_SR_STREAM]
        .into_iter()
        .fold(0, |mask, event| mask | (1_u64 << event.0))
}

fn check_microphone() -> Result<(), ErrorCode> {
    let status = DeviceAccessInformation::CreateFromDeviceClass(DeviceClass::AudioCapture)
        .and_then(|device| device.CurrentStatus());
    match status {
        Ok(DeviceAccessStatus::DeniedByUser | DeviceAccessStatus::DeniedBySystem) => {
            Err(ErrorCode::MicrophonePermissionDenied)
        }
        Err(error) if error.code() == E_ACCESSDENIED => Err(ErrorCode::MicrophonePermissionDenied),
        _ => Ok(()), // SAPI's capture operation also reports a device or permission failure.
    }
}

fn map_error(error: windows::core::Error) -> ErrorCode {
    match error.code().0.cast_unsigned() {
        0x8007_0005 => ErrorCode::MicrophonePermissionDenied, // E_ACCESSDENIED
        // SAPI's SPERR_NO_DRIVER and SPERR_AUDIO_NOT_FOUND.
        0x8004_5009 | 0x8004_5078 => ErrorCode::CapabilityMissing { capability: RequiredCapability::SpeechRecognition },
        _ => failure(RECOGNITION),
    }
}
