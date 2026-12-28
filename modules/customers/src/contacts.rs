//! Ai đang GIỮ một email hay số điện thoại (`customers_contact`): chỗ duy nhất chống trùng khách trong cả khách thuê. Khoá chính của bảng
//! quyết, không phải câu đọc trước khi ghi, nên hai lệnh cùng lúc chỉ một bên giữ được.
//!
//! Giữ tách khỏi hồ sơ vì ba việc:
//! - người mua tự gõ email đã có hồ sơ khác giữ thì KHÔNG được báo (báo là nói cho người lạ biết ai là khách của cửa hàng): hồ sơ vẫn lưu email
//!   đó, không giữ nó, và bị đánh dấu nghi trùng để nhân viên xem;
//! - email, số do CHỦ TÀI KHOẢN tự gõ không chặn được nhân viên (`self_typed`): không thì người lạ gõ trước số của Ada là cửa hàng không thêm được
//!   Ada thật, chỉ tìm ra hồ sơ của người lạ và ghi địa chỉ nhà Ada vào đó. Nhân viên ghi thì hồ sơ của nhân viên giữ, hồ sơ kia thành nghi trùng;
//! - gộp hai khách thuê có chung người mua: bản của khách nhận giữ, hồ sơ kia thành nghi trùng, lượt gộp không bị chặn.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::db::{AcceptedBy, Cond, Handle, Queries as _, Tenant, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::{Contact, Customer};
use crate::text::next_version;

pub(crate) const EMAIL: &str = "email";
pub(crate) const PHONE: &str = "phone";

/// Email và số điện thoại của một hồ sơ, dạng (loại, giá trị). Luôn email trước: mọi lệnh khoá cùng một thứ tự.
pub(crate) fn pairs<'a>(
    email: Option<&'a String>,
    phone: Option<&'a String>,
) -> impl Iterator<Item = (&'static str, &'a String)> {
    [(EMAIL, email), (PHONE, phone)].into_iter().filter_map(|(kind, value)| Some((kind, value?)))
}

/// Email, số đang ghi có phải do chủ tài khoản tự gõ không.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SelfTyped {
    pub email: bool,
    pub phone: bool,
}

impl SelfTyped {
    /// Chính người mua gõ.
    pub(crate) const YES: Self = SelfTyped { email: true, phone: true };
    /// Nhân viên gõ, hay đã kiểm.
    pub(crate) const NO: Self = SelfTyped { email: false, phone: false };

    pub(crate) fn any(self) -> bool {
        self.email || self.phone
    }

    /// Theo từng loại, email trước.
    pub(crate) fn kinds(self) -> [(&'static str, bool); 2] {
        [(EMAIL, self.email), (PHONE, self.phone)]
    }

    fn of(self, kind: &str) -> bool {
        if kind == EMAIL { self.email } else { self.phone }
    }
}

/// Cho hồ sơ `customer` (dòng của nó đã khoá, hay vừa tạo trong transaction này) giữ ĐÚNG `email` và `phone`, nhả mọi thứ cũ. Trả loại nào đang do
/// hồ sơ khác giữ nên không lấy được. Thứ đã giữ sẵn thì chỉ đổi dấu `self_typed` từ "tự gõ" thành "đã kiểm", không ngược lại.
pub(crate) async fn hold(
    transaction: &TenantTx,
    tenant: &TenantContext,
    customer: Uuid,
    email: Option<&String>,
    phone: Option<&String>,
    typed: SelfTyped,
) -> Result<Vec<&'static str>, Error> {
    let mut stale = transaction.delete::<Contact>().filter(Contact::CUSTOMER_ID.eq(customer));
    for (kind, value) in pairs(email, phone) {
        stale = stale.filter(!of(kind, value));
    }
    stale.exec().await?;
    let mut taken = Vec::new();
    for (kind, value) in pairs(email, phone) {
        if !hold_one(transaction, tenant, customer, kind, value, typed.of(kind)).await? {
            taken.push(kind);
        }
    }
    Ok(taken)
}

