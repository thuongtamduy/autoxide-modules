//! Endpoint của bản đã đăng, dưới `/api/v1/catalog/…`. Dòng `///` vào tài liệu OpenAPI (tiếng Anh).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::entity::VersionLine;
use super::read::{Moment, VersionFull, VersionService};
use super::snapshot::{
    CatalogVersionLabelLine, CategoryVersionContent, ProductVersionContent, ProductVersionLabel,
};
use crate::options::Names;
use crate::permissions::{CATALOG_DOCUMENTS_READ, CATALOG_DOCUMENTS_WRITE, CATALOG_READ};
use crate::products_dto::PriceResponse;
use crate::restrictions::entity::TargetKind;

pub(super) fn routes(service: Arc<VersionService>) -> Routes {
    routes![
        list_product_versions,
        get_product_version,
        get_product_at,
        list_category_versions,
        get_category_version,
        get_category_at,
        erase_document_holder,
    ]
    .with_state(service)
}

/// When buyers saw one version of a product or category page.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogVersionResponse {
    id: Uuid,
    /// Buyers saw it from this moment.
    shown_from: Timestamp,
    /// Until this moment; `null`: it is the one shown now.
    shown_to: Option<Timestamp>,
}

impl From<VersionLine> for CatalogVersionResponse {
    fn from(row: VersionLine) -> Self {
        CatalogVersionResponse { id: row.id, shown_from: row.shown_from, shown_to: row.shown_to }
    }
}

/// A document the law has shops publish, as buyers saw it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct VersionDocumentResponse {
    document_id: Uuid,
    kind: String,
    number: String,
    issuer: String,
    /// Whom it was issued to; `null`: none was stated, or the name was erased on request.
    holder: Option<String>,
    issued_on: Option<Date>,
    expires_on: Option<Date>,
}

/// The mandatory label and what else the law has buyers told, kept at least 5 years.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct VersionLabelResponse {
    /// Name of the product, by language.
    names: Names,
    lines: Vec<CatalogVersionLabelLine>,
    /// Sentences shown word for word, such as warnings, by language.
    statements: Vec<Names>,
    min_age: Option<i32>,
    /// Visitors stated their name and age before they saw it.
    age_declaration: bool,
    /// An order placed online could not be paid in cash.
    no_cash: bool,
    max_per_order: Option<i64>,
    /// Code of the reason the law frees the goods from labels.
    exemption: Option<String>,
    /// Empty when you may not read documents (`catalog.documents.read`): see `documents_hidden`.
    documents: Vec<VersionDocumentResponse>,
    /// `true`: there are documents, but you may not read them.
    documents_hidden: bool,
}

/// One version of a product page.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProductVersionResponse {
    version: CatalogVersionResponse,
    label: VersionLabelResponse,
    /// The rest of the page; `null`: past its retention period (1 year after it was replaced), only the label is left.
    content: Option<ProductVersionContent>,
}

impl From<VersionFull> for ProductVersionResponse {
    fn from(full: VersionFull) -> Self {
        let VersionFull { line, label, product, holders, documents_hidden, .. } = full;
        let ProductVersionLabel {
            names,
            lines,
            statements,
            min_age,
            age_declaration,
            no_cash,
            max_per_order,
            exemption,
            documents,
        } = label;
        let documents = documents.into_iter().map(|one| VersionDocumentResponse {
            holder: one.holder_id.and_then(|id| holders.get(&id).cloned()),
            document_id: one.document_id,
            kind: one.kind,
            number: one.number,
            issuer: one.issuer,
            issued_on: one.issued_on,
            expires_on: one.expires_on,
        });
        ProductVersionResponse {
            version: line.into(),
            label: VersionLabelResponse {
                names,
                lines,
                statements,
                min_age,
                age_declaration,
                no_cash,
                max_per_order,
                exemption,
                documents: documents.collect(),
                documents_hidden,
            },
            content: product,
        }
    }
}

/// One version of a category page.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CategoryVersionResponse {
    version: CatalogVersionResponse,
    /// The page; `null`: past its retention period (1 year after it was replaced).
    content: Option<CategoryVersionContent>,
}

impl From<VersionFull> for CategoryVersionResponse {
    fn from(full: VersionFull) -> Self {
        CategoryVersionResponse { version: full.line.into(), content: full.category }
    }
}

/// What a buyer paid for one variant.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct VariantPriceAt {
    variant_id: Uuid,
    price: PriceResponse,
}

