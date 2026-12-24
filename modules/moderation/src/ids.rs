//! ID suy ra từ chữ của dòng (UUIDv8) thay vì sinh ngẫu nhiên: từ khoá và dòng "đã tắt" từ chính chữ của chúng, mục từ bản ghi của nó.
//!
//! Tách khách thì cả hai bên có thể giữ một bản chép (từ khoá, danh mục dùng chung…), rồi mỗi bên thêm cùng một từ, mở mục cho cùng một bản ghi.
//! Lúc gộp, core coi hai dòng cùng ID là một dòng; khác ID mà trùng chữ thì là xung đột và cả lượt gộp không chạy. Ngoại lệ của luật UUIDv7, như
//! chữ của danh mục ở `catalog`. Thứ tự của ID này không nói gì về thời gian: danh sách sắp theo `opened_at`.

use sha2::{Digest, Sha256};
use uuid::Uuid;

/// ID của dòng mang chữ `text` trong bảng `table`.
pub(crate) fn of(table: &str, text: &str) -> Uuid {
    let digest = Sha256::new().chain_update(table).chain_update([0]).chain_update(text).finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}