async fn hold_one(
    transaction: &TenantTx,
    tenant: &TenantContext,
    customer: Uuid,
    kind: &str,
    value: &str,
    self_typed: bool,
) -> Result<bool, Error> {
    // Lặp vì bên đang giữ có thể nhả nó giữa hai câu; quá ba lần thì coi như có người giữ.
    for _ in 0..3 {
        let row = Contact {
            tenant_id: TenantKey::new(tenant.id()),
            kind: kind.to_owned(),
            value: value.to_owned(),
            customer_id: customer,
            self_typed,
        };
        // Có rồi thì không làm gì; PostgreSQL chờ lệnh đang ghi dở cùng giá trị xong mới trả lời.
        let key = [Contact::TENANT_ID.key(), Contact::KIND.key(), Contact::VALUE.key()];
        transaction.insert(row).on_conflict_do_nothing(key).exec().await?;
        let holder = transaction.find::<Contact>().filter(of(kind, value)).one().await?;
        let Some(holder) = holder else { continue };
        if holder.customer_id == customer {
            // Nhân viên vừa xác nhận thứ người này từng tự gõ.
            if holder.self_typed && !self_typed {
                transaction
                    .update::<Contact>()
                    .set(Contact::SELF_TYPED, false)
                    .filter(of(kind, value))
                    .filter(Contact::CUSTOMER_ID.eq(customer))
                    .exec()
                    .await?;
            }
            return Ok(true);
        }
        if self_typed || !holder.self_typed {
            return Ok(false);
        }
        // Điều kiện nhắc lại cả bên đang giữ: giữa chừng dòng đổi chủ thì không lấy nhầm của người khác.
        let taken = transaction
            .update::<Contact>()
            .set(Contact::CUSTOMER_ID, customer)
            .set(Contact::SELF_TYPED, false)
            .filter(of(kind, value))
            .filter(Contact::CUSTOMER_ID.eq(holder.customer_id))
            .filter(Contact::SELF_TYPED.eq(true))
            .exec()
            .await?;
        if taken > 0 {
            suspect(transaction, &[holder.customer_id]).await?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Đánh dấu nghi trùng các hồ sơ vừa mất quyền giữ email hay số của mình. Phiên bản phía người mua không đổi: họ không được biết.
pub(crate) async fn suspect(transaction: &TenantTx, customers: &[Uuid]) -> Result<(), Error> {
    let rows = transaction.find::<Customer>().filter(Customer::ID.is_in(customers.iter().copied()));
    for row in rows.for_update().order_asc(Customer::ID).all().await? {
        let since = row.duplicate_since.unwrap_or_else(Timestamp::now);
        transaction
            .update::<Customer>()
            .set(Customer::DUPLICATE_SINCE, Some(since))
            .set(Customer::UPDATED_AT, next_version(row.updated_at))
            .filter(Customer::ID.eq(row.id))
            .exec()
            .await?;
    }
    Ok(())
}

/// Email, số nào của từng hồ sơ chưa ai kiểm: chủ tài khoản tự gõ, và nhân viên chưa ghi hay xác nhận. Trường trống thì không tính. Một câu cho cả trang.
pub(crate) async fn unchecked<D>(
    db: &D,
    customers: &[Customer],
) -> Result<HashMap<Uuid, SelfTyped>, Error>
where
    D: Handle,
    Tenant: AcceptedBy<D::Access>,
{
    let mut found = doubted(db, customers).await?;
    for one in customers {
        if let Some(typed) = found.get_mut(&one.id) {
            typed.email &= one.email.is_some();
            typed.phone &= one.phone.is_some();
        }
    }
    Ok(found)
}

/// Như [`unchecked`], kể cả trường đang trống: chưa người nào kiểm thì giá trị một cái máy ghi vào đó sau này cũng chưa được kiểm.
pub(crate) async fn doubted<D>(
    db: &D,
    customers: &[Customer],
) -> Result<HashMap<Uuid, SelfTyped>, Error>
where
    D: Handle,
    Tenant: AcceptedBy<D::Access>,
{
    // Còn tài khoản thì dấu nằm ở bảng này; đã gỡ thì nằm ở chính hồ sơ, vì email của nó có thể do hồ sơ khác giữ.
    let owned = customers.iter().filter(|one| one.user_id.is_some()).map(|one| one.id);
    let held = db.find::<Contact>().filter(Contact::CUSTOMER_ID.is_in(owned));
    let held = held.filter(Contact::SELF_TYPED.eq(false)).all().await?;
    let held: BTreeSet<(Uuid, String)> =
        held.into_iter().map(|row| (row.customer_id, row.value)).collect();
    let of = |one: &Customer| {
        // So đúng giá trị (email và số không bao giờ giống nhau): hồ sơ vừa đổi email giữa hai câu đọc thì dòng giữ là của email khác.
        let checked = |value: &Option<String>| {
            value.as_ref().is_some_and(|value| held.contains(&(one.id, value.clone())))
        };
        match one.user_id {
            Some(_) => SelfTyped { email: !checked(&one.email), phone: !checked(&one.phone) },
            None => SelfTyped { email: one.email_unchecked, phone: one.phone_unchecked },
        }
    };
    Ok(customers.iter().map(|one| (one.id, of(one))).collect())
}

/// Nhả mọi thứ hồ sơ `customer` đang giữ.
pub(crate) async fn release(transaction: &TenantTx, customer: Uuid) -> Result<(), Error> {
    transaction.delete::<Contact>().filter(Contact::CUSTOMER_ID.eq(customer)).exec().await?;
    Ok(())
}

fn of(kind: &str, value: &str) -> Cond<Contact> {
    Cond::all().with(Contact::KIND.eq(kind.to_owned())).with(Contact::VALUE.eq(value.to_owned()))
}

/// Lỗi cho NHÂN VIÊN khi email hay số đã có hồ sơ khác giữ. Khoá chống trùng là của cả khách thuê, nên nhân viên một chi nhánh biết được "đã có"
/// dù hồ sơ kia ở chi nhánh khác; không nói là ai hay ở đâu (`docs/DECISIONS.md`).
pub(crate) fn taken(kinds: &[&'static str]) -> Error {
    if kinds.contains(&EMAIL) {
        return Error::conflict(
            "customers.email_taken",
            "Another customer already has this email address. Search for it; if you do not find it, the customer belongs to a \
             unit you cannot see.",
        );
    }
    Error::conflict(
        "customers.phone_taken",
        "Another customer already has this phone number. Search for it; if you do not find it, the customer belongs to a unit \
         you cannot see.",
    )
}
