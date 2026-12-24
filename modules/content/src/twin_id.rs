//! ID của dòng con mà hai khách có thể cùng tạo cho MỘT chuyên mục / thẻ.
//!
//! Tách khách thì chuyên mục dùng chung được chép sang khách mới, giữ nguyên ID (`relocation.rs`). Sau đó mỗi bên có thể thêm chữ hay SEO
//! cho cùng một ngôn ngữ. Lúc gộp lại, core coi hai dòng cùng ID là một dòng và giữ dòng của khách nhận; khác ID mà trùng (chuyên mục,
//! ngôn ngữ) thì là xung đột và cả lượt gộp không chạy. Nên ID suy ra từ (bảng, chuyên mục, ngôn ngữ) chứ không sinh ngẫu nhiên: ngoại lệ
//! của luật UUIDv7. Các dòng này luôn đọc theo chuyên mục, không nơi nào sắp theo ID.

use sha2::{Digest, Sha256};
use uuid::Uuid;

/// ID (UUIDv8) của dòng ngôn ngữ `locale` của chuyên mục / thẻ `term` trong bảng `table`.
pub(crate) fn of(table: &str, term: Uuid, locale: &str) -> Uuid {
    let digest = Sha256::new()
        .chain_update(table)
        .chain_update([0])
        .chain_update(term.as_bytes())
        .chain_update(locale)
        .finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cung_dau_vao_cung_id_khac_thi_khac() {
        let (one, two) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let id = of("content_term_text", one, "vi");
        assert_eq!(id, of("content_term_text", one, "vi"));
        assert_eq!(id.get_version_num(), 8);
        for other in [
            of("content_term_text", one, "en"),
            of("content_term_text", two, "vi"),
            of("content_term_seo", one, "vi"),
        ] {
            assert_ne!(id, other);
        }
    }
}
