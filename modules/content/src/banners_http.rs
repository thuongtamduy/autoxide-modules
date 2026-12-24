//! Endpoint REST và tool MCP của banner (`banners.rs`): `…/placements/{key}/banners` (danh sách, tạo),
//! `…/placements/{key}/order` (sắp lại một ngôn ngữ), `…/banners/{id}` (đọc, sửa, xoá). Đọc cần `content.read`; ghi
//! cần `content.placements.manage`. Sửa / xoá bắt buộc `If-Match` của banner; sắp lại bắt buộc `If-Match` của VỊ TRÍ.
//! Tool dùng cùng service và permission.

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

use crate::banners::{Banner, BannerInput, BannerService};
use crate::http::version;
use crate::permissions::{CONTENT_PLACEMENTS_MANAGE, CONTENT_READ};
use crate::placements::{Placement, PlacementRef};
use crate::placements_http::{Deleted, PlacementResponse, UnitQuery};
use crate::tools::expected_version;

pub(crate) fn routes(service: Arc<BannerService>) -> Routes {
    routes![list_banners, create_banner, reorder_banners, get_banner, update_banner, delete_banner]
        .with_state(service)
}

/// A banner of a display placement.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct BannerResponse {
    id: Uuid,
    /// Id of the placement it belongs to.
    placement_id: Uuid,
    /// Language (BCP 47): the website shows it only on pages in this language.
    #[schema(example = "vi")]
    locale: String,
    /// Plain text; also the alternative text of the image.
    #[schema(example = "Giảm giá mùa hè")]
    title: String,
    /// Plain text; empty when not set.
    subtitle: String,
    /// A path of the website or an `http(s)` address, stored as visible ASCII; empty: no link.
    #[schema(example = "/khuyen-mai")]
    link_url: String,
    /// Id of the image in the `files` module; `null` for a text banner.
    image_file_id: Option<Uuid>,
    /// Id of the image for small screens; `null`: `image_file_id` is used there too.
    mobile_image_file_id: Option<Uuid>,
    /// Order within the placement and language (lower first).
    position: i32,
    /// Shown from this moment (UTC); `null`: from now on.
    starts_at: Option<Timestamp>,
    /// Shown until this moment (UTC, excluded); `null`: with no end.
    ends_at: Option<Timestamp>,
    /// `false` hides it whatever its time window.
    enabled: bool,
    /// Whether readers see it right now (enabled and within its time window).
    showing_now: bool,
    /// AI label of the text and image: `none`, `ai_assisted` or `ai_generated` (the website must then show a notice).
    #[schema(example = "none")]
    ai_label: String,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the banner: the `ETag` of the REST responses, without quotes. Putting banners in a new order does
    /// not change it.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Banner> for BannerResponse {
    fn from(banner: Banner) -> Self {
        let showing_now = banner.shows_at(Timestamp::now());
        BannerResponse {
            id: banner.id,
            placement_id: banner.placement_id,
            locale: banner.locale,
            title: banner.title,
            subtitle: banner.subtitle,
            link_url: banner.link_url,
            image_file_id: banner.image_file_id,
            mobile_image_file_id: banner.mobile_image_file_id,
            position: banner.position,
            starts_at: banner.starts_at,
            ends_at: banner.ends_at,
            enabled: banner.enabled,
            showing_now,
            ai_label: banner.ai_label,
            created_at: banner.created_at,
            updated_at: banner.updated_at,
            version: version(banner.updated_at),
        }
    }
}

fn tagged(banner: Banner) -> Tagged<BannerResponse> {
    Tagged { version: banner.updated_at, data: banner.into() }
}

