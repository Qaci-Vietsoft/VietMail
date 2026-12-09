//! Rich compose for the demo: the user writes light markup in a plain text box (the toolbar
//! inserts it), and the HTML body is generated from it, escaped, on save.
//!
//! - `**đậm**`, `*nghiêng*`, `[chữ](https://…)` (only `https:`, `http:` and `mailto:` links);
//! - a line starting with `- ` is a list item, `> ` a quote, `|` a table row (`|---|` rows are
//!   separators; the row before one is the header);
//! - a blank line ends a paragraph, a single line break stays a `<br>`.
//!
//! Everything else is text: `<`, `>`, `&` and quotes are escaped, so no markup of the user's
//! (or of a quoted message) ever reaches the HTML as tags.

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

/// `**bold**`, `*italic*`, `[text](url)`; the rest escaped.
fn inline(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("**")
            && let Some(end) = after.find("**")
            && end > 0
        {
            out.push_str(&format!("<b>{}</b>", inline(after.get(..end).unwrap_or_default())));
            rest = after.get(end + 2..).unwrap_or_default();
            continue;
        }
        if let Some(after) = rest.strip_prefix('*')
            && let Some(end) = after.find('*')
            && end > 0
        {
            out.push_str(&format!("<i>{}</i>", inline(after.get(..end).unwrap_or_default())));
            rest = after.get(end + 1..).unwrap_or_default();
            continue;
        }
        if let Some(after) = rest.strip_prefix('[')
            && let Some(close) = after.find("](")
            && let Some(url_end) = after.get(close + 2..).and_then(|u| u.find(')'))
        {
            let label = after.get(..close).unwrap_or_default();
            let url = after.get(close + 2..close + 2 + url_end).unwrap_or_default();
            if safe_url(url) {
                out.push_str(&format!("<a href=\"{}\">{}</a>", escape(url), escape(label)));
                rest = after.get(close + 3 + url_end..).unwrap_or_default();
                continue;
            }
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

#[cfg(test)]
mod tests {
    use super::*;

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
