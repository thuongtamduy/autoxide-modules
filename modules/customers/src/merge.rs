//! Gộp hai hồ sơ của cùng một người: hồ sơ ĐÍCH ở lại, hồ sơ NGUỒN mất, ID của nó còn tra ra đích (`customers_merged`).
//!
//! Không gỡ lại được, nên hai bên đều phải đúng phiên bản người gộp đã xem. Và là chỗ duy nhất một tài khoản có thể bắt đầu thấy dữ liệu của hồ sơ khác:
//! email ở hồ sơ người mua tự tạo là tự gõ, ai cũng gõ được email của người khác rồi chờ nhân viên gộp. Vì vậy gộp một hồ sơ có tài khoản với một
//! hồ sơ không có thì người gộp phải nói rõ đã kiểm (`account_verified`).

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::addresses::ADDRESSES_MAX;
use crate::contacts::{self, SelfTyped};
use crate::entity::{Address, Customer, CustomerLabel, Merged, Note, status};
use crate::events::CustomerMerged;
use crate::groups::{self, hold_group};
use crate::labels::{LABELS_MAX, hold_labels, too_many_labels};
use crate::loyalty::joining::follow_birth_date;
use crate::notes::{NOTES_MAX, too_many_notes};
use crate::permissions::{CUSTOMERS_MERGE, GROUPS_MANAGE};
use crate::scope;
use crate::service::{
    CustomerService, CustomerView, by_person, delete_rows, lock_for_write, not_found, save_profile,
    views,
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
        for id in [target, input.source] {
            self.open(tenant, principal, id).await?;
        }
        // Số giấy tờ tuỳ thân của hội viên phải mã hoá lại. Đọc khoá trước transaction: lần đầu nó có thể ghi database bằng kết nối riêng.
        let sealer = &self.secrets.sealer().await?;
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
            // Trước khi hồ sơ nguồn bị xoá: điểm, hạng, đơn của nó theo sang.
            let actor = Actor::from(principal);
            self.merge_members(&transaction, tenant, &actor, source.id, &kept, sealer).await?;
            let merged = join(&transaction, tenant, principal, &source, &kept, input).await?;
            let chose = input.take.iter().any(|field| field == "birth_date");
            let sure = chose && source.birth_date.is_some() && by_person(principal);
            follow_birth_date(&transaction, merged.id, merged.birth_date, sure).await?;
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
    principal: &Principal,
    source: &Customer,
    target: &Customer,
    input: &MergeInput,
) -> Result<Customer, Error> {
    let doubted = contacts::doubted(transaction, &[source.clone(), target.clone()]).await?;
    let typed = contacts::unchecked(transaction, &[source.clone(), target.clone()]).await?;
    match (source.user_id, target.user_id) {
        (Some(_), Some(_)) => {
            return Err(Error::conflict(
                "customers.both_have_accounts",
                "Both customers sign in with an account of their own, so they cannot be merged. When one of the accounts is not used \
                 here any more (the person made a new one, or it stayed with another tenant after a split), detach it from its \
                 customer first.",
            ));
        }
        _ if input.account_verified => {}
        (None, None) if !typed.values().any(|typed| typed.any()) => {}
        _ => {
            return Err(Error::conflict(
                "customers.account_not_verified",
                "One of the two belongs to an account, which will then see the name, contacts and addresses of the other, or belonged \
                 to one that was detached. Its email and phone were typed by that person, or written by an AI agent or another \
                 system, and nobody checked them. Make sure it is the same person, then send `account_verified: true`.",
            ));
        }
    }
    let wanted = |field: &str| input.take.iter().any(|one| one == field);
    let (from, to) = (Profile::of(source), Profile::of(target));
    let profile = Profile {
        name: if wanted("name") { from.name } else { to.name },
        email: chosen(wanted("email"), from.email, to.email),
        phone: chosen(wanted("phone"), from.phone, to.phone),
        // Hai ngày sinh khác nhau thì tin ngày nói người này nhỏ tuổi hơn, trừ khi người gộp chọn: chọn nhầm chiều kia là bán, khuyến mại bia cho người chưa đủ tuổi.
        birth_date: match wanted("birth_date") {
            true => from.birth_date.or(to.birth_date),
            false => from.birth_date.max(to.birth_date),
        },
        gender: chosen(wanted("gender"), from.gender, to.gender),
        locale: chosen(wanted("locale"), from.locale, to.locale),
    };
    let above = scope::chain(transaction, tenant, target.org_id).await?;
    let group_id = chosen(wanted("group_id"), source.group_id, target.group_id);
    if source.group_id != target.group_id {
        may_regroup(transaction, principal, source, target).await?;
        if let Some(id) = group_id.filter(|id| target.group_id != Some(*id)) {
            let group = hold_group(transaction, id).await?;
            if group.is_none_or(|group| !above.contains(&group.org_id)) {
                return Err(out_of_reach());
            }
        }
    }
    move_addresses(transaction, source.id, target.id).await?;
    move_labels(transaction, tenant, source.id, target.id, &above).await?;
    let notes = transaction.find::<Note>();
    let notes = notes.filter(Note::CUSTOMER_ID.is_in([source.id, target.id])).count().await?;
    if usize::try_from(notes).unwrap_or(usize::MAX) > NOTES_MAX {
        return Err(too_many_notes());
    }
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
    let (typed, machine) = vouched([source, target], &doubted, &profile);
    // Xoá nguồn trước: tài khoản, email và số của nó phải được nhả thì đích mới nhận được.
    delete_rows(transaction, &[source.id]).await?;
    // Đích cũng nhả rồi giữ lại: giữ sẵn thì dấu "đã kiểm" không bao giờ quay lại thành "chưa kiểm".
    contacts::release(transaction, target.id).await?;
    // Cửa hàng đã chặn một trong hai thì người này vẫn bị chặn: gộp không gỡ lệnh chặn nào.
    let blocked = [source, target].iter().any(|one| one.status == status::BLOCKED);
    let status = if blocked { status::BLOCKED } else { status::ACTIVE };
    let (saved, _) =
        save_profile(transaction, tenant, target, &profile, status.to_owned(), typed, machine)
            .await?;
    let user_id = target.user_id.or(source.user_id);
    let alone = user_id.is_none();
    let had_account = [source, target].iter().any(|one| one.of_account());
    let (email_unchecked, phone_unchecked) = (alone && typed.email, alone && typed.phone);
    // Tài khoản vừa sang hồ sơ khác: phiên bản nó từng đọc không được khớp với hồ sơ này.
    let seen = [source, target].iter().map(|one| next_version(one.profile_updated_at)).max();
    let seen = seen.unwrap_or(saved.profile_updated_at).max(saved.profile_updated_at);
    transaction
        .update::<Customer>()
        .set(Customer::USER_ID, user_id)
        .set(Customer::GROUP_ID, group_id)
        .set(Customer::PROFILE_UPDATED_AT, seen)
        .set(Customer::EMAIL_UNCHECKED, email_unchecked)
        .set(Customer::PHONE_UNCHECKED, phone_unchecked)
        .set(Customer::HAD_ACCOUNT, had_account)
        .filter(Customer::ID.eq(target.id))
        .exec()
        .await?;
    Ok(Customer {
        user_id,
        group_id,
        profile_updated_at: seen,
        email_unchecked,
        phone_unchecked,
        had_account,
        ..saved
    })
}

