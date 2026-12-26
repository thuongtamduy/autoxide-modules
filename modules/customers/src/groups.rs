//! Nhóm khách: mỗi khách tối đa MỘT nhóm, và nhóm mang bảng giá (`catalog`) mà người trong nhóm được mua. Một nhóm chứ không nhiều: `catalog` mỗi lần hỏi
//! một bảng giá, khách ở hai nhóm hai bảng thì không ai biết giá nào đúng. Phân loại tự do thì dùng nhãn (`labels.rs`).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::search::normalize;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::entity::{Customer, Group};
use crate::events::{self, GroupChanged, GroupMembersChanged};
use crate::members::{MemberChanges, version_after};
use crate::permissions::{CUSTOMERS_READ, GROUPS_MANAGE};
use crate::scope;
use crate::service::CustomerService;
use crate::text::{self, finish, next_version};

const NAME_MAX: usize = 100;
const DESCRIPTION_MAX: usize = 1000;

/// Thứ gửi lên về một nhóm. Khi sửa: `None` là không đổi.
#[derive(Debug, Clone, Default)]
pub(crate) struct GroupChanges {
    pub name: Option<String>,
    pub description: Option<String>,
    /// `Some(None)`: bỏ bảng giá.
    pub price_list_id: Option<Option<Uuid>>,
}

/// Kết quả đưa khách vào / ra.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MemberOutcome {
    pub added: usize,
    pub removed: usize,
}

impl CustomerService {
    pub(crate) async fn create_group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        input: GroupChanges,
    ) -> Result<Group, Error> {
        let transaction = tenant.db().begin_write().await?;
        let org = match org {
            Some(org) => org,
            None => principal.default_unit(&transaction, &GROUPS_MANAGE).await?.as_uuid(),
        };
        principal.require_write_at(&transaction, &GROUPS_MANAGE, scope::target(org)).await?;
        let now = Timestamp::now();
        let blank = Group {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            name: String::new(),
            name_key: String::new(),
            description: String::new(),
            price_list_id: None,
            created_at: now,
            updated_at: now,
        };
        let group = applied(&blank, &input)?;
        let made = transaction.insert(group.clone()).exec().await;
        made.map_err(|error| name_taken(error, &group.name))?;
        self.record_group(&transaction, tenant, principal, &group, "created").await?;
        transaction.commit().await?;
        Ok(group)
    }

    /// Một trang nhóm, A → Z.
    pub(crate) async fn list_groups(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Group>, Error> {
        let scope = scope::within(principal, &CUSTOMERS_READ, Group::ORG_ID)?;
        let read = tenant.db().read();
        let find = read.find::<Group>().filter(scope);
        find.page_by(Group::NAME_KEY, |row| row.name_key.clone(), Group::ID, page).await
    }

    pub(crate) async fn get_group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Group, Error> {
        // Lệnh đưa khách vào nhóm cũng đọc qua đây.
        let read = tenant.db().read_latest();
        let found = read.find::<Group>().filter(Group::ID.eq(id)).one().await?;
        let group = found.ok_or_else(|| not_found(id))?;
        scope::read(principal, &read, &CUSTOMERS_READ, group.org_id, || not_found(id)).await?;
        Ok(group)
    }

    pub(crate) async fn update_group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: GroupChanges,
        expected: Option<Timestamp>,
    ) -> Result<Group, Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = lock_group(&transaction, principal, id, expected).await?;
        let mut after = applied(&before, &input)?;
        if after == before {
            return Ok(before);
        }
        after.updated_at = next_version(before.updated_at);
        let update = transaction
            .update::<Group>()
            .set(Group::NAME, after.name.clone())
            .set(Group::NAME_KEY, after.name_key.clone())
            .set(Group::DESCRIPTION, after.description.clone())
            .set(Group::PRICE_LIST_ID, after.price_list_id)
            .set(Group::UPDATED_AT, after.updated_at)
            .filter(Group::ID.eq(id));
        update.exec().await.map_err(|error| name_taken(error, &after.name))?;
        self.record_group(&transaction, tenant, principal, &after, "updated").await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá nhóm không còn ai. Còn người thì từ chối: xoá là đổi giá của họ mà không ai thấy.
    pub(crate) async fn delete_group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Dòng nhóm bị khoá: lệnh đưa khách vào nhóm và lệnh gộp (khoá chia sẻ trên nó) phải chờ, rồi thấy nhóm không còn.
        let group = lock_group(&transaction, principal, id, expected).await?;
        let members = transaction.find::<Customer>().filter(Customer::GROUP_ID.eq(Some(id)));
        let count = members.count().await?;
        if count > 0 {
            return Err(Error::conflict(
                "customers.group_in_use",
                "{count} customers are still in this group; take them out first.",
            )
            .with_param("count", count));
        }
        transaction.delete::<Group>().filter(Group::ID.eq(id)).exec().await?;
        self.record_group(&transaction, tenant, principal, &group, "deleted").await?;
        transaction.commit().await
    }

    /// Đưa khách vào nhóm (khách đang ở nhóm khác thì chuyển sang) và đưa ra.
    pub(crate) async fn change_group_members(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: &MemberChanges,
    ) -> Result<MemberOutcome, Error> {
        changes.check()?;
        let org = self.get_group(tenant, principal, id).await?.org_id;
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let customers = changes.lock(&transaction, tenant, principal, org).await?;
            let group = hold_group(&transaction, id).await?.ok_or_else(|| not_found(id))?;
            scope::write(principal, &transaction, &GROUPS_MANAGE, group.org_id, || not_found(id))
                .await?;
            let of = |ids: &[Uuid], inside: bool| -> Vec<Uuid> {
                let changed = customers
                    .values()
                    .filter(|one| ids.contains(&one.id) && (one.group_id == Some(id)) == inside);
                changed.map(|one| one.id).collect()
            };
            let (added, removed) = (of(&changes.add, false), of(&changes.remove, true));
            let now = version_after(customers.values());
            for (ids, to) in [(&added, Some(id)), (&removed, None)] {
                transaction
                    .update::<Customer>()
                    .set(Customer::GROUP_ID, to)
                    .set(Customer::UPDATED_AT, now)
                    .filter(Customer::ID.is_in(ids.iter().copied()))
                    .exec()
                    .await?;
            }
            let outcome = MemberOutcome { added: added.len(), removed: removed.len() };
            if outcome.added + outcome.removed > 0 {
                let event =
                    GroupMembersChanged { org_id: group.org_id, group_id: id, added, removed };
                let (actor, subject) = (Actor::from(principal), events::group_subject(id));
                self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            }
            transaction.commit().await?;
            Ok(outcome)
        };
        tenant.db().write_with_retry(attempt).await
    }

    async fn record_group(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        group: &Group,
        change: &str,
    ) -> Result<(), Error> {
        let event = GroupChanged {
            org_id: group.org_id,
            group_id: group.id,
            change: change.to_owned(),
            price_list_id: group.price_list_id,
        };
        let subject = events::group_subject(group.id);
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, &event).await
    }
}

