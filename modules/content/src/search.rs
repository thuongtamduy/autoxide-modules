//! Tìm theo chữ: tham số `q` của danh sách quản trị, danh sách công khai và tool MCP, và nguồn của ô tìm chung (`find.rs`).
//!
//! Bộ tìm của core (`autoxide_kernel::search::TextSearch`), cùng kết quả trên SQLite và PostgreSQL: mỗi lần ghi tiêu đề / tóm tắt, tên
//! chuyên mục, ứng dụng ghi luôn cột `search_folded` ([`word_key`]: chữ thường, bỏ dấu, tách từ) cùng transaction; một dòng khớp khi MỌI từ gõ
//! là đầu một từ của dòng. Cột có chỉ mục (m0032). Thân bài không vào cột: lý do ở docs/DECISIONS.md.

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::search::{TextSearch, word_key};
use modules_common::text::fold_words;

use crate::entity::EntryListing;
use crate::public::PublishedListing;
use crate::terms_model::TermName;

/// Bản nháp của bài và trang.
pub(crate) const ENTRIES: TextSearch<EntryListing> =
    TextSearch::new(EntryListing::SEARCH_FOLDED, EntryListing::ID);
/// Bản đã đăng.
pub(crate) const PUBLISHED: TextSearch<PublishedListing> =
    TextSearch::new(PublishedListing::SEARCH_FOLDED, PublishedListing::ENTRY_ID);
/// Tên chuyên mục, thẻ ở từng ngôn ngữ.
pub(crate) const TERMS: TextSearch<TermName> =
    TextSearch::new(TermName::SEARCH_FOLDED, TermName::ID);

/// Độ dài tối đa của `q` (ký tự, sau khi bỏ khoảng trắng hai đầu).
pub(crate) const QUERY_MAX_LENGTH: usize = 100;

/// Giá trị cột `search_folded` của một mục / bản đã đăng.
pub(crate) fn entry_key(title: &str, excerpt: &str) -> String {
    word_key(&format!("{title} {excerpt}"))
}

/// Kiểm `q`: `None` / chỉ khoảng trắng / chỉ dấu rời là không lọc (`Ok(None)`); sau khi bỏ dấu dài quá [`QUERY_MAX_LENGTH`] ký tự là 422
/// (trường `q`).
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
    Ok((!fold_words(raw).is_empty()).then(|| raw.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cot_tim_kiem_gom_tieu_de_va_tom_tat() {
        assert_eq!(entry_key("  Bỏ   dấu, ", "Tóm\ntắt"), " bo dau tom tat ");
    }

    #[test]
    fn chu_tim_kiem() {
        assert_eq!(query(None).unwrap(), None);
        assert_eq!(query(Some("   ")).unwrap(), None);
        assert_eq!(query(Some("\u{301}")).unwrap(), None);
        assert_eq!(query(Some(" Bỏ  DẤU ")).unwrap().as_deref(), Some("Bỏ  DẤU"));
        assert!(query(Some(&"a".repeat(QUERY_MAX_LENGTH))).is_ok());
        assert!(query(Some(&"á".repeat(QUERY_MAX_LENGTH + 1))).is_err());
        // Cùng chữ gõ dấu rời (NFD, gấp đôi số ký tự) vẫn trong giới hạn.
        assert!(query(Some(&"a\u{301}".repeat(QUERY_MAX_LENGTH))).is_ok());
    }
}
