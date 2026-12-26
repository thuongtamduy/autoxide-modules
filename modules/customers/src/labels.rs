//! Nhãn nhân viên gắn cho khách, bao nhiêu cũng được (`VIP`, `mua sỉ`, `hay trả hàng`): để lọc và cho khuyến mại sau này. Không quyết giá.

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

use crate::entity::{Customer, CustomerLabel, Label};
use crate::events::{self, LabelChanged, LabelMembersChanged};
use crate::groups::MemberOutcome;
use crate::members::{MemberChanges, version_after};
use crate::permissions::{CUSTOMERS_READ, GROUPS_MANAGE};
use crate::scope;
use crate::service::CustomerService;
use crate::text::{self, finish, next_version};

const NAME_MAX: usize = 50;
/// Số nhãn tối đa trên một khách: danh sách khách kèm nhãn của từng người.
pub(crate) const LABELS_MAX: usize = 50;

// Test chạy với lô nhỏ, để phần nhiều lô được chạy thật.
const BATCH: u64 = if cfg!(test) { 2 } else { 500 };

fn checked_name(name: &str) -> Result<(String, String), Error> {
    let mut problems = Vec::new();
    let name = text::line("name", name, 1, NAME_MAX, &mut problems);
    finish(problems)?;
    let key = normalize(&name);
    Ok((name, key))
}

impl CustomerService {
    pub(crate) async fn create_label(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        name: &str,
    ) -> Result<Label, Error> {
        let (name, name_key) = checked_name(name)?;
        let transaction = tenant.db().begin_write().await?;
        let org = match org {
            Some(org) => org,
            None => principal.default_unit(&transaction, &GROUPS_MANAGE).await?.as_uuid(),
        };
        principal.require_write_at(&transaction, &GROUPS_MANAGE, scope::target(org)).await?;
        let now = Timestamp::now();
        let label = Label {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            name,
            name_key,
            created_at: now,
            updated_at: now,
        };
        let made = transaction.insert(label.clone()).exec().await;
        made.map_err(|error| name_taken(error, &label.name))?;
        self.record_label(&transaction, tenant, principal, &label, "created").await?;
        transaction.commit().await?;
        Ok(label)
    }

