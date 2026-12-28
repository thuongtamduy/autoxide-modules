//! Bảng của module (`customers_…`). Riêng của module: module khác hỏi qua `api::Customers`.

use autoxide_kernel::db::{Record, RecordInfo, TenantKey};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use crate::contacts::SelfTyped;
use crate::loyalty::entity::{
    Bucket, Entry, Fact, Mark, Member, PointsOrder, Program, Tier, TierChange, Version,
};
use crate::text::Profile;

/// Hồ sơ một khách mua hàng.
// `scope = tenant`: handle `tenant.db()` tự thêm `tenant_id = <khách đang gọi>` vào MỌI truy vấn trên bảng này.
#[derive(Record, Clone, PartialEq, Eq)]
#[record(table = "customers_customer", scope = tenant)]
pub(crate) struct Customer {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút tổ chức phụ trách khách này: nhân viên có quyền ở nút đó (hay nút trên) mới thấy.
    pub org_id: Uuid,
    /// Tài khoản của chính người mua (module `auth`), chỉ giữ ID. `None`: khách vãng lai, hay do nhân viên tạo.
    pub user_id: Option<Uuid>,
    pub name: String,
    /// Dạng chuẩn của `modules_common::contact`. Ai GIỮ email này thì xem [`Contact`]: hai hồ sơ có thể cùng ghi một email.
    pub email: Option<String>,
    /// Dạng quốc tế `+84…`, như trên.
    pub phone: Option<String>,
    pub birth_date: Option<Date>,
    pub gender: Option<String>,
    pub locale: Option<String>,
    /// [`status`].
    pub status: String,
    pub group_id: Option<Uuid>,
    /// [`source`]: ai đưa dữ liệu này vào.
    pub source: String,
    /// Dữ liệu lấy từ đâu, do người nhập file khai: để trả lời khi khách hỏi.
    pub source_note: Option<String>,
    /// `text::search_text`: ghi cùng câu với tên, email, số điện thoại.
    pub search_text: String,
    /// Từ lúc nào email hay số điện thoại của hồ sơ này đang do hồ sơ KHÁC giữ (nghi trùng người). `None`: không nghi.
    pub duplicate_since: Option<Timestamp>,
    /// Email này do chủ một tài khoản tự gõ, chưa ai kiểm, và tài khoản đó đã gỡ khỏi hồ sơ. Còn tài khoản thì không cần dấu: xem [`Customer::typed`].
    pub email_unchecked: bool,
    /// Như trên, cho số điện thoại.
    pub phone_unchecked: bool,
    /// Email này do máy ghi (AI agent, hệ thống khác qua API key), chưa người nào ghi hay kiểm. Chỉ quan trọng khi gộp với hồ sơ có tài khoản: xem `merge.rs`.
    pub email_by_machine: bool,
    /// Như trên, cho số điện thoại.
    pub phone_by_machine: bool,
    /// Hồ sơ này, hay một hồ sơ đã gộp vào nó, từng của một tài khoản. `source` không nói đủ: hồ sơ quầy nhận tài khoản lúc gộp thì `source` vẫn là của quầy.
    pub had_account: bool,
    pub created_at: Timestamp,
    /// Phiên bản (`ETag`) của hồ sơ, phía nhân viên: đổi cả khi chỉ phần nội bộ đổi (nhóm, nhãn, trạng thái, dấu nghi trùng).
    pub updated_at: Timestamp,
    /// Phiên bản phía người mua: chỉ đổi khi thứ họ thấy đổi. Dùng chung một phiên bản thì họ đoán được cửa hàng vừa làm gì với mình.
    pub profile_updated_at: Timestamp,
}

impl Customer {
    /// Email, số nào của hồ sơ này chỉ là lời tự khai. Có tài khoản thì coi như cả hai: không có dấu nào khác nói ai đã kiểm.
    pub(crate) fn typed(&self) -> SelfTyped {
        let own = self.user_id.is_some();
        SelfTyped { email: own || self.email_unchecked, phone: own || self.phone_unchecked }
    }

    /// Hồ sơ của người có, hay từng có, tài khoản: email, số máy ghi ở đây thì chờ người kiểm.
    pub(crate) fn of_account(&self) -> bool {
        self.user_id.is_some() || self.had_account || self.source == source::SELF
    }

    /// Email, số nào do máy ghi khi hồ sơ này thành `after`: giá trị mới thì theo bên ghi (`machine`), giá trị cũ thì như cũ.
    pub(crate) fn machine_typed(&self, after: &Profile, machine: bool) -> SelfTyped {
        let of = |same: bool, was: bool| if same { was } else { machine };
        SelfTyped {
            email: after.email.is_some() && of(self.email == after.email, self.email_by_machine),
            phone: after.phone.is_some() && of(self.phone == after.phone, self.phone_by_machine),
        }
    }
}

