//! A Vietnamese electronic invoice read from an attached XML file (Thông tư 78/2021/TT-BTC,
//! Nghị định 123/2020/NĐ-CP). Data only: the text is as written in the file, trimmed.

use serde::{Deserialize, Serialize};

/// Seller or buyer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EInvoiceParty {
    pub name: String,
    /// Mã số thuế (`MST`); absent for a buyer without one.
    pub tax_code: Option<String>,
}

/// The digital signature blocks (`DSCKS`), checked for presence and shape only: the XMLDSig
/// values are **not** verified cryptographically.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EInvoiceSignatures {
    /// `DSCKS/NBan` holds a `Signature`.
    pub seller_signed: bool,
    /// `DSCKS/CQT` holds a `Signature` (the tax authority's).
    pub tax_authority_signed: bool,
    /// Every `Signature` found has `SignedInfo`, a `Reference` with `DigestValue`, and
    /// `SignatureValue`.
    pub well_formed: bool,
}

/// The business content of one invoice.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EInvoiceSummary {
    /// Ký hiệu mẫu số (`KHMSHDon`).
    pub form_no: Option<String>,
    /// Ký hiệu hóa đơn (`KHHDon`).
    pub series: String,
    /// Số hóa đơn (`SHDon`).
    pub number: String,
    /// Ngày lập (`NLap`), `YYYY-MM-DD` as written.
    pub issued_on: String,
    /// Đơn vị tiền tệ (`DVTTe`), e.g. `VND`.
    pub currency: Option<String>,
    pub seller: EInvoiceParty,
    pub buyer: EInvoiceParty,
    /// Tổng tiền thanh toán bằng số (`TgTTTBSo`), the decimal text as written.
    pub total: String,
    /// … bằng chữ (`TgTTTBChu`).
    pub total_in_words: Option<String>,
    /// Mã của cơ quan thuế (`MCCQT`), for an invoice with a tax authority code.
    pub tax_authority_code: Option<String>,
    pub signatures: EInvoiceSignatures,
}