/// A banner's content. On update it replaces the whole content: a field left out is cleared (or back to its
/// default). The order and the placement do not change through it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BannerRequest {
    /// Language; omitted: the default language of the website. It must be enabled on the website.
    locale: Option<String>,
    /// 1 to 200 characters, no line breaks or invisible characters.
    #[schema(example = "Giảm giá mùa hè")]
    title: String,
    /// At most 500 characters, no line breaks or invisible characters.
    #[serde(default)]
    subtitle: String,
    /// A path starting with a single `/` or an `http://` / `https://` address (no `user@`, spaces, `\` or control
    /// characters), at most 2048 bytes once encoded. Empty: no link.
    #[serde(default)]
    #[schema(example = "/khuyen-mai")]
    link_url: String,
    /// Id of a PNG, JPEG, GIF, WebP or AVIF file of the `files` module that you may see (your own upload, or any
    /// with `files.manage`); it is attached to the banner. `null`: a text banner.
    #[serde(default)]
    image_file_id: Option<Uuid>,
    /// Like `image_file_id`, for small screens (phones); only together with it. `null`: the main image is used there too.
    #[serde(default)]
    mobile_image_file_id: Option<Uuid>,
    /// Shown from this moment (RFC 3339; kept to the second, UTC). `null`: right away.
    #[serde(default)]
    starts_at: Option<Timestamp>,
    /// Shown until this moment, excluded; after `starts_at`. `null`: with no end.
    #[serde(default)]
    ends_at: Option<Timestamp>,
    /// `false` hides the banner whatever its time window. Default `true`.
    #[serde(default = "yes")]
    enabled: bool,
    /// AI label: `none`, `ai_assisted` or `ai_generated`. Omitted: kept as it is (`none` for a new banner), except that
    /// what an AI agent writes becomes `ai_generated`. Lowering it takes a person with `content.publish`
    /// (`content.ai_label_locked`).
    #[serde(default)]
    ai_label: Option<String>,
}

fn yes() -> bool {
    true
}

impl From<BannerRequest> for BannerInput {
    fn from(input: BannerRequest) -> Self {
        BannerInput {
            locale: input.locale,
            title: input.title,
            subtitle: input.subtitle,
            link_url: input.link_url,
            image_file_id: input.image_file_id,
            mobile_image_file_id: input.mobile_image_file_id,
            starts_at: input.starts_at,
            ends_at: input.ends_at,
            enabled: input.enabled,
            ai_label: input.ai_label,
        }
    }
}

/// The new order of the banners of one language of a placement.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReorderRequest {
    /// Language of the banners to order.
    #[schema(example = "vi")]
    locale: String,
    /// Every banner of the placement in this language, each once, first shown first (at most 100).
    banner_ids: Vec<Uuid>,
}

/// A placement and its banners of one language, in order.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct OrderResponse {
    placement: PlacementResponse,
    banners: Vec<BannerResponse>,
}

fn order_response((placement, banners): (Placement, Vec<Banner>)) -> Tagged<OrderResponse> {
    Tagged {
        version: placement.updated_at,
        data: OrderResponse {
            placement: placement.into(),
            banners: banners.into_iter().map(BannerResponse::from).collect(),
        },
    }
}

/// Filters of the list of banners.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct BannerListQuery {
    /// Only banners of this language.
    locale: Option<String>,
    /// Unit of the organization tree (website) of the placement. Omitted: the tenant's root unit (the placement shared
    /// by every website of the tenant).
    org_id: Option<Uuid>,
}

/// List the banners of a placement.
///
/// Requires `content.read`. All of them (enabled or not, whatever their time window), by id; sort by `position`
/// to show their order.
#[endpoint(
    get,
    path = "/placements/{key}/banners",
    permission = "content.read",
    params(("key" = String, Path, description = "Key of the placement."), BannerListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of banners.", body = Page<BannerResponse>),
        (status = 404, description = "No placement with this key; code `content.placement_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_banners(
    State(service): State<Arc<BannerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(key): Path<String>,
    Query(filter): Query<BannerListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<BannerResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service
        .list(&tenant, &principal, filter.org_id, &key, filter.locale.as_deref(), &request)
        .await?;
    Ok(page.map(BannerResponse::from))
}

/// Add a banner to a placement.
///
/// Requires `content.placements.manage`. It goes last in its language. A placement holds at most 100 banners (all
/// languages). Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/placements/{key}/banners",
    permission = "content.placements.manage",
    params(("key" = String, Path, description = "Key of the placement."), UnitQuery),
    request_body = BannerRequest,
    responses(
        (status = 201, description = "Created.", body = Data<BannerResponse>),
        (status = 400, description = "The language is not enabled; code `content.locale_not_allowed`.", body = Problem),
        (status = 403, description = "An AI agent sent an `ai_label` below `ai_generated`; code `content.ai_label_locked`.", body = Problem),
        (status = 404, description = "No placement with this key; code `content.placement_not_found`.", body = Problem),
        (status = 409, description = "The placement already has 100 banners; code `content.placement_full`.", body = Problem),
        (status = 422, description = "A value is invalid, or the image is missing, not yours to see or not a picture; see `errors`.", body = Problem),
        (status = 503, description = "The files module is not running, so images cannot be set; code `content.files_unavailable`.", body = Problem),
    )
)]
async fn create_banner(
    State(service): State<Arc<BannerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(key): Path<String>,
    Query(unit): Query<UnitQuery>,
    ValidJson(input): ValidJson<BannerRequest>,
) -> Result<Created<BannerResponse>, Error> {
    principal.may_attempt(&CONTENT_PLACEMENTS_MANAGE)?;
    let banner = service.create(&tenant, &principal, unit.org_id, &key, input.into()).await?;
    Ok(Created::new(format!("/content/banners/{}", banner.id), banner.into()))
}

