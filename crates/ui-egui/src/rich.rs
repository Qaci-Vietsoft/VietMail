//! Rich compose for the demo: the user writes light markup in a plain text box (the toolbar
//! inserts it), and the HTML body is generated from it, escaped, on save.
//!
//! - `**đậm**`, `*nghiêng*`, `__gạch chân__`, `[chữ](https://…)` (only `https:`, `http:` and
//!   `mailto:` links);
//! - a line starting with `- ` is a list item, `> ` a quote, `|` a table row (`|---|` rows are
//!   separators; the row before one is the header);
//! - a blank line ends a paragraph, a single line break stays a `<br>`.
//!
//! Everything else is text: `<`, `>`, `&` and quotes are escaped, so no markup of the user's
//! (or of a quoted message) ever reaches the HTML as tags.
//!
//! The editor shows the markup live ([`runs`]): bold, italic and underlined text in their
//! style, the `**` `*` `__` markers hidden.

use std::ops::Range;

/// The emoji offered by the toolbar.
pub const EMOJI: [&str; 16] = ["😀", "😊", "😂", "👍", "🙏", "🎉", "❤️", "👏", "✅", "❌", "⚠️", "📌", "📎", "📅", "☕", "🇻🇳"];

/// A table skeleton the toolbar inserts.
pub const TABLE_TEMPLATE: &str = "\n| Cột 1 | Cột 2 | Cột 3 |\n|---|---|---|\n|  |  |  |\n";

/// The HTML body for `text`.
#[must_use]
pub fn to_html(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut i = 0;
    while let Some(line) = lines.get(i).copied() {
        let kind = kind_of(line);
        if kind != Kind::Text || line.trim().is_empty() {
            flush_paragraph(&mut out, &mut paragraph);
        }
        match kind {
            Kind::Text => {
                if !line.trim().is_empty() {
                    paragraph.push(line);
                }
                i += 1;
            }
            Kind::Item | Kind::Quote | Kind::Row => {
                let run: Vec<&str> = lines.iter().skip(i).copied().take_while(|l| kind_of(l) == kind).collect();
                i += run.len();
                match kind {
                    Kind::Item => list(&mut out, &run),
                    Kind::Quote => quote(&mut out, &run),
                    _ => table(&mut out, &run),
                }
            }
        }
    }
    flush_paragraph(&mut out, &mut paragraph);
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Item,
    Quote,
    Row,
}

fn kind_of(line: &str) -> Kind {
    let t = line.trim_start();
    if t.starts_with("- ") {
        Kind::Item
    } else if t.starts_with('>') {
        Kind::Quote
    } else if t.starts_with('|') {
        Kind::Row
    } else {
        Kind::Text
    }
}

fn flush_paragraph(out: &mut String, paragraph: &mut Vec<&str>) {
    if paragraph.is_empty() {
        return;
    }
    let body: Vec<String> = paragraph.iter().map(|l| inline(l)).collect();
    out.push_str(&format!("<p>{}</p>", body.join("<br>")));
    paragraph.clear();
}

fn list(out: &mut String, items: &[&str]) {
    out.push_str("<ul>");
    for item in items {
        let text = item.trim_start().strip_prefix("- ").unwrap_or(item);
        out.push_str(&format!("<li>{}</li>", inline(text)));
    }
    out.push_str("</ul>");
}

fn quote(out: &mut String, lines: &[&str]) {
    let body: Vec<String> = lines
        .iter()
        .map(|l| {
            let t = l.trim_start().strip_prefix('>').unwrap_or(l);
            inline(t.strip_prefix(' ').unwrap_or(t))
        })
        .collect();
    out.push_str(&format!("<blockquote>{}</blockquote>", body.join("<br>")));
}

fn cells(row: &str) -> Vec<&str> {
    let inner = row.trim().trim_start_matches('|');
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    inner.split('|').map(str::trim).collect()
}

fn is_separator(row: &str) -> bool {
    cells(row).iter().all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':')))
}

