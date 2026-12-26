//! Ghi chú nội bộ.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::IfMatch;
use serde::Deserialize;
use uuid::Uuid;

use super::{ItemVersionInput, OfCustomerInput};
use crate::http::notes::CustomerNoteResponse;
use crate::permissions::{NOTES_READ, NOTES_WRITE};
use crate::service::CustomerService;

/// A new note about a customer.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct CreateNoteInput {
    /// Id of the customer.
    customer_id: Uuid,
    /// 1 to 5000 characters. The customer may ask to read it: write only what you would show them.
    body: String,
}

/// The new text of a note.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct UpdateNoteInput {
    /// Id of the customer.
    customer_id: Uuid,
    /// Id of the note.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed the note since: `precondition_failed`.
    version: String,
    /// 1 to 5000 characters.
    body: String,
}

/// Đọc, viết, sửa, xoá ghi chú.
pub(super) fn all(service: &Arc<CustomerService>) -> Vec<Tool> {
    let list_notes = service.clone();
    let create_note = service.clone();
    let update_note = service.clone();
    let delete_note = service.clone();
    vec![
        Tool::new(
            "list_notes",
            "List the internal notes about a customer (personal data), newest first.",
            move |tenant: TenantContext, principal: Principal, input: OfCustomerInput| {
                let service = list_notes.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let found =
                        service.list_notes(&tenant, &principal, input.customer_id, &page).await?;
                    Ok::<Page<CustomerNoteResponse>, Error>(found.map(CustomerNoteResponse::from))
                }
            },
        )
        .idempotent()
        .requires(NOTES_READ),
        Tool::new(
            "create_note",
            "Write an internal note about a customer.",
            move |tenant: TenantContext, principal: Principal, input: CreateNoteInput| {
                let service = create_note.clone();
                async move {
                    let made = service
                        .create_note(&tenant, &principal, input.customer_id, &input.body)
                        .await?;
                    Ok::<_, Error>(CustomerNoteResponse::from(made))
                }
            },
        )
        .requires(NOTES_WRITE),
        Tool::new(
            "update_note",
            "Change an internal note about a customer. Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: UpdateNoteInput| {
                let service = update_note.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let (customer, id) = (input.customer_id, input.id);
                    let changed = service
                        .update_note(&tenant, &principal, customer, id, &input.body, expected)
                        .await?;
                    Ok::<_, Error>(CustomerNoteResponse::from(changed))
                }
            },
        )
        .idempotent()
        .requires(NOTES_WRITE),
        Tool::new(
            "delete_note",
            "Delete an internal note about a customer.",
            move |tenant: TenantContext, principal: Principal, input: ItemVersionInput| {
                let service = delete_note.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let (customer, id) = (input.customer_id, input.id);
                    service.delete_note(&tenant, &principal, customer, id, expected).await?;
                    Ok::<_, Error>(Deleted::new(id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(NOTES_WRITE),
    ]
}
