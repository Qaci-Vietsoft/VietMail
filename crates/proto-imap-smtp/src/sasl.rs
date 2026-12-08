//! SASL initial responses: `XOAUTH2` (Google / Microsoft) and `PLAIN` (RFC 4616). Results are
//! wiped from memory on drop.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use vietmail_core_types::{ErrorCode, InputField};
use zeroize::Zeroizing;

/// `base64("user=" user "\x01auth=Bearer " token "\x01\x01")`.
///
/// # Errors
/// `invalid_input { account }` when a field contains a SASL separator.
pub fn xoauth2(user: &str, access_token: &str) -> Result<Zeroizing<String>, ErrorCode> {
    if user.contains(['\x01', '\0']) || access_token.contains(['\x01', '\0', ' ']) || access_token.is_empty() {
        return Err(ErrorCode::InvalidInput { field: InputField::Account });
    }
    let raw = Zeroizing::new(format!("user={user}\x01auth=Bearer {access_token}\x01\x01"));
    Ok(Zeroizing::new(STANDARD.encode(raw.as_bytes())))
}

/// `base64("\0" user "\0" password)`.
///
/// # Errors
/// `invalid_input { account }` when a field contains NUL.
pub fn plain(user: &str, password: &str) -> Result<Zeroizing<String>, ErrorCode> {
    if user.contains('\0') || password.contains('\0') {
        return Err(ErrorCode::InvalidInput { field: InputField::Account });
    }
    let raw = Zeroizing::new(format!("\0{user}\0{password}"));
    Ok(Zeroizing::new(STANDARD.encode(raw.as_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// multi-account › Đăng nhập Gmail bằng OAuth 2.0 + PKCE: IMAP/SMTP authenticate with XOAUTH2.
    #[test]
    fn xoauth2_matches_googles_documented_example() {
        // https://developers.google.com/gmail/imap/xoauth2-protocol
        let s = xoauth2("someuser@example.com", "ya29.vF9dft4qmTc2Nvb3RlckBhdHRhdmlzdGEuY29tCg").unwrap();
        assert_eq!(
            s.as_str(),
            "dXNlcj1zb21ldXNlckBleGFtcGxlLmNvbQFhdXRoPUJlYXJlciB5YTI5LnZGOWRmdDRxbVRjMk52YjNSbGNrQmhkSFJoZG1semRHRXVZMjl0Q2cBAQ=="
        );
        assert!(xoauth2("a\x01b", "t").is_err());
        assert!(xoauth2("a", "").is_err());
    }

    #[test]
    fn plain_encoding() {
        assert_eq!(plain("tim", "tanstaaftanstaaf").unwrap().as_str(), "AHRpbQB0YW5zdGFhZnRhbnN0YWFm");
        assert!(plain("a\0", "b").is_err());
    }
}
