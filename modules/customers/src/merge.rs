//! Gộp hai hồ sơ của cùng một người: hồ sơ ĐÍCH ở lại, hồ sơ NGUỒN mất, ID của nó còn tra ra đích (`customers_merged`).
//!
//! Không gỡ lại được, nên hai bên đều phải đúng phiên bản người gộp đã xem. Và là chỗ duy nhất một tài khoản có thể bắt đầu thấy dữ liệu của hồ sơ khác:
//! email ở hồ sơ người mua tự tạo là tự gõ, ai cũng gõ được email của người khác rồi chờ nhân viên gộp. Vì vậy gộp một hồ sơ có tài khoản với một
//! hồ sơ không có thì người gộp phải nói rõ đã kiểm (`account_verified`).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::addresses::ADDRESSES_MAX;
use crate::entity::{Address, Customer, CustomerLabel, Merged, Note, status};
use crate::events::CustomerMerged;
use crate::groups::hold_group;
use crate::labels::hold_labels;
use crate::permissions::CUSTOMERS_MERGE;
use crate::scope;
use crate::service::{
    CustomerService, CustomerView, delete_rows, lock_for_write, not_found, save_profile, views,
};
use crate::text::{Profile, finish, next_version};

/// Trường lấy từ hồ sơ nguồn được dù đích đã có giá trị.
pub(crate) const TAKEN: [&str; 7] =
    ["name", "email", "phone", "birth_date", "gender", "locale", "group_id"];

#[derive(Debug, Clone)]
pub(crate) struct MergeInput {
    /// Hồ sơ sẽ mất.
    pub source: Uuid,
    /// Phiên bản hồ sơ nguồn mà người gộp đã xem; `None`: bất kỳ.
    pub source_version: Option<Timestamp>,
    /// Trường nào lấy giá trị của nguồn. Trường đích đang trống thì luôn lấy của nguồn.
    pub take: Vec<String>,
    /// Người gộp đã kiểm rằng chủ tài khoản chính là người ở hồ sơ kia.
    pub account_verified: bool,
}

impl CustomerService {
    pub(crate) async fn merge(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: Uuid,
        input: &MergeInput,
        expected: Option<Timestamp>,
    ) -> Result<CustomerView, Error> {
        let mut problems = Vec::new();
        if input.source == target {
            problems.push(FieldError::new("source_id", "same", "must be another customer"));
        }
        for (at, field) in input.take.iter().enumerate() {
            if !TAKEN.contains(&field.as_str()) {
                problems.push(FieldError::new(
                    format!("take[{at}]"),
                    "choice",
                    "must be `name`, `email`, `phone`, `birth_date`, `gender`, `locale` or `group_id`",
                ));
            }
        }
        finish(problems)?;
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            // Theo ID: hai người gộp A vào B và B vào A cùng lúc thì chờ nhau chứ không kẹt.
            let mut order = [target, input.source];
            order.sort_unstable();
            let mut rows = Vec::with_capacity(2);
            for id in order {
                let version = if id == target { expected } else { input.source_version };
                rows.push(
                    lock_for_write(&transaction, principal, &CUSTOMERS_MERGE, id, version).await?,
                );
            }
            let gone = rows.iter().position(|row| row.id == input.source);
            let source = rows.remove(gone.ok_or_else(|| not_found(input.source))?);
            let kept = rows.pop().ok_or_else(|| not_found(target))?;
            let merged = join(&transaction, tenant, &source, &kept, input).await?;
            let event = CustomerMerged {
                org_id: merged.org_id,
                customer_id: merged.id,
                merged_id: source.id,
            };
            self.record(&transaction, tenant, Actor::from(principal), merged.id, &event).await?;
            let mut shown = views(&transaction, vec![merged]).await?;
            transaction.commit().await?;
            shown.pop().ok_or_else(|| not_found(target))
        };
        tenant.db().write_with_retry(attempt).await
    }
}

