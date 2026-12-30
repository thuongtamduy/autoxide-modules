//! ID suy ra từ (loại, bản ghi) (UUIDv8) thay vì sinh ngẫu nhiên, cho mục cần xem lại và dòng AI của một bản ghi.
//!
//! Khoá chính của hai bảng đó cũng là thứ giữ cho mỗi bản ghi chỉ có một dòng: hai lượt quét cùng ghi thì bên sau gặp đúng dòng của bên trước. Ngoại
//! lệ của luật UUIDv7. Thứ tự của ID này không nói gì về thời gian: danh sách sắp theo `opened_at`.

use sha2::{Digest, Sha256};
use uuid::Uuid;

/// ID của dòng nói về bản ghi `record` thuộc loại `kind`, trong bảng `table`.
pub(crate) fn of(table: &str, kind: &str, record: Uuid) -> Uuid {
    let digest = Sha256::new().chain_update(table).chain_update([0]);
    let digest = digest.chain_update(format!("{kind}:{record}")).finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}
