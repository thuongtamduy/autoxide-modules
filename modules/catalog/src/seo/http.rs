//! Endpoint REST của SEO, chữ mô tả ảnh, ảnh danh mục, logo thương hiệu, dưới `/api/v1/catalog`. Lệnh sửa trả cả bản ghi sau khi sửa.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::Deserialize;
use uuid::Uuid;

use super::meta::Seo;
use super::service::SeoService;
use crate::ai_label;
use crate::categories_http::{BrandResponse, CategoryResponse, tagged, tagged_brand};
use crate::permissions::{CATALOG_MANAGE, CATALOG_WRITE, CATALOG_WRITE_OWN};
use crate::products_dto::ProductResponse;
use crate::products_http;

pub(crate) fn routes(service: Arc<SeoService>) -> Routes {
    routes![
        set_product_seo,
        set_product_image_alts,
        set_category_seo,
        set_category_image,
        set_brand_logo
    ]
    .with_state(service)
}

/// The SEO of a page in one language. It replaces the whole SEO of that language: a field left out is cleared.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetCatalogSeoRequest {
    /// At most 300 characters, no line breaks or invisible characters. Empty: the name.
    #[serde(default)]
    meta_title: String,
    /// At most 1000 characters, no line breaks or invisible characters. Empty: the summary or description.
    #[serde(default)]
    meta_description: String,
    /// A path starting with a single `/` or an `http://` / `https://` address, visible ASCII characters only (others as
    /// `%XX`), at most 2048 bytes. Empty: the page's own address. One that names the page's own address follows it when
    /// the slug changes; any other is kept as sent.
    #[serde(default)]
    canonical_url: String,
    /// `true` asks search engines not to index the page, and leaves it out of the sitemap.
    #[serde(default)]
    noindex: bool,
}

impl From<SetCatalogSeoRequest> for Seo {
    fn from(input: SetCatalogSeoRequest) -> Self {
        Seo {
            meta_title: input.meta_title,
            meta_description: input.meta_description,
            canonical_url: input.canonical_url,
            noindex: input.noindex,
        }
    }
}

/// What a picture shows.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetImageAltsRequest {
    /// Plain text per language, at most 300 characters each. Replaces the texts of every language; a language left out has
    /// none.
    #[schema(example = json!({"vi": "Chảo gang nhìn từ trên"}))]
    alts: BTreeMap<String, String>,
}

/// The picture of a category.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetCategoryImageRequest {
    /// Id of an image file (PNG, JPEG, GIF, WebP, AVIF) you may see; `null` removes the picture. Make the file public for
    /// readers to see it.
    file_id: Option<Uuid>,
    /// What it shows, per language the category has, at most 300 characters each. Replaces the texts of every language.
    #[serde(default)]
    #[schema(example = json!({"vi": "Các loại chảo"}))]
    alts: BTreeMap<String, String>,
}

/// The logo of a brand.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetBrandLogoRequest {
    /// Id of an image file (PNG, JPEG, GIF, WebP, AVIF) you may see; `null` removes the logo. Make the file public for
    /// readers to see it.
    file_id: Option<Uuid>,
}

/// Set the SEO of a product in one language.
///
/// Requires `catalog.write` (or `catalog.write_own` for a product you created yourself that has never been on sale) and the
/// `If-Match` header. Replaces the whole SEO of that language; a product on sale shows it
/// at once.
#[endpoint(
    put,
    path = "/products/{id}/seo/{locale}",
    permission = ["catalog.write", "catalog.write_own"],
    params(("id" = Uuid, Path, description = "Id of the product."), ("locale" = String, Path, description = "A language the product has, e.g. `vi`."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = SetCatalogSeoRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid, or the product has no text in this language; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_product_seo(
    State(service): State<Arc<SeoService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, locale)): Path<(Uuid, String)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetCatalogSeoRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let expected = if_match.required()?;
    let set = service.set_product_seo(&tenant, &principal, id, &locale, input.into(), expected);
    Ok(products_http::tagged(set.await?))
}