fn table(out: &mut String, rows: &[&str]) {
    out.push_str("<table border=\"1\" cellpadding=\"4\" style=\"border-collapse:collapse\">");
    let header = rows.get(1).is_some_and(|r| is_separator(r));
    for (n, row) in rows.iter().enumerate() {
        if is_separator(row) {
            continue;
        }
        let tag = if header && n == 0 { "th" } else { "td" };
        out.push_str("<tr>");
        for cell in cells(row) {
            out.push_str(&format!("<{tag}>{}</{tag}>", inline(cell)));
        }
        out.push_str("</tr>");
    }
    out.push_str("</table>");
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

/// A link target the body may carry.
fn safe_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:"))
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A pair of markers around `rest`'s start: (marker, tag, inner length in bytes).
fn emphasis(rest: &str) -> Option<(&'static str, &'static str, usize)> {
    [("**", "b"), ("__", "u"), ("*", "i")].into_iter().find_map(|(marker, tag)| {
        let after = rest.strip_prefix(marker)?;
        let end = after.find(marker)?;
        (end > 0).then_some((marker, tag, end))
    })
}

/// A safe `[label](url)` at `rest`'s start: (label, url, length in bytes).
fn link(rest: &str) -> Option<(&str, &str, usize)> {
    let after = rest.strip_prefix('[')?;
    let close = after.find("](")?;
    let url_end = after.get(close + 2..)?.find(')')?;
    let label = after.get(..close)?;
    let url = after.get(close + 2..close + 2 + url_end)?;
    safe_url(url).then_some((label, url, close + 4 + url_end))
}

/// `**bold**`, `*italic*`, `__underline__`, `[text](url)`; the rest escaped.
fn inline(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some((marker, tag, end)) = emphasis(rest) {
            let inner = rest.get(marker.len()..marker.len() + end).unwrap_or_default();
            out.push_str(&format!("<{tag}>{}</{tag}>", inline(inner)));
            rest = rest.get(2 * marker.len() + end..).unwrap_or_default();
            continue;
        }
        if let Some((label, url, len)) = link(rest) {
            out.push_str(&format!("<a href=\"{}\">{}</a>", escape(url), escape(label)));
            rest = rest.get(len..).unwrap_or_default();
            continue;
        }
        let mut chars = rest.chars();
        if let Some(c) = chars.next() {
            out.push_str(&escape(c.encode_utf8(&mut [0; 4])));
        }
        rest = chars.as_str();
    }
    out
}

/// `text` with the characters `chars` (a char range, start ≤ end) wrapped in `before`/`after`;
/// with no selection the markers go at the end. Returns the new text.
#[must_use]
pub fn wrap(text: &str, chars: Option<(usize, usize)>, before: &str, after: &str) -> String {
    let byte = |n: usize| text.char_indices().nth(n).map_or(text.len(), |(b, _)| b);
    match chars {
        Some((start, end)) if start < end => {
            let (s, e) = (byte(start), byte(end));
            format!(
                "{}{before}{}{after}{}",
                text.get(..s).unwrap_or_default(),
                text.get(s..e).unwrap_or_default(),
                text.get(e..).unwrap_or_default()
            )
        }
        Some((at, _)) => {
            let b = byte(at);
            format!("{}{before}{after}{}", text.get(..b).unwrap_or_default(), text.get(b..).unwrap_or_default())
        }
        None => format!("{text}{before}{after}"),
    }
}

/// The list button: the line holding the caret (a char index) becomes a `- ` item, or stops
/// being one. Returns the new text and caret.
#[must_use]
pub fn bullet(text: &str, caret: usize) -> (String, usize) {
    let at = text.char_indices().nth(caret).map_or(text.len(), |(b, _)| b);
    let line_start = text.get(..at).and_then(|t| t.rfind('\n')).map_or(0, |i| i + 1);
    let line = text.get(line_start..).unwrap_or_default();
    let (before, rest) = (text.get(..line_start).unwrap_or_default(), line);
    match rest.strip_prefix("- ") {
        Some(stripped) => (format!("{before}{stripped}"), caret.saturating_sub(2)),
        None => (format!("{before}- {rest}"), caret + 2),
    }
}

