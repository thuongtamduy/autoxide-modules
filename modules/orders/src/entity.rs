//! Bảng `orders_…`. Riêng của module; ID của module khác chỉ để dẫn tới, mọi thứ đơn cần đọc lại đều CHÉP vào đây lúc đặt.
//!
//! Đơn → dòng (thứ người mua đặt) → phần (đơn vị tính thuế, trả hàng và giữ hàng: hàng thường một phần, combo mỗi món một phần, phí giao một
//! phần). Mọi số tiền của dòng và của đơn là TỔNG các phần (`totals.rs`), nên không lệch một đồng nào.

use autoxide_kernel::db::{Record, RecordInfo, TenantKey};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

/// Khai các hằng chữ của một cột trạng thái và danh sách đủ của chúng.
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
    /// Trạng thái đơn. `placing`: đang đặt, chưa giữ xong hàng, CHƯA là đơn: không danh sách nào trả nó (`read::placed`).
    status {
        PLACING = "placing",
        PENDING = "pending",
        CONFIRMED = "confirmed",
        PREPARING = "preparing",
        SHIPPED = "shipped",
        DELIVERED = "delivered",
        COMPLETED = "completed",
        CANCELLED = "cancelled",
    }
}

choices! {
    /// Trạng thái thanh toán, suy ra từ ba con số (`balance.rs`), lưu lại để lọc.
    payment_status {
        UNPAID = "unpaid",
        PARTLY_PAID = "partially_paid",
        PAID = "paid",
        PARTLY_REFUNDED = "partially_refunded",
        REFUNDED = "refunded",
    }
}

choices! {
    /// Hàng đang ở đâu.
    delivery_status {
        WAITING = "waiting",
        IN_TRANSIT = "in_transit",
        DELIVERED = "delivered",
        UNDELIVERED = "undelivered",
        PARTLY_RETURNED = "partially_returned",
        RETURNED = "returned",
    }
}

choices! {
    /// Việc với kho: `to_…` là việc còn phải làm, `stock.rs` làm và job đối soát làm tiếp khi đứt giữa chừng.
    stock {
        NONE = "none",
        TO_HOLD = "to_hold",
        HELD = "held",
        TO_KEEP = "to_keep",
        SHORT = "short",
        TO_RELEASE = "to_release",
        RELEASED = "released",
        TO_COMMIT = "to_commit",
        COMMITTED = "committed",
        TO_TAKE_BACK = "to_take_back",
        TAKEN_BACK = "taken_back",
    }
}

choices! {
    /// Loại dòng. Bốn loại đầu là của `catalog`.
    line_kind {
        PHYSICAL = "physical",
        DIGITAL = "digital",
        SERVICE = "service",
        BUNDLE = "bundle",
        SHIPPING = "shipping",
    }
}

choices! {
    payment_kind {
        PAYMENT = "payment",
        REFUND = "refund",
        // Bút toán đảo: dòng `payment_id` ghi tay nhầm, từ nay không tính nữa. Dòng cũ giữ nguyên.
        REVERSAL = "reversal",
    }
}

choices! {
    payment_state {
        PENDING = "pending",
        SUCCEEDED = "succeeded",
        FAILED = "failed",
        CANCELLED = "cancelled",
    }
}

choices! {
    return_status {
        REQUESTED = "requested",
        APPROVED = "approved",
        REJECTED = "rejected",
        WITHDRAWN = "withdrawn",
        RECEIVED = "received",
    }
}

/// Đơn đặt qua đâu.
pub(crate) mod channel {
    pub(crate) const WEBSITE: &str = "website";
    pub(crate) const STAFF: &str = "staff";
}

/// Cách trả tiền có sẵn; ngoài ra là tên của một cổng thanh toán đã đăng ký.
pub(crate) mod method {
    pub(crate) const COD: &str = "cod";
    pub(crate) const BANK_TRANSFER: &str = "bank_transfer";
}

