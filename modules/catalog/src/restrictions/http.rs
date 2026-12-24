//! Endpoint của việc ẩn vì lý do pháp lý, dưới `/api/v1/catalog/…`. Dòng `///` vào tài liệu OpenAPI (tiếng Anh).

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::access::{ActorKind, Principal, ScopedPermission};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, changed};
use content::api::{TakedownRequest, TakedownSource};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::entity::{Restriction, TargetKind};
use super::service::{Evidence, Restricted, RestrictionFilter, RestrictionService, Target};
use crate::options::from_json;
use crate::permissions::{CATALOG_READ, CATALOG_RESTRICTIONS_LIFT, CATALOG_RESTRICTIONS_MANAGE};
use crate::versions::snapshot::{
    CategoryVersionContent, ProductVersionContent, ProductVersionLabel,
};

pub(super) fn routes(service: Arc<RestrictionService>) -> Routes {
    // Ẩn có hạn luật đặt: không dừng vì khách đang ở chế độ chỉ đọc (website của họ vẫn hiện). Gỡ ẩn cũng vậy, để ẩn nhầm còn sửa lại được.
    let duties = routes![restrict_product, restrict_category, lift_catalog_restriction]
        .allowed_while_read_only();
    let others = routes![
        list_catalog_restrictions,
        get_catalog_restriction,
        erase_catalog_restriction_evidence,
    ];
    duties.merge(others).with_state(service)
}

// ---- kiểu --------------------------------------------------------------------------------------------------------------

/// Who said that it breaks the law.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CatalogRestrictionSource {
    /// A competent authority asked for it.
    Authority,
    /// Someone it harms, or a rights holder, complained.
    Complaint,
    /// Found by the shop itself.
    SelfFound,
}

/// Why a product or category is hidden, and where.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestrictCatalogRequest {
    /// Unit of the organization tree where it is hidden: on the websites of this unit and of the units below. Omitted: the unit of
    /// the product or category itself, which hides it on EVERY website.
    #[serde(default)]
    pub org_id: Option<Uuid>,
    /// `authority` (a competent authority asked for it), `complaint` (someone it harms, or a rights holder) or `self_found`.
    pub source: CatalogRestrictionSource,
    /// Only for `authority`: an emergency request (threat to national security), due in 6 hours instead of 24.
    #[serde(default)]
    pub urgent: bool,
    /// `illegal`, `false_information`, `defamation`, `privacy`, `intellectual_property` or `other`.
    #[schema(example = "intellectual_property")]
    pub reason: String,
    /// The law (document, article) or decision it is hidden under, 1 to 500 characters.
    pub basis: String,
    /// Name of the authority that asked for it, at most 200 characters; required for `authority`.
    pub authority: Option<String>,
    /// How the request came: `document`, `phone` or `electronic`.
    pub channel: Option<String>,
    /// Number of the document of the authorities, or your code of the complaint, at most 200 characters. Do not write personal
    /// data of the complainant here.
    pub reference: Option<String>,
    /// Note for the record, at most 1000 characters. Do not write personal data of the complainant here.
    pub note: Option<String>,
    /// When the request was received (within the last 30 days); the deadline counts from here. Omitted: now.
    pub received_at: Option<Timestamp>,
}

impl RestrictCatalogRequest {
    /// Nơi áp dụng và lệnh, chưa kiểm.
    pub(super) fn split(self) -> Result<(Option<Uuid>, TakedownRequest), Error> {
        let source = match (self.source, self.urgent) {
            (CatalogRestrictionSource::Authority, urgent) => TakedownSource::Authority { urgent },
            (CatalogRestrictionSource::Complaint, false) => TakedownSource::Complaint,
            (CatalogRestrictionSource::SelfFound, false) => TakedownSource::SelfFound,
            (_, true) => {
                return Err(Error::validation(vec![FieldError::new(
                    "urgent",
                    "source",
                    "can be `true` only for a request of the authorities",
                )]));
            }
        };
        let request = TakedownRequest {
            source,
            reason: self.reason,
            basis: self.basis,
            authority: self.authority,
            channel: self.channel,
            reference: self.reference,
            note: self.note,
            received_at: self.received_at,
        };
        Ok((self.org_id, request))
    }
}

