//! Bảng `shipping_…`. Riêng của module; ID của module khác chỉ để dẫn tới. Tên, địa chỉ, số điện thoại người nhận KHÔNG có ở đây: chúng nằm trong đơn (`orders`), hỏi
//! lại đúng lúc đặt vận đơn, nên yêu cầu xoá dữ liệu của một người chỉ phải làm ở một chỗ.
//!
//! Ba nhóm: cách bán (`Service`, `Switch`, `Zone`, `Tariff`, `Rate`, `Sender`), kiện hàng (`Parcel`, `ParcelLine`, `History`), và thứ bên
//! ngoài báo (`Update`, `Cash`).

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
    /// Ai đưa hàng tới người mua.
    kind {
        OWN = "own",
        PICKUP = "pickup",
        CARRIER = "carrier",
    }
}

choices! {
    /// Người mua được xem hàng tới đâu trước khi trả tiền. Không có lựa chọn "không cho xem": luật cấm ngăn người mua kiểm tra hàng.
    inspection {
        LOOK = "look",
        TRY = "try",
    }
}

choices! {
    /// Vận đơn ở hãng. `to_…`: việc còn phải làm, job làm tiếp khi đứt giữa chừng. `elsewhere`: có thể đã đặt bằng tài khoản của khách thuê khác (tách, gộp), chỉ người mới biết.
    booking {
        NONE = "none",
        TO_BOOK = "to_book",
        BOOKED = "booked",
        REFUSED = "refused",
        TO_CANCEL = "to_cancel",
        CANCELLED = "cancelled",
        ELSEWHERE = "elsewhere",
    }
}

choices! {
    /// Số phận một cập nhật từ ngoài.
    update_state {
        WAITING = "waiting",
        APPLIED = "applied",
        // Ghi vào hành trình mà không đổi trạng thái: tin cũ hơn điều đã biết.
        LATE = "late",
        REFUSED = "refused",
    }
}

choices! {
    /// Tiền thu hộ của một kiện. `to_record`: đã biết số thu, còn phải ghi vào đơn.
    cash_state {
        OPEN = "open",
        TO_RECORD = "to_record",
        RECORDED = "recorded",
        REFUSED = "refused",
        VOID = "void",
    }
}

