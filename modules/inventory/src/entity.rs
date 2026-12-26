//! Bảng `inventory_…`. Riêng của module; chỉ giữ ID biến thể của `catalog`, không tên, không SKU.
//!
//! `Stock`, `Lot`, `Entry` chỉ `book.rs` được ghi. Mọi bảng có nút của KHO ở `org_id`, trừ `Reservation` (nút bán hàng).

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

/// Nơi bán nào lấy được hàng của kho.
pub(crate) mod serves {
    pub(crate) const OWN_UNIT: &str = "own_unit";
    pub(crate) const UNITS_BELOW: &str = "units_below";
    pub(crate) const EVERYONE: &str = "everyone";
    pub(crate) const ALL: [&str; 3] = [OWN_UNIT, UNITS_BELOW, EVERYONE];
}

/// Mức tồn của một biến thể ở một kho.
pub(crate) mod level {
    pub(crate) const IN_STOCK: &str = "in_stock";
    pub(crate) const LOW: &str = "low_stock";
    pub(crate) const OUT: &str = "out_of_stock";
    pub(crate) const ALL: [&str; 3] = [IN_STOCK, LOW, OUT];
}

/// Loại dòng sổ.
pub(crate) mod kind {
    pub(crate) const RECEIPT: &str = "receipt";
    pub(crate) const ISSUE: &str = "issue";
    pub(crate) const ADJUSTMENT: &str = "adjustment";
    pub(crate) const COUNT: &str = "count";
    pub(crate) const TRANSFER_OUT: &str = "transfer_out";
    pub(crate) const TRANSFER_IN: &str = "transfer_in";
    pub(crate) const HOLD: &str = "hold";
    pub(crate) const RELEASE: &str = "release";
    pub(crate) const SALE: &str = "sale";
    pub(crate) const RETURN: &str = "return";
    pub(crate) const ALL: [&str; 10] =
        [RECEIPT, ISSUE, ADJUSTMENT, COUNT, TRANSFER_OUT, TRANSFER_IN, HOLD, RELEASE, SALE, RETURN];
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "inventory_warehouse", scope = tenant)]
pub(crate) struct Warehouse {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    /// Mã ngắn, duy nhất trong khách; file nhập gọi kho bằng mã này. Luôn viết hoa.
    pub code: String,
    pub name: String,
    pub address: Option<String>,
    /// Bán được hay không. Tắt thì vẫn nhập, chuyển đi, trừ hàng đã giữ được.
    pub active: bool,
    /// Nhỏ đi trước khi chọn kho xuất.
    pub priority: i32,
    /// `serves`.
    pub serves: String,
    /// Mặc định của kho: bán được khi chưa có hàng. Từng biến thể đè lên ở `Stock::allow_backorder`.
    pub allow_backorder: bool,
    /// `word_key` của mã và tên, cho ô tìm chung.
    pub search_text: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Số tồn của một biến thể ở một kho: tổng các lô của nó.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "inventory_stock", scope = tenant)]
pub(crate) struct Stock {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub warehouse_id: Uuid,
    pub variant_id: Uuid,
    /// Hàng đang nằm trong kho, kể cả lô đã hết hạn.
    pub on_hand: i64,
    /// Đang giữ cho đơn. Lớn hơn `on_hand` khi cho đặt trước, hay khi hàng giữ bị mất.
    pub reserved: i64,
    /// Số thứ tự của dòng sổ cuối cùng.
    pub sequence: i64,
    /// `level`, tính ở lần ghi cuối hay lượt kiểm đầu ngày.
    pub level: String,
    pub level_at: Timestamp,
    /// Còn chừng này hay ít hơn là sắp hết; `None`: không báo.
    pub low_threshold: Option<i64>,
    /// `None`: theo kho.
    pub allow_backorder: Option<bool>,
    /// Phiên bản của hai cột trên. `updated_at` đổi theo từng lần bán nên không dùng làm phiên bản được.
    pub settings_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một lô trong một dòng tồn. Hàng không theo lô: một dòng `code` rỗng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "inventory_lot", scope = tenant)]