/// Why a restriction is lifted.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LiftCatalogRestrictionRequest {
    /// Why it may be shown again (complaint rejected, request withdrawn, violation removed…), 1 to 1000 characters.
    lift_reason: String,
    /// The document or decision that lets it be shown again, at most 500 characters. Required when the authorities asked for the
    /// restriction.
    lift_basis: Option<String>,
}

/// Why evidence is erased.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EraseCatalogEvidenceRequest {
    /// Who asked for it and on what ground, without their personal data, 1 to 1000 characters.
    erase_reason: String,
}

/// The version of the product or category an approval covers.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct TargetVersionQuery {
    /// The `version` of the product or category you read, the same as in `If-Match`. Required for an AI agent: the approval of a
    /// person covers this version only, so changing it after the approval stops the call.
    version: Option<String>,
}

/// Phiên bản được hiện lại. Yêu cầu duyệt của agent gắn với địa chỉ request (core không gắn `If-Match`), nên phiên bản phải nằm trong địa chỉ:
/// không thì agent xin duyệt chữ A, sửa thành B rồi dùng lại lần duyệt đó.
fn version_to_show(
    principal: &Principal,
    if_match: IfMatch,
    query: &TargetVersionQuery,
) -> Result<Option<Timestamp>, Error> {
    let expected = if_match.required()?;
    let Some(version) = &query.version else {
        if principal.actor_kind() != ActorKind::Agent {
            return Ok(expected);
        }
        return Err(Error::validation(vec![FieldError::new(
            "version",
            "required",
            "must be the version of the product or category to show again",
        )]));
    };
    match IfMatch::from_value(version) {
        IfMatch::Version(version) if expected.is_none_or(|expected| expected == version) => {
            Ok(Some(version))
        }
        _ => Err(changed()),
    }
}

/// The record of one legal restriction of a product or category.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogRestrictionResponse {
    id: Uuid,
    /// Unit of the organization tree where it applies, with the units below.
    org_id: Uuid,
    /// It hides the product or category on every website, not only on those of `org_id`.
    everywhere: bool,
    /// Set when it hides a product.
    product_id: Option<Uuid>,
    /// Set when it hides a category.
    category_id: Option<Uuid>,
    /// Name when it was hidden.
    name: String,
    /// The slug of its page in each language when it was hidden; empty when buyers had not seen it.
    #[schema(example = json!({"vi": "chao-gang"}))]
    slugs: BTreeMap<String, String>,
    /// `authority`, `complaint` or `self_found`.
    #[schema(example = "authority")]
    source: String,
    urgent: bool,
    /// `illegal`, `false_information`, `defamation`, `privacy`, `intellectual_property` or `other`.
    #[schema(example = "intellectual_property")]
    reason: String,
    basis: String,
    /// The authority that asked for it.
    authority: Option<String>,
    /// How the request came: `document`, `phone` or `electronic`.
    channel: Option<String>,
    reference: Option<String>,
    note: Option<String>,
    received_at: Timestamp,
    /// When it had to be hidden, from the source and `received_at`.
    due_at: Timestamp,
    /// When it was hidden.
    created_at: Timestamp,
    restricted_by: Uuid,
    /// Kind of caller that hid it: `user`, `agent`…
    restricted_by_kind: String,
    /// `null` while it still applies.
    lifted_at: Option<Timestamp>,
    lifted_by: Option<Uuid>,
    lifted_by_kind: Option<String>,
    lift_reason: Option<String>,
    /// What let it be shown again; always set when the authorities asked for the restriction.
    lift_basis: Option<String>,
    /// When the evidence (with `name` and `slugs`) was erased before its time; `null` otherwise.
    content_erased_at: Option<Timestamp>,
    content_erased_by: Option<Uuid>,
    content_erased_by_kind: Option<String>,
    erase_reason: Option<String>,
}

