//! The text of a PDF: every object is found by a linear scan (no cross-reference table is
//! trusted), Flate streams are inflated within the attachment's budget, object streams are
//! opened, and the text operators of every content stream are read. Glyph codes are turned
//! into Unicode with the fonts' `ToUnicode` maps (how Vietnamese text in a Type0 font is
//! read); a font without one is read as Latin-1. Encrypted PDFs are refused.

use std::collections::HashMap;

use vietmail_core_types::ErrorCode;

use crate::{Budget, TextOut, over_limit, unreadable};

/// Objects read at most.
const MAX_OBJECTS: usize = 200_000;
/// Code-to-text entries of one `ToUnicode` map at most.
const MAX_CMAP_ENTRIES: usize = 131_072;
/// Nested arrays followed in a content stream.
const MAX_ARRAY_DEPTH: usize = 16;
/// Operands kept before an operator; past this a stream is garbage and the stack is dropped.
const MAX_OPERANDS: usize = 4096;
/// Tokens between two looks at the clock.
const CHECK_EVERY: usize = 4096;
/// Filters other than Flate: their streams are not read.
const OTHER_FILTERS: [&[u8]; 9] = [
    b"/ASCII85Decode",
    b"/ASCIIHexDecode",
    b"/LZWDecode",
    b"/RunLengthDecode",
    b"/DCTDecode",
    b"/JPXDecode",
    b"/CCITTFaxDecode",
    b"/JBIG2Decode",
    b"/Crypt",
];
/// Streams that hold no page text (images, embedded fonts, files, metadata, cross-references).
const NOT_TEXT: [&[u8]; 9] =
    [b"/Image", b"/Length1", b"/Length2", b"/Length3", b"/FontFile", b"/EmbeddedFile", b"/Metadata", b"/XRef", b"/Predictor"];

fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | b'\n' | 0x0C | 0)
}

fn is_delim(c: u8) -> bool {
    b"()<>[]{}/%".contains(&c)
}

fn find(hay: &[u8], needle: &[u8], from: usize, to: usize) -> Option<usize> {
    hay.get(from..to.min(hay.len()))?.windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    find(hay, needle, 0, hay.len()).is_some()
}

