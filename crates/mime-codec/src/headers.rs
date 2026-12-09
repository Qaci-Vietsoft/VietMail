//! Raw header access for the few headers read as written: `Authentication-Results` (every
//! instance, top first) and the mailing-list unsubscribe headers (RFC 2369, RFC 8058).

/// Header block bytes read at most (a hostile message may claim an endless header block).
const MAX_HEADER_BLOCK: usize = 256 * 1024;
/// URIs read at most from one `List-Unsubscribe` header.
const MAX_UNSUBSCRIBE_URIS: usize = 16;
/// The exact `List-Unsubscribe-Post` value RFC 8058 defines.
const ONE_CLICK: &str = "List-Unsubscribe=One-Click";

/// Mass mail: a mailing list (`List-Id`, `List-Unsubscribe`, RFC 2919/2369), `Precedence:
/// bulk|list|junk`, or an automatic sender (`Auto-Submitted` other than `no`, RFC 3834).
#[must_use]
pub fn is_bulk(raw: &[u8]) -> bool {
    let has = |name: &str| !header_values(raw, name).is_empty();
    let precedence = header_values(raw, "Precedence")
        .iter()
        .any(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "bulk" | "list" | "junk"));
    let automatic = header_values(raw, "Auto-Submitted").iter().any(|v| !v.trim().eq_ignore_ascii_case("no"));
    has("List-Id") || has("List-Unsubscribe") || precedence || automatic
}

/// Every value of the header `name` (case-insensitive), unfolded, top of the message first.
#[must_use]
pub fn header_values(raw: &[u8], name: &str) -> Vec<String> {
    let block = header_block(raw);
    let text = String::from_utf8_lossy(block);
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with([' ', '\t']) {
            if let Some(value) = current.as_mut() {
                value.push(' ');
                value.push_str(line.trim());
            }
            continue;
        }
        if let Some(done) = current.take() {
            out.push(done);
        }
        if let Some((field, value)) = line.split_once(':')
            && field.trim_end().eq_ignore_ascii_case(name)
        {
            current = Some(value.trim().to_owned());
        }
    }
    out.extend(current);
    out
}

/// The header block (up to the first empty line), bounded.
fn header_block(raw: &[u8]) -> &[u8] {
    let raw = raw.get(..MAX_HEADER_BLOCK).unwrap_or(raw);
    let end = raw
        .windows(2)
        .enumerate()
        .find(|(i, w)| *w == b"\n\n" || (*w == b"\r\n" && raw.get(i + 2..i + 4) == Some(b"\r\n".as_slice())))
        .map_or(raw.len(), |(i, _)| i);
    raw.get(..end).unwrap_or(raw)
}

/// How a mailing list offers to unsubscribe (RFC 2369 `List-Unsubscribe`, RFC 8058
/// `List-Unsubscribe-Post`). Plain `http:` URIs are ignored: unsubscribing never downgrades.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListUnsubscribe {
    /// The first `https:` URI.
    pub https: Option<String>,
    /// The first `mailto:` URI (whole, with its `?subject=` / `?body=` if any).
    pub mailto: Option<String>,
    /// `List-Unsubscribe-Post: List-Unsubscribe=One-Click` is present with an `https:` URI:
    /// one `POST` unsubscribes, no page to open.
    pub one_click: bool,
}

/// The unsubscribe options of a message, `None` when it offers no usable one.
#[must_use]
pub fn list_unsubscribe(raw: &[u8]) -> Option<ListUnsubscribe> {
    let header = header_values(raw, "List-Unsubscribe").into_iter().next()?;
    let mut found = ListUnsubscribe::default();
    // `<uri>, <uri>`: only bracketed URIs count (RFC 2369 §2).
    for part in header.split('<').skip(1).take(MAX_UNSUBSCRIBE_URIS) {
        let Some((uri, _)) = part.split_once('>') else { continue };
        let uri: String = uri.chars().filter(|c| !c.is_whitespace()).collect();
        let scheme = uri.split_once(':').map(|(s, _)| s.to_ascii_lowercase());
        match scheme.as_deref() {
            Some("https") if found.https.is_none() => found.https = Some(uri),
            Some("mailto") if found.mailto.is_none() => found.mailto = Some(uri),
            _ => {}
        }
    }
    found.one_click = found.https.is_some()
        && header_values(raw, "List-Unsubscribe-Post").iter().any(|v| v.trim().eq_ignore_ascii_case(ONE_CLICK));
    (found.https.is_some() || found.mailto.is_some()).then_some(found)
}

/// A `mailto:` URI (RFC 6068), decoded: what a draft created from it holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mailto {
    pub to: Vec<String>,
    pub subject: Option<String>,
    pub body: Option<String>,
}

