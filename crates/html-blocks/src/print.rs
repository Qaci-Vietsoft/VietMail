//! The static print page of a message (email-messaging › Safe Static Print Rendering).
//!
//! [`print_html`] writes a [`PrintDocument`] as one self-contained HTML page that a browser
//! engine, a print-to-PDF driver or the OS spooler can lay out without running anything:
//! - every text and attribute is escaped, and the page carries no `<script>`, no event handler,
//!   no form and no external style sheet;
//! - a Content-Security-Policy `<meta>` forbids scripts, frames, fonts and fetches outright, and
//!   allows images only from the schemes of remote images the user allowed (`img-src 'none'`
//!   otherwise);
//! - only images in [`ImageState::RemoteAllowed`] become `<img>`, so a message in `Junk` or with
//!   a decrypted part (whose tree never holds that state) prints without any remote load;
//! - link targets and image URLs are checked again (`http`, `https`, `mailto`), because a
//!   document may come from outside the engine (it is serialisable).

use std::fmt::Write as _;

use vietmail_core_types::{
    DisplayBlock, EmailAddress, ImageBlock, ImageSource, ImageState, Inline, PrintDocument, TextStyle, UtcTimestamp,
};

use crate::MAX_DEPTH;

/// The words around the message, in the reader's language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrintLabels<'a> {
    /// The `<html lang>` value.
    pub lang: &'a str,
    pub from: &'a str,
    pub to: &'a str,
    pub cc: &'a str,
    pub date: &'a str,
    pub attachments: &'a str,
    /// Stands for an image that is not loaded and has no description.
    pub image: &'a str,
}

impl Default for PrintLabels<'_> {
    /// Vietnamese.
    fn default() -> Self {
        Self {
            lang: "vi",
            from: "Từ",
            to: "Đến",
            cc: "Cc",
            date: "Ngày gửi",
            attachments: "Tệp đính kèm",
            image: "Ảnh",
        }
    }
}

const STYLE: &str = "body{font-family:\"Segoe UI\",Arial,sans-serif;font-size:11pt;line-height:1.4;margin:0}\
h1{font-size:15pt;margin:0 0 8pt}table.head{border-collapse:collapse;margin-bottom:10pt}\
table.head th{text-align:left;padding:1pt 10pt 1pt 0;vertical-align:top;white-space:nowrap}\
table.head td{padding:1pt 0}hr.head{border:0;border-top:1pt solid #000;margin:0 0 10pt}\
blockquote{margin:0 0 0 8pt;padding-left:8pt;border-left:2pt solid #999}\
table.body{border-collapse:collapse}table.body td{border:0.5pt solid #999;padding:2pt 4pt;vertical-align:top}\
pre{white-space:pre-wrap}img{max-width:100%}span.img{color:#555}";

/// The page for `document`, dates in the reader's time zone (`utc_offset_minutes`, Vietnam 420).
#[must_use]
pub fn print_html(document: &PrintDocument, labels: &PrintLabels<'_>, utc_offset_minutes: i32) -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("<!DOCTYPE html>\n<html lang=\"");
    escape_into(&mut out, labels.lang);
    out.push_str("\"><head><meta charset=\"utf-8\">");
    let _ = write!(
        out,
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; \
         img-src {}; form-action 'none'; base-uri 'none'\">",
        image_sources(&document.blocks)
    );
    out.push_str("<meta name=\"referrer\" content=\"no-referrer\"><title>");
    escape_into(&mut out, &document.subject);
    out.push_str("</title><style>");
    out.push_str(STYLE);
    out.push_str("</style></head><body>\n<h1>");
    escape_into(&mut out, &document.subject);
    out.push_str("</h1>\n<table class=\"head\">");
    header_row(&mut out, labels.from, &addresses(&document.from));
    header_row(&mut out, labels.to, &addresses(&document.to));
    if !document.cc.is_empty() {
        header_row(&mut out, labels.cc, &addresses(&document.cc));
    }
    header_row(&mut out, labels.date, &format_date(document.date, utc_offset_minutes));
    if !document.attachments.is_empty() {
        let names: Vec<&str> = document.attachments.iter().map(|a| a.as_str()).collect();
        header_row(&mut out, labels.attachments, &names.join("; "));
    }
    out.push_str("</table>\n<hr class=\"head\">\n");
    let mut writer = Writer { out, labels };
    writer.blocks(&document.blocks, 0);
    let mut out = writer.out;
    out.push_str("\n</body></html>\n");
    out
}