/// Giỏ của một tài khoản, hay của một khoá phiên (khách vãng lai). Mỗi website một giỏ.
#[derive(Record, Clone, PartialEq, Eq)]
#[record(table = "orders_cart", scope = tenant)]
pub(crate) struct Cart {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút bán: nút của website.
    pub org_id: Uuid,
    pub user_id: Option<Uuid>,
    /// Băm của khoá phiên; khoá thô chỉ client giữ.
    pub key_hash: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Chỉ biến thể và số lượng: tên, giá luôn hỏi lại `catalog`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_cart_line", scope = tenant)]
pub(crate) struct CartLine {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub cart_id: Uuid,
    pub variant_id: Uuid,
    pub quantity: i64,
}

#[derive(Record, Clone, PartialEq, Eq)]
#[record(table = "orders_order", scope = tenant)]
pub(crate) struct Order {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút bán.
    pub org_id: Uuid,
    /// `None` khi còn đang đặt: số chỉ cấp cho đơn thật, nên dãy số không thủng.
    pub number: Option<String>,
    /// Dãy số mà `number` thuộc về: ID khách thuê đã cấp số. Đơn mới luôn mang ID của chính khách thuê này; dữ liệu cũ có thể mang ID khác, và số của hai dãy trùng nhau được.
    pub number_space: Uuid,
    pub status: String,
    pub payment_status: String,
    pub delivery_status: String,

    pub stock: String,
    /// Lần giữ hàng thứ mấy: khoá giữ là `<id>:<lần>`, vì khoá đã nhả không dùng lại được.
    pub hold_attempt: i32,
    /// Lúc `stock` đổi lần cuối.
    pub stock_at: Timestamp,

    pub channel: String,
    /// Tài khoản đã đặt; `None`: khách vãng lai, hay nhân viên nhập.
    pub user_id: Option<Uuid>,
    /// Một tài khoản đã đặt, kể cả khi tài khoản đó đã xoá (`user_id` rỗng): email, số điện thoại trên đơn là họ gõ, chưa chắc là của họ.
    pub by_account: bool,
    pub customer_id: Option<Uuid>,
    pub buyer_name: String,
    pub buyer_email: Option<String>,
    pub buyer_phone: Option<String>,
    pub locale: Option<String>,

    /// Nơi giao. Nhận tại cửa hàng (`pickup`) thì bỏ trống, trừ hàng mà luật đòi địa chỉ của người mua: khi đó là địa chỉ họ khai.
    pub recipient_name: Option<String>,
    pub recipient_phone: Option<String>,
    pub country: Option<String>,
    pub province_code: Option<String>,
    pub province_name: Option<String>,
    pub commune_code: Option<String>,
    pub commune_name: Option<String>,
    pub address_line: Option<String>,
    /// Ghi chú của người mua.
    pub note: Option<String>,
    pub staff_note: Option<String>,

    pub currency: String,
    /// Tiền hàng trước giảm giá, đã gồm thuế.
    pub goods_minor: i64,
    pub discount_minor: i64,
    /// Phí giao đã gồm thuế.
    pub shipping_minor: i64,
    pub net_minor: i64,
    pub tax_minor: i64,
    /// Người mua phải trả: `net + tax`, cũng là `goods − discount + shipping`.
    pub total_minor: i64,
    /// Tổng người mua đã đồng ý lúc đặt: không bao giờ tăng quá số này.
    pub agreed_minor: i64,
    /// Ngày (ở Việt Nam) lấy mức thuế.
    pub taxed_on: Date,
    /// `false`: thuế dự tính lúc đặt; `true`: đã chốt theo ngày phát sinh thuế.
    pub tax_final: bool,
    pub tax_method: String,

    pub paid_minor: i64,
    /// Đã hoàn hay đang hoàn (chưa hỏng).
    pub refunded_minor: i64,
    /// Phần của `refunded_minor` đã nhờ cổng hoàn mà chưa biết kết quả.
    pub refunding_minor: i64,
    /// Giá trị hàng đã nhận lại, đã gồm thuế.
    pub returned_minor: i64,

    /// Từ lúc nào cửa hàng đang nợ tiền hoàn; `None`: không nợ. Luật có hạn (`law::refund_days`).
    pub refund_since: Option<Timestamp>,

    pub payment_method: String,
    pub shipping_method: String,
    /// Mã của cách giao (`api::ShippingRate::code`), để module vận chuyển nhận ra; ở trên là tên người mua đã thấy.
    pub shipping_code: Option<String>,
    pub pickup: bool,
    /// Người mua đã xác nhận đủ chừng này tuổi.
    pub confirmed_age: Option<i32>,
    /// Có hàng không được nhận tiền mặt (rượu, bia bán trên mạng) lúc đặt.
    pub no_cash: bool,
    /// Số ngày được trả vì đổi ý mà cửa hàng hứa lúc đặt: đổi cài đặt sau đó không lấy mất của người mua.
    pub return_days: i32,

