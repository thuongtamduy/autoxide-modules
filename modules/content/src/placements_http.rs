//! Endpoint REST và tool MCP của vị trí hiển thị (`placements.rs`), dưới `/api/v1/content/placements`. Đọc cần
//! `content.read` (như chuyển hướng); ghi cần `content.placements.manage`. Sửa và xoá bắt buộc `If-Match`. Tool dùng
//! cùng service và permission.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::http::version;
use crate::permissions::{CONTENT_PLACEMENTS_MANAGE, CONTENT_READ};
use crate::placements::{Placement, PlacementService};
use crate::tools::expected_version;

pub(crate) fn routes(service: Arc<PlacementService>) -> Routes {
    routes![list_placements, create_placement, get_placement, update_placement, delete_placement]
        .with_state(service)
}

/// A display placement: a named slot of the website that shows banners.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PlacementResponse {
    pub(crate) id: Uuid,
    /// Stable key the website uses to ask for the banners (`GET /public/placements/{key}`); it never changes.
    #[schema(example = "home.hero")]
    pub(crate) key: String,
    /// Name for editors. Plain text.
    #[schema(example = "Ảnh lớn trang chủ")]
    pub(crate) name: String,
    /// Unit of the organization tree (website) the placement belongs to; the tenant's root unit when shared by every
    /// website. A website without a placement of this key at its unit uses the one of the nearest unit above it.
    pub(crate) org_id: Uuid,
    pub(crate) created_at: Timestamp,
    pub(crate) updated_at: Timestamp,
    /// Version of the placement (changes when it is renamed or its banners are put in a new order): the `ETag` of the
    /// REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    pub(crate) version: String,
}

impl From<Placement> for PlacementResponse {
    fn from(placement: Placement) -> Self {
        PlacementResponse {
            id: placement.id,
            key: placement.key,
            name: placement.name,
            org_id: placement.org_id,
            created_at: placement.created_at,
            updated_at: placement.updated_at,
            version: version(placement.updated_at),
        }
    }
}

fn tagged(placement: Placement) -> Tagged<PlacementResponse> {
    Tagged { version: placement.updated_at, data: placement.into() }
}

/// A new display placement.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreatePlacementRequest {
    /// Lower-case letters a-z and digits joined by single `.`, `-` or `_`, at most 64 characters; unique on the
    /// website. It cannot be changed later.
    #[schema(example = "home.hero")]
    key: String,
    /// 1 to 200 characters, no line breaks or invisible characters.
    #[schema(example = "Ảnh lớn trang chủ")]
    name: String,
    /// Unit of the organization tree (website) of the placement; the key is unique per unit. Omitted: the only unit
    /// where you may manage placements (the tenant's root when you may everywhere).
    org_id: Option<Uuid>,
}

/// Which unit's placement a key names.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct UnitQuery {
    /// Unit of the organization tree (website) of the placement. Omitted: the tenant's root unit (the placement shared
    /// by every website).
    pub(crate) org_id: Option<Uuid>,
}

/// The new name of a placement (the key does not change).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdatePlacementRequest {
    /// 1 to 200 characters, no line breaks or invisible characters.
    name: String,
}

/// List display placements.
///
/// Requires `content.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/placements",
    permission = "content.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of placements.", body = Page<PlacementResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_placements(
    State(service): State<Arc<PlacementService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<PlacementResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let request = PageRequest::try_from(page)?;
    Ok(service.list(&tenant, &principal, &request).await?.map(PlacementResponse::from))
}

/// Create a display placement.
///
/// Requires `content.placements.manage`. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/placements",
    permission = "content.placements.manage",
    request_body = CreatePlacementRequest,
    responses(
        (status = 201, description = "Created.", body = Data<PlacementResponse>),
        (status = 409, description = "A placement with this key already exists; code `content.placement_exists`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_placement(
    State(service): State<Arc<PlacementService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreatePlacementRequest>,
) -> Result<Created<PlacementResponse>, Error> {
    principal.may_attempt(&CONTENT_PLACEMENTS_MANAGE)?;
    let placement =
        service.create(&tenant, &principal, input.org_id, &input.key, &input.name).await?;
    // Vị trí của nút khác gốc: `Location` mang `org_id` (endpoint theo khoá bỏ trống `org_id` là vị trí của gốc).
    let location = if placement.org_id == crate::scope::root(&tenant) {
        format!("/content/placements/{}", placement.key)
    } else {
        format!("/content/placements/{}?org_id={}", placement.key, placement.org_id)
    };
    Ok(Created::new(location, placement.into()))
}

/// Get a display placement.
///
/// Requires `content.read`. The `ETag` header is the version to send back in `If-Match`.
#[endpoint(
    get,
    path = "/placements/{key}",
    permission = "content.read",
    params(("key" = String, Path, description = "Key of the placement."), UnitQuery),
    responses(
        (status = 200, description = "The placement.", body = Data<PlacementResponse>, etag),
        (status = 404, description = "No placement with this key; code `content.placement_not_found`.", body = Problem),
    )
)]
async fn get_placement(
    State(service): State<Arc<PlacementService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(key): Path<String>,
    Query(unit): Query<UnitQuery>,
) -> Result<Tagged<PlacementResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    Ok(tagged(service.get(&tenant, &principal, unit.org_id, &key).await?))
}

