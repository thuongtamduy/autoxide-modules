//! Endpoint của giấy tờ, chỉ cho người quản trị có quyền riêng. Dòng `///` vào tài liệu OpenAPI (tiếng Anh).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Download, NoContent, NoStore, Params, Path, Query, Routes, Schema, State, ValidJson, Validate,
    endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::service::{
    DocumentEdits, DocumentFilter, DocumentFull, DocumentService, NewDocument, file_missing,
};
use crate::categories_http::version;
use crate::permissions::{CATALOG_DOCUMENTS_READ, CATALOG_DOCUMENTS_WRITE};
use crate::products_dto::patch;
use crate::products_edit::Patch;

pub(super) fn routes(service: Arc<DocumentService>) -> Routes {
    routes![
        list_documents,
        create_document,
        get_document,
        update_document,
        delete_document,
        confirm_document,
        withdraw_document,
        download_document_file
    ]
    .with_state(service)
}

/// A document of products (a certificate, a published notice) or of the business (a licence).
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DocumentResponse {
    id: Uuid,
    /// Unit of the organization tree it belongs to.
    org_id: Uuid,
    /// Code of its kind: of the law pack (`GET /rules/law`), or your own.
    kind: String,
    number: String,
    /// Who issued it.
    issuer: String,
    /// Whom it was issued to: the business, or the person who practises. Empty: not stated.
    holder: String,
    issued_on: Option<Date>,
    /// Last day it is valid (Vietnam time); `null`: it states none.
    expires_on: Option<Date>,
    /// It covers every product of the unit and of the units below.
    whole_unit: bool,
    /// The products it covers.
    product_ids: Vec<Uuid>,
    /// A private file of `files`; download it with `GET /documents/{id}/file`.
    file_id: Option<Uuid>,
    /// For staff only.
    note: String,
    /// When a person confirmed it against the original; `null`: nobody has, so it does not count yet.
    confirmed_at: Option<Timestamp>,
    /// It stopped counting on this day.
    withdrawn_on: Option<Date>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the document (changes with every edit): the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<DocumentFull> for DocumentResponse {
    fn from(full: DocumentFull) -> Self {
        let row = full.row;
        DocumentResponse {
            id: row.id,
            org_id: row.org_id,
            kind: row.kind,
            number: row.number,
            issuer: row.issuer,
            holder: row.holder,
            issued_on: row.issued_on,
            expires_on: row.expires_on,
            whole_unit: row.whole_unit,
            product_ids: full.product_ids,
            file_id: row.file_id,
            note: row.note,
            confirmed_at: row.confirmed_at,
            withdrawn_on: row.withdrawn_on,
            created_at: row.created_at,
            updated_at: row.updated_at,
            version: version(row.updated_at),
        }
    }
}

fn tagged(full: DocumentFull) -> Tagged<DocumentResponse> {
    Tagged { version: full.row.updated_at, data: full.into() }
}

/// A new document.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateDocumentRequest {
    /// Code of a kind of the law pack, or your own: lower-case letters a-z and digits joined by `-`, at most 60 characters. It never
    /// changes.
    kind: String,
    /// At most 100 characters.
    #[schema(example = "123/2026/GCN")]
    number: String,
    /// Who issued it, at most 200 characters.
    #[schema(example = "Sở Y tế")]
    issuer: String,
    /// Whom it was issued to, at most 200 characters; required for the kinds the law has shops publish with a name (a pharmacy
    /// certificate: the name AND address of the business). Buyers see it with the
    /// number, so name a person only when the law asks for it.
    #[serde(default)]
    holder: String,
    /// Required for the kinds whose issue date the law has shops publish.
    issued_on: Option<Date>,
    /// Last day it is valid. Omitted: it states none.
    expires_on: Option<Date>,
    /// `true`: a licence of the business that covers every product of the unit and of the units below. It never changes.
    #[serde(default)]
    whole_unit: bool,
    /// The products it covers, at most 500, of the unit or of the units below.
    #[serde(default)]
    product_ids: Vec<Uuid>,
    /// A PDF, PNG, JPEG or WebP file of `files` you may see, at most 20 MiB, that is not public.
    file_id: Option<Uuid>,
    /// For staff only, at most 1000 characters.
    #[serde(default)]
    note: String,
    /// Unit of the organization tree. Omitted: your only unit.
    org_id: Option<Uuid>,
}

