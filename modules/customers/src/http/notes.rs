//! Ghi chú nội bộ về một khách.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, NoStore, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version_string;
use crate::entity::Note;
use crate::permissions::{NOTES_READ, NOTES_WRITE};
use crate::service::CustomerService;

pub(crate) fn routes(service: Arc<CustomerService>) -> Routes {
    routes![list_notes, create_note, update_note, delete_note].with_state(service)
}

/// An internal note about a customer. The customer never sees it here, but may ask to read what the shop keeps about them: write only
/// what you would show them.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CustomerNoteResponse {
    id: Uuid,
    #[schema(example = "Prefers delivery after 18:00.", extensions(("x-data-class" = json!("personal"))))]
    body: String,
    /// The account that wrote it; `null` once that account is deleted.
    author_id: Option<Uuid>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the note: the `ETag` of the REST responses, and the `version` MCP tools take.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Note> for CustomerNoteResponse {
    fn from(row: Note) -> Self {
        CustomerNoteResponse {
            id: row.id,
            body: row.body,
            author_id: row.author_id,
            created_at: row.created_at,
            updated_at: row.updated_at,
            version: version_string(row.updated_at),
        }
    }
}

/// The text of a note.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CustomerNoteRequest {
    /// 1 to 5000 characters. No identity papers, health, or card numbers.
    #[schema(example = "Prefers delivery after 18:00.")]
    body: String,
}

/// List the internal notes about a customer.
///
/// Requires `customers.notes.read` covering the customer (personal data; the read is logged).
#[endpoint(
    get,
    path = "/{id}/notes",
    permission = "customers.notes.read",
    params(("id" = Uuid, Path, description = "Id of the customer."), PageQuery),
    responses(
        (status = 200, description = "One page of notes, newest first.", body = Page<CustomerNoteResponse>),
        (status = 404, description = "No customer with this id in your scope; code `customers.customer_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_notes(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<NoStore<Page<CustomerNoteResponse>>, Error> {
    principal.may_attempt(&NOTES_READ)?;
    let page = PageRequest::try_from(query)?;
    let found = service.list_notes(&tenant, &principal, id, &page).await?;
    Ok(NoStore(found.map(CustomerNoteResponse::from)))
}

/// Write a note about a customer.
///
/// Requires `customers.notes.write` and `customers.notes.read` covering the customer.
#[endpoint(
    post,
    path = "/{id}/notes",
    permission = "customers.notes.write",
    params(("id" = Uuid, Path, description = "Id of the customer.")),
    request_body = CustomerNoteRequest,
    responses(
        (status = 201, description = "Written.", body = Data<CustomerNoteResponse>),
        (status = 403, description = "Missing permission `customers.notes.write` or `customers.notes.read` (`permission_denied`), it does not cover this customer (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No customer with this id in your scope; code `customers.customer_not_found`.", body = Problem),
        (status = 409, description = "There are already 500 notes; code `customers.too_many_notes`.", body = Problem),
        (status = 422, description = "The text is empty or too long; see `errors`.", body = Problem),
    )
)]
async fn create_note(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CustomerNoteRequest>,
) -> Result<Created<CustomerNoteResponse>, Error> {
    principal.may_attempt(&NOTES_WRITE)?;
    let note = service.create_note(&tenant, &principal, id, &input.body).await?;
    Ok(Created::new(format!("/customers/{id}/notes"), note.into()))
}

/// Change a note about a customer.
///
/// Requires `customers.notes.write` and `customers.notes.read` covering the customer.
#[endpoint(
    patch,
    path = "/{id}/notes/{note_id}",
    permission = "customers.notes.write",
    params(("id" = Uuid, Path, description = "Id of the customer."), ("note_id" = Uuid, Path, description = "Id of the note."), ("If-Match" = Option<String>, Header, description = "The `version` you read. When given, the change is made only if nobody changed the note since; otherwise `412`.")),
    request_body = CustomerNoteRequest,
    responses(
        (status = 200, description = "The note after the change.", body = Data<CustomerNoteResponse>, etag),
        (status = 403, description = "Missing permission `customers.notes.write` or `customers.notes.read` (`permission_denied`), it does not cover this customer (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No such customer in your scope (`customers.customer_not_found`), or no such note (`customers.note_not_found`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the note changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The text is empty or too long; see `errors`.", body = Problem),
    )
)]
async fn update_note(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, note_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<CustomerNoteRequest>,
) -> Result<Tagged<CustomerNoteResponse>, Error> {
    principal.may_attempt(&NOTES_WRITE)?;
    let expected = if_match.expected()?;
    let note = service.update_note(&tenant, &principal, id, note_id, &input.body, expected).await?;
    Ok(Tagged { version: note.updated_at, data: note.into() })
}

/// Delete a note about a customer.
///
/// Requires `customers.notes.write` and `customers.notes.read` covering the customer.
#[endpoint(
    delete,
    path = "/{id}/notes/{note_id}",
    permission = "customers.notes.write",
    params(("id" = Uuid, Path, description = "Id of the customer."), ("note_id" = Uuid, Path, description = "Id of the note."), ("If-Match" = Option<String>, Header, description = "The `version` you read. When given, the note is deleted only if nobody changed it since; otherwise `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 403, description = "Missing permission `customers.notes.write` or `customers.notes.read` (`permission_denied`), it does not cover this customer (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No such customer in your scope (`customers.customer_not_found`), or no such note (`customers.note_not_found`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the note changed since you read it; code `precondition_failed`.", body = Problem),
    )
)]
async fn delete_note(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, note_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&NOTES_WRITE)?;
    let expected = if_match.expected()?;
    service.delete_note(&tenant, &principal, id, note_id, expected).await?;
    Ok(NoContent)
}
