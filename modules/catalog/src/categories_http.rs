//! Endpoint REST của danh mục và thương hiệu, dưới `/api/v1/catalog`. Handler: lấy dữ liệu vào → kiểm permission → gọi service →
//! trả envelope. Dòng `///` vào tài liệu OpenAPI (tiếng Anh).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::brands::{BrandChanges, BrandService, NewBrand};
use crate::categories::{
    CategoryChanges, CategoryFilter, CategoryFull, CategoryService, NewCategory, TextInput,
};
use crate::entity::Brand;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ};
use crate::products_dto::CatalogSeoResponse;
use crate::seo::meta::HasSeo as _;
use crate::text;

pub(crate) fn category_routes(service: Arc<CategoryService>) -> Routes {
    routes![
        list_categories,
        create_category,
        get_category,
        update_category,
        move_category,
        delete_category,
    ]
    .with_state(service)
}

pub(crate) fn brand_routes(service: Arc<BrandService>) -> Routes {
    routes![list_brands, create_brand, get_brand, update_brand, delete_brand].with_state(service)
}

/// `ETag` không có dấu ngoặc kép, để trả trong thân.
pub(crate) fn version(updated_at: Timestamp) -> String {
    autoxide_kernel::version::etag(updated_at).trim_matches('"').to_owned()
}

/// Texts of a category in one language.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CategoryTextResponse {
    /// Language (BCP 47).
    #[schema(example = "vi")]
    locale: String,
    #[schema(example = "Chảo")]
    name: String,
    /// Last part of the address; unique among categories in the same language.
    #[schema(example = "chao")]
    slug: String,
    /// Plain text; empty when not set.
    description: String,
    /// What the picture of the category shows (`alt` in HTML); empty when not set.
    image_alt: String,
    /// SEO in this language; empty fields when not set.
    seo: CatalogSeoResponse,
    /// Whether an AI made these texts: `none`, `ai_assisted` or `ai_generated`. What an AI agent writes in this language makes
    /// it `ai_generated`.
    #[schema(example = "none")]
    ai_label: String,
}

/// A category of products.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CategoryResponse {
    id: Uuid,
    /// Unit of the organization tree (website) it belongs to; the tenant's root unit when shared by the whole tenant.
    org_id: Uuid,
    /// The category above it; `null` for a root category.
    parent_id: Option<Uuid>,
    /// Position among the categories with the same parent, lowest first; equal positions are in order of creation.
    sort_order: i32,
    /// `false`: hidden from the website, with everything below it.
    visible: bool,
    /// Its picture (a file of `files`); readers see it when the file is public.
    image_file_id: Option<Uuid>,
    /// Ordered by language.
    translations: Vec<CategoryTextResponse>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the category (changes with every edit): the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<CategoryFull> for CategoryResponse {
    fn from(full: CategoryFull) -> Self {
        let translations = full.texts.into_iter().map(|text| CategoryTextResponse {
            seo: text.seo().into(),
            image_alt: text.image_alt,
            ai_label: text.ai_label,
            locale: text.locale,
            name: text.name,
            slug: text.slug,
            description: text.description,
        });
        CategoryResponse {
            id: full.category.id,
            org_id: full.category.org_id,
            parent_id: full.category.parent_id,
            sort_order: full.category.sort_order,
            visible: full.category.visible,
            image_file_id: full.category.image_file_id,
            translations: translations.collect(),
            created_at: full.category.created_at,
            updated_at: full.category.updated_at,
            version: version(full.category.updated_at),
        }
    }
}

pub(crate) fn tagged(full: CategoryFull) -> Tagged<CategoryResponse> {
    Tagged { version: full.category.updated_at, data: full.into() }
}

/// Texts of a category in one language, as you send them.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CategoryTextRequest {
    /// Language code (BCP 47), one enabled for the catalog (`catalog.locales`).
    #[schema(example = "vi")]
    locale: String,
    /// 1 to 200 characters. Always required, also when you only change the slug or description.
    #[schema(example = "Chảo")]
    name: String,
    /// Lower-case letters a-z and digits joined by `-`. Omitted: made from the name without accents (when you edit a
    /// language that already exists: the slug stays).
    slug: Option<String>,
    /// Plain text, at most 2000 characters (when you edit: omitted keeps it, an empty string clears it).
    description: Option<String>,
    /// AI label of the texts of this language: `none`, `ai_assisted` or `ai_generated`. Omitted: stays (what an AI agent sends
    /// is `ai_generated`). Lowering it takes a person with `catalog.publish` (`catalog.ai_label_locked`).
    #[schema(example = "ai_assisted")]
    ai_label: Option<String>,
}