/// Ai đang giữ một email hay số điện thoại: khoá chính (khách thuê, loại, giá trị), nên hai lệnh ghi cùng lúc không cùng giữ được. Mỗi hồ sơ
/// giữ tối đa một email và một số, đúng bằng thứ ghi ở hồ sơ.
#[derive(Record, Clone, PartialEq, Eq)]
#[record(table = "customers_contact", scope = tenant)]
pub(crate) struct Contact {
    pub tenant_id: TenantKey,
    /// `email` hay `phone`.
    pub kind: String,
    pub value: String,
    pub customer_id: Uuid,
    /// Chủ tài khoản tự gõ, chưa ai kiểm: nhân viên ghi cùng email hay số này cho người khác thì lấy lại được.
    pub self_typed: bool,
}

/// Một địa chỉ trong sổ của khách. Tên tỉnh, xã là tên lúc ghi.
#[derive(Record, Clone, PartialEq, Eq)]
#[record(table = "customers_address", scope = tenant)]
pub(crate) struct Address {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub customer_id: Uuid,
    /// Người nhận: có thể là người khác (mua tặng).
    pub recipient_name: String,
    pub recipient_phone: Option<String>,
    pub country: String,
    pub province_code: String,
    pub province_name: String,
    pub commune_code: String,
    pub commune_name: String,
    pub line: String,
    /// Tối đa một địa chỉ của mỗi khách mang cờ này: lệnh đổi cờ khoá dòng khách trước.
    pub default_shipping: bool,
    pub default_billing: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Nhóm khách: quyết bảng giá người trong nhóm được mua. Mỗi khách tối đa một nhóm.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_group", scope = tenant)]
pub(crate) struct Group {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub name: String,
    /// `search::normalize(name)`: chống trùng tên trong một nút, và thứ tự A → Z.
    pub name_key: String,
    pub description: String,
    /// Bảng giá của module `catalog`, chỉ giữ ID. Bảng không còn hay đã tắt thì `catalog` trả giá chung.
    pub price_list_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Nhãn nhân viên gắn cho khách, bao nhiêu cũng được.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_label", scope = tenant)]
pub(crate) struct Label {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub name: String,
    pub name_key: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Khách mang nhãn. Khoá chính cả ba cột.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_customer_label", scope = tenant)]
pub(crate) struct CustomerLabel {
    pub tenant_id: TenantKey,
    pub customer_id: Uuid,
    pub label_id: Uuid,
}

/// Ghi chú nội bộ của nhân viên về một khách. Không bao giờ trả cho chính khách qua endpoint.
#[derive(Record, Clone, PartialEq, Eq)]
#[record(table = "customers_note", scope = tenant)]
pub(crate) struct Note {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub customer_id: Uuid,
    pub body: String,
    /// Nhân viên viết ghi chú; bỏ khi tài khoản đó bị xoá.
    pub author_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Hồ sơ đã gộp vào hồ sơ khác: ID cũ còn nằm ở module khác (đơn hàng) vẫn tra ra người.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "customers_merged", scope = tenant)]
pub(crate) struct Merged {
    /// ID của hồ sơ đã mất.
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Hồ sơ đang còn. Hồ sơ này lại bị gộp tiếp thì dòng được sửa theo, nên luôn chỉ một bước.
    pub customer_id: Uuid,
    pub merged_at: Timestamp,
}

// Tự viết thay vì derive: `{:?}` trong một dòng log không được in dữ liệu của một người.
crate::text::hides_personal_data!(Customer, id, org_id);
crate::text::hides_personal_data!(Contact, kind, customer_id);
crate::text::hides_personal_data!(Address, id, customer_id);
crate::text::hides_personal_data!(Note, id, customer_id);

/// Trạng thái hồ sơ.
pub(crate) mod status {
    pub(crate) const ACTIVE: &str = "active";
    /// Cửa hàng không bán cho người này nữa; module bán hàng tự đọc và từ chối.
    pub(crate) const BLOCKED: &str = "blocked";
    pub(crate) const ALL: [&str; 2] = [ACTIVE, BLOCKED];
}

/// Ai đưa hồ sơ vào.
pub(crate) mod source {
    pub(crate) const SELF: &str = "self";
    pub(crate) const STAFF: &str = "staff";
    pub(crate) const IMPORT: &str = "import";
}

pub(crate) fn records() -> [RecordInfo; 18] {
    [
        RecordInfo::of::<Customer>(),
        RecordInfo::of::<Contact>(),
        RecordInfo::of::<Address>(),
        RecordInfo::of::<Group>(),
        RecordInfo::of::<Label>(),
        RecordInfo::of::<CustomerLabel>(),
        RecordInfo::of::<Note>(),
        RecordInfo::of::<Merged>(),
        RecordInfo::of::<Program>(),
        RecordInfo::of::<Version>(),
        RecordInfo::of::<Tier>(),
        RecordInfo::of::<Member>(),
        RecordInfo::of::<Bucket>(),
        RecordInfo::of::<Entry>(),
        RecordInfo::of::<PointsOrder>(),
        RecordInfo::of::<Fact>(),
        RecordInfo::of::<Mark>(),
        RecordInfo::of::<TierChange>(),
    ]
}
