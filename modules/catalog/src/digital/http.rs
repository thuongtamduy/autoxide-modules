//! Endpoint REST của hàng số, dưới `/api/v1/catalog`. Chỉ file này trả tên, ID và nội dung file bán: mọi endpoint như vậy cần
//! `catalog.digital.read`.

use std::sync::Arc;

use autoxide_files::api::OpenedFile;
use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Params, Path, Query, RangeRequest, Routes, Schema, State, StreamedDownload, ValidJson,
    Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{DigitalEdit, DigitalFile, Terms, offered};
use crate::entity::Variant;
use crate::permissions::{CATALOG_DIGITAL_READ, CATALOG_DIGITAL_WRITE};
use crate::products::{Kind, ProductFull, ProductService};
use crate::products_dto::{ProductResponse, patch};
use crate::products_edit::{Edit, Patch};
use crate::products_http::tagged;

pub(crate) fn routes(service: Arc<ProductService>) -> Routes {
    routes![
        list_digital_files,
        add_digital_file,
        stop_digital_file,
        recall_digital_file,
        download_digital_file,
        set_download_terms,
    ]
    .with_state(service)
}

/// What buyers of a variant may download. The files themselves need `catalog.digital.read`.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct DownloadTermsResponse {
    /// Files a new buyer gets.
    file_count: usize,
    /// How many times a buyer may download each purchase; `null`: no limit.
    max_downloads: Option<i32>,
    /// For how many days from the payment; `null`: no limit.
    valid_days: Option<i32>,
    /// `bought_version` or `newer_versions`.
    #[schema(example = "newer_versions")]
    updates: String,
}

impl DownloadTermsResponse {
    /// `None`: không phải hàng số. `files`: mọi phiên bản của sản phẩm.
    pub(crate) fn of(kind: &str, row: &Variant, files: &[DigitalFile]) -> Option<Self> {
        let terms = Terms::of(row);
        (kind == Kind::Digital.as_str()).then(|| DownloadTermsResponse {
            file_count: offered(files, row.id).count(),
            max_downloads: terms.max_downloads,
            valid_days: terms.valid_days,
            updates: terms.updates.as_str().to_owned(),
        })
    }
}

/// What buyers of a digital variant get: tell them before they pay. Never which files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct PublicDownloadResponse {
    file_count: usize,
    /// Size of all the files together.
    #[schema(example = 10485760)]
    total_bytes: i64,
    /// How many times the buyer may download the purchase; `null`: no limit.
    max_downloads: Option<i32>,
    /// For how many days from the payment; `null`: no limit.
    valid_days: Option<i32>,
    /// `bought_version`: the buyer keeps the version bought; `newer_versions`: also gets every later one.
    #[schema(example = "newer_versions")]
    updates: String,
}

impl PublicDownloadResponse {
    pub(crate) fn of(full: &ProductFull, row: &Variant) -> Option<Self> {
        let terms = DownloadTermsResponse::of(&full.product.kind, row, &full.digital)?;
        Some(PublicDownloadResponse {
            file_count: terms.file_count,
            total_bytes: offered(&full.digital, row.id).map(|file| file.size_bytes).sum(),
            max_downloads: terms.max_downloads,
            valid_days: terms.valid_days,
            updates: terms.updates,
        })
    }
}

/// One version of a file that is, or was, sold.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DigitalFileResponse {
    /// Id of this version.
    id: Uuid,
    /// Id of the file: all its versions share it.
    item_id: Uuid,
    /// 1 for the first one.
    version: i32,
    /// The private file of `files`.
    file_id: Uuid,
    #[schema(example = "so-tay.pdf")]
    name: String,
    #[schema(example = "application/pdf")]
    content_type: String,
    size_bytes: i64,
    /// SHA-256 of the content, in hexadecimal.
    sha256: String,
    created_at: Timestamp,
    /// New buyers have not got it since; `null`: they get it. Those who bought it still download it.
    ended_at: Option<Timestamp>,
    /// Nobody has been able to download it since.
    recalled_at: Option<Timestamp>,
}

impl From<DigitalFile> for DigitalFileResponse {
    fn from(file: DigitalFile) -> Self {
        DigitalFileResponse {
            id: file.id,
            item_id: file.item_id,
            version: file.version,
            file_id: file.file_id,
            name: file.name,
            content_type: file.content_type,
            size_bytes: file.size_bytes,
            sha256: file.sha256,
            created_at: file.created_at,
            ended_at: file.ended_at,
            recalled_at: file.recalled_at,
        }
    }
}

