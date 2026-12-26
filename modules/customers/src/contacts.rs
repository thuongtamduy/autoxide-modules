//! Ai đang GIỮ một email hay số điện thoại (`customers_contact`): chỗ duy nhất chống trùng khách trong cả khách thuê. Khoá chính của bảng
//! quyết, không phải câu đọc trước khi ghi, nên hai lệnh cùng lúc chỉ một bên giữ được.
//!
//! Giữ tách khỏi hồ sơ vì hai việc:
//! - người mua tự gõ email đã có hồ sơ khác giữ thì KHÔNG được báo (báo là nói cho người lạ biết ai là khách của cửa hàng): hồ sơ vẫn lưu email
//!   đó, không giữ nó, và bị đánh dấu nghi trùng để nhân viên xem;
//! - gộp hai khách thuê có chung người mua: bản của khách nhận giữ, hồ sơ kia thành nghi trùng, lượt gộp không bị chặn.

use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::Contact;

pub(crate) const EMAIL: &str = "email";
pub(crate) const PHONE: &str = "phone";

/// Email và số điện thoại của một hồ sơ, dạng (loại, giá trị). Luôn email trước: mọi lệnh khoá cùng một thứ tự.
pub(crate) fn pairs<'a>(
    email: Option<&'a String>,
    phone: Option<&'a String>,
) -> impl Iterator<Item = (&'static str, &'a String)> {
    [(EMAIL, email), (PHONE, phone)].into_iter().filter_map(|(kind, value)| Some((kind, value?)))
}

/// Cho hồ sơ `customer` (dòng của nó đã khoá, hay vừa tạo trong transaction này) giữ ĐÚNG `email` và `phone`, nhả mọi thứ cũ. Trả loại nào đang do
/// hồ sơ khác giữ nên không lấy được.
pub(crate) async fn hold(
    transaction: &TenantTx,
    tenant: &TenantContext,
    customer: Uuid,
    email: Option<&String>,
    phone: Option<&String>,
) -> Result<Vec<&'static str>, Error> {
    let mut stale = transaction.delete::<Contact>().filter(Contact::CUSTOMER_ID.eq(customer));
    for (kind, value) in pairs(email, phone) {
        stale = stale.filter(!of(kind, value));
    }
    stale.exec().await?;
    let mut taken = Vec::new();
    for (kind, value) in pairs(email, phone) {
        let row = Contact {
            tenant_id: TenantKey::new(tenant.id()),
            kind: kind.to_owned(),
            value: value.clone(),
            customer_id: customer,
        };
        // Có rồi thì không làm gì; PostgreSQL chờ lệnh đang ghi dở cùng giá trị xong mới trả lời.
        let key = [Contact::TENANT_ID.key(), Contact::KIND.key(), Contact::VALUE.key()];
        transaction.insert(row).on_conflict_do_nothing(key).exec().await?;
        let holder = transaction.find::<Contact>().filter(of(kind, value)).one().await?;
        if holder.is_none_or(|holder| holder.customer_id != customer) {
            taken.push(kind);
        }
    }
    Ok(taken)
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