struct Writer<'l> {
    out: String,
    labels: &'l PrintLabels<'l>,
}

impl Writer<'_> {
    fn blocks(&mut self, blocks: &[DisplayBlock], depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for block in blocks {
            self.block(block, depth);
        }
    }

    fn block(&mut self, block: &DisplayBlock, depth: usize) {
        match block {
            DisplayBlock::Paragraph { inlines } => {
                self.out.push_str("<p>");
                self.inlines(inlines);
                self.out.push_str("</p>\n");
            }
            DisplayBlock::Heading { level, inlines } => {
                let level = (*level).clamp(1, 6);
                let _ = write!(self.out, "<h{level}>");
                self.inlines(inlines);
                let _ = writeln!(self.out, "</h{level}>");
            }
            DisplayBlock::List { ordered, items } => {
                let tag = if *ordered { "ol" } else { "ul" };
                let _ = write!(self.out, "<{tag}>");
                for item in items {
                    self.out.push_str("<li>");
                    self.blocks(&item.blocks, depth + 1);
                    self.out.push_str("</li>");
                }
                let _ = writeln!(self.out, "</{tag}>");
            }
            DisplayBlock::Quote { blocks } => {
                self.out.push_str("<blockquote>");
                self.blocks(blocks, depth + 1);
                self.out.push_str("</blockquote>\n");
            }
            DisplayBlock::Preformatted { text } => {
                self.out.push_str("<pre>");
                escape_into(&mut self.out, text);
                self.out.push_str("</pre>\n");
            }
            DisplayBlock::Table { rows } => {
                self.out.push_str("<table class=\"body\">");
                for row in rows {
                    self.out.push_str("<tr>");
                    for cell in row {
                        self.out.push_str("<td>");
                        self.blocks(cell, depth + 1);
                        self.out.push_str("</td>");
                    }
                    self.out.push_str("</tr>");
                }
                self.out.push_str("</table>\n");
            }
            DisplayBlock::Image(image) => {
                self.image(image);
                self.out.push('\n');
            }
            DisplayBlock::Rule => self.out.push_str("<hr>\n"),
            // Parts were rendered apart; on paper a rule between them is enough.
            DisplayBlock::PartBoundary { part_index, .. } if *part_index > 0 => self.out.push_str("<hr>\n"),
            _ => {}
        }
    }

    fn inlines(&mut self, inlines: &[Inline]) {
        for inline in inlines {
            match inline {
                Inline::Text { text, style } => styled(&mut self.out, text, *style),
                Inline::Link { text, href } => {
                    if let Some(href) = safe_url(href, true) {
                        self.out.push_str("<a href=\"");
                        escape_into(&mut self.out, href);
                        self.out.push_str("\">");
                        escape_into(&mut self.out, text);
                        self.out.push_str("</a>");
                    } else {
                        escape_into(&mut self.out, text);
                    }
                }
                Inline::LineBreak => self.out.push_str("<br>"),
                _ => {}
            }
        }
    }

    fn image(&mut self, image: &ImageBlock) {
        if let (ImageSource::Remote { url }, ImageState::RemoteAllowed) = (&image.source, image.state)
            && let Some(url) = safe_url(url, false)
        {
            self.out.push_str("<img src=\"");
            escape_into(&mut self.out, url);
            self.out.push_str("\" alt=\"");
            escape_into(&mut self.out, image.alt.as_deref().unwrap_or_default());
            self.out.push_str("\" referrerpolicy=\"no-referrer\">");
            return;
        }
        // Not loaded: its description stands in its place.
        self.out.push_str("<span class=\"img\">[");
        escape_into(&mut self.out, image.alt.as_deref().filter(|a| !a.trim().is_empty()).unwrap_or(self.labels.image));
        self.out.push_str("]</span>");
    }
}

/// The CSP `img-src` value: the schemes of the remote images the user allowed, else `'none'`.
fn image_sources(blocks: &[DisplayBlock]) -> &'static str {
    let (mut http, mut https) = (false, false);
    for (source, state) in crate::images(blocks) {
        if let (ImageSource::Remote { url }, ImageState::RemoteAllowed) = (source, state)
            && let Some(url) = safe_url(url, false)
        {
            if url.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("https")) {
                https = true;
            } else {
                http = true;
            }
        }
    }
    match (http, https) {
        (false, false) => "'none'",
        (false, true) => "https:",
        (true, false) => "http:",
        (true, true) => "http: https:",
    }
}

