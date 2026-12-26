//! Ghi chú nội bộ của nhân viên về một khách. Chỉ người có `customers.notes.read` xem được; người mua không có đường nào thấy (`own.rs`), và bản xuất dữ
//! liệu của tài khoản chỉ nói có bao nhiêu ghi chú (`people.rs`).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::entity::{Customer, Note};
use crate::events::NoteChanged;
use crate::permissions::{NOTES_READ, NOTES_WRITE};
use crate::service::{CustomerService, lock_for_write, readable};
use crate::text::{self, finish, next_version};

const BODY_MAX: usize = 5000;
/// Số ghi chú tối đa về một khách.
pub(crate) const NOTES_MAX: usize = 500;

fn checked(body: &str) -> Result<String, Error> {
    let mut problems = Vec::new();
    let body = text::paragraphs("body", body, 1, BODY_MAX, &mut problems);
    finish(problems)?;
    Ok(body)
}

impl CustomerService {
    pub(crate) async fn list_notes(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        customer: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Note>, Error> {
        let read = tenant.db().read();
        readable(&read, principal, &NOTES_READ, customer).await?;
        let about = read.find::<Note>().filter(Note::CUSTOMER_ID.eq(customer));
        let found = about.page(Note::ID, page).await?;
        let ids: Vec<Uuid> = found.data.iter().map(|note| note.id).collect();
        self.note_read(tenant, principal, "customers.note", &ids, &["body"]).await?;
        Ok(found)
    }

    pub(crate) async fn create_note(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        customer: Uuid,
        body: &str,
    ) -> Result<Note, Error> {
        let body = checked(body)?;
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let customer = lock_noted(&transaction, principal, customer).await?;
            let about = transaction.find::<Note>().filter(Note::CUSTOMER_ID.eq(customer.id));
            if usize::try_from(about.count().await?).unwrap_or(usize::MAX) >= NOTES_MAX {
                return Err(too_many_notes());
            }
            let now = Timestamp::now();
            let note = Note {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                customer_id: customer.id,
                body: body.clone(),
                author_id: Some(principal.user_id()),
                created_at: now,
                updated_at: now,
            };
            transaction.insert(note.clone()).exec().await?;
            self.record_note(&transaction, tenant, principal, &customer, note.id, "created")
                .await?;
            transaction.commit().await?;
            Ok(note)
        };
        tenant.db().write_with_retry(attempt).await
    }

    pub(crate) async fn update_note(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        customer: Uuid,
        id: Uuid,
        body: &str,
        expected: Option<Timestamp>,
    ) -> Result<Note, Error> {
        let body = checked(body)?;
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let customer = lock_noted(&transaction, principal, customer).await?;
            let before = locked(&transaction, &customer, id, expected).await?;
            if before.body == body {
                return Ok(before);
            }
            let updated_at = next_version(before.updated_at);
            transaction
                .update::<Note>()
                .set(Note::BODY, body.clone())
                .set(Note::UPDATED_AT, updated_at)
                .filter(Note::ID.eq(id))
                .exec()
                .await?;
            self.record_note(&transaction, tenant, principal, &customer, id, "updated").await?;
            transaction.commit().await?;
            Ok(Note { body: body.clone(), updated_at, ..before })
        };
        tenant.db().write_with_retry(attempt).await
    }

    pub(crate) async fn delete_note(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        customer: Uuid,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let customer = lock_noted(&transaction, principal, customer).await?;
            locked(&transaction, &customer, id, expected).await?;
            transaction.delete::<Note>().filter(Note::ID.eq(id)).exec().await?;
            self.record_note(&transaction, tenant, principal, &customer, id, "deleted").await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }

    async fn record_note(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        customer: &Customer,
        note: Uuid,
        change: &str,
    ) -> Result<(), Error> {
        let event = NoteChanged {
            org_id: customer.org_id,
            customer_id: customer.id,
            note_id: note,
            change: change.to_owned(),
        };
        self.record(transaction, tenant, Actor::from(principal), customer.id, &event).await
    }
}

pub(crate) fn too_many_notes() -> Error {
    Error::conflict(
        "customers.too_many_notes",
        "There can be at most {max} notes about a customer; delete some first.",
    )
    .with_param("max", NOTES_MAX)
}

/// Khoá khách để ghi ghi chú: đòi cả quyền đọc lẫn quyền ghi ghi chú, vì câu trả lời mang chữ của ghi chú.
async fn lock_noted(
    transaction: &TenantTx,
    principal: &Principal,
    customer: Uuid,
) -> Result<Customer, Error> {
    let locked = lock_for_write(transaction, principal, &NOTES_WRITE, customer, None).await?;
    readable(transaction, principal, &NOTES_READ, customer).await?;
    Ok(locked)
}

async fn locked(
    transaction: &TenantTx,
    customer: &Customer,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<Note, Error> {
    let about = transaction.find::<Note>().filter(Note::CUSTOMER_ID.eq(customer.id));
    let found = about.filter(Note::ID.eq(id)).for_update().one().await?;
    let note = found.ok_or_else(|| {
        Error::not_found("customers.note_not_found", "There is no note `{id}` about this customer.")
            .with_param("id", id)
    })?;
    if expected.is_some_and(|expected| expected != note.updated_at) {
        return Err(version::changed());
    }
    Ok(note)
}