pub(crate) struct Lot {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub stock_id: Uuid,
    pub warehouse_id: Uuid,
    pub variant_id: Uuid,
    pub code: String,
    pub manufactured_on: Option<Date>,
    /// Ngày cuối còn bán được.
    pub expires_on: Option<Date>,
    pub on_hand: i64,
    /// Lớn hơn `on_hand` khi hàng đang giữ bị mất, hỏng.
    pub reserved: i64,
    /// Chỗ ghi hàng ĐẶT TRƯỚC, chưa biết sẽ lấy lô nào: không bao giờ có hàng (`on_hand` luôn 0). Tách khỏi lô thật để đơn đặt trước không lấy được
    /// hàng đã giữ cho đơn khác.
    pub promise: bool,
    /// `Stock::sequence` của lần sửa số gần nhất của lô: kiểm kê, điều chỉnh tay, hay phiếu mang lý do ở `reason::CORRECTIONS`; 0: chưa có. Số đếm có từ trước lần đó thì không dùng được nữa.
    pub corrected: i64,
    /// Đã báo tới đâu: 0 chưa, 1 sắp hết hạn, 2 đã hết hạn (`daily.rs`).
    pub told: i32,
    /// `word_key` của mã lô.
    pub search_text: String,
    pub created_at: Timestamp,
}

/// Một dòng sổ kho. Không sửa, không xoá.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "inventory_entry", scope = tenant)]
pub(crate) struct Entry {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub stock_id: Uuid,
    pub warehouse_id: Uuid,
    pub variant_id: Uuid,
    pub lot_id: Uuid,
    /// 1, 2, 3… trong một dòng tồn, không thủng.
    pub sequence: i64,
    pub kind: String,
    pub on_hand_delta: i64,
    pub reserved_delta: i64,
    /// Số của cả dòng tồn sau dòng sổ này.
    pub on_hand_after: i64,
    pub reserved_after: i64,
    /// Mã lý do (`reasons`).
    pub reason: String,
    /// Số chứng từ bên ngoài: chữ tự do.
    pub reference: Option<String>,
    /// Chứng từ trong module: `Movement`, `Reservation`, `Transfer` hay `Count` (theo `kind`).
    pub source_id: Uuid,
    /// Đơn giá nhập, ghi lại cho `finance`: ở đây không tính gì.
    pub unit_cost_minor: Option<i64>,
    pub unit_cost_currency: Option<String>,
    /// `None`: hệ thống, hay tài khoản đã xoá.
    pub created_by: Option<Uuid>,
    /// Loại bên làm: `user`, `agent`, `system`…
    pub created_by_kind: String,
    pub created_at: Timestamp,
}

/// Một phiếu nhập, xuất, điều chỉnh, hoàn: phần chung của các dòng sổ ghi cùng lúc.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "inventory_movement", scope = tenant)]
pub(crate) struct Movement {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub warehouse_id: Uuid,
    pub kind: String,
    pub reason: String,
    pub reference: Option<String>,
    pub note: Option<String>,
    /// Phiếu hoàn: của lần giữ nào.
    pub hold_id: Option<Uuid>,
    /// Khoá chống ghi hai lần của lệnh hoàn; `None`: phiếu do người lập (REST có `Idempotency-Key`).
    pub key: Option<String>,
    /// Lệnh hoàn đã xin gì (JSON), để biết lệnh gọi lại cùng khoá có đúng là lệnh cũ không.
    pub asked: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
}

pub(crate) mod hold_status {
    pub(crate) const HELD: &str = "held";
    pub(crate) const COMMITTED: &str = "committed";
    pub(crate) const RELEASED: &str = "released";
    pub(crate) const EXPIRED: &str = "expired";
    pub(crate) const ALL: [&str; 4] = [HELD, COMMITTED, RELEASED, EXPIRED];
}

/// Một lần giữ hàng cho một đơn hay một giỏ.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "inventory_reservation", scope = tenant)]
pub(crate) struct Reservation {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút bán hàng.
    pub org_id: Uuid,
    /// Khoá bên giữ đặt; duy nhất cùng `owner` và `space` (`keys.rs`).
    pub key: String,
    /// Bên giữ, cũng là bên duy nhất được nhả và trừ: tên module, hay `api`.
    pub owner: String,
    /// Chỗ đặt khoá: nút bán với `api`, rỗng (nil) với module.
    pub space: Uuid,
    /// `hold_status`, tóm tắt của các dòng để lọc và tìm lần quá hạn; đúng hay sai do các DÒNG nói (`standing.rs`).
    pub status: String,
    /// Tổng số đã giữ lúc lập, mọi dòng cộng lại. Các dòng ở đây cộng lại ít hơn: phần kia nằm ở khách khác (nhánh đã tách ra).
    pub quantity: i64,
    /// Thứ đã xin giữ, JSON đã sắp: gọi lại cùng khoá mà khác thứ này là lỗi.
    pub asked: String,
    /// `None`: giữ tới khi nhả. Như `status`: tóm tắt của các dòng.
    pub expires_at: Option<Timestamp>,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Phần của một lần giữ ở một lô. Sau khi trừ: đúng lô đã lấy ra.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "inventory_reservation_line", scope = tenant)]