    /// Khoá chống đặt hai lần, và chỗ đặt khoá (tài khoản, giỏ, nút của nhân viên).
    pub checkout_key: String,
    pub checkout_space: String,
    /// Băm của thứ đã xin đặt: cùng khoá mà khác thứ này là lỗi.
    pub asked: String,
    /// Giỏ đã đặt từ đó: xoá các dòng của nó khi thành đơn.
    pub cart_id: Option<Uuid>,
    /// Băm của mã bí mật mở đơn cho khách vãng lai.
    pub access_hash: Option<String>,

    /// Tới lúc này mà chưa trả tiền (hay cửa hàng chưa trả lời) thì đơn tự huỷ.
    pub expires_at: Option<Timestamp>,
    pub cancel_reason: Option<String>,
    pub carrier: Option<String>,
    pub tracking_code: Option<String>,

    pub placed_at: Option<Timestamp>,
    pub confirmed_at: Option<Timestamp>,
    pub shipped_at: Option<Timestamp>,
    /// Lúc hàng rời cửa hàng theo lời bên vận chuyển, ghi từ khi bắt đầu trừ kho; thành `shipped_at` khi giao xong. Riêng một cột vì `shipped_at` có giá trị nghĩa là đã giao cho vận chuyển.
    pub left_at: Option<Timestamp>,
    /// Khoảng ngày giao đã hẹn với người mua lúc đặt, giờ Việt Nam. `None`: không hẹn.
    pub promised_from: Option<Date>,
    pub promised_by: Option<Date>,
    /// Đã báo người mua là trễ hẹn.
    pub late_told_at: Option<Timestamp>,
    /// Lần cuối người nhận hay địa chỉ giao được sửa sau khi đặt; bên vận chuyển đã nhận địa chỉ trước đó thì đang cầm bản cũ.
    pub address_changed_at: Option<Timestamp>,
    /// Lúc người mua nhận hàng; quyết mức thuế. Ghi muộn thì sớm hơn `delivery_recorded_at`.
    pub delivered_at: Option<Timestamp>,
    /// Lúc có người ghi là đã giao: từ đây người mua mới xin trả hàng được, nên hạn trả tính từ đây.
    pub delivery_recorded_at: Option<Timestamp>,
    pub completed_at: Option<Timestamp>,
    pub cancelled_at: Option<Timestamp>,

