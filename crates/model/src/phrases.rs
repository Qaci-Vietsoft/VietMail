//! Vietnamese syllables that exist but are wrong where they stand (`bao cáo`, `sữa chữa`,
//! `xử dụng`): a checker that looks at one syllable at a time cannot see them.
//!
//! Precision comes first. Only phrases in the lists below are looked at, and one is reported only
//! when a single syllable of it is wrong, the words as written are not a phrase of their own, and
//! neither word belongs to a correct phrase with its other neighbour (`lịch sử lý luận`).

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use unicode_normalization::UnicodeNormalization;
use vietmail_ports::{SpellDiagnostic, SpellTier, TextSpan};

/// Correct two-syllable phrases of office and school mail. A phrase written with other marks on
/// one syllable is a mistake, except for the readings after `|`, which mean something else.
const PHRASES: &str = "\
báo cáo|báo cao
đính kèm|định kèm
phần mềm|phấn mềm
công ty
khách hàng|khách hạng|khách hãng|khách hằng
hợp đồng|hộp đồng|họp đồng
đồng bộ|đông bộ|đóng bộ
hóa đơn|hoa đơn
thanh toán|thành toán|thánh toán
đề nghị
đề xuất|để xuất
thông báo|thông bảo
thông tin|thông tín
hệ thống
kế hoạch
dự án|đủ án|dự ăn
dự toán|đủ toán|dự toàn
dự kiến|đủ kiến
dữ kiện|đủ kiện
sự kiện|sử kiện
dữ liệu|dự liệu|đủ liệu
nghiên cứu
phát triển
phát hành|phạt hành
khắc phục
kiểm tra
kiểm soát
kiểm toán
kế toán
xác nhận
xác định
liên hệ
liên quan|liên quân
cơ quan
yêu cầu|yêu cậu
quan trọng|quan trong
quản lý
quy định|quý định
quyết định
quy trình
chương trình
thời gian
thời hạn
gia hạn|giá hạn
địa chỉ|địa chí|địa chi|đĩa chỉ
địa điểm
điện thoại
nhân viên|nhận viên|nhân viện
giám đốc
trưởng phòng
tài liệu
tài khoản|tại khoản
mật khẩu
sinh viên
giảng viên
bài tập|bãi tập
đăng ký|đang ký
đăng nhập|đang nhập
hướng dẫn|hướng dần|hướng dân
hỗ trợ
giải quyết
giải pháp
giới thiệu
giao dịch
giáo dục
chính sách|chỉnh sách
chính thức
chỉnh sửa
sửa chữa|sửa chưa
sửa đổi
sửa lỗi|sửa lời
tổ chức
cơ sở|có sở|cơ số
cơ hội|có hội
có thể|có thế|có thẻ|có thề
cơ thể|có thể
cụ thể|cũ thể
ví dụ
bảo mật|bảo mất
bảo hiểm
bảo hành|bạo hành
bảo vệ|bảo về|bảo vẽ
bảo trì
đảm bảo
đánh giá|đánh giả
đầu tư|đầu từ
đấu thầu
doanh nghiệp
doanh thu
chi phí|chỉ phí
chi tiết|chỉ tiết
chi nhánh|chi nhanh
ngân hàng|ngăn hàng
ngân sách|ngăn sách
ngày mai
hôm nay
vui lòng
vấn đề|vẫn đề|vấn để
ý kiến
góp ý|gộp ý
thực hiện
thực tế
thực tập
hiệu quả|hiệu qua
hiệu lực
hiệu suất
công suất
năng suất
lãi suất
hoàn thành
hoàn thiện
triển khai
trách nhiệm
nhiệm vụ
nghiệm thu
thống nhất
thống kê
tổng hợp|tổng hộp
tổng kết
tổng cộng|tổng công
phê duyệt
phản hồi|phần hồi
phụ trách
phụ lục
phù hợp
văn phòng|văn phong
văn bản
công việc
công tác|cộng tác|công tắc
công trình
công nghệ
công bố|công bỏ
sản phẩm
sản xuất
chất lượng
số lượng|số lương|số luồng
khối lượng
tiến độ
tiến hành
tiếp tục
tuyển dụng
ứng dụng
ứng viên
sử dụng
xử lý
xin lỗi|xin lời|xin lối
xin phép
nghỉ phép
nghỉ ngơi
suy nghĩ
kỷ niệm
kỷ luật
kỷ lục
kỹ thuật
kỹ năng
chữ ký|chủ ký|chứ ký
lịch sử|lịch sự
lãnh đạo
mỗi ngày|mọi ngày|mới ngày
mọi người|mỗi người|mời người|mới người|mồi người
tất cả|tắt cả
đầy đủ|đẩy đủ|đây đủ|dạy đủ|dày đủ|dậy đủ
chuẩn bị
thành công|thanh công
thành viên|thành viện
khuyến mãi|khuyến mại
thương mại|thương mãi
thường xuyên
trường hợp|trường họp|trường hộp
môi trường|mỗi trường|mọi trường|mới trường
ngôn ngữ
thay đổi|thấy đổi|thầy đổi|thay đôi|thay đội
trao đổi|tráo đổi
cải thiện|cái thiện
cập nhật
lập trình
máy tính|mày tính|mấy tính|máy tinh
thiết bị
thiết kế
đồng nghiệp
đồng ý|đồng y
đối tác
đối với|đổi với|đội với
kết quả|kết qua
kết nối
kết thúc
kinh nghiệm
kinh doanh
kinh phí
tham gia|thăm gia
tham khảo
thẩm định
nội dung
mục đích
mục tiêu|mức tiêu
bổ sung
bàn giao|bạn giao|bản giao|ban giao
đàm phán
cổ phần|có phần
hội nghị
hội thảo|hội thao
lịch trình
thắc mắc
đáp ứng
tương tự|tương tư
tương ứng
trực tiếp
trực tuyến
bắt đầu|bắt đâu
đặc biệt
khó khăn
khả năng
chức năng
tính năng
toàn bộ
toàn diện
ưu tiên
ưu đãi
ngoài ra
cũng như|cùng như
vẫn còn
sẵn sàng
rõ ràng
nổi bật
nỗ lực
độc giả
riêng lẻ
chia sẻ
mạnh mẽ
vui vẻ|vui về
vắng mặt|vắng mất
xuất bản|xuất bán
xuất khẩu
xuất hiện
nhập khẩu
tư vấn|tự vấn|tư vẫn
nghĩa vụ
quyền lợi
lợi nhuận
mô hình
hình thức
phương án
phương pháp
hồ sơ|hồ số
chứng từ|chứng tử|chúng từ
chứng nhận|chứng nhân|chúng nhận
biên bản
lưu ý
mong muốn
tự động|từ động
giao diện
phiên bản|phiên bán
cài đặt|cái đặt
thư mục
tìm kiếm
nhận xét
đại diện|đại điện
dịch vụ
thuận lợi
tin nhắn|tin nhận|tin nhân
khẩn cấp
thủ tục|thủ túc
cảm ơn|cám ơn
kính gửi
trân trọng
chân thành";