    /// Một trang nhãn, A → Z.
    pub(crate) async fn list_labels(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Label>, Error> {
        let scope = scope::within(principal, &CUSTOMERS_READ, Label::ORG_ID)?;
        let read = tenant.db().read();
        let find = read.find::<Label>().filter(scope);
        find.page_by(Label::NAME_KEY, |row| row.name_key.clone(), Label::ID, page).await
    }

    pub(crate) async fn get_label(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Label, Error> {
        // Lệnh gắn nhãn cũng đọc qua đây.
        let read = tenant.db().read_latest();
        let found = read.find::<Label>().filter(Label::ID.eq(id)).one().await?;
        let label = found.ok_or_else(|| not_found(id))?;
        scope::read(principal, &read, &CUSTOMERS_READ, label.org_id, || not_found(id)).await?;
        Ok(label)
    }

    pub(crate) async fn rename_label(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        name: &str,
        expected: Option<Timestamp>,
    ) -> Result<Label, Error> {
        let (name, name_key) = checked_name(name)?;
        let transaction = tenant.db().begin_write().await?;
        let before = lock_label(&transaction, principal, id, expected).await?;
        if before.name == name {
            return Ok(before);
        }
        let updated_at = next_version(before.updated_at);
        let after = Label { name, name_key, updated_at, ..before };
        let update = transaction
            .update::<Label>()
            .set(Label::NAME, after.name.clone())
            .set(Label::NAME_KEY, after.name_key.clone())
            .set(Label::UPDATED_AT, after.updated_at)
            .filter(Label::ID.eq(id));
        update.exec().await.map_err(|error| name_taken(error, &after.name))?;
        self.record_label(&transaction, tenant, principal, &after, "updated").await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá nhãn, gỡ nó khỏi mọi khách. Gỡ từng lô, mỗi lô một transaction ngắn khoá đúng các khách của lô (nhãn nằm trong câu trả lời của khách nên phiên
    /// bản của khách đổi theo). Đứt giữa chừng thì nhãn còn đó, xoá lại là xong.
    pub(crate) async fn delete_label(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        lock_label(&transaction, principal, id, expected).await?;
        transaction.rollback().await?;
        loop {
            let attempt = || self.take_off_batch(tenant, principal, id);
            while tenant.db().write_with_retry(attempt).await? {}
            let transaction = tenant.db().begin_write().await?;
            // Như xoá nhóm: ai đang gắn nhãn này thì phải chờ, rồi thấy nhãn không còn.
            // Kiểm lại phiên bản: trong lúc gỡ từng lô có thể ai đó đã đổi tên nó.
            let label = lock_label(&transaction, principal, id, expected).await?;
            let links = transaction.find::<CustomerLabel>().filter(CustomerLabel::LABEL_ID.eq(id));
            if links.count().await? > 0 {
                // Vừa có người gắn thêm.
                transaction.rollback().await?;
                continue;
            }
            transaction.delete::<Label>().filter(Label::ID.eq(id)).exec().await?;
            self.record_label(&transaction, tenant, principal, &label, "deleted").await?;
            return transaction.commit().await;
        }
    }

    /// Gỡ nhãn `id` khỏi một lô khách; `false`: không còn ai mang nó.
    async fn take_off_batch(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let marked = transaction.find::<CustomerLabel>().filter(CustomerLabel::LABEL_ID.eq(id));
        let marked = marked.order_asc(CustomerLabel::CUSTOMER_ID).limit(BATCH);
        let marked: Vec<Uuid> =
            marked.all().await?.into_iter().map(|link| link.customer_id).collect();
        if marked.is_empty() {
            return Ok(false);
        }
        let customers =
            transaction.find::<Customer>().filter(Customer::ID.is_in(marked.iter().copied()));
        let customers = customers.for_update().order_asc(Customer::ID).all().await?;
        let label = hold_labels(&transaction, vec![id]).await?.pop();
        let label = label.ok_or_else(|| not_found(id))?;
        let hidden = || not_found(id);
        scope::write(principal, &transaction, &GROUPS_MANAGE, label.org_id, hidden).await?;
        // Đọc lại sau khi khoá: ai vừa được gỡ nhãn, hay vừa bị xoá, thì không phải việc của lô này.
        let links = transaction.find::<CustomerLabel>().filter(CustomerLabel::LABEL_ID.eq(id));
        let links =
            links.filter(CustomerLabel::CUSTOMER_ID.is_in(customers.iter().map(|one| one.id)));
        let removed: Vec<Uuid> =
            links.all().await?.into_iter().map(|link| link.customer_id).collect();
        transaction
            .delete::<CustomerLabel>()
            .filter(CustomerLabel::LABEL_ID.eq(id))
            // Cả lô, không chỉ `removed`: dòng không còn khách nào (nếu có) mà để lại thì lệnh này lặp mãi.
            .filter(CustomerLabel::CUSTOMER_ID.is_in(marked))
            .exec()
            .await?;
        transaction
            .update::<Customer>()
            .set(Customer::UPDATED_AT, version_after(customers.iter()))
            .filter(Customer::ID.is_in(removed.iter().copied()))
            .exec()
            .await?;
        if !removed.is_empty() {
            let event = LabelMembersChanged {
                org_id: label.org_id,
                label_id: id,
                added: Vec::new(),
                removed,
            };
            let (actor, subject) = (Actor::from(principal), events::label_subject(id));
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        }
        transaction.commit().await?;
        Ok(true)
    }

    pub(crate) async fn change_label_members(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: &MemberChanges,
    ) -> Result<MemberOutcome, Error> {
        changes.check()?;
        let org = self.get_label(tenant, principal, id).await?.org_id;
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let customers = changes.lock(&transaction, tenant, principal, org).await?;
            let label = hold_labels(&transaction, vec![id]).await?.pop();
            let label = label.ok_or_else(|| not_found(id))?;
            scope::write(principal, &transaction, &GROUPS_MANAGE, label.org_id, || not_found(id))
                .await?;
            let ids = customers.keys().copied();
            let links = transaction
                .find::<CustomerLabel>()
                .filter(CustomerLabel::CUSTOMER_ID.is_in(ids))
                .all()
                .await?;
            let carries = |customer: &Uuid| {
                links.iter().any(|link| link.customer_id == *customer && link.label_id == id)
            };
            let of = |ids: &[Uuid], marked: bool| -> Vec<Uuid> {
                let wanted: std::collections::BTreeSet<Uuid> = ids.iter().copied().collect();
                wanted.into_iter().filter(|customer| carries(customer) == marked).collect()
            };
            let (added, removed) = (of(&changes.add, false), of(&changes.remove, true));
            if let Some(full) = added.iter().find(|customer| {
                links.iter().filter(|link| link.customer_id == **customer).count() >= LABELS_MAX
            }) {
                return Err(too_many_labels(*full));
            }
            let rows = added.iter().map(|customer| CustomerLabel {
                tenant_id: TenantKey::new(tenant.id()),
                customer_id: *customer,
                label_id: id,
            });
            transaction.insert_many(rows).exec().await?;
            transaction
                .delete::<CustomerLabel>()
                .filter(CustomerLabel::LABEL_ID.eq(id))
                .filter(CustomerLabel::CUSTOMER_ID.is_in(removed.iter().copied()))
                .exec()
                .await?;
            // Nhãn nằm trong câu trả lời của khách nên phiên bản của khách đổi theo.
            transaction
                .update::<Customer>()
                .set(Customer::UPDATED_AT, version_after(customers.values()))
                .filter(Customer::ID.is_in(added.iter().chain(&removed).copied()))
                .exec()
                .await?;
            let outcome = MemberOutcome { added: added.len(), removed: removed.len() };
            if outcome.added + outcome.removed > 0 {
                let event =
                    LabelMembersChanged { org_id: label.org_id, label_id: id, added, removed };
                let (actor, subject) = (Actor::from(principal), events::label_subject(id));
                self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            }
            transaction.commit().await?;
            Ok(outcome)
        };
        tenant.db().write_with_retry(attempt).await
    }

    async fn record_label(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        label: &Label,
        change: &str,
    ) -> Result<(), Error> {
        let event =
            LabelChanged { org_id: label.org_id, label_id: label.id, change: change.to_owned() };
        let subject = events::label_subject(label.id);
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, &event).await
    }
}

async fn lock_label(
    transaction: &TenantTx,
    principal: &Principal,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<Label, Error> {
    let found = transaction.find::<Label>().filter(Label::ID.eq(id)).for_update().one().await?;
    let label = found.ok_or_else(|| not_found(id))?;
    scope::write(principal, transaction, &GROUPS_MANAGE, label.org_id, || not_found(id)).await?;
    if expected.is_some_and(|expected| expected != label.updated_at) {
        return Err(version::changed());
    }
    Ok(label)
}

/// Giữ các nhãn `ids` tới hết transaction (khoá chia sẻ, theo ID); nhãn vừa bị xoá thì không có trong kết quả. Gọi SAU khi khoá khách.
pub(crate) async fn hold_labels(
    transaction: &TenantTx,
    ids: Vec<Uuid>,
) -> Result<Vec<Label>, Error> {
    let found = transaction.find::<Label>().filter(Label::ID.is_in(ids)).for_share();
    found.order_asc(Label::ID).all().await
}

pub(crate) fn too_many_labels(customer: Uuid) -> Error {
    Error::conflict(
        "customers.too_many_labels",
        "The customer `{id}` would have more than {max} labels, the most a customer can have.",
    )
    .with_param("id", customer)
    .with_param("max", LABELS_MAX)
}

fn name_taken(error: Error, name: &str) -> Error {
    if !is_unique_violation(&error) {
        return error;
    }
    Error::conflict("customers.label_name_taken", "This unit already has a label named `{name}`.")
        .with_param("name", name)
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("customers.label_not_found", "There is no customer label `{id}`.")
        .with_param("id", id)
}