impl From<CategoryTextRequest> for TextInput {
    fn from(text: CategoryTextRequest) -> Self {
        TextInput {
            locale: text.locale,
            name: text.name,
            slug: text.slug,
            description: text.description,
            ai_label: text.ai_label,
        }
    }
}

fn default_true() -> bool {
    true
}

/// A new category.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCategoryRequest {
    /// The category to put it under. At most 5 levels deep.
    parent_id: Option<Uuid>,
    /// Position among the categories with the same parent, 0 to 1000000, lowest first.
    #[serde(default)]
    sort_order: i32,
    /// `false` to prepare a category that the website does not show yet.
    #[serde(default = "default_true")]
    visible: bool,
    /// 1 to 20 languages.
    translations: Vec<CategoryTextRequest>,
    /// Unit of the organization tree (website). Left out: the only unit where you may manage categories (the tenant's root
    /// when you may everywhere); `org_required` when you work in several.
    org_id: Option<Uuid>,
}

/// Changes to a category; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCategoryRequest {
    /// New position, 0 to 1000000.
    sort_order: Option<i32>,
    /// `false` hides it from the website, with everything below it.
    visible: Option<bool>,
    /// Languages to add or change (matched by `locale`).
    #[serde(default)]
    translations: Vec<CategoryTextRequest>,
    /// Languages to remove. At least one stays.
    #[serde(default)]
    remove_locales: Vec<String>,
}

/// Where to put a category.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveCategoryRequest {
    /// The new category above it; `null` makes it a root category.
    parent_id: Option<Uuid>,
}

/// Filters of the list of categories.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct CategoryListQuery {
    /// Only the direct children of this category. Not together with `root`.
    parent_id: Option<Uuid>,
    /// `true`: only the root categories.
    #[serde(default)]
    root: bool,
}

/// List categories.
///
/// Requires `catalog.read`. In display order (`sort_order`). `root=true` lists the root categories and `parent_id` the
/// direct children of one: together they walk the tree. If you work in some units only, a category whose parent is outside
/// them is not a root category: list without a filter to get every category you can read.
#[endpoint(
    get,
    path = "/categories",
    permission = "catalog.read",
    params(CategoryListQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of categories.", body = Page<CategoryResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_categories(
    State(service): State<Arc<CategoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<CategoryListQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<CategoryResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    let filter = CategoryFilter { parent_id: filter.parent_id, root: filter.root };
    Ok(service.list(&tenant, &principal, &filter, &request).await?.map(CategoryResponse::from))
}

/// Create a category.
///
/// Requires `catalog.manage`. The website shows it at once unless `visible` is `false`. Retry safely with an
/// `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/categories",
    permission = "catalog.manage",
    request_body = CreateCategoryRequest,
    responses(
        (status = 201, description = "Created.", body = Data<CategoryResponse>),
        (status = 400, description = "A language is not enabled for the catalog; code `catalog.locale_not_allowed`.", body = Problem),
        (status = 409, description = "The slug is taken (`catalog.category_slug_taken`) or once led to something hidden for legal reasons (`catalog.address_reserved`), or the category would be deeper than 5 levels (`catalog.category_too_deep`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_category(
    State(service): State<Arc<CategoryService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateCategoryRequest>,
) -> Result<Created<CategoryResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let new = NewCategory {
        org_id: input.org_id,
        parent_id: input.parent_id,
        sort_order: input.sort_order,
        visible: input.visible,
        texts: input.translations.into_iter().map(TextInput::from).collect(),
    };
    let category = service.create(&tenant, &principal, new).await?;
    Ok(Created::new(format!("/catalog/categories/{}", category.category.id), category.into()))
}

/// Get a category.
///
/// Requires `catalog.read`. The `ETag` header is the version to send back in `If-Match`.
#[endpoint(
    get,
    path = "/categories/{id}",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the category.")),
    responses(
        (status = 200, description = "The category.", body = Data<CategoryResponse>, etag),
        (status = 404, description = "No category with this id; code `catalog.category_not_found`.", body = Problem),
    )
)]
async fn get_category(
    State(service): State<Arc<CategoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CategoryResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    Ok(tagged(service.get(&tenant, &principal, id).await?))
}