/// Nhóm sau khi áp `input`, đã kiểm.
fn applied(group: &Group, input: &GroupChanges) -> Result<Group, Error> {
    let mut problems = Vec::new();
    let mut after = group.clone();
    if input.name.is_some() || group.name.is_empty() {
        let name = input.name.as_deref().unwrap_or_default();
        after.name = text::line("name", name, 1, NAME_MAX, &mut problems);
        after.name_key = normalize(&after.name);
    }
    if let Some(description) = &input.description {
        after.description =
            text::paragraphs("description", description, 0, DESCRIPTION_MAX, &mut problems);
    }
    if let Some(price_list) = input.price_list_id {
        after.price_list_id = price_list;
    }
    finish(problems)?;
    Ok(after)
}

async fn lock_group(
    transaction: &TenantTx,
    principal: &Principal,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<Group, Error> {
    let found = transaction.find::<Group>().filter(Group::ID.eq(id)).for_update().one().await?;
    let group = found.ok_or_else(|| not_found(id))?;
    scope::write(principal, transaction, &GROUPS_MANAGE, group.org_id, || not_found(id)).await?;
    if expected.is_some_and(|expected| expected != group.updated_at) {
        return Err(version::changed());
    }
    Ok(group)
}

/// Giữ nhóm `id` tới hết transaction: không ai xoá được nó trong lúc một khách đang vào. Gọi SAU khi khoá khách.
pub(crate) async fn hold_group(transaction: &TenantTx, id: Uuid) -> Result<Option<Group>, Error> {
    transaction.find::<Group>().filter(Group::ID.eq(id)).for_share().one().await
}

fn name_taken(error: Error, name: &str) -> Error {
    if !is_unique_violation(&error) {
        return error;
    }
    Error::conflict("customers.group_name_taken", "This unit already has a group named `{name}`.")
        .with_param("name", name)
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("customers.group_not_found", "There is no customer group `{id}`.")
        .with_param("id", id)
}