pub(crate) struct ReservationLine {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub reservation_id: Uuid,
    pub stock_id: Uuid,
    pub warehouse_id: Uuid,
    pub variant_id: Uuid,
    pub lot_id: Uuid,
    pub quantity: i64,
    /// Đã hoàn lại sau khi trừ.
    pub returned: i64,
    /// `Stock::sequence` lúc ghi dòng này: đơn đặt trước nào tới sớm hơn.
    pub sequence: i64,
    /// `hold_status` của riêng phần này. Đổi cùng transaction với số giữ của lô, nên tổng các dòng `held` của một lô luôn bằng `Lot::reserved`.
    pub status: String,
    /// Hạn giữ của phần này; chỉ có nghĩa khi còn giữ.
    pub expires_at: Option<Timestamp>,
}

pub(crate) mod transfer_status {
    pub(crate) const IN_TRANSIT: &str = "in_transit";
    pub(crate) const RECEIVED: &str = "received";
    pub(crate) const CANCELLED: &str = "cancelled";
    pub(crate) const ALL: [&str; 3] = [IN_TRANSIT, RECEIVED, CANCELLED];
}

/// Một phiếu chuyển kho; đang đi đường thì hàng nằm ở phiếu, không ở kho nào.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "inventory_transfer", scope = tenant)]
pub(crate) struct Transfer {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của kho đi.
    pub org_id: Uuid,
    pub from_warehouse_id: Uuid,
    pub to_warehouse_id: Uuid,
    pub to_org_id: Uuid,
    pub status: String,
    pub reference: Option<String>,
    pub note: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub sent_at: Timestamp,
    /// Lúc nhận hay huỷ.
    pub closed_at: Option<Timestamp>,
    pub closed_by: Option<Uuid>,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "inventory_transfer_line", scope = tenant)]
pub(crate) struct TransferLine {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub transfer_id: Uuid,
    pub to_warehouse_id: Uuid,
    pub variant_id: Uuid,
    /// Lô ở kho đi, để huỷ thì trả về đúng chỗ.
    pub lot_id: Uuid,
    pub lot_code: String,
    pub manufactured_on: Option<Date>,
    pub expires_on: Option<Date>,
    pub quantity: i64,
    /// `None`: chưa nhận. Ít hơn `quantity`: phần thiếu mất trên đường.
    pub received: Option<i64>,
    /// Đang đi đường: để tính "đang tới" bằng một chỉ mục.
    pub open: bool,
}

pub(crate) mod count_status {
    pub(crate) const OPEN: &str = "open";
    pub(crate) const POSTED: &str = "posted";
    pub(crate) const CANCELLED: &str = "cancelled";
    pub(crate) const ALL: [&str; 3] = [OPEN, POSTED, CANCELLED];
}

/// Một phiếu kiểm kê.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "inventory_count", scope = tenant)]
pub(crate) struct Count {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub warehouse_id: Uuid,
    pub status: String,
    pub reference: Option<String>,
    pub note: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
    pub closed_at: Option<Timestamp>,
    pub closed_by: Option<Uuid>,
    /// Đổi mỗi lần thêm số đếm; cũng là phiên bản (`ETag`).
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "inventory_count_line", scope = tenant)]
pub(crate) struct CountLine {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub count_id: Uuid,
    pub variant_id: Uuid,
    pub lot_code: String,
    pub manufactured_on: Option<Date>,
    pub expires_on: Option<Date>,
    pub counted: i64,
    /// Số sổ của lô lúc ghi số đếm này.
    pub expected: i64,
    /// `Stock::sequence` lúc đó; 0: chưa có dòng tồn.
    pub sequence: i64,
}