impl From<Restriction> for CatalogRestrictionResponse {
    fn from(row: Restriction) -> Self {
        let product = row.target_kind == TargetKind::Product.as_str();
        CatalogRestrictionResponse {
            id: row.id,
            org_id: row.org_id,
            everywhere: row.whole,
            product_id: product.then_some(row.target_id),
            category_id: (!product).then_some(row.target_id),
            name: row.name,
            slugs: from_json(&row.slugs).unwrap_or_default(),
            source: row.source,
            urgent: row.urgent,
            reason: row.reason,
            basis: row.basis,
            authority: row.authority,
            channel: row.channel,
            reference: row.reference,
            note: row.note,
            received_at: row.received_at,
            due_at: row.due_at,
            created_at: row.created_at,
            restricted_by: row.restricted_by,
            restricted_by_kind: row.restricted_by_kind,
            lifted_at: row.lifted_at,
            lifted_by: row.lifted_by,
            lifted_by_kind: row.lifted_by_kind,
            lift_reason: row.lift_reason,
            lift_basis: row.lift_basis,
            content_erased_at: row.content_erased_at,
            content_erased_by: row.content_erased_by,
            content_erased_by_kind: row.content_erased_by_kind,
            erase_reason: row.erase_reason,
        }
    }
}

/// A picture that is still public.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogVisibleImageResponse {
    /// Id of the file in the core file service.
    file_id: Uuid,
    /// Its public address.
    url: String,
}

/// A restriction after a change.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RestrictedCatalogResponse {
    restriction: CatalogRestrictionResponse,
    /// Whether it is hidden on every website now: another restriction may be left.
    hidden: bool,
    /// After hiding: its pictures that anyone with the address can still open, because another record shows the same file, or
    /// because it is hidden on some websites only. Those that break the law too: hide the other product, or make the file private
    /// (`DELETE /files/{file_id}/public`).
    visible_images: Vec<CatalogVisibleImageResponse>,
}

impl From<Restricted> for RestrictedCatalogResponse {
    fn from(done: Restricted) -> Self {
        let images = done.visible_images.into_iter();
        RestrictedCatalogResponse {
            restriction: done.restriction.into(),
            hidden: done.still_hidden,
            visible_images: images
                .map(|(file_id, url)| CatalogVisibleImageResponse { file_id, url })
                .collect(),
        }
    }
}

/// A restriction with its evidence.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogRestrictionDetailResponse {
    restriction: CatalogRestrictionResponse,
    /// What buyers saw of the product when it was hidden, prices excepted (`GET /price-history`); kept as evidence until 24 months
    /// after the restriction is lifted. `null`: it is a category, buyers had not seen the product, or the evidence was erased.
    product: Option<ProductVersionContent>,
    /// The mandatory label of the product at that moment.
    label: Option<ProductVersionLabel>,
    /// `true`: documents were left out of `label`, because you may not read them (`catalog.documents.read`).
    documents_hidden: bool,
    /// What buyers saw of the category.
    category: Option<CategoryVersionContent>,
}

impl CatalogRestrictionDetailResponse {
    pub(super) fn of(
        (restriction, evidence, documents_hidden): (Restriction, Option<Evidence>, bool),
    ) -> Self {
        let evidence = evidence.unwrap_or_default();
        CatalogRestrictionDetailResponse {
            restriction: restriction.into(),
            product: evidence.product,
            label: evidence.label,
            documents_hidden,
            category: evidence.category,
        }
    }
}

/// Which restrictions.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct CatalogRestrictionsQuery {
    /// Only those of this product.
    product_id: Option<Uuid>,
    /// Only those of this category (also after it was deleted).
    category_id: Option<Uuid>,
    /// `true`: only those still in force; `false`: only those lifted.
    active: Option<bool>,
}

/// Chốt sớm: `catalog.read` và `permission` ở đâu đó. Hỏi `catalog.read` TRƯỚC khi tìm dòng: không thì người thiếu nó nhận 403 với id có thật
/// và 404 với id không có, tức là dò được dòng nào tồn tại.
fn may_read_and(principal: &Principal, permission: &ScopedPermission) -> Result<(), Error> {
    principal.may_attempt(&CATALOG_READ)?;
    principal.may_attempt(permission)
}

/// Như [`may_read_and`] cho việc đọc sổ: quyền ẩn hay quyền gỡ ẩn.
fn may_read_ledger(principal: &Principal) -> Result<(), Error> {
    principal.may_attempt(&CATALOG_READ)?;
    principal
        .may_attempt(&CATALOG_RESTRICTIONS_MANAGE)
        .or_else(|_| principal.may_attempt(&CATALOG_RESTRICTIONS_LIFT))
}

