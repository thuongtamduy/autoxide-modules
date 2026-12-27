//! Endpoint REST của sản phẩm, biến thể, giá, ảnh và thùng rác, dưới `/api/v1/catalog`. Mọi lệnh sửa cần `If-Match` của SẢN PHẨM và
//! trả cả sản phẩm sau khi sửa: một khối, một phiên bản (`products.rs`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{NoContent, Path, Query, Routes, State, ValidJson, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use uuid::Uuid;

use crate::ai_label;
use crate::permissions::{
    CATALOG_DELETE, CATALOG_DELETE_OWN, CATALOG_PRICES_WRITE, CATALOG_PUBLISH, CATALOG_READ,
    CATALOG_WRITE, CATALOG_WRITE_OWN,
};
use crate::products::{Kind, NewProduct, ProductFilter, ProductFull, ProductService, Status};
use crate::products_dto::{ProductResponse, ProductSummary, TrashedProductResponse};
use crate::products_edit::Edit;
use crate::products_requests::{
    CreateProductRequest, PriceCurrencyQuery, PriceRequest, ProductListQuery, SetImagesRequest,
    UpdateProductRequest, UpdateVariantRequest, VariantRequest,
};
use crate::stock::StockChoice;
use crate::text;

pub(crate) fn routes(service: Arc<ProductService>) -> Routes {
    routes![
        list_products,
        create_product,
        get_product,
        update_product,
        delete_product,
        put_on_sale,
        stop_selling,
        set_images,
        add_variant,
        update_variant,
        delete_variant,
        set_price,
        remove_price,
        list_trashed_products,
        restore_product,
        purge_product,
    ]
    .with_state(service)
}

pub(crate) fn tagged(full: ProductFull) -> Tagged<ProductResponse> {
    Tagged { version: full.product.updated_at, data: full.into() }
}

/// Một trang thùng rác; dòng còn sống (`only_deleted` không bao giờ trả) thì bỏ.
pub(crate) fn trashed_page(
    service: &ProductService,
    page: Page<ProductFull>,
) -> Page<TrashedProductResponse> {
    let data = page.data.into_iter().filter_map(|full| {
        let trash = service.trash.trashed(full.product.deleted_at, full.product.deleted_by)?;
        Some(TrashedProductResponse { product: ProductSummary::from(full), trash })
    });
    Page { data: data.collect(), pagination: page.pagination }
}

/// List products.
///
/// Requires `catalog.read`. Newest first unless `order=asc`. Products in the trash are not listed.
#[endpoint(
    get,
    path = "/products",
    permission = "catalog.read",
    params(ProductListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of products.", body = Page<ProductSummary>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_products(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<ProductListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ProductSummary>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    let filter = ProductFilter {
        org_id: filter.org_id,
        status: filter.status.map(Status::from),
        kind: filter.kind.map(Kind::from),
        brand_id: filter.brand_id,
        category_id: filter.category_id,
        tax_category: filter.tax_category,
        q: text::query(filter.q.as_deref())?,
        stock: filter.stock.map(StockChoice::from),
    };
    Ok(service.list(&tenant, &principal, &filter, &request).await?.map(ProductSummary::from))
}

/// Create a product.
///
/// Requires `catalog.write` or `catalog.write_own`, and `catalog.prices.write` when a variant has a price. What an AI agent
/// writes is labelled `ai_generated`. The product is a draft: nobody sees it
/// until it is put on sale. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/products",
    permission = ["catalog.write", "catalog.write_own"],
    request_body = CreateProductRequest,
    responses(
        (status = 201, description = "Created.", body = Data<ProductResponse>),
        (status = 400, description = "A language is not enabled for the catalog; code `catalog.locale_not_allowed`.", body = Problem),
        (status = 409, description = "A slug (`catalog.slug_taken`), SKU (`catalog.sku_taken`) or barcode (`catalog.barcode_taken`) is taken, or two variants have the same options (`catalog.option_combination_taken`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_product(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateProductRequest>,
) -> Result<Created<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let full = service.create(&tenant, &principal, NewProduct::from(input)).await?;
    Ok(Created::new(format!("/catalog/products/{}", full.product.id), full.into()))
}

