//! ID của dòng chữ mà hai khách có thể cùng tạo cho MỘT danh mục.
//!
//! Tách khách thì danh mục dùng chung được chép sang khách mới, giữ nguyên ID (`relocation.rs`). Sau đó mỗi bên có thể thêm chữ cho cùng
//! một ngôn ngữ. Lúc gộp lại, core coi hai dòng cùng ID là một dòng và giữ dòng của khách nhận; khác ID mà trùng (danh mục, ngôn ngữ) thì là
//! xung đột và cả lượt gộp không chạy. Nên ID suy ra từ (bảng, danh mục, ngôn ngữ) chứ không sinh ngẫu nhiên: ngoại lệ của luật UUIDv7,
//! như `content`. Các dòng này luôn đọc theo danh mục, không nơi nào sắp theo ID.

use sha2::{Digest, Sha256};
use uuid::Uuid;

/// ID (UUIDv8) của dòng ngôn ngữ `locale` của `owner` trong bảng `table`.
pub(crate) fn of(table: &str, owner: Uuid, locale: &str) -> Uuid {
    let digest = Sha256::new()
        .chain_update(table)
        .chain_update([0])
        .chain_update(owner.as_bytes())
        .chain_update(locale)
        .finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}