/// One lexical token of PDF syntax.
#[derive(Debug, PartialEq)]
enum Tok<'a> {
    Str(Vec<u8>),
    Name(&'a [u8]),
    /// A number, keyword or operator.
    Word(&'a [u8]),
    Open,
    Close,
    DictOpen,
    DictClose,
}

struct Lexer<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Lexer<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, at: 0 }
    }

    fn peek(&self, off: usize) -> Option<u8> {
        self.b.get(self.at + off).copied()
    }

    fn regular(&mut self) -> &'a [u8] {
        let b: &'a [u8] = self.b;
        let start = self.at;
        while b.get(self.at).is_some_and(|c| !is_ws(*c) && !is_delim(*c)) {
            self.at += 1;
        }
        b.get(start..self.at).unwrap_or_default()
    }

    fn literal(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut depth = 1usize;
        while let Some(c) = self.peek(0) {
            self.at += 1;
            match c {
                b'\\' => {
                    let Some(e) = self.peek(0) else { break };
                    self.at += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\r' => {
                            if self.peek(0) == Some(b'\n') {
                                self.at += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut v = u32::from(e - b'0');
                            for _ in 0..2 {
                                match self.peek(0) {
                                    Some(d @ b'0'..=b'7') => {
                                        v = v * 8 + u32::from(d - b'0');
                                        self.at += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(u8::try_from(v & 0xFF).unwrap_or_default());
                        }
                        other => out.push(other),
                    }
                }
                b'(' => {
                    depth += 1;
                    out.push(c);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    out.push(c);
                }
                _ => out.push(c),
            }
        }
        out
    }

    fn hex(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut high: Option<u8> = None;
        while let Some(c) = self.peek(0) {
            self.at += 1;
            if c == b'>' {
                break;
            }
            let Some(v) = char::from(c).to_digit(16).and_then(|v| u8::try_from(v).ok()) else { continue };
            match high.take() {
                Some(h) => out.push(h << 4 | v),
                None => high = Some(v),
            }
        }
        if let Some(h) = high {
            out.push(h << 4);
        }
        out
    }

    /// Past the data of an inline image (`ID` … `EI`), which is binary.
    fn skip_inline_image(&mut self) {
        let mut from = self.at;
        while let Some(p) = find(self.b, b"EI", from, self.b.len()) {
            let before = p.checked_sub(1).and_then(|i| self.b.get(i)).is_none_or(|c| is_ws(*c));
            let after = self.b.get(p + 2).is_none_or(|c| is_ws(*c));
            if before && after {
                self.at = p + 2;
                return;
            }
            from = p + 2;
        }
        self.at = self.b.len();
    }
}

impl<'a> Iterator for Lexer<'a> {
    type Item = Tok<'a>;

    fn next(&mut self) -> Option<Tok<'a>> {
        loop {
            let c = self.peek(0)?;
            match c {
                c if is_ws(c) => self.at += 1,
                b'%' => {
                    while self.peek(0).is_some_and(|c| c != b'\n' && c != b'\r') {
                        self.at += 1;
                    }
                }
                b'(' => {
                    self.at += 1;
                    return Some(Tok::Str(self.literal()));
                }
                b'<' if self.peek(1) == Some(b'<') => {
                    self.at += 2;
                    return Some(Tok::DictOpen);
                }
                b'<' => {
                    self.at += 1;
                    return Some(Tok::Str(self.hex()));
                }
                b'>' => {
                    self.at += if self.peek(1) == Some(b'>') { 2 } else { 1 };
                    return Some(Tok::DictClose);
                }
                b'[' => {
                    self.at += 1;
                    return Some(Tok::Open);
                }
                b']' => {
                    self.at += 1;
                    return Some(Tok::Close);
                }
                b'{' | b'}' | b')' => self.at += 1,
                b'/' => {
                    self.at += 1;
                    return Some(Tok::Name(self.regular()));
                }
                _ => return Some(Tok::Word(self.regular())),
            }
        }
    }
}

fn int(w: &[u8]) -> Option<u32> {
    if w.is_empty() || w.len() > 10 || !w.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(w).ok()?.parse().ok()
}

fn number(w: &[u8]) -> Option<f64> {
    let first = *w.first()?;
    if !(first.is_ascii_digit() || matches!(first, b'-' | b'+' | b'.')) {
        return None;
    }
    std::str::from_utf8(w).ok()?.parse().ok()
}