/// Changes to a document; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateDocumentRequest {
    number: Option<String>,
    issuer: Option<String>,
    holder: Option<String>,
    /// `null` removes it.
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<Date>)]
    issued_on: Patch<Date>,
    /// `null`: it states none.
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<Date>)]
    expires_on: Patch<Date>,
    /// `null` removes it.
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<Uuid>)]
    file_id: Patch<Uuid>,
    note: Option<String>,
    /// Products it also covers.
    #[serde(default)]
    add_product_ids: Vec<Uuid>,
    /// Products it no longer covers. One on sale cannot be removed from a confirmed document.
    #[serde(default)]
    remove_product_ids: Vec<Uuid>,
}

/// Which documents to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct DocumentListQuery {
    /// Only documents of exactly this unit.
    org_id: Option<Uuid>,
    /// Only documents linked to this product.
    product_id: Option<Uuid>,
    /// Only this kind.
    kind: Option<String>,
    /// Only documents that expire on or before this day, those already expired included.
    expires_by: Option<Date>,
    /// `false`: only those a person still has to confirm.
    confirmed: Option<bool>,
}

/// List documents.
///
/// Requires `catalog.documents.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/documents",
    permission = "catalog.documents.read",
    params(DocumentListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of documents.", body = Page<DocumentResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_documents(
    State(service): State<Arc<DocumentService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<DocumentListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<DocumentResponse>, Error> {
    principal.may_attempt(&CATALOG_DOCUMENTS_READ)?;
    let request = PageRequest::try_from(page)?;
    let filter = DocumentFilter {
        org_id: filter.org_id,
        product_id: filter.product_id,
        kind: filter.kind,
        expires_by: filter.expires_by,
        confirmed: filter.confirmed,
    };
    let page = service.list(&tenant, &principal, &filter, &request).await?;
    Ok(page.map(DocumentResponse::from))
}

/// Add a document.
///
/// Requires `catalog.documents.write`. Added by a person it counts at once: adding it states that it is genuine. Added by anyone else it
/// counts only after a person confirms it. Buyers never see the file or the note; they see the kind, number, issuer, holder and dates of the
/// kinds the law has shops publish. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/documents",
    permission = "catalog.documents.write",
    request_body = CreateDocumentRequest,
    responses(
        (status = 201, description = "Added.", body = Data<DocumentResponse>),
        (status = 403, description = "You may not write in this unit; code `org_out_of_scope`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 503, description = "The file service is not running; code `catalog.files_unavailable`.", body = Problem),
    )
)]
async fn create_document(
    State(service): State<Arc<DocumentService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateDocumentRequest>,
) -> Result<Created<DocumentResponse>, Error> {
    principal.may_attempt(&CATALOG_DOCUMENTS_WRITE)?;
    let new = NewDocument {
        org_id: input.org_id,
        kind: input.kind,
        number: input.number,
        issuer: input.issuer,
        holder: input.holder,
        issued_on: input.issued_on,
        expires_on: input.expires_on,
        whole_unit: input.whole_unit,
        product_ids: input.product_ids,
        file_id: input.file_id,
        note: input.note,
    };
    let full = service.create(&tenant, &principal, new).await?;
    Ok(Created::new(format!("/catalog/documents/{}", full.row.id), full.into()))
}