/// Một cách giao, dùng được ở nút của nó và các nút dưới.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_service", scope = tenant)]
pub(crate) struct Service {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub kind: String,
    pub name: String,
    /// Điều cửa hàng nói thêm với người mua: giờ giao, nơi nhận, nơi không giao tới.
    pub description: Option<String>,
    pub inspection: String,
    /// Tên hãng đã cắm vào (`api::Carrier::name`), và mã dịch vụ ở hãng.
    pub carrier: Option<String>,
    pub carrier_service: Option<String>,
    /// Phí hỏi hãng mỗi lần thay vì lấy ở bảng phí.
    pub live_fee: bool,
    pub max_weight_grams: Option<i64>,
    /// Cạnh dài nhất của món lớn nhất.
    pub max_length_mm: Option<i32>,
    pub max_goods_minor: Option<i64>,
    pub active: bool,
    pub position: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một nút tự bật hay tắt cách giao của nút trên. Nút gần nơi bán nhất thắng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_switch", scope = tenant)]
pub(crate) struct Switch {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub service_id: Uuid,
    pub active: bool,
    pub updated_at: Timestamp,
}

/// Một vùng giao, dùng lại được ở nhiều bảng phí.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_zone", scope = tenant)]
pub(crate) struct Zone {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub name: String,
    /// Các tỉnh, xã trong vùng (`zones::Area`), cách nhau một dấu cách: `<mã tỉnh>` hay `<mã tỉnh>/<mã xã>`. Nằm ngay trong dòng vùng, không ở bảng con: vùng của nút trên được chép sang khi
    /// tách, mỗi bên sửa bản của mình, và lúc gộp core giữ NGUYÊN dòng của khách nhận. Bảng con thì các dòng của hai bên trộn vào nhau.
    pub areas: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Bảng phí của một cách giao, áp dụng từ `starts_at` tới khi bảng sau bắt đầu. Đã bắt đầu thì không sửa, không xoá.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_tariff", scope = tenant)]
pub(crate) struct Tariff {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của cách giao.
    pub org_id: Uuid,
    pub service_id: Uuid,
    pub starts_at: Timestamp,
    pub currency: String,
    /// Bao nhiêu cm³ tính bằng một kg; `None`: chỉ tính cân nặng thật.
    pub volume_divisor: Option<i32>,
    pub note: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
}

/// Một dòng của bảng phí.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_rate", scope = tenant)]
pub(crate) struct Rate {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub tariff_id: Uuid,
    pub position: i32,
    /// `None`: mọi nơi không vùng nào nêu tên.
    pub zone_id: Option<Uuid>,
    /// Tiền hàng từ chừng này.
    pub from_goods_minor: i64,
    /// Nặng tới chừng này, kể cả nó.
    pub up_to_grams: Option<i64>,
    pub fee_minor: i64,
    /// Phí trên gồm chừng này gam; mỗi `step_grams` tiếp theo, kể cả phần lẻ, thêm `step_fee_minor`.
    pub base_grams: i64,
    pub step_grams: Option<i64>,
    pub step_fee_minor: i64,
    pub free_from_minor: Option<i64>,
    pub min_days: Option<i32>,
    pub max_days: Option<i32>,
}

/// Nơi gửi hàng của một nút. Nút gần nơi bán nhất thắng.
#[derive(Record, Clone, PartialEq, Eq)]
#[record(table = "shipping_sender", scope = tenant)]
pub(crate) struct Sender {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub name: String,
    pub phone: String,
    pub country: String,
    pub province_code: String,
    pub province_name: String,
    pub commune_code: String,
    pub commune_name: String,
    pub line: String,
    pub updated_at: Timestamp,
}

/// Khách thuê này nắm tài khoản ở hãng của khách `home`: của chính nó, và của những khách đã gộp vào nó. Dòng nằm ở nút gốc nên tách một nhánh thì ở lại, gộp cả khách thì đi theo, trong
/// chính lượt gộp: đó là cách duy nhất module biết khách nào nối tiếp khách nào.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_account", scope = tenant)]
pub(crate) struct Account {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub home: Uuid,
    pub created_at: Timestamp,
    /// Tài khoản này theo một lượt gộp về đây lúc nào; `None`: của chính khách này, hay gộp từ trước khi có cột (lượt đầu ngày điền lúc đó).
    pub joined_at: Option<Timestamp>,
}

/// Một kiện của một đơn.
#[derive(Record, Clone, PartialEq, Eq)]
#[record(table = "shipping_parcel", scope = tenant)]
pub(crate) struct Parcel {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút bán của đơn.
    pub org_id: Uuid,
    pub order_id: Uuid,
    /// Kiện thứ mấy của đơn, kể cả kiện đã huỷ.
    pub position: i32,
    /// `<số đơn>-<thứ mấy>`.
    pub number: String,
    pub order_number: String,
    pub kind: String,
    /// Cách giao lúc tạo kiện, và tên của nó; tên chép vào để sửa cách giao không đổi kiện cũ.
    pub service_id: Option<Uuid>,
    pub service_name: String,
    /// Hãng đã cắm vào; `None` thì `carrier_name` là chữ người ta gõ.
    pub carrier: Option<String>,
    pub carrier_service: Option<String>,
    pub carrier_name: Option<String>,
    pub tracking_code: Option<String>,
    /// Mã vận đơn viết hoa, bỏ khoảng trắng: để tìm.
    pub tracking_key: Option<String>,
    pub booking: String,
    /// Khách thuê có tài khoản đã dùng để đặt vận đơn: sau khi tách hay gộp, chỉ địa chỉ nhận tin của khách đó được nói về kiện này.
    pub booked_in: Option<Uuid>,
    pub booked_ref: Option<String>,
    /// Mã vận đơn do chính hãng trả lời; `false`: người gõ. Hai kiện cùng mã thì tin của hãng tới kiện có mã thật.
    pub code_given: bool,
    /// Mã người gõ ở đây, mà hãng vừa trả chính nó cho kiện khác: tin của mã đó không tới kiện này nữa, tới khi người sửa mã.
    pub code_lost: bool,
    pub booking_at: Timestamp,

