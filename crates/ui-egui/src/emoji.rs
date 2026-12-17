//! The emoji picker of the compose window ("…" › Biểu tượng cảm xúc): a few hundred emoji in
//! groups, each with Vietnamese and English keywords so the search box finds `cười`, `cuoi`,
//! `tim`, `heart` or `ok`.
//!
//! Only single code points, no variation selector, skin tone, ZWJ sequence or flag: egui
//! takes each emoji from the first font of the chain that has it (Segoe UI Symbol, else Segoe UI
//! Emoji on Windows, see `theme::fonts`), and Windows ships no flag glyphs. Every glyph here is
//! in one of those fonts (checked against their character maps), so none draws as a box.

use vietmail_model::compose::fold_for_match;

/// One emoji and its search words (Vietnamese first, the first word naming it, then English).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Emoji {
    pub glyph: &'static str,
    pub keywords: &'static str,
}

/// A heading of the picker and its emoji.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmojiGroup {
    pub name: &'static str,
    pub emoji: &'static [Emoji],
}

const fn e(glyph: &'static str, keywords: &'static str) -> Emoji {
    Emoji { glyph, keywords }
}

/// The emoji offered, by group.
pub const GROUPS: &[EmojiGroup] = &[
    EmojiGroup {
        name: "Mặt cười",
        emoji: &[
            e("😀", "cười vui toe toét smile grin happy"),
            e("😃", "cười tươi vui smile happy"),
            e("😄", "cười híp mắt vui smile laugh"),
            e("😁", "cười nhe răng grin"),
            e("😆", "cười lớn haha laugh"),
            e("😅", "cười toát mồ hôi ngại sweat smile"),
            e("🤣", "cười lăn lộn haha rofl laugh"),
            e("😂", "cười ra nước mắt haha joy laugh"),
            e("🙂", "mỉm cười nhẹ smile"),
            e("🙃", "lộn ngược đùa upside down silly"),
            e("😉", "nháy mắt wink"),
            e("😊", "cười ngượng vui blush smile happy"),
            e("😇", "thiên thần ngoan angel innocent"),
            e("🥰", "yêu thương thích love hearts"),
            e("😍", "mắt tim mê thích love heart eyes"),
            e("🤩", "ngưỡng mộ tuyệt vời wow star struck"),
            e("😘", "hôn gió kiss love"),
            e("😋", "ngon thèm yummy delicious"),
            e("😛", "lè lưỡi đùa tongue"),
            e("😜", "nháy mắt lè lưỡi đùa wink tongue crazy"),
            e("🤪", "điên khùng lầy crazy zany"),
            e("🤗", "ôm cảm ơn hug thanks"),
            e("🤭", "che miệng cười khúc khích oops giggle"),
            e("🤫", "im lặng bí mật suỵt shush quiet secret"),
            e("🤔", "suy nghĩ thắc mắc hmm think"),
            e("🤐", "im miệng không nói zip mouth"),
            e("😐", "bình thường không cảm xúc neutral"),
            e("😑", "cạn lời không nói nên lời expressionless"),
            e("😶", "không nói gì no mouth speechless"),
            e("😏", "cười nhếch mép smirk"),
            e("😒", "chán không vui unamused"),
            e("🙄", "đảo mắt chán eye roll"),
            e("😬", "nhăn răng ngượng awkward grimace"),
            e("😌", "nhẹ nhõm thư giãn relieved"),
            e("😔", "buồn suy tư pensive sad"),
            e("😪", "buồn ngủ sleepy"),
            e("😴", "ngủ zzz sleep"),
            e("😷", "ốm khẩu trang bệnh mask sick"),
            e("🤒", "ốm sốt bệnh fever sick"),
            e("🤕", "đau bị thương hurt injured"),
            e("🤢", "buồn nôn nausea"),
            e("🤧", "hắt xì cảm cúm sneeze flu"),
            e("🥵", "nóng hot"),
            e("🥶", "lạnh rét cold"),
            e("😵", "chóng mặt dizzy"),
            e("🤯", "sốc nổ não mind blown shock"),
            e("🥳", "tiệc chúc mừng ăn mừng party celebrate"),
            e("😎", "ngầu kính râm cool sunglasses"),
            e("🤓", "mọt sách học bá nerd geek"),
            e("🧐", "soi kỹ xem xét monocle inspect"),
            e("😕", "bối rối khó hiểu confused"),
            e("😟", "lo lắng worried"),
            e("🙁", "hơi buồn frown sad"),
            e("😮", "ngạc nhiên ồ wow surprised"),
            e("😯", "im lặng ngạc nhiên hushed"),
            e("😲", "kinh ngạc sửng sốt astonished"),
            e("😳", "đỏ mặt ngượng flushed embarrassed"),
            e("🥺", "năn nỉ cầu xin please pleading puppy eyes"),
            e("😦", "nhíu mày lo frowning"),
            e("😧", "đau khổ anguished"),
            e("😨", "sợ hãi fearful scared"),
            e("😰", "lo âu toát mồ hôi anxious"),
            e("😥", "thất vọng nhẹ nhõm sad relieved"),
            e("😢", "khóc buồn cry sad tear"),
            e("😭", "khóc to nức nở sob cry"),
            e("😱", "hoảng sợ hét scream"),
            e("😖", "bối rối khổ sở confounded"),
            e("😣", "cố gắng chịu đựng persevere"),
            e("😞", "thất vọng disappointed"),
            e("😓", "mệt mỏi mồ hôi downcast sweat"),
            e("😩", "mệt mỏi chán nản weary tired"),
            e("😫", "kiệt sức mệt tired exhausted"),
            e("🥱", "ngáp buồn ngủ chán yawn bored"),
            e("😤", "bực tức hừ huffing triumph"),
            e("😡", "giận dữ tức angry pout"),
            e("😠", "giận angry"),
            e("🤬", "chửi tức điên cursing"),
            e("😈", "tinh nghịch quỷ devil mischief"),
            e("💀", "chết cười đầu lâu skull dead"),
            e("💩", "phân poop"),
            e("🤡", "hề clown"),
            e("👻", "ma ghost boo"),
            e("👽", "người ngoài hành tinh alien"),
            e("🤖", "rô bốt robot bot"),
            e("😺", "mèo cười cat smile"),
            e("🙈", "khỉ che mắt không thấy ngại monkey see no evil"),
            e("🙉", "khỉ che tai monkey hear no evil"),
            e("🙊", "khỉ che miệng lỡ lời monkey speak no evil oops"),
        ],
    },
    EmojiGroup {
        name: "Tay và cử chỉ",
        emoji: &[
            e("👍", "đồng ý thích tốt được ok like thumbs up yes"),
            e("👎", "không thích phản đối dislike thumbs down no"),
            e("👌", "ok được ổn oke okay perfect"),
            e("✌", "chiến thắng hòa bình yeah victory peace"),
            e("🤞", "may mắn cầu mong luck fingers crossed"),
            e("🤟", "yêu bạn love you"),
            e("🤘", "rock metal"),
            e("🤙", "gọi điện call me"),
            e("👈", "bên trái trái left point"),
            e("👉", "bên phải phải right point"),
            e("👆", "bên trên lên up point"),
            e("👇", "bên dưới xuống down point"),
            e("☝", "chú ý một ý kiến index point up"),
            e("✋", "dừng lại giơ tay chào stop raised hand hi"),
            e("🤚", "giơ tay raised back hand"),
            e("🖐", "bàn tay xòe hand"),
            e("🖖", "vulcan spock"),
            e("👋", "vẫy tay chào tạm biệt xin chào hello hi bye wave"),
            e("🤝", "bắt tay hợp tác thỏa thuận deal handshake agree"),
            e("👏", "vỗ tay hoan hô tuyệt clap bravo"),
            e("🙌", "hoan hô ăn mừng yay hooray celebrate"),
            e("👐", "mở tay open hands"),
            e("🤲", "chắp tay cầu xin palms up"),
            e("🙏", "cảm ơn xin vui lòng cầu nguyện làm ơn thanks please pray"),
            e("✍", "viết ký write writing"),
            e("💪", "cố lên mạnh mẽ cơ bắp strong muscle fighting"),
            e("🤜", "đấm tay chạm tay fist bump"),
            e("👊", "đấm fist punch"),
            e("✊", "nắm tay quyết tâm fist"),
            e("👀", "nhìn xem để ý eyes look see"),
            e("👁", "mắt eye"),
            e("👂", "nghe tai ear listen"),
            e("🧠", "não thông minh brain smart"),
            e("🙋", "giơ tay hỏi xin phát biểu raise hand question"),
            e("🙆", "đồng ý được ok gesture"),
            e("🙅", "không được cấm no gesture"),
            e("🤷", "không biết nhún vai shrug dunno"),
            e("🤦", "bó tay ôi trời facepalm"),
            e("🙇", "cúi đầu xin lỗi cảm ơn bow sorry"),
            e("💁", "thông tin đây này info desk"),
            e("🏃", "chạy vội gấp run hurry"),
            e("🚶", "đi bộ walk"),
            e("💃", "nhảy múa dance"),
            e("🧑", "người person"),
            e("👨", "đàn ông nam man"),
            e("👩", "phụ nữ nữ woman"),
            e("👪", "gia đình family"),
            e("👶", "em bé baby"),
        ],
    },
    EmojiGroup {
        name: "Trái tim",
        emoji: &[
            e("❤", "tim đỏ trái tim yêu thương red heart love"),
            e("🧡", "tim cam orange heart"),
            e("💛", "tim vàng yellow heart"),
            e("💚", "tim xanh lá green heart"),
            e("💙", "tim xanh dương blue heart"),
            e("💜", "tim tím purple heart"),
            e("🖤", "tim đen black heart"),
            e("🤍", "tim trắng white heart"),
            e("🤎", "tim nâu brown heart"),
            e("💔", "tim vỡ thất tình broken heart"),
            e("💕", "hai trái tim yêu two hearts love"),
            e("💞", "tim xoay yêu revolving hearts"),
            e("💓", "tim đập beating heart"),
            e("💗", "tim lớn dần growing heart"),
            e("💖", "tim lấp lánh sparkling heart"),
            e("💘", "tim mũi tên cupid heart arrow"),
            e("💝", "tim quà tặng heart gift"),
            e("💌", "thư tình love letter"),
            e("💋", "hôn môi kiss lips"),
            e("😻", "mèo mắt tim cat heart eyes"),
        ],
    },
    EmojiGroup {
        name: "Học tập và công việc",
        emoji: &[
            e("📚", "sách học bài books study"),
            e("📖", "sách mở đọc book read"),
            e("📓", "vở ghi chép notebook"),
            e("📒", "sổ ledger notebook"),
            e("📝", "ghi chú viết bài note memo"),
            e("✏", "bút chì pencil"),
            e("🖊", "bút bi pen"),
            e("🖍", "bút màu crayon"),
            e("📏", "thước kẻ ruler"),
            e("📐", "ê ke thước tam giác triangle ruler"),
            e("✂", "kéo cắt scissors cut"),
            e("🎒", "cặp sách ba lô backpack school bag"),
            e("🏫", "trường học school"),
            e("🎓", "tốt nghiệp ra trường mũ graduation graduate"),
            e("🧮", "bàn tính tính toán abacus math"),
            e("🔬", "kính hiển vi thí nghiệm microscope science"),
            e("🧪", "ống nghiệm hóa học test tube chemistry"),
            e("🌐", "mạng internet thế giới web globe"),
            e("💻", "máy tính laptop computer"),
            e("🖥", "máy tính bàn desktop computer"),
            e("⌨", "bàn phím keyboard"),
            e("🖱", "chuột mouse"),
            e("🖨", "máy in printer print"),
            e("📱", "điện thoại di động phone mobile"),
            e("☎", "điện thoại bàn telephone call"),
            e("📞", "gọi điện call phone"),
            e("📧", "email thư điện tử e-mail mail"),
            e("📨", "thư đến incoming mail"),
            e("📩", "thư gửi đi envelope arrow"),
            e("✉", "thư phong bì envelope letter mail"),
            e("📮", "hộp thư bưu điện postbox"),
            e("📬", "hộp thư có thư mailbox"),
            e("📎", "đính kèm ghim giấy kẹp tệp file paperclip attach attachment"),
            e("🖇", "kẹp giấy paperclips"),
            e("📌", "ghim quan trọng pin pushpin"),
            e("📍", "vị trí địa điểm location pin"),
            e("📁", "thư mục folder"),
            e("📂", "thư mục mở open folder"),
            e("🗂", "phân loại hồ sơ dividers index"),
            e("📄", "tài liệu tệp trang giấy document page file"),
            e("📃", "trang cuộn page curl"),
            e("📑", "đánh dấu trang tabs bookmark"),
            e("📋", "danh sách bảng kẹp clipboard list"),
            e("📊", "biểu đồ cột thống kê bar chart stats"),
            e("📈", "tăng trưởng đi lên chart up increase"),
            e("📉", "giảm đi xuống chart down decrease"),
            e("🗒", "sổ ghi chú notepad"),
            e("📅", "lịch ngày hẹn calendar date"),
            e("📆", "lịch xé calendar"),
            e("🗓", "lịch kế hoạch spiral calendar plan"),
            e("⏰", "báo thức hẹn giờ alarm clock"),
            e("⏳", "đang chờ thời gian hourglass wait"),
            e("⌛", "hết giờ hạn chót hourglass deadline"),
            e("🕒", "giờ đồng hồ clock time"),
            e("⏱", "bấm giờ stopwatch"),
            e("💼", "công việc cặp hồ sơ work briefcase business"),
            e("🏢", "văn phòng công ty office building"),
            e("💡", "ý tưởng gợi ý idea bulb tip"),
            e("🔍", "tìm kiếm search find magnifier"),
            e("🔑", "chìa khóa mật khẩu key password"),
            e("🔒", "khóa bảo mật lock secure"),
            e("🔓", "mở khóa unlock"),
            e("📢", "thông báo loa announcement megaphone"),
            e("📣", "cổ vũ loa megaphone cheer"),
            e("🔔", "chuông thông báo bell notification"),
            e("🔕", "tắt thông báo mute bell"),
            e("🏆", "cúp chiến thắng giải nhất trophy winner"),
            e("🥇", "huy chương vàng hạng nhất gold medal first"),
            e("🥈", "huy chương bạc hạng nhì silver medal second"),
            e("🥉", "huy chương đồng hạng ba bronze medal third"),
            e("🎯", "mục tiêu trúng đích target goal"),
            e("🚀", "khởi động bay nhanh launch rocket"),
            e("💰", "tiền money bag"),
            e("💵", "tiền giấy đô la dollar cash"),
            e("💳", "thẻ ngân hàng credit card"),
            e("🧾", "hóa đơn biên lai receipt invoice"),
            e("🛒", "mua sắm giỏ hàng shopping cart"),
            e("🎁", "quà tặng gift present"),
            e("🎉", "chúc mừng tiệc ăn mừng party congrats tada"),
            e("🎊", "pháo giấy chúc mừng confetti celebrate"),
            e("🎈", "bóng bay balloon"),
            e("🎂", "bánh sinh nhật birthday cake"),
            e("🧧", "lì xì phong bao đỏ tết red envelope lucky money"),
            e("🏮", "đèn lồng trung thu lantern"),
            e("🎆", "pháo hoa tết fireworks"),
            e("🎵", "âm nhạc nốt nhạc music note"),
            e("🎶", "âm nhạc bài hát music notes song"),
            e("🎧", "tai nghe headphones"),
            e("🎤", "micro hát micro karaoke microphone"),
            e("📷", "máy ảnh chụp ảnh camera photo"),
            e("🎬", "phim quay video clapper movie"),
            e("📺", "ti vi tivi television tv"),
            e("📦", "gói hàng bưu kiện package box parcel"),
            e("🚗", "ô tô xe hơi car"),
            e("🏍", "xe máy motorbike motorcycle"),
            e("🚲", "xe đạp bicycle bike"),
            e("🚌", "xe buýt bus"),
            e("✈", "máy bay chuyến bay airplane flight"),
            e("🏠", "nhà home house"),
            e("🏥", "bệnh viện hospital"),
        ],
    },
    EmojiGroup {
        name: "Thiên nhiên và đồ ăn",
        emoji: &[
            e("☀", "nắng mặt trời sun sunny"),
            e("⛅", "mây nắng partly cloudy"),
            e("☁", "mây cloud"),
            e("🌧", "mưa rain"),
            e("⛈", "bão sấm sét storm thunder"),
            e("❄", "tuyết lạnh snow"),
            e("🌈", "cầu vồng rainbow"),
            e("🌙", "trăng đêm moon night"),
            e("⭐", "ngôi sao star"),
            e("🌟", "sao sáng nổi bật glowing star"),
            e("✨", "lấp lánh sparkles"),
            e("🔥", "lửa cháy hot fire lit"),
            e("💧", "giọt nước drop water"),
            e("🌊", "sóng biển wave sea"),
            e("🌸", "hoa anh đào hoa đào blossom flower"),
            e("🌼", "hoa mai blossom flower"),
            e("🌹", "hoa hồng rose flower"),
            e("🌻", "hoa hướng dương sunflower"),
            e("🌷", "hoa tulip tulip flower"),
            e("💐", "bó hoa bouquet flowers"),
            e("🌱", "mầm cây sprout seedling"),
            e("🌳", "cây tree"),
            e("🍀", "may mắn cỏ bốn lá clover luck"),
            e("🍁", "lá phong mùa thu maple autumn"),
            e("🐶", "chó cún dog puppy"),
            e("🐱", "mèo cat"),
            e("🐼", "gấu trúc panda"),
            e("🐻", "gấu bear"),
            e("🐷", "lợn heo pig"),
            e("🐔", "gà chicken"),
            e("🐟", "cá fish"),
            e("🦋", "bướm butterfly"),
            e("🐝", "ong bee"),
            e("☕", "cà phê coffee cafe"),
            e("🍵", "trà chè tea"),
            e("🧋", "trà sữa bubble tea milk tea"),
            e("🍺", "bia beer"),
            e("🥤", "nước ngọt drink cup"),
            e("🍜", "phở mì bún noodles pho"),
            e("🍚", "cơm rice"),
            e("🍱", "cơm hộp bento lunch box"),
            e("🥖", "bánh mì bread baguette"),
            e("🍕", "pizza bánh food"),
            e("🍔", "bánh kẹp hamburger burger"),
            e("🍰", "bánh ngọt cake"),
            e("🍦", "kem ice cream"),
            e("🍎", "táo apple"),
            e("🍉", "dưa hấu watermelon"),
            e("🥭", "xoài mango"),
            e("🍌", "chuối banana"),
        ],
    },
    EmojiGroup {
        name: "Biểu tượng",
        emoji: &[
            e("✅", "xong hoàn thành đúng đồng ý done check yes ok"),
            e("☑", "đánh dấu đã chọn checkbox check"),
            e("✔", "đúng tích check mark"),
            e("❌", "sai không hủy wrong no cross cancel"),
            e("❎", "sai hủy cross mark button"),
            e("❗", "quan trọng chú ý important exclamation"),
            e("❓", "câu hỏi hỏi question"),
            e("❕", "lưu ý exclamation"),
            e("❔", "thắc mắc question"),
            e("⚠", "cảnh báo chú ý warning caution"),
            e("⛔", "cấm không được no entry forbidden"),
            e("🚫", "cấm không prohibited forbidden"),
            e("🆗", "ok được oke"),
            e("🆕", "mới new"),
            e("🆓", "miễn phí free"),
            e("🆘", "cứu giúp khẩn cấp sos help"),
            e("💯", "điểm tuyệt đối trăm phần trăm hundred perfect"),
            e("➕", "cộng thêm plus add"),
            e("➖", "trừ bớt minus"),
            e("➗", "chia divide"),
            e("✖", "nhân multiply"),
            e("➡", "mũi tên phải tiếp right arrow next"),
            e("⬅", "mũi tên trái left arrow back"),
            e("⬆", "mũi tên lên up arrow"),
            e("⬇", "mũi tên xuống down arrow"),
            e("↩", "trả lời quay lại reply return"),
            e("🔄", "làm lại cập nhật đồng bộ refresh repeat sync"),
            e("🔁", "lặp lại repeat"),
            e("🔴", "chấm đỏ red circle"),
            e("🟠", "chấm cam orange circle"),
            e("🟡", "chấm vàng yellow circle"),
            e("🟢", "chấm xanh lá green circle"),
            e("🔵", "chấm xanh dương blue circle"),
            e("🟣", "chấm tím purple circle"),
            e("⚫", "chấm đen black circle"),
            e("⚪", "chấm trắng white circle"),
            e("🔺", "tam giác đỏ red triangle"),
            e("🔶", "hình thoi cam orange diamond"),
            e("🟥", "ô vuông đỏ red square"),
            e("🟩", "ô vuông xanh green square"),
            e("⭕", "vòng tròn đúng circle"),
            e("🔆", "sáng brightness"),
            e("♻", "tái chế recycle"),
            e("💤", "ngủ zzz sleep"),
            e("💬", "bình luận trò chuyện tin nhắn comment chat message"),
            e("💭", "suy nghĩ thought bubble"),
            e("🗨", "lời nói speech"),
            e("🔗", "liên kết link"),
            e("ℹ", "thông tin info information"),
            e("©", "bản quyền copyright"),
            e("®", "đã đăng ký registered"),
            e("™", "nhãn hiệu trademark"),
            e("⏩", "tua nhanh fast forward"),
            e("⏸", "tạm dừng pause"),
            e("▶", "phát play"),
            e("🔟", "mười ten"),
        ],
    },
];