/// Decodes a `mailto:` URI; `None` when it is not one or names no recipient. Header fields
/// other than `to`, `subject` and `body` (`cc`, `bcc`, `in-reply-to`…) are ignored.
#[must_use]
pub fn parse_mailto(uri: &str) -> Option<Mailto> {
    let rest = uri.get(..7).filter(|s| s.eq_ignore_ascii_case("mailto:")).and_then(|_| uri.get(7..))?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut out = Mailto::default();
    let add_to = |list: &str, out: &mut Mailto| {
        out.to.extend(percent_decode(list).split(',').map(str::trim).filter(|a| a.contains('@')).map(str::to_owned));
    };
    add_to(path, &mut out);
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        match key.to_ascii_lowercase().as_str() {
            "to" => add_to(value, &mut out),
            "subject" if out.subject.is_none() => out.subject = Some(percent_decode(value)),
            "body" if out.body.is_none() => out.body = Some(percent_decode(value)),
            _ => {}
        }
    }
    (!out.to.is_empty()).then_some(out)
}

/// `%XX` escapes decoded as UTF-8 (invalid sequences replaced); a malformed escape stays as is.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (b, hex) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const NEWSLETTER: &[u8] = b"From: news@lists.example\r\n\
List-Unsubscribe: <mailto:unsub@lists.example?subject=unsubscribe>,\r\n <https://lists.example/unsub/123>\r\n\
List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\
Subject: Tin tuc\r\n\r\nList-Unsubscribe: <https://body.example/not-a-header>\r\n";

    #[test]
    fn rfc_8058_one_click_with_a_mailto_alternative() {
        assert_eq!(
            list_unsubscribe(NEWSLETTER),
            Some(ListUnsubscribe {
                https: Some("https://lists.example/unsub/123".into()),
                mailto: Some("mailto:unsub@lists.example?subject=unsubscribe".into()),
                one_click: true,
            })
        );
    }

    #[test]
    fn http_is_never_used_and_post_without_https_is_not_one_click() {
        let raw = b"List-Unsubscribe: <http://lists.example/u>, <mailto:u@lists.example>\r\n\
List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\r\n";
        assert_eq!(
            list_unsubscribe(raw),
            Some(ListUnsubscribe { https: None, mailto: Some("mailto:u@lists.example".into()), one_click: false })
        );
        assert_eq!(list_unsubscribe(b"List-Unsubscribe: <http://lists.example/u>\r\n\r\n"), None);
        assert_eq!(list_unsubscribe(b"Subject: x\r\n\r\n"), None);
        // An https URI without the Post header: a page to open, not a one-click POST.
        let page = list_unsubscribe(b"List-Unsubscribe: <https://l.example/u>\r\n\r\n").unwrap();
        assert!(!page.one_click);
    }

    #[test]
    fn header_values_are_unfolded_in_order_and_stop_at_the_body() {
        let raw = b"Authentication-Results: mx.ours.example;\r\n\tdmarc=fail\r\nX: y\r\n\
authentication-results: forged.example; dmarc=pass\r\n\r\nAuthentication-Results: body\r\n";
        assert_eq!(
            header_values(raw, "Authentication-Results"),
            vec!["mx.ours.example; dmarc=fail".to_owned(), "forged.example; dmarc=pass".to_owned()]
        );
        assert_eq!(header_values(b"A: 1\n\nA: 2\n", "a"), vec!["1".to_owned()]);
    }

    #[test]
    fn mailto_recipients_subject_and_body_are_decoded() {
        assert_eq!(
            parse_mailto("mailto:unsub@lists.example?subject=H%E1%BB%A7y%20%C4%91%C4%83ng%20k%C3%BD&body=stop&cc=x@y.example"),
            Some(Mailto {
                to: vec!["unsub@lists.example".into()],
                subject: Some("Hủy đăng ký".into()),
                body: Some("stop".into()),
            })
        );
        assert_eq!(
            parse_mailto("MAILTO:?to=a@l.example,b@l.example").map(|m| m.to),
            Some(vec!["a@l.example".to_owned(), "b@l.example".to_owned()])
        );
        assert_eq!(parse_mailto("mailto:?subject=x"), None);
        assert_eq!(parse_mailto("https://l.example"), None);
        assert_eq!(percent_decode("100%"), "100%");
    }

    proptest! {
        #[test]
        fn hostile_headers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..400)) {
            let _ = list_unsubscribe(&bytes);
            let _ = header_values(&bytes, "List-Unsubscribe");
        }

        #[test]
        fn hostile_mailto_never_panics(s in any::<String>()) {
            let _ = parse_mailto(&format!("mailto:{s}"));
        }
    }
}