/// `N G R` at `toks[i..]`: the referenced object number.
fn reference(toks: &[Tok<'_>], i: usize) -> Option<u32> {
    match toks.get(i..i + 3)? {
        [Tok::Word(n), Tok::Word(g), Tok::Word(b"R")] if int(g).is_some() => int(n),
        _ => None,
    }
}

/// The `/Name N G R` entries of the dictionary opening at `toks[open]`.
fn name_refs(toks: &[Tok<'_>], open: usize) -> Vec<(Vec<u8>, u32)> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut i = open;
    while let Some(t) = toks.get(i) {
        match t {
            Tok::DictOpen => depth += 1,
            Tok::DictClose => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
            Tok::Name(n) if depth == 1 => {
                if let Some(num) = reference(toks, i + 1) {
                    out.push((n.to_vec(), num));
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// One object of the file: its dictionary (or other value) and its raw stream.
struct Object<'a> {
    num: u32,
    dict: Vec<u8>,
    stream: Option<&'a [u8]>,
}

/// Steps back over whitespace then digits from `i`; the digits' range.
fn digits_before(data: &[u8], i: &mut usize) -> Option<(usize, usize)> {
    let ws_end = *i;
    while *i > 0 && data.get(*i - 1).is_some_and(|c| is_ws(*c)) {
        *i -= 1;
    }
    if *i == ws_end {
        return None;
    }
    let end = *i;
    while *i > 0 && end - *i < 10 && data.get(*i - 1).is_some_and(u8::is_ascii_digit) {
        *i -= 1;
    }
    (*i < end).then_some((*i, end))
}

/// The object number of `N G obj` ending just before `pos`.
fn header_before(data: &[u8], pos: usize) -> Option<u32> {
    let mut i = pos;
    digits_before(data, &mut i)?;
    let (s, e) = digits_before(data, &mut i)?;
    int(data.get(s..e)?)
}

/// The integer value of `key` in a dictionary, unless it is an indirect reference.
fn dict_int(dict: &[u8], key: &[u8]) -> Option<usize> {
    let toks: Vec<Tok<'_>> = Lexer::new(dict).take(4096).collect();
    let i = toks.iter().position(|t| matches!(t, Tok::Name(n) if *n == key))?;
    if reference(&toks, i + 1).is_some() {
        return None;
    }
    match toks.get(i + 1)? {
        Tok::Word(w) => int(w).and_then(|v| usize::try_from(v).ok()),
        _ => None,
    }
}

/// Where the stream data starting at `start` ends.
fn stream_end(data: &[u8], dict: &[u8], start: usize) -> Option<usize> {
    if let Some(len) = dict_int(dict, b"Length") {
        let end = start.checked_add(len)?;
        let mut after = end;
        while data.get(after).is_some_and(|c| is_ws(*c)) {
            after += 1;
        }
        if data.get(after..).is_some_and(|rest| rest.starts_with(b"endstream")) {
            return Some(end);
        }
    }
    let mut end = find(data, b"endstream", start, data.len())?;
    if end > start && data.get(end - 1) == Some(&b'\n') {
        end -= 1;
    }
    if end > start && data.get(end - 1) == Some(&b'\r') {
        end -= 1;
    }
    Some(end)
}

/// Every `N G obj … endobj` of the file, in order.
fn objects<'a>(data: &'a [u8], budget: &Budget) -> Result<Vec<Object<'a>>, ErrorCode> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(pos) = find(data, b"obj", at, data.len()) {
        if (out.len() + 1).is_multiple_of(256) {
            budget.check()?;
        }
        at = pos + 3;
        if !data.get(at).is_some_and(|c| is_ws(*c) || is_delim(*c)) {
            continue;
        }
        let Some(num) = header_before(data, pos) else { continue };
        let end_obj = find(data, b"endobj", at, data.len());
        let stream_kw = find(data, b"stream", at, end_obj.unwrap_or(data.len()));
        match (stream_kw, end_obj) {
            (Some(kw), _) => {
                let dict = data.get(at..kw).unwrap_or_default().to_vec();
                let mut start = kw + 6;
                if data.get(start) == Some(&b'\r') {
                    start += 1;
                }
                if data.get(start) == Some(&b'\n') {
                    start += 1;
                }
                let Some(end) = stream_end(data, &dict, start) else { break };
                out.push(Object { num, dict, stream: data.get(start..end) });
                at = end;
            }
            (None, Some(e)) => {
                out.push(Object { num, dict: data.get(at..e).unwrap_or_default().to_vec(), stream: None });
                at = e + 6;
            }
            (None, None) => break,
        }
        if out.len() >= MAX_OBJECTS {
            break;
        }
    }
    Ok(out)
}

/// A stream's content: Flate inflated within the budget; `None` for other filters.
fn decode(dict: &[u8], raw: &[u8], budget: &mut Budget) -> Result<Option<Vec<u8>>, ErrorCode> {
    if OTHER_FILTERS.iter().any(|f| contains(dict, f)) {
        return Ok(None);
    }
    let room = budget.inflate_room();
    let out = if contains(dict, b"/FlateDecode") || contains(dict, b"/Fl ") || contains(dict, b"/Fl]") {
        match miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(raw, room) {
            Ok(v) => v,
            Err(e) if matches!(e.status, miniz_oxide::inflate::TINFLStatus::HasMoreOutput) => return Err(over_limit()),
            // A damaged stream: keep what came out before the damage.
            Err(e) => e.output,
        }
    } else if raw.len() <= room {
        raw.to_vec()
    } else {
        return Err(over_limit());
    };
    budget.spend(out.len());
    Ok(Some(out))
}

/// The objects held in an object stream.
fn object_stream(dict: &[u8], bytes: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let (Some(n), Some(first)) = (dict_int(dict, b"N"), dict_int(dict, b"First")) else { return Vec::new() };
    let header: Vec<u32> = Lexer::new(bytes.get(..first).unwrap_or_default())
        .take(n.min(MAX_OBJECTS) * 2)
        .filter_map(|t| match t {
            Tok::Word(w) => int(w),
            _ => None,
        })
        .collect();
    let pairs: Vec<(u32, usize)> =
        header.as_chunks::<2>().0.iter().filter_map(|[num, off]| Some((*num, usize::try_from(*off).ok()?))).collect();
    pairs
        .iter()
        .enumerate()
        .filter_map(|(i, (num, off))| {
            let start = first.checked_add(*off)?;
            let end = pairs.get(i + 1).and_then(|(_, o)| first.checked_add(*o)).unwrap_or(bytes.len());
            Some((*num, bytes.get(start..end.max(start))?.to_vec()))
        })
        .collect()
}

/// A `ToUnicode` map: glyph code (big-endian, `width` bytes) to text.
struct CMap {
    width: usize,
    map: HashMap<u32, String>,
}

fn code(bytes: &[u8]) -> u32 {
    bytes.iter().take(4).fold(0, |acc, b| acc << 8 | u32::from(*b))
}

fn utf16(bytes: &[u8]) -> Vec<u16> {
    bytes.chunks(2).map(|p| u16::from_be_bytes([p.first().copied().unwrap_or(0), p.get(1).copied().unwrap_or(0)])).collect()
}

fn text_of(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied()).map(|c| c.unwrap_or('\u{FFFD}')).collect()
}

fn insert(map: &mut HashMap<u32, String>, code: u32, text: String) {
    if map.len() < MAX_CMAP_ENTRIES {
        map.insert(code, text);
    }
}

fn parse_cmap(b: &[u8], budget: &Budget) -> Result<CMap, ErrorCode> {
    let mut lx = Lexer::new(b);
    let mut width = None;
    let mut map = HashMap::new();
    let mut steps = 0usize;
    while let Some(tok) = lx.next() {
        steps += 1;
        if steps.is_multiple_of(CHECK_EVERY) {
            budget.check()?;
        }
        match tok {
            Tok::Word(b"begincodespacerange") => {
                if let Some(Tok::Str(lo)) = lx.next() {
                    width.get_or_insert(lo.len());
                }
            }
            Tok::Word(b"beginbfchar") => {
                while let Some(Tok::Str(src)) = lx.next() {
                    width.get_or_insert(src.len());
                    match lx.next() {
                        Some(Tok::Str(dst)) => insert(&mut map, code(&src), text_of(&utf16(&dst))),
                        Some(Tok::Name(_)) => {}
                        _ => break,
                    }
                }
            }
            Tok::Word(b"beginbfrange") => {
                while let Some(Tok::Str(lo)) = lx.next() {
                    let Some(Tok::Str(hi)) = lx.next() else { break };
                    width.get_or_insert(lo.len());
                    let (lo, hi) = (code(&lo), code(&hi));
                    let span = if hi >= lo && hi - lo <= 0xFFFF { hi - lo } else { 0 };
                    match lx.next() {
                        Some(Tok::Str(dst)) => {
                            let units = utf16(&dst);
                            for i in 0..=span {
                                let mut u = units.clone();
                                if let Some(last) = u.last_mut() {
                                    *last = last.wrapping_add(u16::try_from(i).unwrap_or_default());
                                }
                                insert(&mut map, lo.saturating_add(i), text_of(&u));
                            }
                        }
                        Some(Tok::Open) => {
                            let mut c = lo;
                            while let Some(Tok::Str(dst)) = lx.next() {
                                if c <= lo.saturating_add(span) {
                                    insert(&mut map, c, text_of(&utf16(&dst)));
                                }
                                c = c.saturating_add(1);
                            }
                        }
                        _ => break,
                    }
                }
            }
            _ => {}
        }
    }
    Ok(CMap { width: width.unwrap_or(2).clamp(1, 4), map })
}

/// One operand of a content stream operator.
enum Operand {
    Str(Vec<u8>),
    Num(f64),
    Name(Vec<u8>),
    Array(Vec<Operand>),
}

fn emit(out: &mut TextOut, font: Option<&CMap>, s: &[u8]) {
    match font {
        Some(cmap) => {
            for chunk in s.chunks(cmap.width) {
                if let Some(t) = cmap.map.get(&code(chunk)) {
                    out.push(t);
                }
            }
        }
        None => {
            for b in s {
                out.push_char(char::from(*b));
            }
        }
    }
}

/// The text shown by one content stream.
fn content(b: &[u8], fonts: &HashMap<Vec<u8>, &CMap>, out: &mut TextOut, budget: &Budget) -> Result<(), ErrorCode> {
    let mut lx = Lexer::new(b);
    let mut base: Vec<Operand> = Vec::new();
    let mut arrays: Vec<Vec<Operand>> = Vec::new();
    let mut overflow = 0usize;
    let mut font: Option<&CMap> = None;
    let mut steps = 0usize;
    while let Some(tok) = lx.next() {
        steps += 1;
        if steps.is_multiple_of(CHECK_EVERY) {
            budget.check()?;
            if out.full() {
                break;
            }
        }
        let operand = match tok {
            Tok::Str(s) => Operand::Str(s),
            Tok::Name(n) => Operand::Name(n.to_vec()),
            Tok::Open => {
                if arrays.len() < MAX_ARRAY_DEPTH {
                    arrays.push(Vec::new());
                } else {
                    overflow += 1;
                }
                continue;
            }
            Tok::Close => {
                if overflow > 0 {
                    overflow -= 1;
                    continue;
                }
                match arrays.pop() {
                    Some(a) => Operand::Array(a),
                    None => continue,
                }
            }
            Tok::DictOpen | Tok::DictClose => continue,
            Tok::Word(w) => match number(w) {
                Some(n) => Operand::Num(n),
                None if !arrays.is_empty() => continue,
                None => {
                    let ops = std::mem::take(&mut base);
                    operator(w, &ops, fonts, &mut font, out, &mut lx);
                    continue;
                }
            },
        };
        match arrays.last_mut() {
            Some(a) => a.push(operand),
            None if base.len() < MAX_OPERANDS => base.push(operand),
            None => base.clear(),
        }
    }
    Ok(())
}

fn operator<'f>(
    w: &[u8],
    ops: &[Operand],
    fonts: &HashMap<Vec<u8>, &'f CMap>,
    font: &mut Option<&'f CMap>,
    out: &mut TextOut,
    lx: &mut Lexer<'_>,
) {
    match w {
        b"BT" | b"Tm" => out.separate(' '),
        b"ET" | b"T*" => out.separate('\n'),
        b"Tf" => {
            let name = ops.iter().rev().find_map(|o| if let Operand::Name(n) = o { Some(n) } else { None });
            *font = name.and_then(|n| fonts.get(n.as_slice()).copied());
        }
        b"Tj" => {
            if let Some(Operand::Str(s)) = ops.last() {
                emit(out, *font, s);
            }
        }
        b"'" | b"\"" => {
            out.separate('\n');
            if let Some(Operand::Str(s)) = ops.last() {
                emit(out, *font, s);
            }
        }
        b"TJ" => {
            if let Some(Operand::Array(items)) = ops.last() {
                for item in items {
                    match item {
                        Operand::Str(s) => emit(out, *font, s),
                        // A gap wider than a quarter of the font size reads as a space.
                        Operand::Num(n) if *n < -250.0 => out.separate(' '),
                        _ => {}
                    }
                }
            }
        }
        b"Td" | b"TD" => {
            let ty = match ops.last() {
                Some(Operand::Num(n)) => *n,
                _ => 0.0,
            };
            out.separate(if ty.abs() > 0.01 { '\n' } else { ' ' });
        }
        b"ID" => lx.skip_inline_image(),
        _ => {}
    }
}

/// The text of a PDF file.
pub(crate) fn text(data: &[u8], budget: &mut Budget) -> Result<String, ErrorCode> {
    if find(data, b"%PDF-", 0, 1024).is_none() {
        return Err(unreadable());
    }
    if contains(data, b"/Encrypt") {
        return Err(unreadable());
    }
    let mut dicts: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut cmaps: HashMap<u32, CMap> = HashMap::new();
    let mut streams: Vec<Vec<u8>> = Vec::new();
    for o in objects(data, budget)? {
        budget.check()?;
        if let Some(raw) = o.stream
            && !NOT_TEXT.iter().any(|k| contains(&o.dict, k))
            && let Some(bytes) = decode(&o.dict, raw, budget)?
        {
            if contains(&o.dict, b"/ObjStm") {
                dicts.extend(object_stream(&o.dict, &bytes));
            } else if contains(&bytes, b"begincmap") {
                cmaps.insert(o.num, parse_cmap(&bytes, budget)?);
            } else {
                streams.push(bytes);
            }
        }
        dicts.push((o.num, o.dict));
    }
    let by_num: HashMap<u32, &[u8]> = dicts.iter().map(|(n, d)| (*n, d.as_slice())).collect();
    // Font object → its ToUnicode map, and resource name → font object.
    let mut font_cmap: HashMap<u32, u32> = HashMap::new();
    let mut names: HashMap<Vec<u8>, u32> = HashMap::new();
    for (num, d) in &dicts {
        budget.check()?;
        let toks: Vec<Tok<'_>> = Lexer::new(d).collect();
        for (i, t) in toks.iter().enumerate() {
            match t {
                Tok::Name(b"ToUnicode") => {
                    if let Some(cmap) = reference(&toks, i + 1) {
                        font_cmap.insert(*num, cmap);
                    }
                }
                Tok::Name(b"Font") => match toks.get(i + 1) {
                    Some(Tok::DictOpen) => names.extend(name_refs(&toks, i + 1)),
                    _ => {
                        if let Some(target) = reference(&toks, i + 1).and_then(|n| by_num.get(&n)) {
                            let inner: Vec<Tok<'_>> = Lexer::new(target).collect();
                            if let Some(open) = inner.iter().position(|t| *t == Tok::DictOpen) {
                                names.extend(name_refs(&inner, open));
                            }
                        }
                    }
                },
                _ => {}
            }
        }
    }
    let fonts: HashMap<Vec<u8>, &CMap> =
        names.into_iter().filter_map(|(name, f)| Some((name, cmaps.get(font_cmap.get(&f)?)?))).collect();
    let mut out = TextOut::default();
    for s in &streams {
        if out.full() {
            break;
        }
        content(s, &fonts, &mut out, budget)?;
        out.separate('\n');
    }
    Ok(out.finish())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn budget() -> Budget {
        Budget::new(Duration::from_secs(5))
    }

    fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
        [format!("<< {dict} /Length {} >>\nstream\n", data.len()).as_bytes(), data, b"\nendstream"].concat()
    }

    fn pdf(objects: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
        for (n, body) in objects {
            out.extend(format!("{n} 0 obj\n").as_bytes());
            out.extend(body);
            out.extend(b"\nendobj\n");
        }
        out.extend(b"trailer\n<< /Size 9 /Root 9 0 R >>\n%%EOF\n");
        out
    }

    /// A Type0 font with a ToUnicode map and a Flate content stream, as Word writes Vietnamese.
    pub(crate) fn vietnamese(phrase: &str) -> Vec<u8> {
        let mut glyphs: Vec<char> = phrase.chars().collect();
        glyphs.sort_unstable();
        glyphs.dedup();
        let gid = |c: char| glyphs.iter().position(|g| *g == c).unwrap() + 1;
        let mut cmap =
            String::from("/CIDInit /ProcSet findresource begin\nbegincmap\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
        cmap.push_str(&format!("{} beginbfchar\n", glyphs.len()));
        for c in &glyphs {
            let hex: String = c.encode_utf16(&mut [0; 2]).iter().map(|u| format!("{u:04X}")).collect();
            cmap.push_str(&format!("<{:04X}> <{hex}>\n", gid(*c)));
        }
        cmap.push_str("endbfchar\nendcmap\n");
        let codes: String = phrase.chars().map(|c| format!("{:04X}", gid(c))).collect();
        let page = format!("BT /F1 12 Tf 72 700 Td <{codes}> Tj ET");
        let deflated = miniz_oxide::deflate::compress_to_vec_zlib(page.as_bytes(), 6);
        pdf(&[
            (1, b"<< /Type /Font /Subtype /Type0 /BaseFont /Arial /Encoding /Identity-H /ToUnicode 2 0 R >>".to_vec()),
            (2, stream("", cmap.as_bytes())),
            (3, b"<< /Type /Page /Resources << /Font << /F1 1 0 R >> >> /Contents 4 0 R >>".to_vec()),
            (4, stream("/Filter /FlateDecode", &deflated)),
        ])
    }

    #[test]
    fn vietnamese_text_through_a_tounicode_map() {
        let phrase = "Quyết định cấp học bổng học kỳ 2";
        let text = text(&vietnamese(phrase), &mut budget()).unwrap();
        assert!(text.contains(phrase), "{text:?}");
    }

    #[test]
    fn simple_fonts_kerning_escapes_and_inline_images() {
        let page: &[u8] = b"BT /F9 10 Tf (Bao cao \\(quy\\) 4) Tj T* [(Ke)20(toan)-400(tong)(hop)] TJ ET\nBI /W 2 /H 2 ID \x00\xffEI Tj) EI\nBT (cuoi) Tj ET";
        let text = text(&pdf(&[(4, stream("", page))]), &mut budget()).unwrap();
        assert_eq!(text, "Bao cao (quy) 4\nKetoan tonghop\ncuoi\n");
    }

    #[test]
    fn fonts_inside_an_object_stream() {
        let page: &[u8] = b"BT /F1 12 Tf <00010002> Tj ET";
        let cmap: &[u8] =
            b"begincmap 1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfrange <0001> <0002> <0068> endbfrange endcmap";
        let objs: &[u8] = b"1 0 3 23 << /ToUnicode 2 0 R >> << /Resources << /Font << /F1 1 0 R >> >> /Contents 4 0 R >>";
        let doc = pdf(&[(2, stream("", cmap)), (5, stream("/Type /ObjStm /N 2 /First 9", objs)), (4, stream("", page))]);
        assert_eq!(text(&doc, &mut budget()).unwrap(), "hi\n");
    }

    #[test]
    fn encrypted_and_non_pdf_files_are_refused() {
        let mut doc = vietnamese("mật");
        doc.extend(b"trailer << /Encrypt 7 0 R >>");
        assert_eq!(text(&doc, &mut budget()), Err(unreadable()));
        assert_eq!(text(b"PK\x03\x04 not a pdf", &mut budget()), Err(unreadable()));
    }

    #[test]
    fn a_flate_bomb_stops_at_the_limit() {
        let bomb = miniz_oxide::deflate::compress_to_vec_zlib(&vec![b' '; crate::MAX_INFLATED_BYTES + 1024], 10);
        let doc = pdf(&[(4, stream("/Filter /FlateDecode", &bomb))]);
        assert_eq!(text(&doc, &mut budget()), Err(over_limit()));
    }

    #[test]
    fn every_truncation_and_an_exhausted_clock_are_handled() {
        let doc = vietnamese("Quyết định");
        for cut in 0..doc.len() {
            let _ = text(doc.get(..cut).unwrap(), &mut budget());
        }
        let mut late = Budget::new(Duration::ZERO);
        std::thread::sleep(Duration::from_millis(2));
        assert_eq!(text(&doc, &mut late), Err(over_limit()));
    }
}