/// The emoji whose keywords match `query`, in picker order: every word of the query starts a
/// keyword, ignoring case and Vietnamese marks (`cuoi` finds `cười`). Empty for a blank query.
#[must_use]
pub fn search(query: &str) -> Vec<Emoji> {
    let query = fold_for_match(query);
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    GROUPS
        .iter()
        .flat_map(|g| g.emoji.iter())
        .filter(|e| {
            let keywords = fold_for_match(e.keywords);
            words.iter().all(|w| keywords.split_whitespace().any(|k| k.starts_with(w)))
        })
        .copied()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(query: &str) -> Vec<&'static str> {
        search(query).into_iter().map(|e| e.glyph).collect()
    }

    #[test]
    fn vietnamese_with_or_without_marks_and_english_all_find() {
        for query in ["cười", "cuoi", "CƯỜI", "smile"] {
            assert!(found(query).contains(&"😀"), "{query}");
        }
        for query in ["tim", "heart", "trái tim"] {
            assert!(found(query).contains(&"❤"), "{query}");
        }
        assert!(found("ok").contains(&"👌"));
        assert!(found("ok").contains(&"👍"));
        assert!(found("cam on").contains(&"🙏"));
        assert!(found("dinh kem").contains(&"📎"));
        assert_eq!(found("tim vỡ"), ["💔"]);
    }

    #[test]
    fn a_blank_or_unknown_query_finds_nothing() {
        assert!(found("").is_empty());
        assert!(found("   ").is_empty());
        assert!(found("xyzzy").is_empty());
    }

    #[test]
    fn the_set_is_a_few_hundred_unique_single_code_points_with_keywords() {
        let all: Vec<&Emoji> = GROUPS.iter().flat_map(|g| g.emoji.iter()).collect();
        assert!((150..=400).contains(&all.len()), "{}", all.len());
        let mut seen = std::collections::HashSet::new();
        for e in all {
            assert_eq!(e.glyph.chars().count(), 1, "{} must be one code point", e.glyph);
            assert!(seen.insert(e.glyph), "{} twice", e.glyph);
            assert!(e.keywords.split_whitespace().count() >= 2, "{} needs keywords", e.glyph);
        }
    }
}