/// Dồn `source` vào `target` (hai dòng đã khoá).
async fn join(
    transaction: &TenantTx,
    tenant: &TenantContext,
    source: &Customer,
    target: &Customer,
    input: &MergeInput,
) -> Result<Customer, Error> {
    match (source.user_id, target.user_id) {
        (Some(_), Some(_)) => {
            return Err(Error::conflict(
                "customers.both_have_accounts",
                "Both customers sign in with an account of their own, so they cannot be merged.",
            ));
        }
        (None, None) => {}
        _ if input.account_verified => {}
        _ => {
            return Err(Error::conflict(
                "customers.account_not_verified",
                "One of the two belongs to an account, which will then see the name, contacts and addresses of the other. Its \
                 email and phone were typed by that person and nobody checked them. Make sure it is the same person, then send \
                 `account_verified: true`.",
            ));
        }
    }
    let wanted = |field: &str| input.take.iter().any(|one| one == field);
    let (from, to) = (Profile::of(source), Profile::of(target));
    let profile = Profile {
        name: if wanted("name") { from.name } else { to.name },
        email: chosen(wanted("email"), from.email, to.email),
        phone: chosen(wanted("phone"), from.phone, to.phone),
        birth_date: chosen(wanted("birth_date"), from.birth_date, to.birth_date),
        gender: chosen(wanted("gender"), from.gender, to.gender),
        locale: chosen(wanted("locale"), from.locale, to.locale),
    };
    // Nhóm, nhãn của nguồn chỉ sang được khi chúng ở trên nút của đích, như lúc gán tay.
    let above = scope::chain(transaction, tenant, target.org_id).await?;
    let mut group_id = target.group_id;
    if let Some(theirs) = source.group_id
        && (group_id.is_none() || wanted("group_id"))
        && let Some(group) = hold_group(transaction, theirs).await?
        && above.contains(&group.org_id)
    {
        group_id = Some(group.id);
    }
    move_addresses(transaction, source.id, target.id).await?;
    move_labels(transaction, tenant, source.id, target.id, &above).await?;
    transaction
        .update::<Note>()
        .set(Note::CUSTOMER_ID, target.id)
        .filter(Note::CUSTOMER_ID.eq(source.id))
        .exec()
        .await?;
    // Hồ sơ từng gộp vào nguồn nay trỏ thẳng tới đích: tra một ID cũ luôn chỉ một bước.
    transaction
        .update::<Merged>()
        .set(Merged::CUSTOMER_ID, target.id)
        .filter(Merged::CUSTOMER_ID.eq(source.id))
        .exec()
        .await?;
    let trace = Merged {
        id: source.id,
        tenant_id: TenantKey::new(tenant.id()),
        customer_id: target.id,
        merged_at: Timestamp::now(),
    };
    transaction.insert(trace).exec().await?;
    // Xoá nguồn trước: tài khoản, email và số của nó phải được nhả thì đích mới nhận được.
    delete_rows(transaction, &[source.id]).await?;
    // Cửa hàng đã chặn một trong hai thì người này vẫn bị chặn: gộp không gỡ lệnh chặn nào.
    let blocked = [source, target].iter().any(|one| one.status == status::BLOCKED);
    let status = if blocked { status::BLOCKED } else { status::ACTIVE };
    let (saved, _) = save_profile(transaction, tenant, target, &profile, status.to_owned()).await?;
    let user_id = target.user_id.or(source.user_id);
    transaction
        .update::<Customer>()
        .set(Customer::USER_ID, user_id)
        .set(Customer::GROUP_ID, group_id)
        .filter(Customer::ID.eq(target.id))
        .exec()
        .await?;
    Ok(Customer { user_id, group_id, ..saved })
}

/// Giá trị giữ lại: của đích, trừ khi nó trống hay người gộp chọn của nguồn (mà nguồn có).
fn chosen<T>(take: bool, source: Option<T>, target: Option<T>) -> Option<T> {
    if take { source.or(target) } else { target.or(source) }
}

/// Chuyển sổ địa chỉ. Địa chỉ mặc định của đích giữ nguyên; của nguồn chỉ còn là mặc định khi đích chưa có.
async fn move_addresses(transaction: &TenantTx, source: Uuid, target: Uuid) -> Result<(), Error> {
    let both = transaction.find::<Address>().filter(Address::CUSTOMER_ID.is_in([source, target]));
    let rows = both.order_asc(Address::ID).all().await?;
    let (moving, own): (Vec<Address>, Vec<Address>) =
        rows.into_iter().partition(|row| row.customer_id == source);
    if !moving.is_empty() && moving.len() + own.len() > ADDRESSES_MAX {
        return Err(Error::conflict(
            "customers.too_many_addresses",
            "A customer has at most {max} addresses; delete one first.",
        )
        .with_param("max", ADDRESSES_MAX));
    }
    let shipping = own.iter().any(|row| row.default_shipping);
    let billing = own.iter().any(|row| row.default_billing);
    for row in moving {
        transaction
            .update::<Address>()
            .set(Address::CUSTOMER_ID, target)
            .set(Address::DEFAULT_SHIPPING, row.default_shipping && !shipping)
            .set(Address::DEFAULT_BILLING, row.default_billing && !billing)
            .set(Address::UPDATED_AT, next_version(row.updated_at))
            .filter(Address::ID.eq(row.id))
            .exec()
            .await?;
    }
    Ok(())
}

async fn move_labels(
    transaction: &TenantTx,
    tenant: &TenantContext,
    source: Uuid,
    target: Uuid,
    above: &[Uuid],
) -> Result<(), Error> {
    let theirs = transaction.find::<CustomerLabel>().filter(CustomerLabel::CUSTOMER_ID.eq(source));
    let theirs: Vec<Uuid> = theirs.all().await?.into_iter().map(|link| link.label_id).collect();
    let usable = hold_labels(transaction, theirs).await?.into_iter();
    let rows = usable.filter(|label| above.contains(&label.org_id)).map(|label| CustomerLabel {
        tenant_id: TenantKey::new(tenant.id()),
        customer_id: target,
        label_id: label.id,
    });
    let key = [
        CustomerLabel::TENANT_ID.key(),
        CustomerLabel::CUSTOMER_ID.key(),
        CustomerLabel::LABEL_ID.key(),
    ];
    transaction.insert_many(rows).on_conflict_do_nothing(key).exec().await?;
    Ok(())
}

/// Phiên bản sai định dạng hay `*` thì như `If-Match`.
pub(crate) fn source_version(raw: &str) -> Result<Option<Timestamp>, Error> {
    version::IfMatch::from_value(raw).required()
}
