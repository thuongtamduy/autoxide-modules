//! Bảng của chương trình khách hàng thường xuyên. Số điểm chỉ đổi qua `book.rs`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

/// Chương trình của khách thuê: nhiều nhất một dòng. Chỉ để các phiên bản đi theo khi tách, gộp khách thuê.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_loyalty", scope = tenant)]
pub(crate) struct Program {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub created_at: Timestamp,
}

/// Quy tắc của chương trình từ ngày `starts_on`. Đã tới ngày thì không sửa, không xoá: điểm đã hứa theo nó.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_loyalty_version", scope = tenant)]
pub(crate) struct Version {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub program_id: Uuid,
    /// Ngày Việt Nam.
    pub starts_on: Date,
    /// Ngày cuối còn tích điểm; `None`: chưa hẹn ngày hết. Điểm đã có vẫn dùng được sau đó.
    pub ends_on: Date,
    pub name: String,
    pub name_en: Option<String>,
    pub terms: String,
    pub terms_en: Option<String>,
    pub seller_name: String,
    pub seller_address: String,
    pub seller_phone: String,
    pub area: String,
    pub currency: String,
    /// `earn_points` điểm cho mỗi `earn_per_minor` tiền hàng; 0: không tích điểm.
    pub earn_points: i64,
    pub earn_per_minor: i64,
    /// Một điểm bớt được chừng này tiền.
    pub point_value_minor: i64,
    pub min_redeem_points: i64,
    /// Điểm trả được nhiều nhất chừng này phần trăm tiền hàng của một đơn; 0: không đổi điểm được.
    pub max_redeem_percent: i32,
    /// Điểm hết hạn vào cuối tháng thứ mấy sau tháng nhận; `None`: không hết hạn.
    pub expiry_months: Option<i32>,
    /// [`basis`].
    pub tier_basis: String,
    /// Xét chi tiêu hay điểm của chừng này tháng gần nhất.
    pub tier_months: i32,
    /// Đã lên hạng thì giữ ít nhất chừng này tháng.
    pub tier_keep_months: i32,
    /// Vì sao luật cho phép bộ này lấy bớt điều bộ trước đã hứa (`promises.rs`); `None`: nó không lấy bớt gì.
    pub worse_reason: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một hạng trong một phiên bản. `tier_id` giữ nguyên qua các phiên bản: hạng của khách trỏ tới nó.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_loyalty_tier", scope = tenant)]
pub(crate) struct Tier {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub version_id: Uuid,
    pub tier_id: Uuid,
    /// 1 là hạng thấp nhất.
    pub rank: i32,
    pub name: String,
    pub name_en: Option<String>,
    /// Chi tiêu (đơn vị tiền nhỏ nhất) hay số điểm cần đạt trong kỳ.
    pub threshold: i64,
    /// Tích điểm nhanh hơn: 100 là bình thường, 150 là gấp rưỡi.
    pub earn_percent: i32,
    /// Bảng giá của `catalog` cho hạng này, khi nhóm của khách không có bảng giá nào.
    pub price_list_id: Option<Uuid>,
    pub benefits: Option<String>,
    pub benefits_en: Option<String>,
}

/// Khách đã tham gia chương trình.
#[derive(Record, Clone, PartialEq, Eq)]
#[record(table = "customers_member", scope = tenant)]
pub(crate) struct Member {
    pub tenant_id: TenantKey,
    #[record(primary_key)]
    pub customer_id: Uuid,
    pub joined_at: Timestamp,
    /// Đơn đặt trước lúc này mà chưa có trong sổ thì không tính: người đặt lúc đó chưa tham gia. Bằng `joined_at`, trừ khi hồ sơ đã được gộp.
    pub counts_from: Timestamp,
    /// Lúc của việc gần nhất trong sổ: việc sau luôn muộn hơn, dù đồng hồ của hai máy chủ lệch nhau.
    pub facts_at: Timestamp,
    /// Lần tham gia này. Điểm của lần trước đã mất lúc rời: ngăn điểm, đơn của chúng mang lần của chúng, nên trả hàng của đơn cũ không chạm tới điểm mới.
    pub era: Uuid,
    /// [`crate::entity::source`]: ai cho vào.
    pub joined_via: String,
    /// Đã rời: điểm mất, không tích thêm. Dòng ở lại để người còn nợ điểm không xoá nợ bằng cách vào lại.
    pub left_at: Option<Timestamp>,
    /// Số giấy tờ tuỳ thân, ĐÃ MÃ HOÁ (`joining.rs`), khi cửa hàng thu (`customers.collect_identity_number`).
    pub identity_number: Option<String>,
    /// Bốn ký tự cuối của số đó, để hiện mà không phải giải mã.
    pub identity_end: Option<String>,
    /// Từ ngày này thì đủ tuổi mua rượu, bia; `None`: chưa hỏi tuổi. Người đã đủ tuổi lúc hỏi thì là ngày hỏi, không phải ngày sinh nhật. Người đã rời thì chỉ còn khi chưa đủ tuổi.
    pub adult_on: Option<Date>,
    /// Tổng mọi ngăn điểm; âm: đã tiêu điểm của đơn sau đó trả lại.
    pub points: i64,
    pub tier_id: Option<Uuid>,
    pub tier_since: Option<Timestamp>,
    /// Hết ngày này thì xét lại.
    pub tier_until: Option<Date>,
    /// Hạng tự đạt, và ngày cuối được giữ. `tier_id` là cái cao hơn giữa hạng này và hạng đặt tay.
    pub earned_tier: Option<Uuid>,
    pub earned_until: Option<Date>,
    /// Hạng nhân viên đặt, tới hết ngày `given_until`.
    pub given_tier: Option<Uuid>,
    pub given_until: Option<Date>,
    /// Phiên bản quy tắc đã dùng để xét hạng lần gần nhất.
    pub reviewed_version: Option<Uuid>,
    pub updated_at: Timestamp,
}

impl Member {
    /// Vào ngày `day` thì biết chắc người này đủ tuổi mua rượu, bia.
    pub(crate) fn is_adult(&self, day: Date) -> bool {
        self.adult_on.is_some_and(|from| from <= day)
    }
}

/// Ngăn điểm: điểm cùng giá trị, cùng ngày hết hạn của một khách. Âm là nợ.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_points_bucket", scope = tenant)]
pub(crate) struct Bucket {
    pub tenant_id: TenantKey,
    pub customer_id: Uuid,
    /// [`Member::era`] lúc nhận.
    pub era: Uuid,
    /// Một điểm của ngăn này bớt được chừng này tiền: đổi quy tắc không đổi giá trị điểm đã có.
    pub value_minor: i64,
    pub currency: String,
    /// Ngày cuối còn dùng được; [`never`] là không hết hạn (khoá chính không nhận `NULL`).
    pub expires_on: Date,
    pub points: i64,
    /// Nợ được trả bằng điểm nhỏ hơn: phần tiền đã trả mà chưa đủ một điểm của ngăn này. Ngăn không có điểm mà số này khác 0: phần nợ lẻ được nhớ (`purse.rs`).
    pub credit_minor: i64,
}

/// Một dòng sổ điểm. Chỉ thêm, không sửa số, không xoá (trừ khi xoá cả khách).
#[derive(Record, Clone, PartialEq, Eq)]
#[record(table = "customers_points_entry", scope = tenant)]
pub(crate) struct Entry {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub customer_id: Uuid,
    /// [`kind`].
    pub kind: String,
    pub points: i64,
    pub order_id: Option<Uuid>,
    /// Với điểm cộng: hết hạn ngày nào.
    pub expires_on: Option<Date>,
    /// Mã lý do của điều chỉnh tay.
    pub reason: Option<String>,
    pub note: Option<String>,
    /// Khoá chống ghi hai lần của lệnh điều chỉnh.
    pub request_key: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
}

/// Đơn của một hội viên, như sổ điểm biết. Mọi thứ của quy tắc chép vào lúc đặt, nên đổi quy tắc sau đó không đổi đơn này.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_points_order", scope = tenant)]
pub(crate) struct PointsOrder {
    /// ID của đơn ở `orders`.
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub customer_id: Uuid,
    /// [`Member::era`] lúc đặt.
    pub era: Uuid,
    /// Hồ sơ lúc đặt; hồ sơ gộp vào hồ sơ khác thì không đổi ([`Fact::line`]).
    pub line: Uuid,
    /// Nút bán của đơn.
    pub unit_id: Uuid,
    pub currency: String,
    /// [`order_status`].
    pub status: String,
    /// `orders` đã nói đơn này có thật.
    pub placed: bool,
    pub earn_points: i64,
    pub earn_per_minor: i64,
    pub earn_percent: i32,
    pub point_value_minor: i64,
    pub expiry_months: Option<i32>,
    /// Phần của đơn (`orders`) mà luật không cho khuyến mại: danh sách ID, JSON.
    pub excluded: String,
    /// Điểm đã dùng cho đơn, số tiền chúng bớt, và phần đã trả lại.
    pub spent: i64,
    pub spent_minor: i64,
    pub returned: i64,
    pub returned_minor: i64,
    /// Tiền tính vào tích điểm và xét hạng: hàng được khuyến mại, sau mọi khoản giảm, trừ hàng trả.
    pub counted_minor: i64,
    /// Điểm đơn này được hưởng lúc này.
    pub earned: i64,
    /// Lúc điểm của đơn vào sổ lần đầu; đơn đổi sau đó thì sổ được tính lại như thể điểm vẫn vào lúc này.
    pub earned_at: Option<Timestamp>,
    /// Ngày của lúc đó, như lệnh đã nghĩ: hạn điểm tính từ ngày này ([`Fact::on_day`]).
    pub earned_on: Option<Date>,
    /// Ngày đơn được tính lần đầu: kỳ xét hạng theo ngày này.
    pub counted_on: Option<Date>,
    /// Ngăn mà điểm của đơn nằm.
    pub expires_on: Option<Date>,
    /// Phiên bản của đơn ở `orders` mà sổ đang khớp: câu trả lời cũ hơn thì bỏ qua.
    pub seen_version: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Loại của [`Fact`].
pub(crate) mod fact {
    /// Đơn dùng điểm của một ngăn.
    pub(crate) const SPEND: &str = "spend";
    /// Điểm đã dùng quay về (`parent`: dòng `spend`), có thể với hạn mới.
    pub(crate) const BACK: &str = "back";
    /// Nhân viên thêm, bớt (`points` âm), hay số dư mang sang.
    pub(crate) const GIVE: &str = "give";
    /// Rời chương trình: lần tham gia `era` hết.
    pub(crate) const CLOSE: &str = "close";
    /// Hồ sơ `line` gộp vào hồ sơ `to_line`.
    pub(crate) const JOIN: &str = "join";
}

/// Một việc đã xảy ra với điểm của một khách, để tính lại sổ từ đầu (`purse::replay`). Điểm TÍCH từ đơn thì nằm ở [`PointsOrder`], vì con số đó đổi theo đơn.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_points_fact", scope = tenant)]
pub(crate) struct Fact {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub customer_id: Uuid,
    /// Hồ sơ lúc đó. Hồ sơ gộp vào hồ sơ khác thì `customer_id` đổi, cột này thì không: trước lúc gộp, điểm của hai hồ sơ không bù nợ cho nhau.
    pub line: Uuid,
    /// [`fact`].
    pub kind: String,
    pub happened_at: Timestamp,
    /// Ngày đã dùng để bỏ điểm quá hạn lúc ghi; tính lại cũng dùng đúng ngày này (`purse::Event`).
    pub on_day: Date,
    pub order_id: Option<Uuid>,
    pub parent: Option<Uuid>,
    pub to_line: Option<Uuid>,
    pub era: Uuid,
    pub value_minor: i64,
    pub currency: String,
    pub expires_on: Date,
    pub points: i64,
    /// Của `spend`: phần đã quay về.
    pub returned: i64,
}

/// Lần đặt đã bị bỏ trước khi lệnh lấy điểm của nó tới.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_points_mark", scope = tenant)]
pub(crate) struct Mark {
    /// ID của đơn.
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub created_at: Timestamp,
}

/// Lịch sử hạng của một khách.
#[derive(Record, Clone, PartialEq, Eq)]
#[record(table = "customers_tier_change", scope = tenant)]
pub(crate) struct TierChange {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub customer_id: Uuid,
    pub from_tier: Option<Uuid>,
    pub from_name: Option<String>,
    pub to_tier: Option<Uuid>,
    pub to_name: Option<String>,
    /// [`cause`].
    pub cause: String,
    /// Chi tiêu hay điểm trong kỳ lúc xét.
    pub measured: Option<i64>,
    pub until: Option<Date>,
    pub note: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_by_kind: String,
    pub created_at: Timestamp,
}

// Tự viết thay vì derive: `{:?}` trong một dòng log không được in dữ liệu của một người.
crate::text::hides_personal_data!(Member, customer_id);
crate::text::hides_personal_data!(Entry, id, customer_id, kind, points);
crate::text::hides_personal_data!(TierChange, id, customer_id, cause);

/// Xét hạng theo gì.
pub(crate) mod basis {
    pub(crate) const SPEND: &str = "spend";
    pub(crate) const POINTS: &str = "points";
    pub(crate) const ALL: [&str; 2] = [SPEND, POINTS];
}

/// Loại dòng sổ điểm.
pub(crate) mod kind {
    /// Tích từ một đơn đã hoàn tất.
    pub(crate) const EARN: &str = "earn";
    /// Đòi lại vì trả hàng, hay đơn không còn trả đủ tiền.
    pub(crate) const REVERSE: &str = "reverse";
    /// Đổi thành khoản giảm của một đơn.
    pub(crate) const SPEND: &str = "spend";
    /// Trả lại điểm đã đổi.
    pub(crate) const REFUND: &str = "refund";
    pub(crate) const EXPIRE: &str = "expire";
    /// Nhân viên điều chỉnh.
    pub(crate) const ADJUST: &str = "adjust";
    /// Số dư mang sang từ hệ thống khác.
    pub(crate) const IMPORT: &str = "import";
    /// Bù nợ bằng điểm có giá trị khác.
    pub(crate) const CONVERT: &str = "convert";
    /// Rời chương trình.
    pub(crate) const FORFEIT: &str = "forfeit";
    pub(crate) const ALL: [&str; 9] =
        [EARN, REVERSE, SPEND, REFUND, EXPIRE, ADJUST, IMPORT, CONVERT, FORFEIT];
}

pub(crate) mod order_status {
    /// Đã đặt, chưa hoàn tất.
    pub(crate) const OPEN: &str = "open";
    /// Đã hoàn tất.
    pub(crate) const DONE: &str = "done";
    /// Đã huỷ, hay không thành đơn: điểm đã đổi đã trả lại.
    pub(crate) const RELEASED: &str = "released";
}

/// Vì sao hạng đổi.
pub(crate) mod cause {
    /// Đạt mức của hạng cao hơn.
    pub(crate) const REACHED: &str = "reached";
    /// Hết hạn giữ mà kỳ gần nhất không đạt.
    pub(crate) const NOT_KEPT: &str = "not_kept";
    /// Nhân viên đặt.
    pub(crate) const STAFF: &str = "staff";
    /// Gộp hai hồ sơ: giữ hạng cao hơn.
    pub(crate) const MERGED: &str = "merged";
    /// Hạng cũ không còn trong chương trình.
    pub(crate) const REMOVED: &str = "removed";
    /// Rời chương trình.
    pub(crate) const LEFT: &str = "left";
}

/// Ngày thay cho "không bao giờ".
pub(crate) fn never() -> Date {
    Date::new(9999, 12, 31).unwrap_or_else(Date::today_utc)
}
