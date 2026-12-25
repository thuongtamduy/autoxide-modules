//! Bảng `menus_menu` và `menus_item`. Riêng của module.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một menu của website: duy nhất theo (khách, nút tổ chức, `location`, `locale`).
// `scope = tenant`: handle `tenant.db()` tự thêm `tenant_id = <khách đang gọi>` vào MỌI truy vấn trên bảng này.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "menus_menu", scope = tenant)]
pub(crate) struct Menu {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của cây tổ chức (website) sở hữu menu; menu của cả khách mang nút gốc (`= tenant_id`). M9.
    pub org_id: Uuid,
    /// Tên gọi trong trang quản trị.
    pub name: String,
    /// `find::search_text(name)`: chữ để tìm, ghi cùng câu với `name`.
    pub search_text: String,
    /// Vị trí hiển thị trên website (`header`, `footer`…).
    pub location: String,
    /// Mã ngôn ngữ BCP 47 (`vi`, `en`).
    pub locale: String,
    pub created_at: Timestamp,
    /// Đổi mỗi lần menu HOẶC bất kỳ mục nào của nó đổi: là phiên bản (`ETag`) của cả menu, và cũng là cái khoá
    /// dòng giữ các lệnh sửa mục của cùng một menu nối tiếp nhau.
    pub updated_at: Timestamp,
}

/// Một mục menu. Cây lưu bằng `parent_id` + `position` (thứ tự giữa các mục cùng cha, đánh số liên tục từ 0).
/// Một mục trỏ tới ĐÚNG MỘT đích: `url`, `entry_id`, `term_id` hoặc `catalog_kind` + `catalog_id`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "menus_item", scope = tenant)]
pub(crate) struct Item {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Menu chứa mục. Cùng module nên có thể nối bằng ID; không đặt foreign key vì xoá menu đã xoá mục trong cùng
    /// transaction.
    pub menu_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub position: i32,
    pub label: String,
    /// Địa chỉ ngoài (`http` / `https`) hay đường dẫn trên website; đã kiểm ở `link.rs`.
    pub url: Option<String>,
    /// Bài viết / trang của module `content`. Chỉ giữ ID, không foreign key xuyên module.
    pub entry_id: Option<Uuid>,
    /// Chuyên mục / thẻ của module `content`. Chỉ giữ ID, không foreign key xuyên module. Một mục chỉ trỏ tới MỘT
    /// trong `url`, `entry_id`, `term_id`.
    pub term_id: Option<Uuid>,
    /// Số chuyên mục con tự liệt kê ở endpoint công khai (1–50); chỉ có nghĩa khi `term_id` là một chuyên mục.
    pub auto_children: Option<i32>,
    /// Trang của module `catalog`: loại (`product`, `category`, `brand`, `collection`) và ID, luôn đi cùng nhau. Chỉ giữ ID.
    pub catalog_kind: Option<String>,
    pub catalog_id: Option<Uuid>,
    /// Một mục không có đích nào ở trên là mục nhóm (tiêu đề): chỉ gom mục con.
    /// Biểu tượng, từ danh sách cố định (`appearance.rs`).
    pub icon: Option<String>,
    /// Kiểu nổi bật, từ danh sách cố định.
    pub highlight: Option<String>,
    /// Nhãn nhỏ: chữ, tông, và hạn bật / tắt (UTC). Cả bốn cột chỉ có nghĩa khi `badge_text` và `badge_tone` có.
    pub badge_text: Option<String>,
    pub badge_tone: Option<String>,
    pub badge_from: Option<Timestamp>,
    pub badge_until: Option<Timestamp>,
    /// Ô nổi bật trong panel xổ xuống (`features.rs`): có khi `feature_title` có. `feature_file_id` là ID file của
    /// core (chỉ giữ ID).
    pub feature_title: Option<String>,
    pub feature_summary: Option<String>,
    pub feature_url: Option<String>,
    pub feature_file_id: Option<Uuid>,
    pub created_at: Timestamp,
}