/// Put the banners of one language of a placement in a new order.
///
/// Requires `content.placements.manage` and the `If-Match` header with the PLACEMENT's `ETag`: if someone else
/// reordered (or renamed) it since you read it, the answer is `412`. The list must name every banner of that
/// language once. The placement gets a new version: the `ETag` of this response. Any reorder (in any language) or
/// rename of the placement changes that version, so read the placement again after a `412`.
#[endpoint(
    put,
    path = "/placements/{key}/order",
    permission = "content.placements.manage",
    params(("key" = String, Path, description = "Key of the placement."), UnitQuery, ("If-Match" = String, Header, description = "The `ETag` of the placement you read (`*`: whatever the version). Missing: `428`; someone changed the placement since: `412`.")),
    request_body = ReorderRequest,
    responses(
        (status = 200, description = "The placement and its banners of this language in the new order; `ETag` is the new version of the placement.", body = Data<OrderResponse>, etag),
        (status = 404, description = "No placement with this key; code `content.placement_not_found`.", body = Problem),
        (status = 409, description = "The list does not name exactly the banners of this language; code `content.banner_order_mismatch`.", body = Problem),
        (status = 412, description = "The placement changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid (a banner listed twice, a bad language code); see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn reorder_banners(
    State(service): State<Arc<BannerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(key): Path<String>,
    Query(unit): Query<UnitQuery>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<ReorderRequest>,
) -> Result<Tagged<OrderResponse>, Error> {
    principal.may_attempt(&CONTENT_PLACEMENTS_MANAGE)?;
    let expected = if_match.required()?;
    let ordered = service
        .reorder(
            &tenant,
            &principal,
            PlacementRef { org: unit.org_id, key: &key },
            &input.locale,
            &input.banner_ids,
            expected,
        )
        .await?;
    Ok(order_response(ordered))
}

/// Get a banner.
///
/// Requires `content.read`. The `ETag` header is the version to send back in `If-Match`.
#[endpoint(
    get,
    path = "/banners/{id}",
    permission = "content.read",
    params(("id" = Uuid, Path, description = "Id of the banner.")),
    responses(
        (status = 200, description = "The banner.", body = Data<BannerResponse>, etag),
        (status = 404, description = "No banner with this id; code `content.banner_not_found`.", body = Problem),
    )
)]
async fn get_banner(
    State(service): State<Arc<BannerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<BannerResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    Ok(tagged(service.get(&tenant, &principal, id).await?))
}