/// Which versions to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct DigitalFileListQuery {
    /// `true`: only those a new buyer gets.
    #[serde(default)]
    offered: bool,
}

/// A file to sell.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddDigitalFileRequest {
    /// A file of `files` you may see, not public. From then on nobody can make it public or share it by link.
    file_id: Uuid,
    /// It is a new version of this file (its `item_id`): new buyers get it instead of the one before, and earlier buyers as the
    /// terms they bought under say. Omitted: another file.
    item_id: Option<Uuid>,
}

/// Terms for downloading what is sold; omitted fields stay as they are, `null` removes a limit. They apply to purchases made from
/// then on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetDownloadTermsRequest {
    /// How many times a buyer may download each purchase, 1 to 1000.
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<i32>)]
    max_downloads: Patch<i32>,
    /// For how many days from the payment, 1 to 3650.
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<i32>)]
    valid_days: Patch<i32>,
    /// `bought_version`: a buyer keeps the version bought; `newer_versions` (default): also gets every later one.
    updates: Option<String>,
}

/// List the files of a digital variant, with their versions.
///
/// Requires `catalog.digital.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/products/{id}/variants/{variant_id}/digital-files",
    permission = "catalog.digital.read",
    params(("id" = Uuid, Path, description = "Id of the product."), ("variant_id" = Uuid, Path, description = "Id of the variant."), DigitalFileListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of versions.", body = Page<DigitalFileResponse>),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_digital_files(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(at): Path<(Uuid, Uuid)>,
    Query(query): Query<DigitalFileListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<DigitalFileResponse>, Error> {
    principal.may_attempt(&CATALOG_DIGITAL_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.list_digital_files(&tenant, &principal, at, query.offered, &request).await?;
    Ok(page.map(DigitalFileResponse::from))
}

/// Add a file to a digital variant, or a new version of one it has.
///
/// Requires `catalog.digital.write` and the `If-Match` header. The file stays private for good: only people with
/// `catalog.digital.read` and those who bought it download it. A replaced version stays for its buyers.
#[endpoint(
    post,
    path = "/products/{id}/variants/{variant_id}/digital-files",
    permission = "catalog.digital.write",
    params(("id" = Uuid, Path, description = "Id of the product."), ("variant_id" = Uuid, Path, description = "Id of the variant."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = AddDigitalFileRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id (`catalog.product_not_found`), it has no such variant (`catalog.variant_not_found`), or the variant no such file (`catalog.digital_file_not_found`).", body = Problem),
        (status = 409, description = "The product is not of the kind `digital`; code `catalog.digital_only`.", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid, or the file is public; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
        (status = 503, description = "The file service is not running; code `catalog.files_unavailable`.", body = Problem),
    )
)]
async fn add_digital_file(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, variant_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<AddDigitalFileRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    principal.may_attempt(&CATALOG_DIGITAL_WRITE)?;
    let expected = if_match.required()?;
    let (file, item) = (input.file_id, input.item_id);
    let added =
        service.add_digital_file(&tenant, &principal, id, variant_id, file, item, expected).await?;
    Ok(tagged(added))
}

/// Stop selling a file.
///
/// Requires `catalog.digital.write` and the `If-Match` header. New buyers no longer get it; those who bought it still download
/// it. For a product that has never been on sale, the file and its versions are taken off for good.
#[endpoint(
    delete,
    path = "/products/{id}/variants/{variant_id}/digital-files/{file_id}",
    permission = "catalog.digital.write",
    params(("id" = Uuid, Path, description = "Id of the product."), ("variant_id" = Uuid, Path, description = "Id of the variant."), ("file_id" = Uuid, Path, description = "Id of the version (`id` in the list)."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id (`catalog.product_not_found`), it has no such variant (`catalog.variant_not_found`), or the variant no such file (`catalog.digital_file_not_found`).", body = Problem),
        (status = 409, description = "It is on sale and would have nothing to download (`catalog.not_ready`), or it is not digital (`catalog.digital_only`).", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn stop_digital_file(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, variant_id, file_id)): Path<(Uuid, Uuid, Uuid)>,
    if_match: IfMatch,
) -> Result<Tagged<ProductResponse>, Error> {
    principal.may_attempt(&CATALOG_DIGITAL_WRITE)?;
    let expected = if_match.required()?;
    let edit = Edit::Digital(variant_id, DigitalEdit::Stop(file_id));
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}

/// Recall a version of a file.
///
/// Requires `catalog.digital.write` and the `If-Match` header. For a wrong or harmful file: nobody downloads it any more, not
/// even those who bought it; they get the later versions of the same file instead, whatever the terms. The file can be deleted in
/// `files` from then on. It cannot be undone. An AI agent's call waits for a person to approve it.
#[endpoint(
    post,
    path = "/products/{id}/variants/{variant_id}/digital-files/{file_id}/recall",
    permission = "catalog.digital.write",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the product."), ("variant_id" = Uuid, Path, description = "Id of the variant."), ("file_id" = Uuid, Path, description = "Id of the version (`id` in the list)."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id (`catalog.product_not_found`), it has no such variant (`catalog.variant_not_found`), or the variant no such file (`catalog.digital_file_not_found`).", body = Problem),
        (status = 409, description = "It is on sale and would have nothing to download: add the right version first, or stop selling the product (`catalog.not_ready`); or it is not digital (`catalog.digital_only`).", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn recall_digital_file(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, variant_id, file_id)): Path<(Uuid, Uuid, Uuid)>,
    if_match: IfMatch,
) -> Result<Tagged<ProductResponse>, Error> {
    principal.may_attempt(&CATALOG_DIGITAL_WRITE)?;
    let expected = if_match.required()?;
    let edit = Edit::Digital(variant_id, DigitalEdit::Recall(file_id));
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}

/// Download a version of a file, to check it.
///
/// Requires `catalog.digital.read`. Recalled versions too. Buyers download through their order, not here. An interrupted download can
/// resume with `Range` and `If-Range` (the `ETag` of the first answer).
#[endpoint(
    get,
    path = "/products/{id}/variants/{variant_id}/digital-files/{file_id}/content",
    permission = "catalog.digital.read",
    params(("id" = Uuid, Path, description = "Id of the product."), ("variant_id" = Uuid, Path, description = "Id of the variant."), ("file_id" = Uuid, Path, description = "Id of the version (`id` in the list).")),
    responses(
        (status = 200, description = "The file.", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 206, description = "The part `Range` asked for.", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 416, description = "`Range` starts after the end of the file; code `range_not_satisfiable`.", body = Problem),
        (status = 404, description = "No product with this id (`catalog.product_not_found`), the variant has no such file (`catalog.digital_file_not_found`), or its content was refused by the virus scan or is gone from `files` (`catalog.digital_file_unavailable`).", body = Problem),
        (status = 409, description = "It is still being checked for viruses; code `catalog.digital_file_checking`.", body = Problem),
        (status = 503, description = "The file service is not running; code `catalog.files_unavailable`.", body = Problem),
    )
)]
async fn download_digital_file(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, variant_id, file_id)): Path<(Uuid, Uuid, Uuid)>,
    range: RangeRequest,
) -> Result<StreamedDownload, Error> {
    principal.may_attempt(&CATALOG_DIGITAL_READ)?;
    let opened = service.open_for_staff(&tenant, &principal, (id, variant_id), file_id).await?;
    let OpenedFile { info, content, .. } = opened;
    Ok(StreamedDownload::new(content, info.content_type, info.name)
        .etag(format!("\"{}\"", info.sha256))
        .cache_control("no-store")
        .resumable(range, info.size))
}

/// Set the terms for downloading a digital variant.
///
/// Requires `catalog.digital.write` and the `If-Match` header. The product page shows them. What was sold before keeps the
/// terms it was sold under.
#[endpoint(
    patch,
    path = "/products/{id}/variants/{variant_id}/download-terms",
    permission = "catalog.digital.write",
    params(("id" = Uuid, Path, description = "Id of the product."), ("variant_id" = Uuid, Path, description = "Id of the variant."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = SetDownloadTermsRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id (`catalog.product_not_found`), or it has no such variant (`catalog.variant_not_found`).", body = Problem),
        (status = 409, description = "The product is not of the kind `digital`; code `catalog.digital_only`.", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_download_terms(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, variant_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetDownloadTermsRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    principal.may_attempt(&CATALOG_DIGITAL_WRITE)?;
    let expected = if_match.required()?;
    let SetDownloadTermsRequest { max_downloads, valid_days, updates } = input;
    let edit = DigitalEdit::Terms { max_downloads, valid_days, updates };
    let edit = Edit::Digital(variant_id, edit);
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}
