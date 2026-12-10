//! Office Open XML: the text of a Word document (`word/document.xml`) and of a workbook
//! (shared strings and inline strings of every sheet). The XML parts are read with DTDs off.

use roxmltree::{Document, ParsingOptions};
use vietmail_core_types::ErrorCode;

use crate::zip::{self, Entry};
use crate::{Budget, TextOut, unreadable};

fn utf8(xml: &[u8]) -> Result<&str, ErrorCode> {
    std::str::from_utf8(xml.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(xml)).map_err(|_| unreadable())
}

fn doc(text: &str) -> Result<Document<'_>, ErrorCode> {
    let options = ParsingOptions { allow_dtd: false, nodes_limit: 4_000_000, ..ParsingOptions::default() };
    Document::parse_with_options(text, options).map_err(|_| unreadable())
}

fn open(data: &[u8]) -> Result<Vec<Entry>, ErrorCode> {
    zip::entries(data)
}

/// A Word document: paragraphs on their own lines, tabs and breaks kept.
pub(crate) fn docx(data: &[u8], budget: &mut Budget) -> Result<String, ErrorCode> {
    let entries = open(data)?;
    let xml = zip::file(data, &entries, "word/document.xml", budget)?.ok_or_else(unreadable)?;
    let text = utf8(&xml)?;
    let doc = doc(text)?;
    budget.check()?;
    let mut out = TextOut::default();
    for n in doc.descendants().filter(roxmltree::Node::is_element) {
        match n.tag_name().name() {
            "p" => out.separate('\n'),
            "t" => out.push(n.text().unwrap_or_default()),
            "tab" => out.push_char('\t'),
            "br" | "cr" => out.push_char('\n'),
            _ => {}
        }
        if out.full() {
            break;
        }
    }
    Ok(out.finish())
}