/// Change a banner.
///
/// Requires `content.placements.manage` and the `If-Match` header (the `ETag` you read, or `*`). The body replaces
/// the whole content; the order stays (a new language puts it last in that language). A new image must be a file you
/// may see; it is attached to the banner, and the old one is detached.
#[endpoint(
    put,
    path = "/banners/{id}",
    permission = "content.placements.manage",
    params(("id" = Uuid, Path, description = "Id of the banner."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the banner since: `412`.")),
    request_body = BannerRequest,
    responses(
        (status = 200, description = "The banner after the change.", body = Data<BannerResponse>, etag),
        (status = 400, description = "The language is not enabled; code `content.locale_not_allowed`.", body = Problem),
        (status = 403, description = "Lowering `ai_label` without being a person with `content.publish`; code `content.ai_label_locked`.", body = Problem),
        (status = 404, description = "No banner with this id; code `content.banner_not_found`.", body = Problem),
        (status = 412, description = "The banner changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid, or the image is missing, not yours to see or not a picture; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
        (status = 503, description = "The files module is not running, so images cannot be set; code `content.files_unavailable`.", body = Problem),
    )
)]
async fn update_banner(
    State(service): State<Arc<BannerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<BannerRequest>,
) -> Result<Tagged<BannerResponse>, Error> {
    principal.may_attempt(&CONTENT_PLACEMENTS_MANAGE)?;
    let expected = if_match.required()?;
    Ok(tagged(service.replace(&tenant, &principal, id, input.into(), expected).await?))
}

/// Delete a banner.
///
/// Requires `content.placements.manage` and the `If-Match` header. Its image is detached from it (the file stays).
#[endpoint(
    delete,
    path = "/banners/{id}",
    permission = "content.placements.manage",
    params(("id" = Uuid, Path, description = "Id of the banner."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the banner since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No banner with this id; code `content.banner_not_found`.", body = Problem),
        (status = 412, description = "The banner changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_banner(
    State(service): State<Arc<BannerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CONTENT_PLACEMENTS_MANAGE)?;
    let expected = if_match.required()?;
    service.delete(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

// ---- tool MCP -------------------------------------------------------------------------------------------------

/// The banners of a placement (tool).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListBannersInput {
    /// Key of the placement.
    key: String,
    /// Only banners of this language.
    locale: Option<String>,
    /// Page size, 1 to 200.
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
    /// Unit of the organization tree (website) of the placement. Omitted: the tenant's root unit (the placement shared
    /// by every website of the tenant).
    org_id: Option<Uuid>,
}

/// A banner to read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BannerId {
    /// Id of the banner.
    id: Uuid,
}

// Các trường như `BannerRequest` của REST, viết phẳng: MCP không nhận kiểu lồng (`$ref`) hay `flatten`.

/// A new banner (tool).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateBannerInput {
    /// Key of the placement.
    key: String,
    /// Language; omitted: the default language of the website.
    locale: Option<String>,
    /// 1 to 200 characters; also the alternative text of the image.
    title: String,
    /// At most 500 characters.
    #[serde(default)]
    subtitle: String,
    /// A `/` path of the website or an `http(s)` address; omitted or empty: no link.
    #[serde(default)]
    link_url: String,
    /// Id of a PNG, JPEG, GIF, WebP or AVIF file of the files module that you may see; omitted: a text banner.
    #[serde(default)]
    image_file_id: Option<Uuid>,
    /// Like `image_file_id`, for small screens (phones); only together with it. Omitted: the main image is used there too.
    #[serde(default)]
    mobile_image_file_id: Option<Uuid>,
    /// Shown from this moment (RFC 3339); omitted: right away.
    #[serde(default)]
    starts_at: Option<Timestamp>,
    /// Shown until this moment, excluded; omitted: with no end.
    #[serde(default)]
    ends_at: Option<Timestamp>,
    /// `false` hides it; default `true`.
    #[serde(default = "yes")]
    enabled: bool,
    /// Unit of the organization tree (website) of the placement. Omitted: the tenant's root unit (the placement shared
    /// by every website of the tenant).
    org_id: Option<Uuid>,
}

/// A banner's new content (tool): replaces the whole content.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateBannerInput {
    /// Id of the banner.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed the banner since, the error is `precondition_failed`.
    version: String,
    /// Language; omitted: the default language of the website.
    locale: Option<String>,
    /// 1 to 200 characters.
    title: String,
    /// At most 500 characters; omitted: cleared.
    #[serde(default)]
    subtitle: String,
    /// A `/` path or an `http(s)` address; omitted: cleared.
    #[serde(default)]
    link_url: String,
    /// Image file id; omitted: no image.
    #[serde(default)]
    image_file_id: Option<Uuid>,
    /// Image file id for small screens (phones), only together with `image_file_id`; omitted: the main image is used.
    #[serde(default)]
    mobile_image_file_id: Option<Uuid>,
    /// Omitted: right away.
    #[serde(default)]
    starts_at: Option<Timestamp>,
    /// Omitted: with no end.
    #[serde(default)]
    ends_at: Option<Timestamp>,
    /// Default `true`.
    #[serde(default = "yes")]
    enabled: bool,
}

/// A banner to delete.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteBannerInput {
    /// Id of the banner.
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
}

/// The new order of the banners of one language (tool).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReorderBannersInput {
    /// Key of the placement.
    key: String,
    /// The placement's `version` you read, or `*`.
    version: String,
    /// Language of the banners to order.
    locale: String,
    /// Every banner of the placement in this language, each once, first shown first.
    banner_ids: Vec<Uuid>,
    /// Unit of the organization tree (website) of the placement. Omitted: the tenant's root unit (the placement shared
    /// by every website of the tenant).
    org_id: Option<Uuid>,
}

