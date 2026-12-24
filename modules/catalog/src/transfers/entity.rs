//! Bảng của file xuất. Tạm: giữ một ngày, không đi theo khi tách / gộp khách.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug)]
#[record(table = "catalog_export", scope = tenant)]
pub(crate) struct Export {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// `products`, `categories` hay `brands`.
    pub kind: String,
    /// `queued`, `ready` hay `failed`.
    pub status: String,
    /// Bộ lọc, JSON.
    pub filter: String,
    /// Các nút có dữ liệu trong file, JSON: tải về phải còn quyền đọc ở mọi nút đó.
    pub units: String,
    pub row_count: i64,
    pub size_bytes: i64,
    pub error_code: Option<String>,
    pub created_by: Uuid,
    pub created_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

/// Một khúc của nội dung file.
#[derive(Record, Clone, Debug)]
#[record(table = "catalog_export_part", scope = tenant)]
pub(crate) struct ExportPart {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub export_id: Uuid,
    pub seq: i32,
    pub data: Vec<u8>,
}
