use proptest::prelude::*;
use vietmail_core_types::{ErrorCode, InputField, LimitKind};
use vietmail_model::einvoice::{MAX_DEPTH, MAX_EINVOICE_BYTES, einvoice_csv, parse_einvoice};

const INVOICE: &str = "<HDon><DLHDon><TTChung><KHHDon>C26TAA</KHHDon><SHDon>123</SHDon>\
    <NLap>2026-12-08</NLap></TTChung><NDHDon><NBan><Ten>Seller</Ten></NBan>\
    <TToan><TgTTTBSo>100</TgTTTBSo></TToan></NDHDon></DLHDon></HDon>";

const INVALID: ErrorCode = ErrorCode::InvalidInput { field: InputField::EInvoice };
const OVER_LIMIT: ErrorCode = ErrorCode::LimitExceeded { limit: LimitKind::EInvoiceSize };

proptest! {
    #[test]
    fn arbitrary_bytes_and_xml_are_parsed_without_panicking(
        bytes in proptest::collection::vec(any::<u8>(), 0..4096),
        xml in ".{0,512}",
    ) {
        for input in [bytes.as_slice(), xml.as_bytes()] {
            let result = parse_einvoice(input);
            if let Ok(invoice) = result {
                prop_assert!(!invoice.number.is_empty());
                prop_assert!(!invoice.series.is_empty());
                prop_assert!(!invoice.issued_on.is_empty());
                prop_assert!(!invoice.total.is_empty());
                prop_assert!(!invoice.seller.name.is_empty() || invoice.seller.tax_code.is_some());
            }
        }
    }

    #[test]
    fn invoice_dtds_are_refused(form in prop_oneof![
        Just("<!DOCTYPE HDon>"),
        Just("<!DOCTYPE HDon [<!ENTITY example 'example'>]>"),
    ]) {
        let xml = format!("{form}{INVOICE}");
        prop_assert_eq!(parse_einvoice(xml.as_bytes()), Err(INVALID));
    }

    #[test]
    fn nesting_beyond_the_limit_is_refused(extra in 1..32usize) {
        // The longest element path in the invoice fixture has five levels.
        let wrappers = MAX_DEPTH - 5 + extra;
        let xml = format!("{}{INVOICE}{}", "<wrapper>".repeat(wrappers), "</wrapper>".repeat(wrappers));
        prop_assert_eq!(parse_einvoice(xml.as_bytes()), Err(OVER_LIMIT));
    }

    #[test]
    fn csv_quotes_every_spreadsheet_formula_prefix(suffix in ".{0,48}") {
        let mut invoice = parse_einvoice(INVOICE.as_bytes()).expect("valid invoice fixture");
        for prefix in ['=', '+', '-', '@', '\t', '\r'] {
            invoice.form_no = Some(format!("{prefix}{suffix}"));
            let csv = einvoice_csv(std::slice::from_ref(&invoice));
            let (_, row) = csv.split_once("\r\n").expect("CSV header and row");
            let expected = format!("\"'{prefix}{}\",", suffix.replace('"', "\"\""));
            prop_assert!(row.starts_with(&expected), "the first exported cell must be escaped");
        }
    }
}

#[test]
fn invoice_byte_and_depth_boundaries_are_inclusive() {
    let mut xml = INVOICE.as_bytes().to_vec();
    xml.resize(MAX_EINVOICE_BYTES, b' ');
    assert!(parse_einvoice(&xml).is_ok());
    xml.push(b' ');
    assert_eq!(parse_einvoice(&xml), Err(OVER_LIMIT));

    let wrappers = MAX_DEPTH - 5;
    let xml = format!("{}{INVOICE}{}", "<wrapper>".repeat(wrappers), "</wrapper>".repeat(wrappers));
    assert!(parse_einvoice(xml.as_bytes()).is_ok());
}
