//! Token stream → display tree. A tolerant, bounded stand-in for the HTML tree builder: it only
//! needs the structure a static reader shows (paragraphs, headings, lists, quotes, tables,
//! preformatted text, links, images) and never more than [`MAX_DEPTH`] levels of it.

use std::cell::RefCell;
use std::mem::take;

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};
use vietmail_core_types::{DisplayBlock, ImageBlock, ImageSource, ImageState, Inline, ListItem, TextStyle};

use crate::{InlineImage, MAX_DEPTH, RenderOptions, inline_image_state};

/// Elements whose whole content is dropped: code, style sheets, embedded documents, forms
/// controls and foreign markup (SVG can script and fetch).
const SKIPPED: &[&str] = &[
    "script", "style", "title", "template", "svg", "math", "iframe", "object", "embed", "applet", "textarea", "select",
    "noembed", "noframes", "xmp", "frameset",
];

/// Elements that end the current paragraph.
const BLOCK_BREAKS: &[&str] = &[
    "p",
    "div",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "nav",
    "aside",
    "center",
    "address",
    "figure",
    "figcaption",
    "dl",
    "dt",
    "dd",
    "form",
    "fieldset",
    "details",
    "summary",
    "caption",
    "body",
    "html",
    "tbody",
    "thead",
    "tfoot",
];

/// Elements that open a nesting level of the output tree.
const STRUCTURAL: &[&str] = &["blockquote", "ul", "ol", "menu", "li", "table", "tr", "td", "th", "pre", "listing"];

pub(crate) fn build(html: &str, images: &[InlineImage<'_>], options: &RenderOptions) -> Vec<DisplayBlock> {
    let sink = Sink { state: RefCell::new(State::new(images, *options)) };
    let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(html));
    // The sink never pauses the tokenizer for a script, so one feed consumes all the input.
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    tokenizer.sink.state.borrow_mut().finish()
}

struct Sink<'a> {
    state: RefCell<State<'a>>,
}

impl TokenSink for Sink<'_> {
    type Handle = ();

    fn process_token(&self, token: Token, _line_number: u64) -> TokenSinkResult<()> {
        let mut state = self.state.borrow_mut();
        match token {
            Token::TagToken(tag) => match tag.kind {
                TagKind::StartTag => return state.start(&tag),
                TagKind::EndTag => state.end(&tag.name),
            },
            Token::CharacterTokens(text) => state.text(&text),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Root,
    Quote,
    List { ordered: bool },
    Item,
    Table,
    Row,
    Cell,
    Pre,
}

/// One open nesting level.
#[derive(Debug)]
struct Frame {
    kind: Kind,
    /// The end tag that closes it.
    tag: String,
    blocks: Vec<DisplayBlock>,
    /// The paragraph being built.
    inlines: Vec<Inline>,
    /// Collapsed whitespace not yet written (HTML whitespace rules).
    space_pending: bool,
    items: Vec<ListItem>,
    rows: Vec<Vec<Vec<DisplayBlock>>>,
    cells: Vec<Vec<DisplayBlock>>,
    pre: String,
}

impl Frame {
    fn new(kind: Kind, tag: &str) -> Self {
        Self {
            kind,
            tag: tag.to_owned(),
            blocks: Vec::new(),
            inlines: Vec::new(),
            space_pending: false,
            items: Vec::new(),
            rows: Vec::new(),
            cells: Vec::new(),
            pre: String::new(),
        }
    }

    /// Whether the paragraph has visible content a space may follow.
    fn has_content(&self) -> bool {
        self.inlines.last().is_some_and(|i| !matches!(i, Inline::LineBreak))
    }

    /// Appends an inline, writing a pending collapsed space first.
    fn push_inline(&mut self, inline: Inline) {
        if self.space_pending && self.has_content() {
            self.push_text(" ", TextStyle::default());
        }
        self.space_pending = false;
        if let Inline::Text { text, style } = &inline {
            self.push_text(text, *style);
        } else {
            self.inlines.push(inline);
        }
    }

    /// Appends text, merging with the previous run of the same style.
    fn push_text(&mut self, text: &str, style: TextStyle) {
        if let Some(Inline::Text { text: last, style: s }) = self.inlines.last_mut()
            && *s == style
        {
            last.push_str(text);
            return;
        }
        self.inlines.push(Inline::Text { text: text.to_owned(), style });
    }

    /// Ends the paragraph being built.
    fn flush(&mut self, heading: Option<u8>) {
        self.space_pending = false;
        let inlines = take(&mut self.inlines);
        if inlines.iter().all(|i| matches!(i, Inline::LineBreak)) {
            return;
        }
        self.blocks.push(match heading {
            Some(level) => DisplayBlock::Heading { level, inlines },
            None => DisplayBlock::Paragraph { inlines },
        });
    }
}

/// A link being read: its text is collected until `</a>` or a block boundary.
struct OpenLink {
    href: String,
    text: String,
    space_pending: bool,
}

#[derive(Default)]
struct Styles {
    bold: u32,
    italic: u32,
    underline: u32,
    mono: u32,
}

struct State<'a> {
    root: Frame,
    stack: Vec<Frame>,
    /// Structural start tags ignored because the tree is already [`MAX_DEPTH`] deep; their end
    /// tags are matched here instead of closing a real level.
    overflow: Vec<String>,
    /// Inside a [`SKIPPED`] element: its name and nesting count.
    skip: Option<(String, u32)>,
    heading: Option<u8>,
    styles: Styles,
    link: Option<OpenLink>,
    images: &'a [InlineImage<'a>],
    options: RenderOptions,
}