    /// Người mua đã đòi xoá dữ liệu; làm khi đơn đóng (`people.rs`).
    pub erase_asked_at: Option<Timestamp>,
    /// Phần không bắt buộc giữ đã xoá.
    pub erased_at: Option<Timestamp>,
    /// Đã bỏ nốt tên và địa chỉ.
    pub names_erased_at: Option<Timestamp>,

    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một dòng của đơn: thứ người mua đặt, chép lúc đặt.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_line", scope = tenant)]
pub(crate) struct Line {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub position: i32,
    pub kind: String,
    /// `None`: phí giao.
    pub variant_id: Option<Uuid>,
    pub product_id: Option<Uuid>,
    pub sku: String,
    pub name: String,
    pub label: String,
    pub unit: String,
    pub image_file_id: Option<Uuid>,
    pub quantity: i64,
    /// Đơn giá đúng như bảng giá, gồm thuế hay chưa theo cột sau.
    pub unit_price_minor: i64,
    pub price_includes_tax: bool,
    pub price_list_id: Option<Uuid>,
    /// Trước giảm giá, đã gồm thuế.
    pub amount_minor: i64,
    pub discount_minor: i64,
    pub net_minor: i64,
    pub tax_minor: i64,
    pub total_minor: i64,
}

/// Phần của một dòng: một thứ, một mức thuế.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_part", scope = tenant)]
pub(crate) struct Part {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub line_id: Uuid,
    /// Thứ tự trong cả đơn: thứ tự đưa vào phép tính, nên tính lại ra đúng số cũ.
    pub position: i32,
    pub kind: String,
    pub variant_id: Option<Uuid>,
    pub sku: String,
    pub name: String,
    pub label: String,
    pub unit: String,
    /// Của cả dòng: số trong một combo nhân số combo.
    pub quantity: i64,
    pub tax_category: Option<String>,
    /// `8%`, `not_subject`, `not_declared`; rỗng: hàng chưa có nhãn thuế, thuế tính bằng 0 và đơn báo `tax_known: false`.
    pub tax_rate: String,
    pub amount_minor: i64,
    pub discount_minor: i64,
    pub net_minor: i64,
    pub tax_minor: i64,
    pub total_minor: i64,
    /// Mức và tiền thuế dự tính lúc đặt, giữ lại khi thuế được chốt.
    pub quoted_tax_rate: String,
    pub quoted_tax_minor: i64,
    /// Đã nhận lại bao nhiêu.
    pub returned_quantity: i64,
}

/// Một khoản giảm giá và số nó đã trừ thật.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_discount", scope = tenant)]
pub(crate) struct OrderDiscount {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub position: i32,
    /// `manual`; `offer`: do module đã đăng ký `api::Discounts` đưa ra; `points`: điểm thưởng của khách (`points.rs`).
    pub source: String,
    pub code: Option<String>,
    pub label: String,
    pub amount_minor: i64,
    /// Trừ vào phí giao, không phải tiền hàng: không nằm trong `Order::discount_minor`.
    pub on_shipping: bool,
    /// Tên của khoản này ở module đã đưa ra nó.
    pub reference: Option<String>,
    /// Tính trên số tiền nào, và cách tính viết ra cho người đọc.
    pub base_minor: Option<i64>,
    pub explanation: Option<String>,
    /// Số điểm đã dùng.
    pub points: Option<i64>,
    /// JSON `[[vị trí dòng, số tiền], …]`: khoản trả bằng điểm chia theo dòng.
    pub lines: Option<String>,
}

/// Tiền vào hay tiền hoàn ra. Không giữ số thẻ hay dữ liệu thẻ dưới bất kỳ dạng nào.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_payment", scope = tenant)]
pub(crate) struct Payment {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub org_id: Uuid,
    /// `payment_kind`.
    pub kind: String,
    /// `cod`, `bank_transfer`, hay tên cổng thanh toán.
    pub method: String,
    pub status: String,
    /// Luôn dương; chiều do `kind` nói.
    pub amount_minor: i64,
    pub currency: String,
    /// Mã giao dịch ở ngân hàng hay cổng thanh toán.
    pub reference: Option<String>,
    /// Chống ghi hai lần: duy nhất trong khách và `dedupe_space`.
    pub dedupe: Option<String>,
    /// ID khách thuê đã ghi dòng này. Dòng mới luôn mang ID của chính khách thuê này; dữ liệu cũ có thể mang ID khác, và trùng `dedupe` được. Tìm theo `dedupe` thì không nhìn cột này.
    pub dedupe_space: Uuid,
    /// Khoá người ghi tay chọn (`<ID đơn>:<khoá>`), cũng duy nhất: cùng khoá mà gõ lại số giao dịch khác thì không ghi lần hai.
    pub request_key: Option<String>,
    /// Bút toán đảo: đảo dòng nào. Khoản hoàn: của lần trả tiền nào (cổng thanh toán cần), và vì lần trả hàng nào.
    pub payment_id: Option<Uuid>,
    pub return_id: Option<Uuid>,
    pub note: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
    pub settled_at: Option<Timestamp>,
    /// Kết quả do nhân viên ghi sau khi tra ở đối tác, không phải do cổng báo: cổng báo khác thì tin cổng.
    pub settled_by_hand: bool,
    /// Khoản hoàn: cửa hàng nợ tiền này từ lúc nào, để hạn phải hoàn không chạy lại nếu khoản này rốt cuộc không đi.
    pub owed_since: Option<Timestamp>,
    /// Khoản qua cổng: dòng ghi tay đã tính chính lần chuyển này, nên khoản này không tính lần nữa.
    pub recorded_as: Option<Uuid>,
    /// Dòng ghi tay: cổng đã báo đúng lần chuyển này, nên nó là tiền thật và không đảo được.
    pub confirmed: bool,
    pub updated_at: Timestamp,
}

/// Một yêu cầu trả hàng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_return", scope = tenant)]
pub(crate) struct Return {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    pub org_id: Uuid,
    pub status: String,
    pub reason: String,
    pub note: Option<String>,
    /// Trả lời của cửa hàng khi duyệt hay từ chối.
    pub answer: Option<String>,
    pub by_buyer: bool,
    /// Khoá chống gửi hai lần, riêng của từng đơn.
    pub key: String,
    /// Băm của thứ đã xin: cùng khoá mà khác thứ này là lỗi.
    pub asked: String,
    /// Việc với kho: `none`, `to_take_back`, `taken_back`.
    pub stock: String,
    pub stock_at: Timestamp,
    /// Giá trị phải hoàn, đã gồm thuế; chốt lúc nhận hàng, trước đó là dự tính.
    pub total_minor: i64,
    pub tax_minor: i64,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
    pub received_at: Option<Timestamp>,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_return_line", scope = tenant)]
pub(crate) struct ReturnLine {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub return_id: Uuid,
    pub part_id: Uuid,
    pub quantity: i64,
    /// Còn bán lại được: nhập về kho.
    pub restock: bool,
    pub net_minor: i64,
    pub tax_minor: i64,
    pub total_minor: i64,
}

/// Một dòng lịch sử. Không sửa, không xoá.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_history", scope = tenant)]
pub(crate) struct History {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub order_id: Uuid,
    /// Việc đã làm (`history::action`).
    pub action: String,
    pub status_before: String,
    pub status_after: String,
    /// Mã lý do hay chữ nhân viên ghi; người mua không thấy.
    pub note: Option<String>,
    /// `None`: hệ thống, khách vãng lai, hay tài khoản đã xoá.
    pub created_by: Option<Uuid>,
    /// `buyer`, `user`, `agent`, `system`…
    pub created_by_kind: String,
    pub created_at: Timestamp,
}

/// Số đơn cuối cùng đã cấp trong ngày.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_counter", scope = tenant)]
pub(crate) struct Counter {
    pub tenant_id: TenantKey,
    pub day: Date,
    pub last: i64,
}

/// Cách bán của một nút. `None`: theo nút trên gần nhất có đặt, rồi tới mặc định (`settings.rs`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_settings", scope = tenant)]
pub(crate) struct Settings {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub tax_method: Option<String>,
    pub cod: Option<bool>,
    pub bank_transfer: Option<bool>,
    /// Số tài khoản, nội dung chuyển khoản: người mua đọc sau khi đặt.
    pub bank_instructions: Option<String>,
    pub payment_hours: Option<i32>,
    pub answer_hours: Option<i32>,
    pub return_days: Option<i32>,
    pub shipping_tax_category: Option<String>,
    pub updated_at: Timestamp,
}

/// Một cách giao với phí cố định.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "orders_shipping_method", scope = tenant)]
pub(crate) struct ShippingMethod {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Dùng được ở nút này và các nút dưới.
    pub org_id: Uuid,
    pub name: String,
    /// Nhận tại cửa hàng: không cần địa chỉ.
    pub pickup: bool,
    /// Đã gồm thuế.
    pub fee_minor: i64,
    pub currency: String,
    /// Tiền hàng (`shipping::counted`) từ chừng này thì miễn phí.
    pub free_from_minor: Option<i64>,
    /// Mã tỉnh giao được, cách nhau dấu phẩy; rỗng: mọi nơi.
    pub province_codes: String,
    pub active: bool,
    pub position: i32,
    pub updated_at: Timestamp,
}

// Tự viết thay vì derive: `{:?}` trong một dòng log không được in dữ liệu của một người.
crate::text::hides_personal_data!(Cart, id, org_id);
crate::text::hides_personal_data!(Order, id, org_id, number, status, stock, hold_attempt);

pub(crate) fn records() -> [RecordInfo; 13] {
    [
        RecordInfo::of::<Cart>(),
        RecordInfo::of::<CartLine>(),
        RecordInfo::of::<Order>(),
        RecordInfo::of::<Line>(),
        RecordInfo::of::<Part>(),
        RecordInfo::of::<OrderDiscount>(),
        RecordInfo::of::<Payment>(),
        RecordInfo::of::<Return>(),
        RecordInfo::of::<ReturnLine>(),
        RecordInfo::of::<History>(),
        RecordInfo::of::<Counter>(),
        RecordInfo::of::<Settings>(),
        RecordInfo::of::<ShippingMethod>(),
    ]
}
