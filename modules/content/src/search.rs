//! Tìm kiếm bài (C18): tham số `q` trên danh sách quản trị, danh sách công khai và tool MCP danh sách.
//!
//! Cách làm chạy y hệt trên SQLite và Postgres: mỗi lần ghi tiêu đề / tóm tắt, ứng dụng ghi luôn cột `search_folded`
//! (chữ thường, bỏ dấu tiếng Việt, khoảng trắng gộp — [`folded`]) cùng transaction; tìm là `LIKE '%…%'` trên cột đó
//! với chữ tìm cũng bỏ dấu như vậy (`Col::contains_verbatim` của kernel: `%`, `_`, `\` trong `q` là chữ thường, không
//! phải ký tự đại diện). Không dùng `LOWER` của database (SQLite chỉ hạ chữ ASCII), `unaccent`, FTS5 hay `tsvector`
//! (chỉ một database có). Thân bài không vào cột: lý do ở docs/DECISIONS.md.

use autoxide_kernel::error::{Error, FieldError};
use modules_common::text::fold_words;

/// Độ dài tối đa của `q` (ký tự, sau khi bỏ khoảng trắng hai đầu).
pub(crate) const QUERY_MAX_LENGTH: usize = 100;

/// Giá trị cột `search_folded` của một mục / bản đã đăng: tiêu đề và tóm tắt đã [`fold_words`], ngăn bằng một dấu
/// xuống dòng. Chữ tìm không bao giờ chứa xuống dòng (đã gộp khoảng trắng), nên không khớp vắt qua chỗ nối tiêu đề với
/// tóm tắt.
pub(crate) fn folded(title: &str, excerpt: &str) -> String {
    format!("{}\n{}", fold_words(title), fold_words(excerpt))
}

/// Kiểm và chuẩn hoá `q`: `None` / chỉ khoảng trắng / chỉ dấu rời là không lọc (`Ok(None)`); sau khi bỏ dấu dài quá
/// [`QUERY_MAX_LENGTH`] ký tự là 422 (trường `q`). Kết quả đã [`fold_words`], dùng thẳng với `contains_verbatim`.
pub(crate) fn query(raw: Option<&str>) -> Result<Option<String>, Error> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    // Đếm sau khi bỏ dấu: chữ gõ dấu rời (NFD) dài gấp đôi chữ gõ sẵn dấu nhưng cùng một chữ tìm. Chữ thô quá dài
    // (gấp 4) bị từ chối trước khi bỏ dấu để không tốn công với đầu vào khổng lồ.
    let too_long = raw.chars().count() > QUERY_MAX_LENGTH * 4
        || fold_words(raw).chars().count() > QUERY_MAX_LENGTH;
    if too_long {
        return Err(Error::validation(vec![
            FieldError::new("q", "length", "must be at most {q_max_length} characters")
                .with_param("q_max_length", QUERY_MAX_LENGTH),
        ]));
    }
    let folded = fold_words(raw);
    Ok((!folded.is_empty()).then_some(folded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cot_tim_kiem_ngan_tieu_de_va_tom_tat() {
        assert_eq!(folded("  Bỏ   dấu ", "Tóm\ntắt"), "bo dau\ntom tat");
    }

    #[test]
    fn chu_tim_kiem() {
        assert_eq!(query(None).unwrap(), None);
        assert_eq!(query(Some("   ")).unwrap(), None);
        assert_eq!(query(Some("\u{301}")).unwrap(), None);
        assert_eq!(query(Some(" Bỏ  DẤU ")).unwrap().as_deref(), Some("bo dau"));
        assert!(query(Some(&"a".repeat(QUERY_MAX_LENGTH))).is_ok());
        assert!(query(Some(&"á".repeat(QUERY_MAX_LENGTH + 1))).is_err());
        // Cùng chữ gõ dấu rời (NFD, gấp đôi số ký tự) vẫn trong giới hạn.
        assert!(query(Some(&"a\u{301}".repeat(QUERY_MAX_LENGTH))).is_ok());
    }
}