/// Email, số nào của hồ sơ sau khi gộp (chưa ai kiểm, chỉ do máy ghi). Đã kiểm khi một trong hai bên có đúng giá trị đó mà NGƯỜI đã ghi hay kiểm. Người gộp chỉ nói hai hồ sơ là một
/// người, không nói email người đó từng gõ là của họ; coi như đã kiểm thì người có email thật đọc và xoá được cả hồ sơ này. AI agent chép email của một tài khoản vào hồ sơ mới rồi hai
/// hồ sơ được gộp cũng vậy: chưa người nào nhìn email đó.
fn vouched(
    [source, target]: [&Customer; 2],
    doubted: &HashMap<Uuid, SelfTyped>,
    profile: &Profile,
) -> (SelfTyped, SelfTyped) {
    let both = [source, target];
    // Một bên là, hay từng là, của một tài khoản.
    let account = both.iter().any(|one| one.of_account());
    let typed = |one: &Customer| doubted.get(&one.id).copied().unwrap_or(SelfTyped::YES);
    // (giá trị của hồ sơ, chưa ai kiểm, do máy ghi), theo từng bên.
    let judge = |value: &Option<String>, sides: [(&Option<String>, bool, bool); 2]| {
        if value.is_none() {
            return (sides.iter().any(|(_, typed, _)| *typed), false);
        }
        let known = sides.iter().filter(|(own, typed, _)| *own == value && !typed);
        let (mut person, mut machine) = (false, false);
        for (_, _, by_machine) in known {
            person |= !by_machine;
            machine |= by_machine;
        }
        let checked = person || (machine && !account);
        (!checked, checked && !person)
    };
    let email = both.map(|one| (&one.email, typed(one).email, one.email_by_machine));
    let phone = both.map(|one| (&one.phone, typed(one).phone, one.phone_by_machine));
    let (email, phone) = (judge(&profile.email, email), judge(&profile.phone, phone));
    (SelfTyped { email: email.0, phone: phone.0 }, SelfTyped { email: email.1, phone: phone.1 })
}