    pub status: String,
    /// Lúc điều đó xảy ra, không phải lúc ghi.
    pub status_at: Timestamp,
    pub reason: Option<String>,
    pub attempts: i64,
    /// Kiện đã về (hay mất) và người đã nói hàng còn bán được không: đơn đã đóng theo.
    pub settled: bool,
    /// Bước đang làm dở với `orders` (`moves::Step`, JSON), ai làm, từ lúc nào.
    pub doing: Option<String>,
    pub doing_by: Option<Uuid>,
    pub doing_by_kind: Option<String>,
    pub doing_at: Option<Timestamp>,
    /// Mã của điều đang vướng, cần người xem.
    pub problem: Option<String>,
    pub problem_at: Option<Timestamp>,

    pub weight_grams: i64,
    pub length_mm: Option<i32>,
    pub width_mm: Option<i32>,
    pub height_mm: Option<i32>,
    pub province_code: Option<String>,
    pub commune_code: Option<String>,
    pub currency: String,
    pub goods_minor: i64,
    /// Tiền phải thu của người mua: phần đơn còn nợ.
    pub cash_minor: i64,
    /// Số hãng đã được nhờ thu, từ lúc lệnh đặt đầu tiên rời máy: hãng có thể đã nhận dù chưa trả lời. `None`: chưa nhờ, hay hãng đã từ chối.
    pub asked_minor: Option<i64>,
    /// Đã hỏi hãng đặt mấy lần kể từ khi chắc chắn chưa có vận đơn nào. Một lệnh bị từ chối chỉ chứng minh là không có vận đơn khi nó là lệnh DUY NHẤT: hai lệnh chồng nhau thì hãng có thể làm một,
    /// từ chối một.
    pub asks: i64,
    /// Lần hỏi gần nhất.
    pub asked_at: Option<Timestamp>,
    /// Địa chỉ giao ở đơn được sửa lần cuối lúc nào, và lúc nào thì là bản hãng đang cầm (`None` ở cả hai: chưa ai sửa). Không giữ địa chỉ ở đây.
    pub address_at: Option<Timestamp>,
    pub asked_address_at: Option<Timestamp>,
    /// Đã hẹn tới tay người mua trong khoảng này. Chốt lúc lập kiện: lời hẹn không tự lùi khi cửa hàng gửi muộn.
    pub expected_from: Option<Date>,
    pub expected_to: Option<Date>,
    /// Đã báo người mua là hàng tới muộn hơn ngày này.
    pub late_told: Option<Date>,
    /// Chỉ nhân viên thấy.
    pub note: Option<String>,
    /// Lý do huỷ, giữ trong lúc hãng chưa trả lời lệnh huỷ; huỷ xong thì nó sang hành trình.
    pub cancel_note: Option<String>,