/// Mistakes in the letters themselves (s/x, ch/tr…), and what was meant.
const MISTAKES: &[(&str, &str)] = &[
    ("bổ xung", "bổ sung"),
    ("cập nhập", "cập nhật"),
    ("chân trọng", "trân trọng"),
    ("trân thành", "chân thành"),
    ("chuẩn đoán", "chẩn đoán"),
    ("công xuất", "công suất"),
    ("dấu diếm", "giấu giếm"),
    ("đề suất", "đề xuất"),
    ("đều đặng", "đều đặn"),
    ("hiệu xuất", "hiệu suất"),
    ("lãi xuất", "lãi suất"),
    ("lãng mạng", "lãng mạn"),
    ("năng xuất", "năng suất"),
    ("sản suất", "sản xuất"),
    ("sát nhập", "sáp nhập"),
    ("sắp sếp", "sắp xếp"),
    ("xắp xếp", "sắp xếp"),
    ("xắp sếp", "sắp xếp"),
    ("sơ xuất", "sơ suất"),
    ("sử lý", "xử lý"),
    ("sử lí", "xử lí"),
    ("xử dụng", "sử dụng"),
    ("suất sắc", "xuất sắc"),
    ("xuất xắc", "xuất sắc"),
    ("thăm quan", "tham quan"),
    ("trao chuốt", "trau chuốt"),
    ("tựu chung", "tựu trung"),
    ("xúc tích", "súc tích"),
];

/// A syllable for comparison: lower case, letters with their hats and horns, the tone apart, so
/// that `hoà` and `hòa` are the same.
type Syllable = (String, Option<char>);
type Pair = (Syllable, Syllable);