/// Get a product with its texts, variants, prices, categories and pictures.
///
/// Requires `catalog.read`. The `ETag` header is the version to send back in `If-Match`.
#[endpoint(
    get,
    path = "/products/{id}",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the product.")),
    responses(
        (status = 200, description = "The product.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id, or it is in the trash; code `catalog.product_not_found`.", body = Problem),
    )
)]
async fn get_product(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<ProductResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    Ok(tagged(service.get(&tenant, &principal, id).await?))
}

/// Change a product: kind, brand, categories, options, texts.
///
/// Requires `catalog.write` (or `catalog.write_own` for a product you created yourself that has never been on sale) and the
/// `If-Match` header. A product on sale shows the change at once.
#[endpoint(
    patch,
    path = "/products/{id}",
    permission = ["catalog.write", "catalog.write_own"],
    params(("id" = Uuid, Path, description = "Id of the product."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = UpdateProductRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 400, description = "A language the product does not have yet is not enabled; code `catalog.locale_not_allowed`.", body = Problem),
        (status = 403, description = "Only `catalog.write_own`, and the product is not yours or has been on sale (`permission_denied`); or you may not lower an AI label (`catalog.ai_label_locked`).", body = Problem),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 409, description = "A slug is taken (`catalog.slug_taken`) or once led to something hidden for legal reasons (`catalog.address_reserved`), a variant has an option value you removed (`catalog.option_value_in_use`), or two variants would have the same options (`catalog.option_combination_taken`).", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_product(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateProductRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let expected = if_match.required()?;
    let edit = Edit::Details(input.into());
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}

/// Put a product on sale.
///
/// Requires `catalog.publish` and the `If-Match` header. It needs an active variant, and a price for every active variant in
/// the currency you sell in; a price in VND must include tax. A product with texts labelled
/// `ai_generated` needs a person, who thereby reviews them. From then on it cannot be deleted.
#[endpoint(
    post,
    path = "/products/{id}/put-on-sale",
    permission = "catalog.publish",
    params(("id" = Uuid, Path, description = "Id of the product."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 409, description = "Something is missing: `errors` lists all of it (`catalog.not_ready`), its texts are AI-generated and you are not a person (`catalog.ai_review_required`), it is hidden for legal reasons (`catalog.product_restricted`), or its slug once led to something that is (`catalog.address_reserved`).", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn put_on_sale(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<ProductResponse>, Error> {
    principal.may_attempt(&CATALOG_PUBLISH)?;
    let expected = if_match.required()?;
    let edit = Edit::Sale(true);
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}

/// Stop selling a product.
///
/// Requires `catalog.publish` and the `If-Match` header. The website takes it out of its
/// lists and says on its page that it is no longer sold; `put-on-sale` brings it back.
#[endpoint(
    post,
    path = "/products/{id}/stop-selling",
    permission = "catalog.publish",
    params(("id" = Uuid, Path, description = "Id of the product."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 409, description = "The product is a draft; code `catalog.product_not_on_sale`.", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn stop_selling(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<ProductResponse>, Error> {
    principal.may_attempt(&CATALOG_PUBLISH)?;
    let expected = if_match.required()?;
    let edit = Edit::Sale(false);
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}

/// Set the pictures of a product.
///
/// Requires `catalog.write` (or `catalog.write_own` for a product you created yourself that has never been on sale) and the
/// `If-Match` header. Replaces the whole list; a variant whose own picture you take out has
/// none any more.
#[endpoint(
    put,
    path = "/products/{id}/images",
    permission = ["catalog.write", "catalog.write_own"],
    params(("id" = Uuid, Path, description = "Id of the product."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = SetImagesRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
        (status = 503, description = "This server keeps no files; code `catalog.files_unavailable`.", body = Problem),
    )
)]
async fn set_images(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetImagesRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let expected = if_match.required()?;
    Ok(tagged(service.put_images(&tenant, &principal, id, input.file_ids, expected).await?))
}

/// Add a variant.
///
/// Requires `catalog.write` (or `catalog.write_own` for a product you created yourself that has never been on sale) and the
/// `If-Match` header, and `catalog.prices.write` when it has a price.
#[endpoint(
    post,
    path = "/products/{id}/variants",
    permission = ["catalog.write", "catalog.write_own"],
    params(("id" = Uuid, Path, description = "Id of the product."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = VariantRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 409, description = "The SKU (`catalog.sku_taken`) or barcode (`catalog.barcode_taken`) is taken, another variant has the same options (`catalog.option_combination_taken`), or it is on sale and would no longer be fit for it (`catalog.not_ready`, see `errors`).", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn add_variant(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<VariantRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let expected = if_match.required()?;
    let edit = Edit::AddVariant(input.into());
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}

/// Change a variant, its price excepted.
///
/// Requires `catalog.write` (or `catalog.write_own` for a product you created yourself that has never been on sale) and the
/// `If-Match` header.
#[endpoint(
    patch,
    path = "/products/{id}/variants/{variant_id}",
    permission = ["catalog.write", "catalog.write_own"],
    params(("id" = Uuid, Path, description = "Id of the product."), ("variant_id" = Uuid, Path, description = "Id of the variant."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = UpdateVariantRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id (`catalog.product_not_found`), or it has no such variant (`catalog.variant_not_found`).", body = Problem),
        (status = 409, description = "The SKU (`catalog.sku_taken`) or barcode (`catalog.barcode_taken`) is taken, another variant has the same options (`catalog.option_combination_taken`), or it is on sale and would no longer be fit for it (`catalog.not_ready`, see `errors`).", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_variant(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, variant_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateVariantRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let expected = if_match.required()?;
    let edit = Edit::Variant(variant_id, input.into());
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}

/// Delete a variant for good.
///
/// Requires `catalog.write` (or `catalog.write_own` for a product you created yourself that has never been on sale) and the
/// `If-Match` header. Only for a product that has never been on sale; otherwise turn the
/// variant off (`active`).
///
/// An AI agent's call waits for a person to approve it.
#[endpoint(
    delete,
    path = "/products/{id}/variants/{variant_id}",
    permission = ["catalog.write", "catalog.write_own"],
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the product."), ("variant_id" = Uuid, Path, description = "Id of the variant."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id (`catalog.product_not_found`), or it has no such variant (`catalog.variant_not_found`).", body = Problem),
        (status = 409, description = "The product has been on sale; code `catalog.was_on_sale`.", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_variant(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, variant_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
) -> Result<Tagged<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let expected = if_match.required()?;
    let edit = Edit::RemoveVariant(variant_id);
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}

/// Set the list price of a variant in one currency.
///
/// Requires `catalog.prices.write` and the `If-Match` header. It applies at once; prices in other currencies stay.
#[endpoint(
    put,
    path = "/products/{id}/variants/{variant_id}/price",
    permission = "catalog.prices.write",
    params(("id" = Uuid, Path, description = "Id of the product."), ("variant_id" = Uuid, Path, description = "Id of the variant."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = PriceRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id (`catalog.product_not_found`), or it has no such variant (`catalog.variant_not_found`).", body = Problem),
        (status = 409, description = "It is on sale and would no longer be fit for it (`catalog.not_ready`, see `errors`).", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_price(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, variant_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<PriceRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    principal.may_attempt(&CATALOG_PRICES_WRITE)?;
    let expected = if_match.required()?;
    let edit = Edit::SetPrice(variant_id, input.into());
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}

/// Remove the list price of a variant in one currency.
///
/// Requires `catalog.prices.write` and the `If-Match` header.
#[endpoint(
    delete,
    path = "/products/{id}/variants/{variant_id}/price",
    permission = "catalog.prices.write",
    params(("id" = Uuid, Path, description = "Id of the product."), ("variant_id" = Uuid, Path, description = "Id of the variant."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`."), PriceCurrencyQuery),
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id (`catalog.product_not_found`), or it has no such variant (`catalog.variant_not_found`).", body = Problem),
        (status = 409, description = "It is on sale and would no longer be fit for it (`catalog.not_ready`, see `errors`).", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn remove_price(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, variant_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
    Query(query): Query<PriceCurrencyQuery>,
) -> Result<Tagged<ProductResponse>, Error> {
    principal.may_attempt(&CATALOG_PRICES_WRITE)?;
    let expected = if_match.required()?;
    let edit = Edit::RemovePrice(variant_id, query.currency);
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}

/// Move a product to the trash.
///
/// Requires `catalog.delete` (or `catalog.delete_own` for a product you created yourself) and the `If-Match` header. Only for
/// a product that has never been on sale: what was offered
/// must stay on record. Its SKUs, barcodes and slugs become free. It can be restored until the daily purge deletes it for
/// good (`AUTOXIDE_TRASH_RETENTION_DAYS`, 30 days by default).
#[endpoint(
    delete,
    path = "/products/{id}",
    permission = ["catalog.delete", "catalog.delete_own"],
    params(("id" = Uuid, Path, description = "Id of the product."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    responses(
        (status = 204, description = "Moved to the trash."),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 409, description = "The product has been on sale (`catalog.was_on_sale`) or is hidden for legal reasons (`catalog.product_restricted`).", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_product(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    ai_label::may_attempt(&principal, &CATALOG_DELETE, &CATALOG_DELETE_OWN)?;
    service.delete(&tenant, &principal, id, if_match.required()?).await?;
    Ok(NoContent)
}

/// List the products in the trash.
///
/// Requires `catalog.read`. Each item tells when it is deleted for good (`trash.purge_after`).
#[endpoint(
    get,
    path = "/trash/products",
    permission = "catalog.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of trashed products.", body = Page<TrashedProductResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_trashed_products(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<TrashedProductResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.list_trash(&tenant, &principal, &request).await?;
    Ok(trashed_page(&service, page))
}

/// Restore a product from the trash.
///
/// Requires `catalog.delete`. When another product took one of its slugs, SKUs or barcodes meanwhile, it stays in the trash:
/// change the other product first.
#[endpoint(
    post,
    path = "/trash/products/{id}/restore",
    permission = "catalog.delete",
    params(("id" = Uuid, Path, description = "Id of the trashed product.")),
    responses(
        (status = 200, description = "The product, restored.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id in the trash; code `catalog.product_not_found`.", body = Problem),
        (status = 409, description = "A slug (`catalog.slug_taken`), SKU (`catalog.sku_taken`) or barcode (`catalog.barcode_taken`) was taken meanwhile.", body = Problem),
    )
)]
async fn restore_product(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<ProductResponse>, Error> {
    principal.may_attempt(&CATALOG_DELETE)?;
    Ok(tagged(service.restore(&tenant, &principal, id).await?))
}

/// Delete a product in the trash for good.
///
/// Requires `catalog.delete`. It cannot be restored. An AI agent's call waits for a person to approve it.
#[endpoint(
    delete,
    path = "/trash/products/{id}",
    permission = "catalog.delete",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the trashed product.")),
    responses(
        (status = 204, description = "Deleted for good."),
        (status = 404, description = "No product with this id in the trash; code `catalog.product_not_found`.", body = Problem),
    )
)]
async fn purge_product(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CATALOG_DELETE)?;
    service.purge_one(&tenant, &principal, id).await?;
    Ok(NoContent)
}