    pub picked_up_at: Option<Timestamp>,
    pub delivered_at: Option<Timestamp>,
    /// Từ lúc hàng đi tới lúc giao, phút: để tính trung bình bằng một câu.
    pub delivery_minutes: Option<i64>,
    pub closed_at: Option<Timestamp>,
    /// Chữ tự do của kiện đã bỏ (`people.rs`).
    pub cleaned_at: Option<Timestamp>,
    /// Lần hỏi nhãn gần nhất mà hãng đã trả lời: chỉ bản giữ của đúng lần đó còn đúng (`labels.rs`).
    pub label_asked_at: Option<Timestamp>,
    /// Kiện mang mã hãng trả từ lúc nào; `None`: mã người gõ, hay kiện có từ trước khi có cột.
    pub code_at: Option<Timestamp>,
    /// Mã người gõ ở khách nắm nhiều tài khoản (từng gộp khách): vận đơn có thể đặt bằng tài khoản nào trong đó cũng được (`text::ids`). `None`: chỉ có thể là `booked_in`.
    pub code_homes: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Hàng trong kiện, chép từ đơn.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_parcel_line", scope = tenant)]
pub(crate) struct ParcelLine {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub parcel_id: Uuid,
    pub position: i32,
    /// Phần của đơn (`orders::api::PartInfo::id`).
    pub part_id: Uuid,
    pub variant_id: Option<Uuid>,
    pub sku: String,
    pub name: String,
    pub quantity: i64,
}

/// Một chặng của hành trình. Chỉ ghi thêm.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_history", scope = tenant)]
pub(crate) struct History {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub parcel_id: Uuid,
    pub status: String,
    /// `false`: tin tới muộn, không đổi trạng thái của kiện.
    pub moved: bool,
    pub reason: Option<String>,
    /// Bưu cục, khu vực; người mua thấy.
    pub place: Option<String>,
    /// Chỉ nhân viên thấy.
    pub note: Option<String>,
    /// Lúc xảy ra, và lúc ghi.
    pub happened_at: Timestamp,
    pub created_at: Timestamp,
    pub created_by: Option<Uuid>,
    /// `user`, `agent`, `system`, `carrier`…
    pub created_by_kind: String,
}

/// Một cập nhật từ hãng hay từ file nhập, ghi lại trước rồi mới làm theo: nhận hai lần vẫn là một, và máy chủ dừng thì không mất.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_update", scope = tenant)]
pub(crate) struct Update {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của kiện; nút gốc khi chưa biết kiện nào.
    pub org_id: Uuid,
    /// Các tài khoản ở hãng mà chữ ký của tin nói được, LÚC nhận (`text::ids`): chỉ kiện đặt bằng chúng mới nghe tin này (`Parcel::booked_in`). Gộp thêm khách sau đó không làm nó rộng ra.
    pub homes: String,
    /// Tên hãng, hay `import`.
    pub source: String,
    pub event_key: String,
    pub parcel_id: Option<Uuid>,
    pub tracking_key: String,
    /// `None`: chỉ báo tiền.
    pub status: Option<String>,
    pub happened_at: Timestamp,
    pub reason: Option<String>,
    pub place: Option<String>,
    pub collected_minor: Option<i64>,
    /// File nhập: hàng về còn bán được không.
    pub restock: Option<bool>,
    pub note: Option<String>,
    pub state: String,
    /// Mã lỗi khi bị từ chối.
    pub problem: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
    pub done_at: Option<Timestamp>,
    /// Đã báo cửa hàng là tin này chờ người xem, lúc nào.
    pub told_at: Option<Timestamp>,
}

/// Tiền thu hộ của một kiện: phải thu bao nhiêu, hãng báo đã thu bao nhiêu, đã ghi vào đơn chưa. Không giữ tiền, không tính nợ với hãng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "shipping_cash", scope = tenant)]
pub(crate) struct Cash {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub parcel_id: Uuid,
    pub order_id: Uuid,
    pub parcel_number: String,
    pub state: String,
    pub currency: String,
    pub expected_minor: i64,
    pub collected_minor: Option<i64>,
    pub collected_at: Option<Timestamp>,
    /// Khoản tiền đã ghi ở đơn (`orders`).
    pub payment_id: Option<Uuid>,
    pub problem: Option<String>,
    /// Số khác mà hãng báo sau khi đã có một số.
    pub other_minor: Option<i64>,
    /// Số thu khác số phải thu, chưa ghi được vào đơn, hay hãng báo hai số khác nhau; người xem xong thì thôi.
    pub odd: bool,
    pub checked_by: Option<Uuid>,
    pub checked_at: Option<Timestamp>,
    pub check_note: Option<String>,
    pub reported_by: Option<Uuid>,
    pub reported_by_kind: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

// Tự viết thay vì derive: `{:?}` trong một dòng log không được in địa chỉ, số điện thoại hay ghi chú.
crate::text::hides!(Sender, id, org_id);
crate::text::hides!(
    Parcel, id, org_id, order_id, number, status, booking, settled, problem, doing_at
);

pub(crate) fn records() -> [RecordInfo; 12] {
    [
        RecordInfo::of::<Service>(),
        RecordInfo::of::<Switch>(),
        RecordInfo::of::<Zone>(),
        RecordInfo::of::<Account>(),
        RecordInfo::of::<Tariff>(),
        RecordInfo::of::<Rate>(),
        RecordInfo::of::<Sender>(),
        RecordInfo::of::<Parcel>(),
        RecordInfo::of::<ParcelLine>(),
        RecordInfo::of::<History>(),
        RecordInfo::of::<Update>(),
        RecordInfo::of::<Cash>(),
    ]
}