pub(crate) fn tools(service: &Arc<BannerService>) -> Vec<Tool> {
    let (list, get, create, update, delete, reorder) = (
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
    );
    vec![
        Tool::new(
            "list_banners",
            "List the banners of a display placement (all of them, enabled or not), with their order (`position`), \
             time window and whether they show now.",
            move |tenant: TenantContext, principal: Principal, input: ListBannersInput| {
                let service = list.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let page =
                        service.list(
                        &tenant,
                        &principal,
                        input.org_id,
                        &input.key,
                        input.locale.as_deref(),
                        &request,
                    ).await?;
                    Ok::<Page<BannerResponse>, Error>(page.map(BannerResponse::from))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "get_banner",
            "Get one banner by id, with its `version`.",
            move |tenant: TenantContext, principal: Principal, input: BannerId| {
                let service = get.clone();
                async move { Ok::<_, Error>(BannerResponse::from(service.get(&tenant, &principal, input.id).await?)) }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "create_banner",
            "Add a banner to a display placement, last in its language: `title`, optional `subtitle`, `link_url` (a \
             `/` path or an http(s) address), `image_file_id` (a PNG, JPEG, GIF, WebP or AVIF file you may see), \
             `mobile_image_file_id` (another one for phones), \
             time window `starts_at` / `ends_at` (UTC) and `enabled`.",
            move |tenant: TenantContext, principal: Principal, input: CreateBannerInput| {
                let service = create.clone();
                // Qua MCP là một AI agent: event ghi đúng loại bên gọi (`ai_label.rs`).
                let principal = crate::ai_label::via_tool(principal);
                async move {
                    let key = input.key.clone();
                    let banner_input = BannerInput {
                        locale: input.locale,
                        title: input.title,
                        subtitle: input.subtitle,
                        link_url: input.link_url,
                        image_file_id: input.image_file_id,
                        mobile_image_file_id: input.mobile_image_file_id,
                        starts_at: input.starts_at,
                        ends_at: input.ends_at,
                        enabled: input.enabled,
                        ai_label: None,
                    };
                    let banner =
                        service.create(&tenant, &principal, input.org_id, &key, banner_input).await?;
                    Ok::<_, Error>(BannerResponse::from(banner))
                }
            },
        )
        .requires(CONTENT_PLACEMENTS_MANAGE),
        Tool::new(
            "update_banner",
            "Replace the WHOLE content of a banner (a field left out is cleared, so read it first with `get_banner`); \
             its order stays. Send the `version` you read (`precondition_failed` if it changed).",
            move |tenant: TenantContext, principal: Principal, input: UpdateBannerInput| {
                let service = update.clone();
                // Qua MCP là một AI agent: event ghi đúng loại bên gọi (`ai_label.rs`).
                let principal = crate::ai_label::via_tool(principal);
                async move {
                    let expected = expected_version(&input.version)?;
                    let banner_input = BannerInput {
                        locale: input.locale,
                        title: input.title,
                        subtitle: input.subtitle,
                        link_url: input.link_url,
                        image_file_id: input.image_file_id,
                        mobile_image_file_id: input.mobile_image_file_id,
                        starts_at: input.starts_at,
                        ends_at: input.ends_at,
                        enabled: input.enabled,
                        ai_label: None,
                    };
                    let banner =
                        service.replace(&tenant, &principal, input.id, banner_input, expected).await?;
                    Ok::<_, Error>(BannerResponse::from(banner))
                }
            },
        )
        .idempotent()
        .requires(CONTENT_PLACEMENTS_MANAGE),
        Tool::new(
            "delete_banner",
            "Delete a banner. Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: DeleteBannerInput| {
                let service = delete.clone();
                // Qua MCP là một AI agent: event ghi đúng loại bên gọi (`ai_label.rs`).
                let principal = crate::ai_label::via_tool(principal);
                async move {
                    let expected = expected_version(&input.version)?;
                    service.delete(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(Deleted { deleted: true })
                }
            },
        )
        .destructive()
        .requires(CONTENT_PLACEMENTS_MANAGE),
        Tool::new(
            "reorder_banners",
            "Put the banners of one language of a placement in a new order: list every banner of that language once, \
             first shown first. Send the placement's `version` you read (`precondition_failed` if someone reordered \
             it since).",
            move |tenant: TenantContext, principal: Principal, input: ReorderBannersInput| {
                let service = reorder.clone();
                // Qua MCP là một AI agent: event ghi đúng loại bên gọi (`ai_label.rs`).
                let principal = crate::ai_label::via_tool(principal);
                async move {
                    let expected = expected_version(&input.version)?;
                    let ordered = service
                        .reorder(
                            &tenant,
                            &principal,
                            PlacementRef { org: input.org_id, key: &input.key },
                            &input.locale,
                            &input.banner_ids,
                            expected,
                        )
                        .await?;
                    Ok::<_, Error>(order_response(ordered).data)
                }
            },
        )
        .idempotent()
        .requires(CONTENT_PLACEMENTS_MANAGE),
    ]
}