/// Các hồ sơ từng gộp vào mỗi hồ sơ trong `ids`. Đọc trước khi xoá hồ sơ: dấu gộp mất cùng nó.
pub(crate) async fn merged_into(
    transaction: &TenantTx,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Uuid>>, Error> {
    let find = transaction.find::<Merged>();
    let find = find.filter(Merged::CUSTOMER_ID.is_in(ids.iter().copied()));
    let mut merged: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for row in find.order_asc(Merged::ID).all().await? {
        merged.entry(row.customer_id).or_default().push(row.id);
    }
    Ok(merged)
}

/// Hai hồ sơ khác nhóm thì gộp là đổi nhóm, tức đổi giá, của một trong hai, dù gộp chiều nào: đòi đúng quyền như lúc đưa khách vào, ra khỏi nhóm.
async fn may_regroup(
    transaction: &TenantTx,
    principal: &Principal,
    source: &Customer,
    target: &Customer,
) -> Result<(), Error> {
    for customer in [source, target] {
        let hidden = || not_found(customer.id);
        scope::write(principal, transaction, &GROUPS_MANAGE, customer.org_id, hidden).await?;
        let Some(id) = customer.group_id else { continue };
        let Some(group) = hold_group(transaction, id).await? else { continue };
        let hidden = || groups::not_found(id);
        scope::write(principal, transaction, &GROUPS_MANAGE, group.org_id, hidden).await?;
    }
    Ok(())
}

/// Nhóm hay nhãn chỉ gắn được cho khách ở nút của nó hay nút dưới. Bỏ nó đi mà không nói thì mất dữ liệu của cửa hàng, nên từ chối.
fn out_of_reach() -> Error {
    Error::conflict(
        "customers.marks_out_of_reach",
        "The other customer has a group or a label of a unit that is not above the unit of the customer that stays. Merge the \
         other way round, or take the group and labels off first.",
    )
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
    let labels = hold_labels(transaction, theirs).await?;
    if labels.iter().any(|label| !above.contains(&label.org_id)) {
        return Err(out_of_reach());
    }
    let rows = labels.iter().map(|label| CustomerLabel {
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
    let all = transaction.find::<CustomerLabel>().filter(CustomerLabel::CUSTOMER_ID.eq(target));
    if usize::try_from(all.count().await?).unwrap_or(usize::MAX) > LABELS_MAX {
        return Err(too_many_labels(target));
    }
    Ok(())
}

/// Phiên bản sai định dạng hay `*` thì như `If-Match`.
pub(crate) fn source_version(raw: &str) -> Result<Option<Timestamp>, Error> {
    version::IfMatch::from_value(raw).required()
}