/// Change a category.
///
/// Requires `catalog.manage` and the `If-Match` header (the `ETag` you read, or `*`). Shows on the website at once.
#[endpoint(
    patch,
    path = "/categories/{id}",
    permission = "catalog.manage",
    params(("id" = Uuid, Path, description = "Id of the category."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateCategoryRequest,
    responses(
        (status = 200, description = "The category after the change.", body = Data<CategoryResponse>, etag),
        (status = 400, description = "A language the category does not have yet is not enabled; code `catalog.locale_not_allowed`.", body = Problem),
        (status = 404, description = "No category with this id; code `catalog.category_not_found`.", body = Problem),
        (status = 409, description = "The slug is taken (`catalog.category_slug_taken`) or once led to something hidden for legal reasons (`catalog.address_reserved`).", body = Problem),
        (status = 412, description = "The category changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_category(
    State(service): State<Arc<CategoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateCategoryRequest>,
) -> Result<Tagged<CategoryResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let expected = if_match.required()?;
    let changes = CategoryChanges {
        sort_order: input.sort_order,
        visible: input.visible,
        upsert: input.translations.into_iter().map(TextInput::from).collect(),
        remove_locales: input.remove_locales,
    };
    Ok(tagged(service.update(&tenant, &principal, id, changes, expected).await?))
}

/// Move a category under another one, or to the root.
///
/// Requires `catalog.manage` and the `If-Match` header. Everything below it moves along.
#[endpoint(
    post,
    path = "/categories/{id}/move",
    permission = "catalog.manage",
    params(("id" = Uuid, Path, description = "Id of the category."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = MoveCategoryRequest,
    responses(
        (status = 200, description = "The category after the move.", body = Data<CategoryResponse>, etag),
        (status = 404, description = "No category with this id; code `catalog.category_not_found`.", body = Problem),
        (status = 409, description = "The move makes a loop (`catalog.category_cycle`) or is too deep (`catalog.category_too_deep`), or products on sale in it would be left in no label group (`catalog.category_on_sale`).", body = Problem),
        (status = 412, description = "The category changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The new parent does not exist; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn move_category(
    State(service): State<Arc<CategoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<MoveCategoryRequest>,
) -> Result<Tagged<CategoryResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let expected = if_match.required()?;
    Ok(tagged(service.move_to(&tenant, &principal, id, input.parent_id, expected).await?))
}

/// Delete a category.
///
/// Requires `catalog.manage` and the `If-Match` header. Products in it just lose it, those of the units below included;
/// their versions do not change. A category with subcategories cannot be deleted (`catalog.category_has_children`).
///
/// An AI agent's call waits for a person to approve it.
#[endpoint(
    delete,
    path = "/categories/{id}",
    permission = "catalog.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the category."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No category with this id; code `catalog.category_not_found`.", body = Problem),
        (status = 409, description = "The category has subcategories (`catalog.category_has_children`), rules (`catalog.category_has_rules`), products on sale that follow the rules of a category above it (`catalog.category_on_sale`), or it is hidden for legal reasons (`catalog.category_restricted`).", body = Problem),
        (status = 412, description = "The category changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_category(
    State(service): State<Arc<CategoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    service.delete(&tenant, &principal, id, if_match.required()?).await?;
    Ok(NoContent)
}

// ---- thương hiệu -----------------------------------------------------------------------------------------------------

/// A brand.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct BrandResponse {
    id: Uuid,
    /// Unit of the organization tree (website) it belongs to; the tenant's root unit when shared by the whole tenant.
    org_id: Uuid,
    #[schema(example = "Bếp Mộc")]
    name: String,
    /// Last part of the address; unique among brands.
    #[schema(example = "bep-moc")]
    slug: String,
    /// Its logo (a file of `files`); readers see it when the file is public.
    logo_file_id: Option<Uuid>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the brand (changes with every edit): the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Brand> for BrandResponse {
    fn from(brand: Brand) -> Self {
        BrandResponse {
            version: version(brand.updated_at),
            id: brand.id,
            org_id: brand.org_id,
            name: brand.name,
            slug: brand.slug,
            logo_file_id: brand.logo_file_id,
            created_at: brand.created_at,
            updated_at: brand.updated_at,
        }
    }
}

pub(crate) fn tagged_brand(brand: Brand) -> Tagged<BrandResponse> {
    Tagged { version: brand.updated_at, data: brand.into() }
}

/// A new brand.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateBrandRequest {
    /// 1 to 200 characters; not translated.
    #[schema(example = "Bếp Mộc")]
    name: String,
    /// Lower-case letters a-z and digits joined by `-`. Omitted: made from the name without accents.
    slug: Option<String>,
    /// Unit of the organization tree (website). Left out: the only unit where you may manage brands; `org_required` when you
    /// work in several.
    org_id: Option<Uuid>,
}

/// Changes to a brand; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateBrandRequest {
    /// New name, 1 to 200 characters. The slug stays unless you send one.
    name: Option<String>,
    /// New slug, same rules as on creation.
    slug: Option<String>,
}

/// Filters of the list of brands.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct BrandListQuery {
    /// Only brands whose name contains this text, ignoring case and Vietnamese diacritics. At most 100 characters.
    q: Option<String>,
}

/// List brands.
///
/// Requires `catalog.read`. A to Z by name, ignoring case and diacritics.
#[endpoint(
    get,
    path = "/brands",
    permission = "catalog.read",
    params(BrandListQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of brands.", body = Page<BrandResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_brands(
    State(service): State<Arc<BrandService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<BrandListQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<BrandResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    let q = text::query(filter.q.as_deref())?;
    Ok(service.list(&tenant, &principal, q.as_deref(), &request).await?.map(BrandResponse::from))
}

/// Create a brand.
///
/// Requires `catalog.manage`. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/brands",
    permission = "catalog.manage",
    request_body = CreateBrandRequest,
    responses(
        (status = 201, description = "Created.", body = Data<BrandResponse>),
        (status = 409, description = "The slug is taken; code `catalog.brand_slug_taken`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_brand(
    State(service): State<Arc<BrandService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateBrandRequest>,
) -> Result<Created<BrandResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let new = NewBrand { org_id: input.org_id, name: input.name, slug: input.slug };
    let brand = service.create(&tenant, &principal, new).await?;
    Ok(Created::new(format!("/catalog/brands/{}", brand.id), brand.into()))
}

/// Get a brand.
///
/// Requires `catalog.read`.
#[endpoint(
    get,
    path = "/brands/{id}",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the brand.")),
    responses(
        (status = 200, description = "The brand.", body = Data<BrandResponse>, etag),
        (status = 404, description = "No brand with this id; code `catalog.brand_not_found`.", body = Problem),
    )
)]
async fn get_brand(
    State(service): State<Arc<BrandService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<BrandResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    Ok(tagged_brand(service.get(&tenant, &principal, id).await?))
}