struct Tables {
    /// The phrase without any mark → its correct spellings.
    correct: HashMap<(String, String), Vec<(Pair, &'static str)>>,
    /// Every correct spelling, and every other reading that means something.
    accepted: HashSet<Pair>,
    /// The correct spellings alone: a word in one of them is where it belongs.
    phrases: HashSet<Pair>,
    mistakes: HashMap<Pair, &'static str>,
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let mut t = Tables {
        correct: HashMap::new(),
        accepted: HashSet::new(),
        phrases: HashSet::new(),
        mistakes: MISTAKES.iter().filter_map(|(wrong, right)| Some((pair(wrong)?, *right))).collect(),
    };
    for line in PHRASES.lines() {
        for (i, phrase) in line.split('|').enumerate() {
            let Some(p) = pair(phrase) else { continue };
            if i == 0 {
                t.phrases.insert(p.clone());
                t.correct.entry((plain(&p.0), plain(&p.1))).or_default().push((p.clone(), phrase));
            }
            t.accepted.insert(p);
        }
    }
    t
});

fn is_tone(c: char) -> bool {
    matches!(c, '\u{300}' | '\u{301}' | '\u{303}' | '\u{309}' | '\u{323}')
}

fn syllable(word: &str) -> Syllable {
    let mut tone = None;
    let letters = word
        .to_lowercase()
        .nfd()
        .filter(|c| {
            if is_tone(*c) {
                tone = Some(*c);
            }
            !is_tone(*c)
        })
        .collect();
    (letters, tone)
}

fn pair(phrase: &str) -> Option<Pair> {
    let (a, b) = phrase.split_once(' ')?;
    Some((syllable(a), syllable(b)))
}

/// The syllable without any mark, `đ` as `d`.
fn plain((letters, _): &Syllable) -> String {
    letters.chars().map(|c| if c == 'đ' { 'd' } else { c }).filter(char::is_ascii_alphabetic).collect()
}

fn has_marks(s: &Syllable) -> bool {
    s.1.is_some() || !s.0.is_ascii()
}

/// A word of the text; `joined`: only spaces separate it from the word before.
struct Word<'t> {
    range: Range<usize>,
    text: &'t str,
    syllable: Syllable,
    joined: bool,
}

fn words(text: &str) -> Vec<Word<'_>> {
    let in_word = |c: char| c.is_alphanumeric() || unicode_normalization::char::is_combining_mark(c);
    let mut out: Vec<Word<'_>> = Vec::new();
    let mut from = 0;
    while let Some(start) = text.get(from..).and_then(|t| t.find(in_word)).map(|at| from + at) {
        let rest = text.get(start..).unwrap_or_default();
        let end = start + rest.find(|c| !in_word(c)).unwrap_or(rest.len());
        let word = text.get(start..end).unwrap_or_default();
        let gap = text.get(from..start).unwrap_or_default();
        let joined = !out.is_empty() && !gap.is_empty() && gap.chars().all(|c| matches!(c, ' ' | '\u{a0}'));
        out.push(Word { range: start..end, text: word, syllable: syllable(word), joined });
        from = end;
    }
    out
}

fn is_capitalised(word: &str) -> bool {
    word.chars().next().is_some_and(char::is_uppercase)
}

fn is_upper(word: &str) -> bool {
    word.chars().count() > 1 && !word.chars().any(char::is_lowercase)
}

/// `suggestion` in the letter case of the words it replaces.
fn cased(suggestion: &str, first: &str, second: &str) -> String {
    if is_upper(first) && is_upper(second) {
        return suggestion.to_uppercase();
    }
    let mut chars = suggestion.chars();
    match chars.next() {
        Some(c) if is_capitalised(first) => c.to_uppercase().chain(chars).collect(),
        _ => suggestion.to_owned(),
    }
}

/// What the two words should be, best first; empty when they are fine or not known.
fn corrections(a: &Word<'_>, b: &Word<'_>) -> Vec<&'static str> {
    // Two capitalised words are a name ("Bảo Cao"), whatever their marks.
    if is_capitalised(a.text) && is_capitalised(b.text) && !(is_upper(a.text) && is_upper(b.text)) {
        return Vec::new();
    }
    let written = (a.syllable.clone(), b.syllable.clone());
    if let Some(right) = TABLES.mistakes.get(&written) {
        return vec![right];
    }
    // Without any mark it is a foreign word or text typed without marks.
    if TABLES.accepted.contains(&written) || !(has_marks(&a.syllable) || has_marks(&b.syllable)) {
        return Vec::new();
    }
    let Some(found) = TABLES.correct.get(&(plain(&a.syllable), plain(&b.syllable))) else { return Vec::new() };
    found.iter().filter(|(right, _)| right.0 == written.0 || right.1 == written.1).map(|(_, text)| *text).collect()
}