/// Get a document.
///
/// Requires `catalog.documents.read`. The `ETag` header is the version to send back in `If-Match`.
#[endpoint(
    get,
    path = "/documents/{id}",
    permission = "catalog.documents.read",
    params(("id" = Uuid, Path, description = "Id of the document.")),
    responses(
        (status = 200, description = "The document.", body = Data<DocumentResponse>, etag),
        (status = 404, description = "No document with this id; code `catalog.document_not_found`.", body = Problem),
    )
)]
async fn get_document(
    State(service): State<Arc<DocumentService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<DocumentResponse>, Error> {
    principal.may_attempt(&CATALOG_DOCUMENTS_READ)?;
    Ok(tagged(service.get(&tenant, &principal, id).await?))
}

/// Change a document.
///
/// Requires `catalog.documents.write` and the `If-Match` header; a confirmed document only a person changes. Its kind and
/// `whole_unit` cannot change. Bring `expires_on` forward and products that rely on it stop being sold on the day after it.
#[endpoint(
    patch,
    path = "/documents/{id}",
    permission = "catalog.documents.write",
    params(("id" = Uuid, Path, description = "Id of the document."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateDocumentRequest,
    responses(
        (status = 200, description = "The document after the change.", body = Data<DocumentResponse>, etag),
        (status = 403, description = "It is confirmed and you are not a person; code `catalog.person_required`.", body = Problem),
        (status = 404, description = "No document with this id; code `catalog.document_not_found`.", body = Problem),
        (status = 409, description = "It was withdrawn (`catalog.document_withdrawn`), or a product on sale you remove relies on it (`catalog.document_in_use`).", body = Problem),
        (status = 412, description = "The document changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_document(
    State(service): State<Arc<DocumentService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateDocumentRequest>,
) -> Result<Tagged<DocumentResponse>, Error> {
    principal.may_attempt(&CATALOG_DOCUMENTS_WRITE)?;
    let expected = if_match.required()?;
    let edits = DocumentEdits {
        number: input.number,
        issuer: input.issuer,
        holder: input.holder,
        issued_on: input.issued_on,
        expires_on: input.expires_on,
        file_id: input.file_id,
        note: input.note,
        add_product_ids: input.add_product_ids,
        remove_product_ids: input.remove_product_ids,
    };
    Ok(tagged(service.update(&tenant, &principal, id, edits, expected).await?))
}

/// Delete a document nobody has confirmed.
///
/// Requires `catalog.documents.write` and the `If-Match` header.
///
/// An AI agent's call waits for a person to approve it.
#[endpoint(
    delete,
    path = "/documents/{id}",
    permission = "catalog.documents.write",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the document."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No document with this id; code `catalog.document_not_found`.", body = Problem),
        (status = 409, description = "A person confirmed it, so it stays on record: withdraw it; code `catalog.document_confirmed`.", body = Problem),
        (status = 412, description = "The document changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_document(
    State(service): State<Arc<DocumentService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CATALOG_DOCUMENTS_WRITE)?;
    let expected = if_match.required()?;
    service.delete(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

/// Confirm a document.
///
/// Requires `catalog.documents.write`, a person, and the `If-Match` header: you state that you compared this version with the original.
/// From then on it counts for the products it covers.
#[endpoint(
    post,
    path = "/documents/{id}/confirm",
    permission = "catalog.documents.write",
    params(("id" = Uuid, Path, description = "Id of the document."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 200, description = "The document.", body = Data<DocumentResponse>, etag),
        (status = 403, description = "Not a person; code `catalog.person_required`.", body = Problem),
        (status = 404, description = "No document with this id; code `catalog.document_not_found`.", body = Problem),
        (status = 409, description = "It was withdrawn; code `catalog.document_withdrawn`.", body = Problem),
        (status = 412, description = "The document changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn confirm_document(
    State(service): State<Arc<DocumentService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<DocumentResponse>, Error> {
    principal.may_attempt(&CATALOG_DOCUMENTS_WRITE)?;
    let expected = if_match.required()?;
    Ok(tagged(service.confirm(&tenant, &principal, id, expected).await?))
}

/// Withdraw a document.
///
/// Requires `catalog.documents.write`, a person, and the `If-Match` header. It stops counting today and stays on record; products on
/// sale that relied on it alone are stopped within minutes. It cannot be undone: add a new document.
#[endpoint(
    post,
    path = "/documents/{id}/withdraw",
    permission = "catalog.documents.write",
    params(("id" = Uuid, Path, description = "Id of the document."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 200, description = "The document.", body = Data<DocumentResponse>, etag),
        (status = 403, description = "Not a person; code `catalog.person_required`.", body = Problem),
        (status = 404, description = "No document with this id; code `catalog.document_not_found`.", body = Problem),
        (status = 409, description = "It was withdrawn already; code `catalog.document_withdrawn`.", body = Problem),
        (status = 412, description = "The document changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn withdraw_document(
    State(service): State<Arc<DocumentService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<DocumentResponse>, Error> {
    principal.may_attempt(&CATALOG_DOCUMENTS_WRITE)?;
    let expected = if_match.required()?;
    Ok(tagged(service.withdraw(&tenant, &principal, id, expected).await?))
}

/// Download the file of a document.
///
/// Requires `catalog.documents.read`.
#[endpoint(
    get,
    path = "/documents/{id}/file",
    permission = "catalog.documents.read",
    params(("id" = Uuid, Path, description = "Id of the document.")),
    responses(
        (status = 200, description = "The file.", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 404, description = "No document with this id (`catalog.document_not_found`), or it has no file (`catalog.document_has_no_file`).", body = Problem),
        (status = 503, description = "The file service is not running; code `catalog.files_unavailable`.", body = Problem),
    )
)]
async fn download_document_file(
    State(service): State<Arc<DocumentService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoStore<Download>, Error> {
    principal.may_attempt(&CATALOG_DOCUMENTS_READ)?;
    let full = service.get(&tenant, &principal, id).await?;
    let file = full.row.file_id.ok_or_else(|| file_missing(id))?;
    let (info, bytes) = service.read_file(&tenant, id, file).await?;
    Ok(NoStore(Download::new(bytes, info.content_type, info.name).sandboxed()))
}