/// How a run of the editor's text is drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// A `[label](url)` link, drawn as written in the link colour.
    pub link: bool,
    /// A `**` `*` `__` marker: hidden.
    pub marker: bool,
}

/// The editor's text cut into styled runs (byte ranges covering all of `text`, in order), the
/// same markup [`to_html`] reads.
#[must_use]
pub fn runs(text: &str) -> Vec<(Range<usize>, Style)> {
    let mut out = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        scan(line, offset, Style::default(), &mut out);
        offset += line.len();
    }
    out
}

fn scan(text: &str, offset: usize, style: Style, out: &mut Vec<(Range<usize>, Style)>) {
    let push = |range: Range<usize>, style: Style, out: &mut Vec<(Range<usize>, Style)>| {
        if !range.is_empty() {
            out.push((offset + range.start..offset + range.end, style));
        }
    };
    let (mut i, mut plain) = (0, 0);
    while let Some(rest) = text.get(i..).filter(|r| !r.is_empty()) {
        if let Some((marker, tag, end)) = emphasis(rest) {
            push(plain..i, style, out);
            let m = marker.len();
            let marker_style = Style { marker: true, ..style };
            push(i..i + m, marker_style, out);
            let inner = Style {
                bold: style.bold || tag == "b",
                italic: style.italic || tag == "i",
                underline: style.underline || tag == "u",
                ..style
            };
            scan(text.get(i + m..i + m + end).unwrap_or_default(), offset + i + m, inner, out);
            push(i + m + end..i + 2 * m + end, marker_style, out);
            i += 2 * m + end;
            plain = i;
            continue;
        }
        if let Some((_, _, len)) = link(rest) {
            push(plain..i, style, out);
            push(i..i + len, Style { link: true, ..style }, out);
            i += len;
            plain = i;
            continue;
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    push(plain..text.len(), style, out);
}

/// B / I / U on the selection `chars` (a char range): wraps it in `marker`, or unwraps it when
/// it is already wrapped. Returns the new text and the selection over the same words.
#[must_use]
pub fn toggle(text: &str, chars: Option<(usize, usize)>, marker: &str) -> (String, (usize, usize)) {
    let byte = |n: usize| text.char_indices().nth(n).map_or(text.len(), |(b, _)| b);
    let n = marker.chars().count();
    let total = text.chars().count();
    let (start, end) = chars.unwrap_or((total, total));
    if start < end && start >= n {
        let (before, after) = (byte(start - n), byte(end));
        if text.get(before..byte(start)) == Some(marker) && text.get(after..).is_some_and(|t| t.starts_with(marker)) {
            let unwrapped = format!(
                "{}{}{}",
                text.get(..before).unwrap_or_default(),
                text.get(byte(start)..after).unwrap_or_default(),
                text.get(after + marker.len()..).unwrap_or_default()
            );
            return (unwrapped, (start - n, end - n));
        }
    }
    (wrap(text, chars, marker, marker), (start + n, end.max(start) + n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn underline_and_nesting_become_html() {
        assert_eq!(to_html("__gạch__ và **đậm *nghiêng* nữa**"), "<p><u>gạch</u> và <b>đậm <i>nghiêng</i> nữa</b></p>");
        assert_eq!(to_html("**__cả hai__**"), "<p><b><u>cả hai</u></b></p>");
        assert_eq!(to_html("tên_biến __ đơn"), "<p>tên_biến __ đơn</p>", "no closing pair: kept as text");
    }

    #[test]
    fn runs_style_the_words_and_hide_matched_markers() {
        let text = "Chào **anh An**,\n*gấp* [đây](https://a.vn) __x__ **chưa";
        let shown: Vec<(&str, Style)> = runs(text).into_iter().map(|(r, s)| (&text[r], s)).collect();
        let bold = Style { bold: true, ..Style::default() };
        let marker = Style { marker: true, ..Style::default() };
        assert_eq!(shown[0], ("Chào ", Style::default()));
        assert_eq!(shown[1], ("**", marker));
        assert_eq!(shown[2], ("anh An", bold));
        assert_eq!(shown[3], ("**", marker));
        assert_eq!(shown[4], (",\n", Style::default()));
        assert_eq!(shown[6], ("gấp", Style { italic: true, ..Style::default() }));
        assert!(shown.iter().any(|(t, s)| *t == "[đây](https://a.vn)" && s.link));
        assert!(shown.iter().any(|(t, s)| *t == "x" && s.underline));
        assert_eq!(shown.last().map(|(t, s)| (*t, s.marker)), Some((" **chưa", false)), "unmatched: shown");
        // The runs cover the text exactly.
        let joined: String = shown.iter().map(|(t, _)| *t).collect();
        assert_eq!(joined, text);
        // Markers do not pair across lines.
        assert!(runs("**a\nb**").iter().all(|(_, s)| !s.marker && !s.bold));
    }

    #[test]
    fn the_list_button_toggles_the_caret_line() {
        assert_eq!(bullet("Mục một\nMục hai", 10), ("Mục một\n- Mục hai".to_owned(), 12));
        assert_eq!(bullet("Mục một\n- Mục hai", 12), ("Mục một\nMục hai".to_owned(), 10));
        assert_eq!(bullet("", 0), ("- ".to_owned(), 2));
        assert_eq!(bullet("a\n", 2), ("a\n- ".to_owned(), 4));
    }

    #[test]
    fn toggling_wraps_then_unwraps_the_selection() {
        let (bold, sel) = toggle("Họp lúc 9h", Some((4, 7)), "**");
        assert_eq!((bold.as_str(), sel), ("Họp **lúc** 9h", (6, 9)));
        let (plain, sel) = toggle(&bold, Some(sel), "**");
        assert_eq!((plain.as_str(), sel), ("Họp lúc 9h", (4, 7)));
        let (under, _) = toggle("a", None, "__");
        assert_eq!(under, "a____");
    }

    #[test]
    fn markup_becomes_escaped_html() {
        let html = to_html("Kính gửi **anh An**,\nEm gửi *bản mới* tại [đây](https://vietsoft.vn/a?b=1&c=2).\n\n- Mục 1\n- Mục <2>");
        assert_eq!(
            html,
            "<p>Kính gửi <b>anh An</b>,<br>Em gửi <i>bản mới</i> tại <a href=\"https://vietsoft.vn/a?b=1&amp;c=2\">đây</a>.</p>\
             <ul><li>Mục 1</li><li>Mục &lt;2&gt;</li></ul>"
        );
    }

    #[test]
    fn tables_quotes_and_hostile_input() {
        let html = to_html("| Tên | Điểm |\n|---|---|\n| An | 9 |\n> trích dẫn <script>");
        assert_eq!(
            html,
            "<table border=\"1\" cellpadding=\"4\" style=\"border-collapse:collapse\"><tr><th>Tên</th><th>Điểm</th></tr>\
             <tr><td>An</td><td>9</td></tr></table><blockquote>trích dẫn &lt;script&gt;</blockquote>"
        );
        let js = to_html("[bấm](javascript:alert(1)) <img src=x onerror=1>");
        assert!(!js.contains("<a") && !js.contains("<img"), "{js}");
        assert_eq!(to_html("**chưa đóng"), "<p>**chưa đóng</p>");
    }

    #[test]
    fn wrapping_selections_counts_characters_not_bytes() {
        assert_eq!(wrap("Họp lúc 9h", Some((4, 7)), "**", "**"), "Họp **lúc** 9h");
        assert_eq!(wrap("Họp", Some((1, 1)), "*", "*"), "H**ọp");
        assert_eq!(wrap("Họp", None, "[", "](https://)"), "Họp[](https://)");
    }
}
