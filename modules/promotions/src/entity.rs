//! Bảng `promotions_…`. Riêng của module; ID của module khác (hàng, danh mục, khách, đơn) chỉ để dẫn tới.
//!
//! Hai loại sổ, vì khi tách khách chúng đi hai đường (`relocation.rs`): `promotions_use` đi theo CHƯƠNG TRÌNH, là chỗ đếm lượt; `promotions_order` đi theo ĐƠN, là chỗ biết đơn nào đã
//! lấy lượt hay đã trả.

use autoxide_kernel::db::{Record, RecordInfo, TenantKey};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

/// Khai các hằng chữ của một cột và danh sách đủ của chúng.
macro_rules! choices {
    ($(#[$doc:meta])* $name:ident { $($constant:ident = $value:literal,)* }) => {
        $(#[$doc])*
        pub(crate) mod $name {
            $(pub(crate) const $constant: &str = $value;)*
            #[allow(dead_code)]
            pub(crate) const ALL: &[&str] = &[$($constant),*];
        }
    };
}

choices! {
    /// Người bấm gì. Đang chạy hay chưa tới giờ, đã hết hạn thì tính từ giờ lúc hỏi (`programs::phase`), không chờ job nào.
    status {
        DRAFT = "draft",
        ACTIVE = "active",
        PAUSED = "paused",
        // Đóng hẳn, không mở lại.
        ENDED = "ended",
    }
}

choices! {
    kind {
        PERCENT = "percent",
        AMOUNT = "amount",
        AMOUNT_EACH = "amount_each",
        BUY_GET = "buy_get",
        TIERS = "tiers",
        SHIPPING_PERCENT = "shipping_percent",
        SHIPPING_AMOUNT = "shipping_amount",
    }
}

choices! {
    count_by {
        VARIANT = "variant",
        PRODUCT = "product",
        ALL_GOODS = "all",
    }
}

choices! {
    /// Chương trình tự áp dụng, hay phải gõ mã.
    trigger {
        AUTOMATIC = "automatic",
        CODE = "code",
    }
}

choices! {
    /// Trạng thái của lượt dùng, và của đơn đã lấy lượt.
    use_status {
        // Đơn chưa giao xong.
        HELD = "held",
        USED = "used",
        // Đơn huỷ hay không thành: lượt đã trả.
        RELEASED = "released",
    }
}

choices! {
    batch_status {
        QUEUED = "queued",
        DONE = "done",
    }
}

/// Một chương trình khuyến mại. Danh sách ID và các bậc là JSON vì luôn đọc, ghi nguyên khối.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "promotions_program", scope = tenant)]
pub(crate) struct Program {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Áp cho nơi bán ở nút này và các nút dưới.
    pub org_id: Uuid,
    /// Tên cho nhân viên.
    pub name: String,
    /// Tên người mua thấy, chép vào đơn.
    pub title: String,
    pub title_en: Option<String>,
    /// Thể lệ công khai.
    pub terms: Option<String>,
    pub terms_en: Option<String>,

    /// `kind`.
    pub kind: String,
    /// Phần vạn: 1000 là 10%.
    pub percent: Option<i32>,
    pub amount_minor: Option<i64>,
    pub cap_minor: Option<i64>,
    pub buy_quantity: Option<i64>,
    pub get_quantity: Option<i64>,
    pub max_sets: Option<i64>,
    pub count_by: Option<String>,
    /// JSON của [`crate::programs::TierInput`]; rỗng: không có bậc.
    pub tiers: String,
    pub currency: String,

    /// JSON của [`crate::programs::Target`].
    pub include: String,
    pub exclude: String,
    pub gifts: String,
    /// JSON các ID nhóm khách; rỗng: mọi người.
    pub group_ids: String,
    pub first_order: bool,
    pub min_amount_minor: i64,
    pub min_quantity: i64,
    /// Áp cả lên giá lấy từ bảng giá của nhóm khách.
    pub with_price_lists: bool,

    /// `trigger`.
    pub trigger: String,
    /// Hiện ở website, kể cả mã dùng chung của nó.
    pub listed: bool,
    pub priority: i32,
    pub exclusive: bool,
    pub exclusion_group: Option<String>,

    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    pub max_uses: Option<i64>,
    pub max_uses_per_buyer: Option<i64>,
    pub budget_minor: Option<i64>,
    /// Bằng số dòng chưa trả của `promotions_use`, và tổng tiền của chúng (test `audit` so lại).
    pub used_count: i64,
    pub used_minor: i64,

    pub status: String,
    /// Lần bật đầu tiên: đã từng chạy thì không xoá được.
    pub activated_at: Option<Timestamp>,
    pub closed_at: Option<Timestamp>,

    /// Trường hợp luật cho vượt hạn mức, do người khai (`law::Exemption`); `none`: không có.
    pub exemption: String,
    /// Quyết định, văn bản, hoá đơn làm căn cứ cho lời khai đó.
    pub exemption_reference: Option<String>,
    /// Lời khai quà theo giá vốn được đối chiếu với giá vốn của kho: người khai đã được xét là xem được giá vốn ở mọi nút, và quà được nêu từng món.
    pub cost_compared: bool,
    /// Đã thông báo cho cơ quan nhà nước, khi luật đòi hay cửa hàng tự làm.
    pub notified_on: Option<Date>,
    pub notice_reference: Option<String>,
    /// Vì sao dừng trước hạn, lần sau cùng.
    pub stop_reason: Option<String>,

    /// Đã báo cho cửa hàng những gì (`notice.rs`), mỗi việc một bit.
    pub told: i32,
    pub search_text: String,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một nút bật hay tắt chương trình cho mình và các nút dưới. Nút gần nơi bán nhất thắng; không có dòng nào: bật.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "promotions_switch", scope = tenant)]
pub(crate) struct Switch {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub program_id: Uuid,
    /// Nút của người bấm; không tên `org_id` vì dòng này đi theo chương trình.
    pub unit_id: Uuid,
    pub enabled: bool,
    pub updated_at: Timestamp,
}

/// Một mã giảm giá. `Debug` không in mã.
#[derive(Record, Clone, PartialEq, Eq)]
#[record(table = "promotions_code", scope = tenant)]
pub(crate) struct Code {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub program_id: Uuid,
    pub batch_id: Option<Uuid>,
    /// Đã chuẩn hoá (`codes::normalized`): chữ hoa, không khoảng trắng, không gạch.
    pub code: String,
    /// `1`: mã dùng một lần; `None`: chỉ theo giới hạn của chương trình.
    pub max_uses: Option<i64>,
    pub max_uses_per_buyer: Option<i64>,
    pub used_count: i64,
    pub expires_at: Option<Timestamp>,
    pub active: bool,
    pub note: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl std::fmt::Debug for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Code")
            .field("id", &self.id)
            .field("program_id", &self.program_id)
            .field("used_count", &self.used_count)
            .finish_non_exhaustive()
    }
}