/// The mistakes of `text` that only show in context.
#[must_use]
pub fn misused_words(text: &str) -> Vec<SpellDiagnostic> {
    let words = words(text);
    let phrase = |i: usize, j: usize| {
        let (Some(a), Some(b)) = (words.get(i), words.get(j)) else { return false };
        b.joined && TABLES.phrases.contains(&(a.syllable.clone(), b.syllable.clone()))
    };
    let mut out = Vec::new();
    for (i, b) in words.iter().enumerate() {
        let before = i.checked_sub(1).and_then(|p| words.get(p)).filter(|_| b.joined);
        // "dể" is a word in "khinh dể" only.
        if b.text.to_lowercase().nfc().eq("dể".nfc()) && before.is_none_or(|a| a.syllable != syllable("khinh")) {
            out.push(SpellDiagnostic {
                span: TextSpan { start: b.range.start, end: b.range.end },
                tier: SpellTier::ToneDiacritic,
                suggestions: ["dễ", "để"].iter().map(|s| cased(s, b.text, b.text)).collect(),
            });
            continue;
        }
        let Some(a) = before else { continue };
        let suggestions = corrections(a, b);
        if suggestions.is_empty() || i.checked_sub(2).is_some_and(|p| phrase(p, i - 1)) || phrase(i, i + 1) {
            continue;
        }
        out.push(SpellDiagnostic {
            span: TextSpan { start: a.range.start, end: b.range.end },
            tier: SpellTier::ToneDiacritic,
            suggestions: suggestions.into_iter().map(|s| cased(s, a.text, b.text)).collect(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<(&str, String)> {
        misused_words(text)
            .into_iter()
            .map(|d| (&text[d.span.start..d.span.end], d.suggestions.join("/")))
            .collect()
    }

    #[test]
    fn real_words_in_the_wrong_place_are_found() {
        assert_eq!(
            found("Em gửi bao cáo về phàn mềm, rất dể dùng."),
            [("bao cáo", "báo cáo".into()), ("phàn mềm", "phần mềm".into()), ("dể", "dễ/để".into())]
        );
        assert_eq!(found("Nhờ anh sữa chữa và hổ trợ"), [("sữa chữa", "sửa chữa".into()), ("hổ trợ", "hỗ trợ".into())]);
        assert_eq!(found("xắp xếp rồi sử lý"), [("xắp xếp", "sắp xếp".into()), ("sử lý", "xử lý".into())]);
        assert_eq!(found("dự kiện"), [("dự kiện", "dự kiến/dữ kiện".into())]);
        assert_eq!(found("mục dích"), [("mục dích", "mục đích".into())]);
    }

    #[test]
    fn suggestions_keep_the_letter_case() {
        assert_eq!(found("Bao cáo"), [("Bao cáo", "Báo cáo".into())]);
        assert_eq!(found("BAO CÁO TUẦN"), [("BAO CÁO", "BÁO CÁO".into())]);
    }

    #[test]
    fn correct_text_is_left_alone() {
        for text in [
            "Em gửi báo cáo đính kèm, nhờ anh kiểm tra giúp em.",
            // Both ways to place a tone, and decomposed letters.
            "hoá đơn và hóa đơn, b\u{61}\u{301}o ca\u{301}o",
            // Other readings of the same letters.
            "Giá báo cao hơn, tôi định kèm theo. Anh sửa chưa? Tại khoản 2 Điều 5.",
            // A word that belongs to its other neighbour.
            "lịch sử lý luận, kiểm toàn bộ, chức năng xuất tệp, các cơ quan trong nước, gia công xuất khẩu, bắt đầu từ mai, trao đổi với anh",
            // Without marks, names, separate sentences, lines and clauses.
            "bao cao su, bao cao tuan",
            "anh Bảo Cáo, chị Hổ Trợ",
            "Đồ ăn có bao. Cáo thì không. bao, cáo; bao\ncáo",
            "bị khinh dể",
        ] {
            assert_eq!(found(text), [], "{text}");
        }
    }

    /// Every entry can be used: two syllables, not accepted and refused at once.
    #[test]
    fn the_lists_are_well_formed() {
        for line in PHRASES.lines() {
            let parts: Vec<Pair> = line.split('|').map(|p| pair(p).unwrap_or_else(|| panic!("{p}"))).collect();
            let key = |p: &Pair| (plain(&p.0), plain(&p.1));
            assert!(parts.iter().all(|p| key(p) == key(&parts[0])), "{line}: other letters");
        }
        for (wrong, right) in MISTAKES {
            let p = pair(wrong).unwrap();
            assert!(!TABLES.accepted.contains(&p), "{wrong}");
            assert_eq!(found(wrong), [(*wrong, (*right).to_owned())]);
            assert!(found(right).is_empty(), "{right}");
        }
    }
}