/// Change a brand.
///
/// Requires `catalog.manage` and the `If-Match` header.
#[endpoint(
    patch,
    path = "/brands/{id}",
    permission = "catalog.manage",
    params(("id" = Uuid, Path, description = "Id of the brand."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateBrandRequest,
    responses(
        (status = 200, description = "The brand after the change.", body = Data<BrandResponse>, etag),
        (status = 404, description = "No brand with this id; code `catalog.brand_not_found`.", body = Problem),
        (status = 409, description = "The slug is taken; code `catalog.brand_slug_taken`.", body = Problem),
        (status = 412, description = "The brand changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_brand(
    State(service): State<Arc<BrandService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateBrandRequest>,
) -> Result<Tagged<BrandResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let expected = if_match.required()?;
    let changes = BrandChanges { name: input.name, slug: input.slug };
    Ok(tagged_brand(service.update(&tenant, &principal, id, changes, expected).await?))
}

/// Delete a brand.
///
/// Requires `catalog.manage` and the `If-Match` header. A brand that products still have cannot be deleted
/// (`catalog.brand_in_use`); products in the trash just lose it.
///
/// An AI agent's call waits for a person to approve it.
#[endpoint(
    delete,
    path = "/brands/{id}",
    permission = "catalog.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the brand."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No brand with this id; code `catalog.brand_not_found`.", body = Problem),
        (status = 409, description = "Products still have this brand; code `catalog.brand_in_use`.", body = Problem),
        (status = 412, description = "The brand changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_brand(
    State(service): State<Arc<BrandService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    service.delete(&tenant, &principal, id, if_match.required()?).await?;
    Ok(NoContent)
}