/// A workbook: every shared string, then the inline strings of each sheet.
pub(crate) fn xlsx(data: &[u8], budget: &mut Budget) -> Result<String, ErrorCode> {
    let entries = open(data)?;
    let mut out = TextOut::default();
    if let Some(xml) = zip::file(data, &entries, "xl/sharedStrings.xml", budget)? {
        let text = utf8(&xml)?;
        let doc = doc(text)?;
        for si in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "si") {
            out.separate('\n');
            for t in si.descendants().filter(|n| n.is_element() && n.tag_name().name() == "t") {
                out.push(t.text().unwrap_or_default());
            }
        }
    }
    let sheets: Vec<&Entry> = entries.iter().filter(|e| e.name.starts_with("xl/worksheets/sheet") && e.name.ends_with(".xml")).collect();
    for sheet in sheets {
        if out.full() {
            break;
        }
        let xml = zip::read(data, sheet, budget)?;
        let text = utf8(&xml)?;
        let doc = doc(text)?;
        for is in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "is") {
            out.separate('\n');
            for t in is.descendants().filter(|n| n.is_element() && n.tag_name().name() == "t") {
                out.push(t.text().unwrap_or_default());
            }
        }
    }
    budget.check()?;
    Ok(out.finish())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::over_limit;

    /// A ZIP holding `files` (name, content, deflated?) with general purpose `flags`.
    pub(crate) fn zip(files: &[(&str, &[u8], bool)], flags: u16) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, content, deflate) in files {
            let data = if *deflate { miniz_oxide::deflate::compress_to_vec(content, 6) } else { content.to_vec() };
            let method: u16 = if *deflate { 8 } else { 0 };
            let offset = u32::try_from(out.len()).unwrap();
            let sizes = [u32::try_from(data.len()).unwrap(), u32::try_from(content.len()).unwrap()];
            let name_len = u16::try_from(name.len()).unwrap();
            out.extend(0x0403_4b50u32.to_le_bytes());
            out.extend(20u16.to_le_bytes());
            out.extend(flags.to_le_bytes());
            out.extend(method.to_le_bytes());
            out.extend([0; 8]);
            out.extend(sizes[0].to_le_bytes());
            out.extend(sizes[1].to_le_bytes());
            out.extend(name_len.to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(name.as_bytes());
            out.extend(&data);
            central.extend(0x0201_4b50u32.to_le_bytes());
            central.extend([20, 0, 20, 0]);
            central.extend(flags.to_le_bytes());
            central.extend(method.to_le_bytes());
            central.extend([0; 8]);
            central.extend(sizes[0].to_le_bytes());
            central.extend(sizes[1].to_le_bytes());
            central.extend(name_len.to_le_bytes());
            central.extend([0; 12]);
            central.extend(offset.to_le_bytes());
            central.extend(name.as_bytes());
        }
        let count = u16::try_from(files.len()).unwrap();
        let start = u32::try_from(out.len()).unwrap();
        let size = u32::try_from(central.len()).unwrap();
        out.extend(central);
        out.extend(0x0605_4b50u32.to_le_bytes());
        out.extend([0; 4]);
        out.extend(count.to_le_bytes());
        out.extend(count.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend(start.to_le_bytes());
        out.extend([0; 2]);
        out
    }

    fn budget() -> Budget {
        Budget::new(Duration::from_secs(5))
    }

    const DOC: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p><w:r><w:t>Quyết định cấp </w:t></w:r><w:r><w:t>học bổng</w:t></w:r></w:p>
<w:p><w:r><w:t>Học kỳ</w:t><w:tab/><w:t>2</w:t></w:r></w:p></w:body></w:document>"#;

    #[test]
    fn word_paragraphs() {
        let file = zip(&[("[Content_Types].xml", b"<Types/>", false), ("word/document.xml", DOC.as_bytes(), true)], 0);
        assert_eq!(docx(&file, &mut budget()).unwrap(), "Quyết định cấp học bổng\nHọc kỳ 2");
    }

    #[test]
    fn workbook_shared_and_inline_strings() {
        let shared = r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>Bảng lương</t></si><si><r><t>Tháng </t></r><r><t>11</t></r></si></sst>"#;
        let sheet = r#"<worksheet><sheetData><row><c t="inlineStr"><is><t>Ghi chú nội bộ</t></is></c><c><v>42</v></c></row></sheetData></worksheet>"#;
        let file = zip(&[("xl/sharedStrings.xml", shared.as_bytes(), true), ("xl/worksheets/sheet1.xml", sheet.as_bytes(), false)], 0);
        assert_eq!(xlsx(&file, &mut budget()).unwrap(), "Bảng lương\nTháng 11\nGhi chú nội bộ");
    }

    #[test]
    fn encrypted_dtd_and_non_zip_files_are_refused() {
        let locked = zip(&[("word/document.xml", DOC.as_bytes(), true)], 1);
        assert_eq!(docx(&locked, &mut budget()), Err(unreadable()));
        let locked = zip(&[("xl/sharedStrings.xml", b"<sst/>", true)], 1);
        assert_eq!(xlsx(&locked, &mut budget()), Err(unreadable()));
        let xxe = r#"<!DOCTYPE d [<!ENTITY x SYSTEM "file:///c:/windows/win.ini">]><w:document><w:t>&x;</w:t></w:document>"#;
        assert_eq!(docx(&zip(&[("word/document.xml", xxe.as_bytes(), true)], 0), &mut budget()), Err(unreadable()));
        // A password-protected Office file is an OLE compound file, not a ZIP.
        assert_eq!(docx(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1 encrypted package", &mut budget()), Err(unreadable()));
        assert_eq!(xlsx(b"", &mut budget()), Err(unreadable()));
    }

    proptest::proptest! {
        #[test]
        fn encrypted_office_entries_are_refused(
            word in "[a-z]{1,80}",
        ) {
            use proptest::prelude::*;
            use vietmail_ports::{AttachmentTextExtractor, TextSource};

            let document = format!("<document><p><t>{word}</t></p></document>");
            let spreadsheet = format!("<sst><si><t>{word}</t></si></sst>");
            for (source, path, body) in [
                (TextSource::Docx, "word/document.xml", document),
                (TextSource::Xlsx, "xl/sharedStrings.xml", spreadsheet),
            ] {
                let entry = [(path, body.as_bytes(), true)];
                let open = crate::Extractor.extract(source, &zip(&entry, 0), Duration::from_secs(5));
                let encrypted = crate::Extractor.extract(source, &zip(&entry, 1), Duration::from_secs(5));
                prop_assert_eq!(open, Ok(word.clone()));
                prop_assert_eq!(encrypted, Err(unreadable()));
            }
        }
    }

    #[test]
    fn a_zip_bomb_stops_at_the_limit() {
        let huge = vec![b'a'; crate::MAX_INFLATED_BYTES + 1];
        let file = zip(&[("word/document.xml", &huge, true)], 0);
        assert_eq!(docx(&file, &mut budget()), Err(over_limit()));
    }

    #[test]
    fn workbook_inflation_limit_is_shared_across_entries() {
        let padding = " ".repeat(crate::MAX_INFLATED_BYTES / 2);
        let shared = format!("<sst>{padding}</sst>");
        let sheet = format!("<worksheet>{padding}</worksheet>");
        let file = zip(
            &[("xl/sharedStrings.xml", shared.as_bytes(), true), ("xl/worksheets/sheet1.xml", sheet.as_bytes(), true)],
            0,
        );
        assert_eq!(xlsx(&file, &mut budget()), Err(over_limit()));
    }

    #[test]
    fn every_truncation_is_handled() {
        let file = zip(&[("word/document.xml", DOC.as_bytes(), true)], 0);
        for cut in 0..file.len() {
            let _ = docx(file.get(..cut).unwrap(), &mut budget());
            let _ = xlsx(file.get(..cut).unwrap(), &mut budget());
        }
    }
}