/// Say what a picture of a product shows.
///
/// Requires `catalog.write` (or `catalog.write_own` for a product you created yourself that has never been on sale) and the
/// `If-Match` header. The text for people who cannot see the picture and for search
/// engines (`alt` in HTML).
#[endpoint(
    put,
    path = "/products/{id}/images/{file_id}/alts",
    permission = ["catalog.write", "catalog.write_own"],
    params(("id" = Uuid, Path, description = "Id of the product."), ("file_id" = Uuid, Path, description = "Id of one of its pictures."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = SetImageAltsRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 400, description = "A language is not enabled for the catalog; code `catalog.locale_not_allowed`.", body = Problem),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid, or the product has no such picture; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_product_image_alts(
    State(service): State<Arc<SeoService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, file_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetImageAltsRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let expected = if_match.required()?;
    let set = service.set_product_alts(&tenant, &principal, id, file_id, input.alts, expected);
    Ok(products_http::tagged(set.await?))
}

/// Set the SEO of a category in one language.
///
/// Requires `catalog.manage` and the `If-Match` header. Replaces the whole SEO of that language; the website shows it at
/// once.
#[endpoint(
    put,
    path = "/categories/{id}/seo/{locale}",
    permission = "catalog.manage",
    params(("id" = Uuid, Path, description = "Id of the category."), ("locale" = String, Path, description = "A language the category has, e.g. `vi`."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = SetCatalogSeoRequest,
    responses(
        (status = 200, description = "The category after the change.", body = Data<CategoryResponse>, etag),
        (status = 404, description = "No category with this id; code `catalog.category_not_found`.", body = Problem),
        (status = 412, description = "The category changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid, or the category has no text in this language; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_category_seo(
    State(service): State<Arc<SeoService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, locale)): Path<(Uuid, String)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetCatalogSeoRequest>,
) -> Result<Tagged<CategoryResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let expected = if_match.required()?;
    let set = service.set_category_seo(&tenant, &principal, id, &locale, input.into(), expected);
    Ok(tagged(set.await?))
}

/// Set the picture of a category.
///
/// Requires `catalog.manage` and the `If-Match` header. Replaces the picture and the texts that say what it shows.
#[endpoint(
    put,
    path = "/categories/{id}/image",
    permission = "catalog.manage",
    params(("id" = Uuid, Path, description = "Id of the category."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = SetCategoryImageRequest,
    responses(
        (status = 200, description = "The category after the change.", body = Data<CategoryResponse>, etag),
        (status = 400, description = "A language is not enabled for the catalog; code `catalog.locale_not_allowed`.", body = Problem),
        (status = 404, description = "No category with this id; code `catalog.category_not_found`.", body = Problem),
        (status = 412, description = "The category changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The file does not exist, is not yours to see or is not a picture, or a text is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
        (status = 503, description = "This server keeps no files; code `catalog.files_unavailable`.", body = Problem),
    )
)]
async fn set_category_image(
    State(service): State<Arc<SeoService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetCategoryImageRequest>,
) -> Result<Tagged<CategoryResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let expected = if_match.required()?;
    let image = (input.file_id, input.alts);
    Ok(tagged(service.set_category_image(&tenant, &principal, id, image, expected).await?))
}

/// Set the logo of a brand.
///
/// Requires `catalog.manage` and the `If-Match` header.
#[endpoint(
    put,
    path = "/brands/{id}/logo",
    permission = "catalog.manage",
    params(("id" = Uuid, Path, description = "Id of the brand."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = SetBrandLogoRequest,
    responses(
        (status = 200, description = "The brand after the change.", body = Data<BrandResponse>, etag),
        (status = 404, description = "No brand with this id; code `catalog.brand_not_found`.", body = Problem),
        (status = 412, description = "The brand changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The file does not exist, is not yours to see or is not a picture; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
        (status = 503, description = "This server keeps no files; code `catalog.files_unavailable`.", body = Problem),
    )
)]
async fn set_brand_logo(
    State(service): State<Arc<SeoService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetBrandLogoRequest>,
) -> Result<Tagged<BrandResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let expected = if_match.required()?;
    let set = service.set_brand_logo(&tenant, &principal, id, input.file_id, expected);
    Ok(tagged_brand(set.await?))
}