impl<'a> State<'a> {
    fn new(images: &'a [InlineImage<'a>], options: RenderOptions) -> Self {
        Self {
            root: Frame::new(Kind::Root, ""),
            stack: Vec::new(),
            overflow: Vec::new(),
            skip: None,
            heading: None,
            styles: Styles::default(),
            link: None,
            images,
            options,
        }
    }

    fn top(&mut self) -> &mut Frame {
        match self.stack.last_mut() {
            Some(frame) => frame,
            None => &mut self.root,
        }
    }

    fn style(&self) -> TextStyle {
        TextStyle {
            bold: self.styles.bold > 0,
            italic: self.styles.italic > 0,
            underline: self.styles.underline > 0,
            monospace: self.styles.mono > 0,
        }
    }

    fn start(&mut self, tag: &Tag) -> TokenSinkResult<()> {
        let name: &str = &tag.name;
        if let Some((skipped, depth)) = &mut self.skip {
            if skipped == name && !tag.self_closing {
                *depth = depth.saturating_add(1);
            }
            return TokenSinkResult::Continue;
        }
        if SKIPPED.contains(&name) {
            let raw = match name {
                "script" => Some(RawKind::ScriptData),
                "style" | "xmp" | "iframe" | "noembed" | "noframes" => Some(RawKind::Rawtext),
                "title" | "textarea" => Some(RawKind::Rcdata),
                _ => None,
            };
            // Raw-text elements ignore `/>` in HTML; foreign ones (`<svg/>`) honour it.
            if raw.is_some() || !tag.self_closing {
                self.skip = Some((name.to_owned(), 1));
            }
            return raw.map_or(TokenSinkResult::Continue, TokenSinkResult::RawData);
        }
        match name {
            "br" => self.line_break(),
            "hr" => self.push_block(DisplayBlock::Rule),
            "img" => self.image(tag),
            "a" => self.open_link(tag),
            "b" | "strong" => self.styles.bold += 1,
            "i" | "em" | "cite" | "var" | "dfn" => self.styles.italic += 1,
            "u" | "ins" => self.styles.underline += 1,
            "code" | "tt" | "kbd" | "samp" => self.styles.mono += 1,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.break_block();
                self.heading = heading_level(name);
            }
            "blockquote" => self.open_frame(Kind::Quote, name, true),
            "ul" | "menu" => self.open_frame(Kind::List { ordered: false }, name, true),
            "ol" => self.open_frame(Kind::List { ordered: true }, name, true),
            "li" => {
                self.close_top_if(Kind::Item);
                if matches!(self.top().kind, Kind::List { .. }) {
                    self.open_frame(Kind::Item, name, true);
                } else {
                    self.break_block();
                }
            }
            "table" => self.open_frame(Kind::Table, name, true),
            "tr" => {
                self.close_top_if(Kind::Cell);
                self.close_top_if(Kind::Row);
                if self.top().kind == Kind::Table {
                    self.open_frame(Kind::Row, name, true);
                } else {
                    self.break_block();
                }
            }
            "td" | "th" => {
                self.close_top_if(Kind::Cell);
                if self.top().kind == Kind::Table {
                    self.open_frame(Kind::Row, "tr", false);
                }
                if self.top().kind == Kind::Row {
                    self.open_frame(Kind::Cell, name, true);
                } else {
                    self.break_block();
                }
            }
            "pre" | "listing" => self.open_frame(Kind::Pre, name, true),
            "plaintext" => {
                self.open_frame(Kind::Pre, name, true);
                return TokenSinkResult::Plaintext;
            }
            _ if BLOCK_BREAKS.contains(&name) => self.break_block(),
            _ => {}
        }
        TokenSinkResult::Continue
    }

    fn end(&mut self, name: &str) {
        if let Some((skipped, depth)) = &mut self.skip {
            if skipped == name {
                *depth -= 1;
                if *depth == 0 {
                    self.skip = None;
                }
            }
            return;
        }
        match name {
            "a" => self.close_link(),
            "br" => self.line_break(),
            "b" | "strong" => self.styles.bold = self.styles.bold.saturating_sub(1),
            "i" | "em" | "cite" | "var" | "dfn" => self.styles.italic = self.styles.italic.saturating_sub(1),
            "u" | "ins" => self.styles.underline = self.styles.underline.saturating_sub(1),
            "code" | "tt" | "kbd" | "samp" => self.styles.mono = self.styles.mono.saturating_sub(1),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.break_block();
                self.heading = None;
            }
            _ if STRUCTURAL.contains(&name) => {
                if self.overflow.last().is_some_and(|t| t == name) {
                    self.overflow.pop();
                    self.break_block();
                } else if let Some(pos) = self.stack.iter().rposition(|f| f.tag == name) {
                    while self.stack.len() > pos {
                        self.close_top();
                    }
                } else {
                    self.break_block();
                }
            }
            _ if BLOCK_BREAKS.contains(&name) => self.break_block(),
            _ => {}
        }
    }

    fn text(&mut self, text: &str) {
        if self.skip.is_some() {
            return;
        }
        let style = self.style();
        if let Some(link) = &mut self.link {
            collapse_into(text, &mut link.text, &mut link.space_pending);
            return;
        }
        let frame = self.top();
        if frame.kind == Kind::Pre {
            frame.pre.push_str(text);
            return;
        }
        for c in text.chars() {
            if is_collapsible(c) {
                frame.space_pending = true;
            } else {
                if frame.space_pending && frame.has_content() {
                    frame.push_text(" ", TextStyle::default());
                }
                frame.space_pending = false;
                let mut buf = [0u8; 4];
                frame.push_text(c.encode_utf8(&mut buf), style);
            }
        }
    }

    fn line_break(&mut self) {
        if let Some(link) = &mut self.link {
            link.space_pending = !link.text.is_empty();
            return;
        }
        let frame = self.top();
        if frame.kind == Kind::Pre {
            frame.pre.push('\n');
        } else {
            frame.inlines.push(Inline::LineBreak);
            frame.space_pending = false;
        }
    }

    fn open_link(&mut self, tag: &Tag) {
        self.close_link();
        if let Some(href) = attr(tag, "href").and_then(safe_href) {
            self.link = Some(OpenLink { href, text: String::new(), space_pending: false });
        }
    }

    /// Writes what was read of the open link, keeping it open for the text that follows.
    fn emit_link_text(&mut self) {
        let Some(link) = &mut self.link else { return };
        if link.text.is_empty() {
            return;
        }
        let inline = Inline::Link { text: take(&mut link.text), href: link.href.clone() };
        link.space_pending = false;
        self.top().push_inline(inline);
    }

    fn close_link(&mut self) {
        self.emit_link_text();
        self.link = None;
    }

    fn image(&mut self, tag: &Tag) {
        let src = attr(tag, "src").unwrap_or_default().trim();
        let alt =
            attr(tag, "alt").map(|a| a.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|a| !a.is_empty());
        let lower = src.to_ascii_lowercase();
        let image = if let Some(cid) = src.get(4..).filter(|_| lower.starts_with("cid:")) {
            let content_id = percent_decode(cid);
            let state = if self.options.in_junk {
                ImageState::Blocked
            } else {
                self.images
                    .iter()
                    .find(|i| i.content_id.trim().trim_start_matches('<').trim_end_matches('>') == content_id)
                    .map_or(ImageState::Rejected, |i| inline_image_state(i.bytes))
            };
            ImageBlock { source: ImageSource::InlineCid { content_id }, state, alt }
        } else if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("//") {
            let url = if lower.starts_with("//") { format!("https:{src}") } else { src.to_owned() };
            let state =
                if self.options.remote_images_allowed() { ImageState::RemoteAllowed } else { ImageState::Blocked };
            ImageBlock { source: ImageSource::Remote { url }, state, alt }
        } else {
            // `data:`, `file:`, relative and script URLs are never loaded; keep the description.
            if let Some(alt) = alt {
                self.text(&alt);
            }
            return;
        };
        self.push_block(DisplayBlock::Image(image));
    }

    /// Ends the current paragraph (and the part of an open link read so far).
    fn break_block(&mut self) {
        self.emit_link_text();
        let heading = self.heading;
        self.top().flush(heading);
    }

    fn push_block(&mut self, block: DisplayBlock) {
        self.break_block();
        self.top().blocks.push(block);
    }

    fn open_frame(&mut self, kind: Kind, tag: &str, explicit: bool) {
        self.break_block();
        if self.stack.len() + 1 >= MAX_DEPTH {
            if explicit {
                self.overflow.push(tag.to_owned());
            }
            return;
        }
        self.stack.push(Frame::new(kind, tag));
    }

    fn close_top_if(&mut self, kind: Kind) {
        if !self.stack.is_empty() && self.top().kind == kind {
            self.close_top();
        }
    }

    fn close_top(&mut self) {
        self.break_block();
        let Some(mut frame) = self.stack.pop() else { return };
        let parent = self.top();
        match frame.kind {
            Kind::Quote if !frame.blocks.is_empty() => parent.blocks.push(DisplayBlock::Quote { blocks: frame.blocks }),
            Kind::Item if matches!(parent.kind, Kind::List { .. }) => {
                parent.items.push(ListItem { blocks: frame.blocks });
            }
            Kind::Cell if parent.kind == Kind::Row => parent.cells.push(frame.blocks),
            Kind::List { ordered } => {
                parent.blocks.append(&mut frame.blocks);
                if !frame.items.is_empty() {
                    parent.blocks.push(DisplayBlock::List { ordered, items: frame.items });
                }
            }
            Kind::Row => {
                parent.blocks.append(&mut frame.blocks);
                if parent.kind == Kind::Table {
                    parent.rows.push(frame.cells);
                } else {
                    parent.blocks.extend(frame.cells.into_iter().flatten());
                }
            }
            Kind::Table => {
                parent.blocks.append(&mut frame.blocks);
                if !frame.rows.is_empty() {
                    parent.blocks.push(DisplayBlock::Table { rows: frame.rows });
                }
            }
            Kind::Pre => {
                let text = frame.pre.strip_prefix('\n').unwrap_or(&frame.pre);
                if !text.trim().is_empty() {
                    parent.blocks.push(DisplayBlock::Preformatted { text: text.to_owned() });
                }
                parent.blocks.append(&mut frame.blocks);
            }
            Kind::Quote | Kind::Item | Kind::Cell | Kind::Root => parent.blocks.append(&mut frame.blocks),
        }
    }

    fn finish(&mut self) -> Vec<DisplayBlock> {
        self.close_link();
        while !self.stack.is_empty() {
            self.close_top();
        }
        self.break_block();
        take(&mut self.root.blocks)
    }
}

fn heading_level(name: &str) -> Option<u8> {
    name.strip_prefix('h').and_then(|n| n.parse().ok())
}

fn attr<'t>(tag: &'t Tag, name: &str) -> Option<&'t str> {
    tag.attrs.iter().find(|a| &*a.name.local == name).map(|a| &*a.value)
}

/// HTML collapses runs of ASCII whitespace; `&nbsp;` is kept.
const fn is_collapsible(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{000C}')
}

fn collapse_into(text: &str, out: &mut String, space_pending: &mut bool) {
    for c in text.chars() {
        if is_collapsible(c) {
            *space_pending = !out.is_empty();
        } else {
            if *space_pending {
                out.push(' ');
            }
            *space_pending = false;
            out.push(c);
        }
    }
}

/// A link target that is safe to hand to the browser launcher: `http`, `https` or `mailto`,
/// after removing what browsers ignore (`java\tscript:` is `javascript:`).
fn safe_href(raw: &str) -> Option<String> {
    let cleaned: String =
        raw.trim_matches(|c: char| c <= ' ').chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
    let lower = cleaned.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")).then_some(cleaned)
}

/// `cid:` URLs are percent-encoded Content-IDs (RFC 2392).
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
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