/// What buyers saw of a product at one moment.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProductAtResponse {
    /// The moment asked for.
    at: Timestamp,
    /// The unit whose website and prices this is.
    org_id: Uuid,
    /// `null`: buyers did not see the product then, or that version is past its retention period.
    shown: Option<ProductVersionResponse>,
    /// It was hidden there then for legal reasons, or a rule of the law pack kept it from being displayed on that day, whatever `shown`
    /// says. A restriction is known until 24 months after it was lifted; such a rule is read from the groups its categories are in now.
    restricted: bool,
    /// What a buyer paid there then, from the price history, in the currency the shop sells in now; without the prices of price
    /// lists. A variant without a price then is left out.
    prices: Vec<VariantPriceAt>,
}

impl ProductAtResponse {
    pub(super) fn of(at: Timestamp, moment: Moment) -> Self {
        let currency = moment.currency;
        let prices = moment.prices.iter().map(|(variant_id, decision)| VariantPriceAt {
            variant_id: *variant_id,
            price: PriceResponse::charged_then(currency, decision),
        });
        ProductAtResponse {
            at,
            org_id: moment.org_id,
            restricted: moment.restricted,
            prices: prices.collect(),
            shown: moment.version.map(ProductVersionResponse::from),
        }
    }
}

/// What buyers saw of a category at one moment.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CategoryAtResponse {
    /// The moment asked for.
    at: Timestamp,
    /// The unit whose website this is.
    org_id: Uuid,
    /// `null`: nobody had seen the category then, it was deleted, or that version is past its retention period.
    shown: Option<CategoryVersionResponse>,
    /// It was hidden there then for legal reasons, or a rule of the law pack kept its goods from being displayed on that day, whatever `shown` says.
    restricted: bool,
}

impl CategoryAtResponse {
    pub(super) fn of(at: Timestamp, moment: Moment) -> Self {
        CategoryAtResponse {
            at,
            org_id: moment.org_id,
            restricted: moment.restricted,
            shown: moment.version.map(CategoryVersionResponse::from),
        }
    }
}

/// The moment to look at.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct AtQuery {
    /// The moment (RFC 3339).
    #[param(example = "2026-12-01T08:00:00+07:00")]
    at: Timestamp,
    /// The unit whose website you mean: that of the product or category, or one below it. Omitted: its own.
    org_id: Option<Uuid>,
}

/// Why a name is erased.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EraseHolderRequest {
    /// Who asked for it and on what ground, without their personal data, 1 to 1000 characters.
    erase_reason: String,
}

/// How many names were erased.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ErasedHolderResponse {
    /// `0`: there was nothing left to erase.
    pub(super) erased: u64,
}

/// List the published versions of a product.
///
/// Requires `catalog.read`. Each time something buyers see changes (names, texts, the mandatory label, warnings, pictures, variants,
/// whether it is sold), the version they saw is kept: its label for 5 years after it was replaced, the rest for 1 year. Nobody can
/// change or delete one. Newest first. Prices are in `GET /price-history`.
#[endpoint(
    get,
    path = "/products/{id}/versions",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the product."), PageQuery),
    responses(
        (status = 200, description = "One page of versions.", body = Page<CatalogVersionResponse>),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_product_versions(
    State(service): State<Arc<VersionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<CatalogVersionResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let page = PageRequest::try_from(page)?;
    let found = service.list(&tenant, &principal, (TargetKind::Product, id), &page).await?;
    Ok(found.map(CatalogVersionResponse::from))
}

/// Get one published version of a product.
///
/// Requires `catalog.read`; its documents also need `catalog.documents.read`. Files of pictures are named by id only: a file removed
/// since may no longer exist.
#[endpoint(
    get,
    path = "/products/{id}/versions/{version_id}",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the product."), ("version_id" = Uuid, Path, description = "Id of the version.")),
    responses(
        (status = 200, description = "The version.", body = Data<ProductVersionResponse>),
        (status = 404, description = "No product with this id (`catalog.product_not_found`), or it has no such version (`catalog.version_not_found`).", body = Problem),
    )
)]
async fn get_product_version(
    State(service): State<Arc<VersionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, version)): Path<(Uuid, Uuid)>,
) -> Result<Data<ProductVersionResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let found = service.get(&tenant, &principal, (TargetKind::Product, id), version).await?;
    Ok(Data { data: found.into() })
}