// ---- endpoint ----------------------------------------------------------------------------------------------------------

/// Hide a product for legal reasons.
///
/// Requires `catalog.restrictions.manage`, `catalog.read` and the `If-Match` header. Buyers get `451` at its address at once; a
/// shared cache in front of the server may show the old answer for a few minutes more, so purge the address there when
/// `catalog.product_restricted` arrives. The product leaves lists, filters, search, suggestions, collections, related products and
/// the sitemap, no bundle with it can be bought, and other modules are told not to sell it. It cannot be put on sale or deleted
/// until the restriction is lifted; it can still be corrected. Its pictures stop being public at their own addresses, unless it is
/// hidden on some websites only; `visible_images` names those still open. Works while the tenant is read-only. Sends
/// `catalog.product_restricted`.
#[endpoint(
    post,
    path = "/products/{id}/restrictions",
    permission = "catalog.restrictions.manage",
    params(("id" = Uuid, Path, description = "Id of the product."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = RestrictCatalogRequest,
    responses(
        (status = 200, description = "The restriction.", body = Data<RestrictedCatalogResponse>),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The input is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn restrict_product(
    State(service): State<Arc<RestrictionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<RestrictCatalogRequest>,
) -> Result<Data<RestrictedCatalogResponse>, Error> {
    may_read_and(&principal, &CATALOG_RESTRICTIONS_MANAGE)?;
    let expected = if_match.required()?;
    let (org, input) = input.split()?;
    let target = Target::Product(id);
    let done = service.restrict(&tenant, &principal, target, org, input, expected).await?;
    Ok(Data { data: done.into() })
}

/// Hide a category for legal reasons.
///
/// Requires `catalog.restrictions.manage`, `catalog.read` and the `If-Match` header. Buyers get `451` at its address; it leaves
/// lists, breadcrumbs and the sitemap, and the categories below it have no page either. The products in it stay on sale: hide
/// each one that breaks the law too. It cannot be deleted until the restriction is lifted. Its picture stops being public, unless it
/// is hidden on some websites only. Works while the tenant is read-only. Sends `catalog.category_restricted`.
#[endpoint(
    post,
    path = "/categories/{id}/restrictions",
    permission = "catalog.restrictions.manage",
    params(("id" = Uuid, Path, description = "Id of the category."), ("If-Match" = String, Header, description = "The `ETag` of the category you read (`*`: whatever the version). Missing: `428`; someone changed the category since: `412`.")),
    request_body = RestrictCatalogRequest,
    responses(
        (status = 200, description = "The restriction.", body = Data<RestrictedCatalogResponse>),
        (status = 404, description = "No category with this id; code `catalog.category_not_found`.", body = Problem),
        (status = 412, description = "The category changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The input is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn restrict_category(
    State(service): State<Arc<RestrictionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<RestrictCatalogRequest>,
) -> Result<Data<RestrictedCatalogResponse>, Error> {
    may_read_and(&principal, &CATALOG_RESTRICTIONS_MANAGE)?;
    let expected = if_match.required()?;
    let (org, input) = input.split()?;
    let target = Target::Category(id);
    let done = service.restrict(&tenant, &principal, target, org, input, expected).await?;
    Ok(Data { data: done.into() })
}

/// Lift a legal restriction of a product or category.
///
/// Requires `catalog.restrictions.lift`, `catalog.read` and `If-Match` with the version of the PRODUCT or CATEGORY. With no other
/// restriction left, buyers see it as it is now: correct it first. Works while the tenant is read-only. An AI agent waits for a
/// person's approval and must send `version`, or the approved call is refused. Sends `catalog.product_restriction_lifted` or
/// `catalog.category_restriction_lifted`.
#[endpoint(
    post,
    path = "/restrictions/{id}/lift",
    permission = "catalog.restrictions.lift",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the restriction."), ("If-Match" = String, Header, description = "The `ETag` of the product or category (`*`: whatever the version). Missing: `428`; someone changed it since: `412`."), TargetVersionQuery),
    request_body = LiftCatalogRestrictionRequest,
    responses(
        (status = 200, description = "The lifted restriction.", body = Data<RestrictedCatalogResponse>),
        (status = 404, description = "No restriction with this id; code `catalog.restriction_not_found`.", body = Problem),
        (status = 409, description = "It was already lifted; code `catalog.restriction_lifted`.", body = Problem),
        (status = 412, description = "The product or category changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The input is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn lift_catalog_restriction(
    State(service): State<Arc<RestrictionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(version): Query<TargetVersionQuery>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<LiftCatalogRestrictionRequest>,
) -> Result<Data<RestrictedCatalogResponse>, Error> {
    may_read_and(&principal, &CATALOG_RESTRICTIONS_LIFT)?;
    let expected = version_to_show(&principal, if_match, &version)?;
    let (reason, basis) = (&input.lift_reason, input.lift_basis);
    let done = service.lift(&tenant, &principal, id, reason, basis, expected).await?;
    Ok(Data { data: done.into() })
}

/// List the legal restrictions of products and categories.
///
/// Requires `catalog.read` and `catalog.restrictions.manage` or `catalog.restrictions.lift`. Those of the caller's units, newest
/// first; kept until 24 months after they are lifted.
#[endpoint(
    get,
    path = "/restrictions",
    permission = ["catalog.restrictions.manage", "catalog.restrictions.lift"],
    params(CatalogRestrictionsQuery, PageQuery),
    responses(
        (status = 200, description = "One page of restrictions.", body = Page<CatalogRestrictionResponse>),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_catalog_restrictions(
    State(service): State<Arc<RestrictionService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<CatalogRestrictionsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<CatalogRestrictionResponse>, Error> {
    may_read_ledger(&principal)?;
    let page = PageRequest::try_from(page)?;
    let filter = RestrictionFilter {
        product_id: query.product_id,
        category_id: query.category_id,
        active: query.active,
    };
    let found = service.list(&tenant, &principal, filter, &page).await?;
    Ok(found.map(CatalogRestrictionResponse::from))
}

/// Get a legal restriction of a product or category with its evidence.
///
/// Requires `catalog.read` and `catalog.restrictions.manage` or `catalog.restrictions.lift`.
#[endpoint(
    get,
    path = "/restrictions/{id}",
    permission = ["catalog.restrictions.manage", "catalog.restrictions.lift"],
    params(("id" = Uuid, Path, description = "Id of the restriction.")),
    responses(
        (status = 200, description = "The restriction.", body = Data<CatalogRestrictionDetailResponse>),
        (status = 404, description = "No restriction with this id; code `catalog.restriction_not_found`.", body = Problem),
    )
)]
async fn get_catalog_restriction(
    State(service): State<Arc<RestrictionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<CatalogRestrictionDetailResponse>, Error> {
    may_read_ledger(&principal)?;
    let found = service.get(&tenant, &principal, id).await?;
    Ok(Data { data: CatalogRestrictionDetailResponse::of(found) })
}

/// Erase the evidence kept with a legal restriction of a product or category.
///
/// Requires `catalog.restrictions.lift` and `catalog.read`. Erases the kept copy (with its name and slugs) for good, before its
/// retention period ends: for someone who has the right to have it destroyed (personal data, honor). Only after the restriction was
/// lifted: until then it is evidence. The rest of the record stays, with who erased it and why. The product, and its published
/// versions, are not touched. Again does nothing. Sends `catalog.restriction_evidence_erased`.
#[endpoint(
    post,
    path = "/restrictions/{id}/erase-evidence",
    permission = "catalog.restrictions.lift",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the restriction.")),
    request_body = EraseCatalogEvidenceRequest,
    responses(
        (status = 200, description = "The restriction without its evidence.", body = Data<CatalogRestrictionResponse>),
        (status = 404, description = "No restriction with this id; code `catalog.restriction_not_found`.", body = Problem),
        (status = 409, description = "The restriction is still in force; code `catalog.restriction_active`.", body = Problem),
        (status = 422, description = "The input is invalid; see `errors`.", body = Problem),
    )
)]
async fn erase_catalog_restriction_evidence(
    State(service): State<Arc<RestrictionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<EraseCatalogEvidenceRequest>,
) -> Result<Data<CatalogRestrictionResponse>, Error> {
    may_read_and(&principal, &CATALOG_RESTRICTIONS_LIFT)?;
    let erased = service.erase_content(&tenant, &principal, id, &input.erase_reason).await?;
    Ok(Data { data: erased.into() })
}