/// `url` when it is `http`/`https` (or `mailto` for a link) and holds nothing a browser would
/// strip or reinterpret (whitespace, control characters).
fn safe_url(url: &str, link: bool) -> Option<&str> {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    let scheme_ok =
        lower.starts_with("http://") || lower.starts_with("https://") || (link && lower.starts_with("mailto:"));
    (scheme_ok && !url.chars().any(|c| c.is_whitespace() || c.is_control())).then_some(url)
}

fn styled(out: &mut String, text: &str, style: TextStyle) {
    let tags: [(bool, &str); 4] =
        [(style.bold, "b"), (style.italic, "i"), (style.underline, "u"), (style.monospace, "code")];
    for (on, tag) in tags {
        if on {
            let _ = write!(out, "<{tag}>");
        }
    }
    escape_into(out, text);
    for (on, tag) in tags.iter().rev() {
        if *on {
            let _ = write!(out, "</{tag}>");
        }
    }
}

fn header_row(out: &mut String, label: &str, value: &str) {
    out.push_str("<tr><th>");
    escape_into(out, label);
    out.push_str(":</th><td>");
    escape_into(out, value);
    out.push_str("</td></tr>");
}

/// `Name <addr>, addr`.
fn addresses(list: &[EmailAddress]) -> String {
    list.iter()
        .map(|a| match a.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(name) => format!("{name} <{}>", a.addr),
            None => a.addr.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `08/12/2026 08:00 (UTC+07:00)`.
fn format_date(at: UtcTimestamp, utc_offset_minutes: i32) -> String {
    let local = at.saturating_add_millis(i64::from(utc_offset_minutes) * 60_000).to_civil();
    let sign = if utc_offset_minutes < 0 { '-' } else { '+' };
    let offset = utc_offset_minutes.unsigned_abs();
    format!(
        "{:02}/{:02}/{:04} {:02}:{:02} (UTC{sign}{:02}:{:02})",
        local.day,
        local.month,
        local.year,
        local.hour,
        local.minute,
        offset / 60,
        offset % 60
    )
}

/// HTML-escapes `text` for both element content and quoted attribute values.
fn escape_into(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            // NUL and other C0 controls have no place in a page.
            c if c.is_control() && !matches!(c, '\n' | '\t') => {}
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use proptest::prelude::*;
    use vietmail_core_types::SafeFileName;

    use super::*;
    use crate::{RenderOptions, html_to_blocks};

    /// 2026-12-08 01:00 UTC = 08:00 in Hà Nội.
    const DATE_MS: i64 = 1_796_691_600_000;

    fn document(blocks: Vec<DisplayBlock>) -> PrintDocument {
        PrintDocument {
            subject: "Kế hoạch <Q1> & \"ngân sách\"".into(),
            from: vec![EmailAddress::with_name("Nguyễn Văn An", "an@company.edu.vn")],
            to: vec![EmailAddress::new("binh@company.edu.vn")],
            cc: vec![],
            date: UtcTimestamp::from_millis(DATE_MS),
            attachments: vec![SafeFileName::sanitize("Báo cáo.pdf"), SafeFileName::sanitize("hoa\u{202e}fdp.exe")],
            blocks,
        }
    }

    const HOSTILE: &str = r#"<script>alert(1)</script><p onclick="x()">Chào <b>em</b> <a href="javascript:alert(2)">bấm</a>
        <a href="https://vietsoft.vn/a?b=1&c=2">trang</a></p><img src="https://tracker.example/p.gif" onerror="x()">
        <table><tr><td>Mục</td><td>Số tiền</td></tr></table><style>@import url(https://evil/x.css)</style>"#;

    fn page(options: RenderOptions) -> String {
        let blocks = html_to_blocks(HOSTILE, &[], &options).unwrap();
        print_html(&document(blocks), &PrintLabels::default(), 420)
    }

    #[test]
    fn the_page_holds_headers_body_and_file_names_and_nothing_executable() {
        let html = page(RenderOptions::default());
        let lower = html.to_ascii_lowercase();
        for banned in ["<script", "onclick", "onerror", "javascript:", "@import", "<img", "evil", "tracker.example"] {
            assert!(!lower.contains(banned), "{banned} in {html}");
        }
        assert!(html.contains("img-src 'none'"), "no image may load");
        assert!(html.contains("default-src 'none'"));
        assert!(html.contains("<h1>Kế hoạch &lt;Q1&gt; &amp; &quot;ngân sách&quot;</h1>"));
        assert!(html.contains("Nguyễn Văn An &lt;an@company.edu.vn&gt;"));
        assert!(html.contains("binh@company.edu.vn"));
        assert!(html.contains("08/12/2026 08:00 (UTC+07:00)"));
        assert!(html.contains("Báo cáo.pdf; hoafdp.exe"), "names sanitised, bidi override gone");
        assert!(!html.contains("<th>Cc:"), "empty Cc is left out");
        assert!(html.contains("<td><p>Mục</p>") && html.contains("<td><p>Số tiền</p>"), "table kept");
        assert!(html.contains("<b>em</b>"));
        assert!(html.contains(r#"<a href="https://vietsoft.vn/a?b=1&amp;c=2">trang</a>"#));
        assert!(html.contains("<span class=\"img\">[Ảnh]</span>"), "blocked image shown as a placeholder");
    }

    #[test]
    fn an_allowed_remote_image_prints_only_outside_junk_and_decrypted_mail() {
        let allowed = page(RenderOptions { allow_remote_images: true, ..RenderOptions::default() });
        assert!(allowed.contains(r#"<img src="https://tracker.example/p.gif" alt="" referrerpolicy="no-referrer">"#));
        assert!(allowed.contains("img-src https:;"));
        for options in [
            RenderOptions { allow_remote_images: true, in_junk: true, has_decrypted_part: false },
            RenderOptions { allow_remote_images: true, in_junk: false, has_decrypted_part: true },
        ] {
            let html = page(options);
            assert!(!html.contains("<img") && html.contains("img-src 'none'"), "{options:?}");
        }
    }

    #[test]
    fn a_document_from_outside_cannot_smuggle_urls_or_markup() {
        let blocks = vec![
            DisplayBlock::Image(ImageBlock {
                source: ImageSource::Remote { url: "javascript:alert(1)".into() },
                state: ImageState::RemoteAllowed,
                alt: Some("\"><script>".into()),
            }),
            DisplayBlock::Paragraph {
                inlines: vec![
                    Inline::Link { text: "x".into(), href: "data:text/html,<script>".into() },
                    Inline::Link { text: "y".into(), href: "https://a.example/\"onmouseover=\"x".into() },
                    Inline::Text { text: "</p><script>alert(3)</script>".into(), style: TextStyle::default() },
                ],
            },
            DisplayBlock::Heading { level: 200, inlines: vec![] },
        ];
        let html = print_html(&document(blocks), &PrintLabels::default(), 420);
        assert!(!html.to_ascii_lowercase().contains("<script"), "{html}");
        assert!(!html.contains("<img") && !html.contains("data:") && !html.contains("javascript"));
        assert!(html.contains(r#"<a href="https://a.example/&quot;onmouseover=&quot;x">y</a>"#));
        assert!(html.contains("<h6></h6>"));
    }

    proptest! {
        #[test]
        fn no_input_ever_yields_script_or_an_unallowed_image(
            parts in prop::collection::vec(
                prop_oneof![
                    Just("<script>".to_owned()), Just("</script>".to_owned()), Just("<img src=https://x.example/a>".to_owned()),
                    Just("<svg onload=x()>".to_owned()), Just("<a href='javascript:x'>".to_owned()), Just("\"'<>&".to_owned()),
                    Just("<table><tr><td>".to_owned()), Just("<iframe src=//x>".to_owned()), "[a-zà-ỹ <>/=\"']{0,12}",
                ],
                0..24,
            ),
        ) {
            let html = parts.concat();
            let blocks = html_to_blocks(&html, &[], &RenderOptions::default()).unwrap();
            let out = print_html(&document(blocks), &PrintLabels::default(), 420).to_ascii_lowercase();
            prop_assert!(!out.contains("<script") && !out.contains("<img") && !out.contains("<iframe") && !out.contains("<svg"));
            prop_assert!(!out.contains("javascript:"));
        }
    }
}