/// See a product as buyers saw it at one moment.
///
/// Requires `catalog.read`; its documents also need `catalog.documents.read`. The version shown then, with the prices of that
/// moment from the price history.
#[endpoint(
    get,
    path = "/products/{id}/shown-at",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the product."), AtQuery),
    responses(
        (status = 200, description = "What buyers saw.", body = Data<ProductAtResponse>),
        (status = 404, description = "No product with this id that the unit sells; code `catalog.product_not_found`.", body = Problem),
        (status = 422, description = "A parameter is missing or invalid; see `errors`.", body = Problem),
    )
)]
async fn get_product_at(
    State(service): State<Arc<VersionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<AtQuery>,
) -> Result<Data<ProductAtResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let target = (TargetKind::Product, id);
    let moment = service.at(&tenant, &principal, target, query.at, query.org_id).await?;
    Ok(Data { data: ProductAtResponse::of(query.at, moment) })
}

/// List the published versions of a category.
///
/// Requires `catalog.read`. Like `GET /products/{id}/versions`: kept for 1 year after each was replaced (its row for 5). They stay when
/// the category is deleted.
#[endpoint(
    get,
    path = "/categories/{id}/versions",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the category."), PageQuery),
    responses(
        (status = 200, description = "One page of versions.", body = Page<CatalogVersionResponse>),
        (status = 404, description = "No category with this id; code `catalog.category_not_found`.", body = Problem),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_category_versions(
    State(service): State<Arc<VersionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<CatalogVersionResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let page = PageRequest::try_from(page)?;
    let found = service.list(&tenant, &principal, (TargetKind::Category, id), &page).await?;
    Ok(found.map(CatalogVersionResponse::from))
}

/// Get one published version of a category.
///
/// Requires `catalog.read`.
#[endpoint(
    get,
    path = "/categories/{id}/versions/{version_id}",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the category."), ("version_id" = Uuid, Path, description = "Id of the version.")),
    responses(
        (status = 200, description = "The version.", body = Data<CategoryVersionResponse>),
        (status = 404, description = "No category with this id (`catalog.category_not_found`), or it has no such version (`catalog.version_not_found`).", body = Problem),
    )
)]
async fn get_category_version(
    State(service): State<Arc<VersionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, version)): Path<(Uuid, Uuid)>,
) -> Result<Data<CategoryVersionResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let found = service.get(&tenant, &principal, (TargetKind::Category, id), version).await?;
    Ok(Data { data: found.into() })
}

/// See a category as buyers saw it at one moment.
///
/// Requires `catalog.read`. `content.visible` is its own flag: it was shown only when every category above it was visible too.
#[endpoint(
    get,
    path = "/categories/{id}/shown-at",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the category."), AtQuery),
    responses(
        (status = 200, description = "What buyers saw.", body = Data<CategoryAtResponse>),
        (status = 404, description = "No category with this id that the unit shows; code `catalog.category_not_found`.", body = Problem),
        (status = 422, description = "A parameter is missing or invalid; see `errors`.", body = Problem),
    )
)]
async fn get_category_at(
    State(service): State<Arc<VersionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<AtQuery>,
) -> Result<Data<CategoryAtResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let target = (TargetKind::Category, id);
    let moment = service.at(&tenant, &principal, target, query.at, query.org_id).await?;
    Ok(Data { data: CategoryAtResponse::of(query.at, moment) })
}

/// Erase whom a document was issued to from old versions.
///
/// Requires `catalog.documents.write` and `catalog.documents.read`. For a person who asks for it: their name leaves every published
/// version, and the evidence of every legal restriction, that showed the document. The versions stay as they are otherwise. While the
/// document is in use buyers must see the name it states, so only earlier names are erased then; withdraw the document first to erase
/// that one, from the document too; from then on its file can be deleted in `files`, also when the document names nobody (`erased` is 0). Again does nothing. Sends `catalog.document_holder_erased`.
#[endpoint(
    post,
    path = "/documents/{id}/erase-holder",
    permission = "catalog.documents.write",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the document.")),
    request_body = EraseHolderRequest,
    responses(
        (status = 200, description = "How many names were erased.", body = Data<ErasedHolderResponse>),
        (status = 404, description = "No document with this id; code `catalog.document_not_found`.", body = Problem),
        (status = 409, description = "The document is in use and states this name; code `catalog.document_holder_in_use`.", body = Problem),
        (status = 422, description = "The input is invalid; see `errors`.", body = Problem),
    )
)]
async fn erase_document_holder(
    State(service): State<Arc<VersionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<EraseHolderRequest>,
) -> Result<Data<ErasedHolderResponse>, Error> {
    principal.may_attempt(&CATALOG_DOCUMENTS_READ)?;
    principal.may_attempt(&CATALOG_DOCUMENTS_WRITE)?;
    let erased = service.erase_holder(&tenant, &principal, id, &input.erase_reason).await?;
    Ok(Data { data: ErasedHolderResponse { erased } })
}
