//! Bảng `content_entry`: một mục nội dung (bài viết `post` hay trang `page`). Riêng của module.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một mục nội dung. `#[derive(Record)]` sinh hằng cột (`Entry::ID`, `Entry::SLUG`…) để lọc và sắp: gõ sai tên cột là
/// lỗi biên dịch, không phải lỗi SQL lúc chạy.
// `scope = tenant`: handle `tenant.db()` tự thêm `tenant_id = <khách đang gọi>` vào MỌI truy vấn trên bảng này và từ
// chối ghi dòng của khách khác — không truy vấn nào quên được.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_entry", scope = tenant)]
pub(crate) struct Entry {
    // UUIDv7 sinh trong ứng dụng, không tự tăng.
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của cây tổ chức (website) sở hữu dòng; dữ liệu của cả khách mang nút gốc (`= tenant_id`). C16.
    pub org_id: Uuid,
    /// `post` hay `page` (`EntryKind`).
    pub kind: String,
    /// Mã ngôn ngữ BCP 47 (`vi`, `en`).
    pub locale: String,
    pub title: String,
    /// Phần cuối của địa chỉ; duy nhất theo (khách, loại, ngôn ngữ).
    pub slug: String,
    /// Trang cha (chỉ `page`; `None`: ở gốc). Chỉ giữ ID, cùng bảng, cùng khách, cùng ngôn ngữ (`tree.rs`).
    pub parent_id: Option<Uuid>,
    /// Địa chỉ tính sẵn của bản nháp: slug các trang cha rồi slug của mục, nối bằng `/` (`/gioi-thieu/doi-ngu`).
    pub path: String,
    pub excerpt: String,
    /// Thân bài: JSON ProseMirror / Tiptap đã kiểm (`body.rs`), lưu dạng chữ gọn.
    pub body: String,
    /// Số chữ của thân bài, tính khi lưu.
    pub word_count: i32,
    /// Thời gian đọc (phút, làm tròn lên), tính khi lưu.
    pub reading_time_minutes: i32,
    /// `draft`, `published` hay `archived` (`publish.rs`).
    pub status: String,
    /// Bản nháp có thay đổi chưa đăng: chỉ `true` khi đang đăng và bản nháp đã sửa sau lần đăng cuối.
    pub has_unpublished_changes: bool,
    /// Lúc đăng lần đầu; giữ qua các lần gỡ / đăng lại. `None`: chưa đăng bao giờ.
    pub published_at: Option<Timestamp>,
    /// Người tạo. Chỉ giữ ID, không foreign key sang bảng của `auth`; thành `NULL` khi tài khoản bị xoá (bài viết
    /// thuộc website, không thuộc người viết).
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    /// Đổi mỗi lần sửa; cũng là phiên bản (`ETag`) cho `If-Match`.
    pub updated_at: Timestamp,
    /// Nhóm bản dịch: các mục cùng nội dung ở ngôn ngữ khác chung giá trị này, mỗi ngôn ngữ tối đa một mục
    /// (`translations.rs`). Mục chưa dịch ở một nhóm riêng của nó.
    pub translation_group_id: Uuid,
    /// Tiêu đề + tóm tắt đã chuẩn hoá để tìm (chữ thường, bỏ dấu; `search.rs`). Ghi cùng mọi lần ghi tiêu đề / tóm tắt.
    pub search_folded: String,
    /// Đang bị ẩn vì lý do pháp lý (`restrictions.rs`): không đăng, xoá, chuyển nút được; người đọc nhận 451.
    pub restricted: bool,
}

/// Cùng bảng `content_entry`, mọi cột trừ `body`: để đọc danh sách mà không kéo thân bài (tới 512 KiB mỗi mục) từ
/// database lên. Chỉ đọc; ghi luôn qua [`Entry`].
// `#[derive(Record)]` chỉ chọn những cột struct khai, nên câu `SELECT` không có `body`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_entry", scope = tenant)]
pub(crate) struct EntryListing {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của cây tổ chức (website) sở hữu dòng; dữ liệu của cả khách mang nút gốc (`= tenant_id`). C16.
    pub org_id: Uuid,
    pub kind: String,
    pub locale: String,
    pub title: String,
    pub slug: String,
    pub parent_id: Option<Uuid>,
    pub path: String,
    pub excerpt: String,
    pub word_count: i32,
    pub reading_time_minutes: i32,
    pub status: String,
    pub has_unpublished_changes: bool,
    pub published_at: Option<Timestamp>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub translation_group_id: Uuid,
    /// Tiêu đề + tóm tắt đã chuẩn hoá để tìm (chữ thường, bỏ dấu; `search.rs`). Ghi cùng mọi lần ghi tiêu đề / tóm tắt.
    pub search_folded: String,
    /// Đang bị ẩn vì lý do pháp lý (`restrictions.rs`): không đăng, xoá, chuyển nút được; người đọc nhận 451.
    pub restricted: bool,
}