/// Một lần sinh mã hàng loạt.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "promotions_batch", scope = tenant)]
pub(crate) struct Batch {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub program_id: Uuid,
    /// Khoá bên gọi chọn: gửi lại không sinh thêm lần nữa.
    pub key: String,
    pub wanted: i64,
    pub made: i64,
    pub prefix: String,
    /// Số ký tự ngẫu nhiên sau `prefix`.
    pub length: i32,
    pub max_uses: i64,
    pub expires_at: Option<Timestamp>,
    pub status: String,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Đơn đã lấy lượt. Một dòng mỗi đơn, khoá chính là ID đơn: lấy lại, trả lại bao nhiêu lần cũng ra cùng kết quả.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "promotions_order", scope = tenant)]
pub(crate) struct UsedOrder {
    /// ID đơn.
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút bán.
    pub org_id: Uuid,
    pub customer_id: Option<Uuid>,
    pub user_id: Option<Uuid>,
    pub currency: String,
    /// Người mua trả cho cả đơn lúc đặt.
    pub total_minor: i64,
    /// Các khoản ở đây đã giảm, cả phí giao.
    pub discount_minor: i64,
    /// `use_status`. `released` mà `taken_at` rỗng: đơn bị bỏ TRƯỚC khi lệnh lấy lượt của nó tới nơi, và lệnh đó phải bị từ chối.
    pub status: String,
    /// Đã thành đơn thật.
    pub placed: bool,
    pub taken_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một lượt dùng: một đơn, một chương trình.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "promotions_use", scope = tenant)]
pub(crate) struct Use {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub program_id: Uuid,
    pub code_id: Option<Uuid>,
    pub order_id: Uuid,
    /// Nút bán.
    pub unit_id: Uuid,
    pub customer_id: Option<Uuid>,
    pub user_id: Option<Uuid>,
    pub currency: String,
    /// Tiền hàng (hay phí giao) khoản này tính trên đó.
    pub base_minor: i64,
    pub amount_minor: i64,
    pub on_shipping: bool,
    /// `use_status`.
    pub status: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Cách dùng chung khuyến mại của một nút. `None`: theo nút trên gần nhất có đặt, rồi tới mặc định (`settings.rs`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "promotions_settings", scope = tenant)]
pub(crate) struct Settings {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    /// Nút đã đặt dòng này. Khác `org_id`: bản core chép từ một nút TRÊN xuống nút gốc mới lúc tách khách, để tách không gỡ giới hạn nào.
    pub home_id: Uuid,
    /// Số tầng của nút lúc đặt (gốc là 1); bản chép ở nút gốc mang 0, -1… Trong các dòng ở cùng một nút, số lớn hơn là của nút gần hơn. Nút dời đi thì `settle_settings` đánh lại.
    pub level: i32,
    /// Phần vạn tiền hàng của một đơn.
    pub max_percent: Option<i32>,
    pub max_codes: Option<i32>,
    /// Thương nhân thực hiện khuyến mại: luật buộc công khai tên, địa chỉ, số điện thoại, địa bàn.
    pub seller_name: Option<String>,
    pub seller_address: Option<String>,
    pub seller_phone: Option<String>,
    pub area: Option<String>,
    /// Hàng luật cấm khuyến mại do cửa hàng khai, JSON của `restricted::Restricted`.
    pub restricted_goods: String,
    pub updated_at: Timestamp,
}

pub(crate) fn records() -> [RecordInfo; 7] {
    [
        RecordInfo::of::<Program>(),
        RecordInfo::of::<Switch>(),
        RecordInfo::of::<Code>(),
        RecordInfo::of::<Batch>(),
        RecordInfo::of::<UsedOrder>(),
        RecordInfo::of::<Use>(),
        RecordInfo::of::<Settings>(),
    ]
}
