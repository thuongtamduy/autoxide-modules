//! Slug: phần cuối của địa chỉ (`duong-den-da-lat`). Chỉ chữ thường a-z, số, nối bằng một dấu `-`. Slug nào bị cấm hay đã có
//! người dùng là việc của từng module.

use crate::text::fold;

pub const MAX_LENGTH: usize = 200;

/// Slug hợp lệ: `a-z0-9` nối bằng một `-`, không mở đầu / kết thúc bằng `-`, tối đa [`MAX_LENGTH`].
pub fn is_valid(slug: &str) -> bool {
    slug.len() <= MAX_LENGTH
        && slug.split('-').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// Slug làm từ tiêu đề hay tên: bỏ dấu, mọi chuỗi ký tự không phải chữ / số thành một `-`. `None` khi không còn gì.
pub fn from_title(title: &str) -> Option<String> {
    let mut slug = String::new();
    for character in fold(title).chars() {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            slug.push(character);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    // Cắt theo độ dài tối đa (slug chỉ có ASCII nên cắt theo byte an toàn), rồi bỏ `-` thừa ở cuối.
    slug.truncate(MAX_LENGTH);
    let slug = slug.trim_end_matches('-').to_owned();
    (!slug.is_empty()).then_some(slug)
}

/// `base` thêm hậu tố `-n` (`bai-viet` → `bai-viet-2`), cắt phần đầu nếu vượt [`MAX_LENGTH`] (slug chỉ có ASCII nên cắt
/// theo byte an toàn) rồi bỏ `-` thừa trước hậu tố, để kết quả vẫn là slug hợp lệ.
fn with_suffix(base: &str, number: u32) -> String {
    let suffix = format!("-{number}");
    let room = MAX_LENGTH.saturating_sub(suffix.len());
    let head = base.get(..room.min(base.len())).unwrap_or(base).trim_end_matches('-');
    format!("{head}{suffix}")
}

/// Số ứng viên của một lô [`candidates`].
pub const BATCH: u32 = 20;

/// Các slug ứng viên theo thứ tự: `base`, `base-2`, `base-3`… Lô thứ `batch` (từ 0) gồm [`BATCH`] ứng viên; service hỏi
/// database từng lô một câu truy vấn có index thay vì quét theo tiền tố.
pub fn candidates(base: &str, batch: u32) -> Vec<String> {
    let first = batch * BATCH + 1;
    (first..first + BATCH)
        .map(|number| if number == 1 { base.to_owned() } else { with_suffix(base, number) })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_tu_tieu_de_tieng_viet() {
        assert_eq!(from_title("Đường đến Đà Lạt").as_deref(), Some("duong-den-da-lat"));
        assert_eq!(from_title("  Hello, World!  ").as_deref(), Some("hello-world"));
        assert_eq!(from_title("Chảo gang 26 cm!").as_deref(), Some("chao-gang-26-cm"));
        assert_eq!(from_title("!!!"), None);
        assert_eq!(from_title("★"), None);
        // Cùng chữ "Hoà" gõ dạng dấu rời (NFD).
        assert_eq!(from_title("Hoa\u{300} Bi\u{300}nh").as_deref(), Some("hoa-binh"));
        assert_eq!(from_title("Quả Ổi ỨNG Ý").as_deref(), Some("qua-oi-ung-y"));
        assert_eq!(from_title(&"a".repeat(300)).map(|s| s.len()), Some(MAX_LENGTH));
    }

    #[test]
    fn them_hau_to_giu_slug_hop_le() {
        assert_eq!(with_suffix("bai-viet", 2), "bai-viet-2");
        // Slug dài tối đa: cắt đầu để chừa chỗ cho hậu tố, vẫn hợp lệ.
        let long = format!("{}-b", "a".repeat(MAX_LENGTH - 2));
        let suffixed = with_suffix(&long, 12);
        assert!(suffixed.len() <= MAX_LENGTH && is_valid(&suffixed), "{suffixed}");
        assert!(suffixed.ends_with("-12"));
        assert!(candidates(&"a".repeat(MAX_LENGTH), 5).iter().all(|slug| is_valid(slug)));
        let first = candidates("x", 0);
        assert_eq!(&first[..3], ["x", "x-2", "x-3"]);
        assert_eq!(first.len(), BATCH as usize);
        assert_eq!(candidates("x", 1)[0], "x-21");
    }

    #[test]
    fn slug_hop_le() {
        assert!(is_valid("duong-den-da-lat"));
        assert!(is_valid("ao-2"));
        assert!(is_valid("2026"));
        assert!(!is_valid("Hoa"));
        assert!(!is_valid("-a"));
        assert!(!is_valid("a--b"));
        assert!(!is_valid(""));
    }
}
