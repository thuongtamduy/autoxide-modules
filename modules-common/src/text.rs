//! Bỏ dấu tiếng Việt, trong ứng dụng: SQLite và PostgreSQL cho cùng kết quả tìm.

/// Chữ có dấu tiếng Việt (chữ thường) theo chữ gốc. Tự viết thay vì dùng `autoxide_kernel::unstable::search::fold`
/// của kernel: chỉ dùng API ổn định của core để nâng core không vỡ module (docs/DECISIONS.md).
const MARKED: [(&str, char); 7] = [
    ("àáạảãâầấậẩẫăằắặẳẵ", 'a'),
    ("èéẹẻẽêềếệểễ", 'e'),
    ("ìíịỉĩ", 'i'),
    ("òóọỏõôồốộổỗơờớợởỡ", 'o'),
    ("ùúụủũưừứựửữ", 'u'),
    ("ỳýỵỷỹ", 'y'),
    ("đ", 'd'),
];

/// Chữ thường, bỏ dấu tiếng Việt: `Đường` → `duong`. Chữ gõ sẵn dấu (NFC) đổi theo bảng `MARKED`; dấu gõ rời (NFD,
/// U+0300–U+036F) bị bỏ, nên hai cách gõ cho cùng kết quả. Ký tự khác giữ nguyên.
pub fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|character| !('\u{300}'..='\u{36f}').contains(character))
        .map(|character| {
            MARKED
                .iter()
                .find(|(marked, _)| marked.contains(character))
                .map_or(character, |(_, base)| *base)
        })
        .collect()
}

/// [`fold`] rồi gộp mọi chuỗi khoảng trắng (cả xuống dòng) thành một dấu cách, bỏ hai đầu: "bỏ  dấu" gõ hai dấu cách
/// vẫn khớp.
pub fn fold_words(text: &str) -> String {
    fold(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bo_dau_va_chu_thuong() {
        assert_eq!(fold("Đường đến Đà Lạt"), "duong den da lat");
        assert_eq!(fold("BỎ DẤU"), "bo dau");
        // Dấu gõ rời (NFD) và gõ sẵn (NFC) cho cùng kết quả.
        assert_eq!(fold("Hoa\u{300} Bi\u{300}nh"), fold("Hoà Bình"));
        assert_eq!(fold("Hoa\u{300}"), "hoa");
        assert_eq!(fold("100%_a\\b"), "100%_a\\b");
    }

    #[test]
    fn gop_khoang_trang() {
        assert_eq!(fold_words("  Chảo   GANG đúc "), "chao gang duc");
        assert_eq!(fold_words("Tóm\ntắt"), "tom tat");
    }
}