/// Rename a display placement.
///
/// Requires `content.placements.manage` and the `If-Match` header (the `ETag` you read, or `*`). The key does not
/// change.
#[endpoint(
    put,
    path = "/placements/{key}",
    permission = "content.placements.manage",
    params(("key" = String, Path, description = "Key of the placement."), UnitQuery, ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the placement since: `412`.")),
    request_body = UpdatePlacementRequest,
    responses(
        (status = 200, description = "The placement after the change.", body = Data<PlacementResponse>, etag),
        (status = 404, description = "No placement with this key; code `content.placement_not_found`.", body = Problem),
        (status = 412, description = "The placement changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_placement(
    State(service): State<Arc<PlacementService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(key): Path<String>,
    Query(unit): Query<UnitQuery>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdatePlacementRequest>,
) -> Result<Tagged<PlacementResponse>, Error> {
    principal.may_attempt(&CONTENT_PLACEMENTS_MANAGE)?;
    let expected = if_match.required()?;
    Ok(tagged(service.rename(&tenant, &principal, unit.org_id, &key, &input.name, expected).await?))
}

/// Delete a display placement.
///
/// Requires `content.placements.manage` and the `If-Match` header. Only a placement without banners (in any
/// language) can be deleted.
#[endpoint(
    delete,
    path = "/placements/{key}",
    permission = "content.placements.manage",
    params(("key" = String, Path, description = "Key of the placement."), UnitQuery, ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the placement since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No placement with this key; code `content.placement_not_found`.", body = Problem),
        (status = 409, description = "The placement still has banners; code `content.placement_in_use`.", body = Problem),
        (status = 412, description = "The placement changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_placement(
    State(service): State<Arc<PlacementService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(key): Path<String>,
    Query(unit): Query<UnitQuery>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CONTENT_PLACEMENTS_MANAGE)?;
    let expected = if_match.required()?;
    service.delete(&tenant, &principal, unit.org_id, &key, expected).await?;
    Ok(NoContent)
}

// ---- tool MCP -------------------------------------------------------------------------------------------------

/// A placement to read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlacementKey {
    /// Key of the placement, e.g. `home.hero`.
    key: String,
    /// Unit of the organization tree (website) of the placement. Omitted: the tenant's root unit (the placement shared
    /// by every website of the tenant).
    org_id: Option<Uuid>,
}

/// A page of placements.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListPlacementsInput {
    /// Page size, 1 to 200.
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
}

/// A placement to rename.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RenamePlacementInput {
    /// Key of the placement.
    key: String,
    /// The `version` you read, or `*`. If someone changed the placement since, the error is `precondition_failed`.
    version: String,
    /// The new name: 1 to 200 characters.
    name: String,
    /// Unit of the organization tree (website) of the placement. Omitted: the tenant's root unit (the placement shared
    /// by every website of the tenant).
    org_id: Option<Uuid>,
}

/// A placement to delete.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeletePlacementInput {
    /// Key of the placement.
    key: String,
    /// The `version` you read, or `*`.
    version: String,
    /// Unit of the organization tree (website) of the placement. Omitted: the tenant's root unit (the placement shared
    /// by every website of the tenant).
    org_id: Option<Uuid>,
}

/// Done.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct Deleted {
    /// Always `true`.
    pub(crate) deleted: bool,
}

pub(crate) fn tools(service: &Arc<PlacementService>) -> Vec<Tool> {
    let (list, get, create, rename, delete) =
        (service.clone(), service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_placements",
            "List the display placements of the website (named slots such as `home.hero` that show banners); follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListPlacementsInput| {
                let service = list.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let page = service.list(&tenant, &principal, &request).await?;
                    Ok::<Page<PlacementResponse>, Error>(page.map(PlacementResponse::from))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "get_placement",
            "Get one display placement by key, with its `version`.",
            move |tenant: TenantContext, principal: Principal, input: PlacementKey| {
                let service = get.clone();
                async move {
                    Ok::<_, Error>(PlacementResponse::from(service.get(&tenant, &principal, input.org_id, &input.key).await?))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "create_placement",
            "Create a display placement: a `key` the website asks for (lower-case letters and digits joined by `.`, \
             `-` or `_`, e.g. `home.hero`; it never changes) and a `name` for editors.",
            move |tenant: TenantContext, principal: Principal, input: CreatePlacementRequest| {
                let service = create.clone();
                async move {
                    let placement =
                        service.create(&tenant, &principal, input.org_id, &input.key, &input.name).await?;
                    Ok::<_, Error>(PlacementResponse::from(placement))
                }
            },
        )
        .requires(CONTENT_PLACEMENTS_MANAGE),
        Tool::new(
            "rename_placement",
            "Rename a display placement (its key does not change). Send the `version` you read \
             (`precondition_failed` if it changed).",
            move |tenant: TenantContext, principal: Principal, input: RenamePlacementInput| {
                let service = rename.clone();
                async move {
                    let expected = expected_version(&input.version)?;
                    let placement =
                        service.rename(
                        &tenant,
                        &principal,
                        input.org_id,
                        &input.key,
                        &input.name,
                        expected,
                    ).await?;
                    Ok::<_, Error>(PlacementResponse::from(placement))
                }
            },
        )
        .idempotent()
        .requires(CONTENT_PLACEMENTS_MANAGE),
        Tool::new(
            "delete_placement",
            "Delete a display placement that has no banners left (delete its banners first). Send the `version` you \
             read.",
            move |tenant: TenantContext, principal: Principal, input: DeletePlacementInput| {
                let service = delete.clone();
                async move {
                    let expected = expected_version(&input.version)?;
                    service.delete(&tenant, &principal, input.org_id, &input.key, expected).await?;
                    Ok::<_, Error>(Deleted { deleted: true })
                }
            },
        )
        .destructive()
        .requires(CONTENT_PLACEMENTS_MANAGE),
    ]
}
