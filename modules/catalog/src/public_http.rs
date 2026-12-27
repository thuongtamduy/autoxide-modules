//! Endpoint công khai cho website, dưới `/api/v1/catalog/public/…`. Không cần đăng nhập; chỉ trả trường công khai (không nút, không
//! phiên bản, không nhãn thuế, không biến thể tắt).
//!
//! Cache: `PublicCache::revalidate` như `content`, cả cho 404 (CDN giữ ngắn, đỡ cho server khi bị dò địa chỉ).

mod pages;

use std::sync::Arc;

use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::http::{Params, Path, PublicCache, Query, Routes, State, endpoint};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use autoxide_kernel::time::Timestamp;
use content::api::SiteChoice;
use serde::Deserialize;
use uuid::Uuid;

pub(crate) use self::pages::{
    PublicBrandResponse, PublicCatalogAiResponse, PublicCatalogSeoResponse,
    PublicCatalogTranslationResponse, PublicCategoryPageResponse, PublicCategoryResponse,
    PublicImageResponse, PublicProductResponse, PublicProductSummary, brand_page, category_page,
    picture, product_page, summaries,
};
use crate::attributes;
use crate::price_spans::PriceRange;
use crate::public::{PublicFilter, PublicService, View};
use crate::public_list::{Asked, Sort};
use crate::text;

pub(crate) fn routes(service: Arc<PublicService>) -> Routes {
    routes![
        list_public_products,
        public_product,
        list_public_categories,
        public_category,
        public_brand,
    ]
    .with_state(service)
}

/// Nhánh `Ok` mang header cache công khai: thành công, và cả 404, 410, 451. Nhánh `Err` (400, 422, 500) không bao giờ cache.
pub(crate) type Public<T> = Result<PublicCache<Result<T, Error>>, Error>;

pub(crate) fn answer<T>(result: Result<T, Error>) -> Public<T> {
    match result {
        Err(error)
            if !matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::Gone | ErrorKind::UnavailableForLegalReasons
            ) =>
        {
            Err(error)
        }
        result => Ok(PublicCache::revalidate(result)),
    }
}

/// Như [`answer`], cho câu trả lời có giá: CDN không giữ nó quá lúc một giá trong đó đổi.
pub(crate) fn answer_until<T>(result: Result<(T, Option<Timestamp>), Error>) -> Public<T> {
    let (body, next_change) = match result {
        Err(error) => return answer(Err(error)),
        Ok(found) => found,
    };
    let Some(at) = next_change else { return answer(Ok(body)) };
    let seconds = at.since(Timestamp::now()).as_secs().max(0);
    Ok(PublicCache::revalidate_for(Ok(body), u32::try_from(seconds).unwrap_or(u32::MAX)))
}

// ---- tham số -----------------------------------------------------------------------------------------------------------

/// Which website and language to read.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicQuery {
    /// Language (BCP 47), required: what has no text in it is not shown.
    locale: String,
    /// Key of the website (tenant setting `content.sites`): only what belongs to its unit of the organization tree and to
    /// the units above it. Omitted: the website of the domain the request came through, when that domain is attached to a
    /// unit; else the whole tenant.
    site: Option<String>,
}

/// Filters of the public list of products.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicListQuery {
    /// Only products of this category (its `id`) or of one below it.
    category: Option<Uuid>,
    /// Only products of this brand (its `id`).
    brand: Option<Uuid>,
    /// Only products where each word typed (the first 8 count) starts a word of their name, summary, brand, SKUs or barcodes,
    /// or of a synonym the seller set, ignoring case and Vietnamese diacritics. At most 100
    /// characters; not together with `count=true`.
    q: Option<String>,
    /// Only products with a variant on sale that has all of these: codes of filterable attributes (or of the product
    /// option with the same code) from `GET /public/product-filters`, `;` between attributes, `,` between values of which
    /// one is enough, `from..to` for a number: `color:red,blue;size:m;weight:2..5`. At most 8 attributes; not together
    /// with `count=true`.
    #[param(example = "color:red,blue;size:m")]
    attributes: Option<String>,
    /// Only products with a variant on sale at this price or more, in the smallest unit of the currency (690,000 VND is
    /// `690000`): the price a buyer pays now on this website, scheduled and local prices included. Together with
    /// `attributes`: the same variant has to meet both.
    price_min: Option<i64>,
    /// Only products with a variant on sale at this price or less.
    price_max: Option<i64>,
    /// `true`: only products with a variant on sale that a warehouse serving this website has (digital goods and services always
    /// count; a bundle when everything in it does). Together with the filters above: the same variant has to meet them all. It may
    /// be a moment behind; ask for the state of a variant before the buyer orders. Not together with `count=true`.
    in_stock: Option<bool>,
}

/// Order of the public list of products.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicSortQuery {
    /// `newest` (when the product was first put on sale), `price` (`price_from`; `order` is then `asc`, cheapest first, unless
    /// you send `desc`) or `relevance` (best match of `q` first). Default: `relevance` with `q`, else `newest`. A cursor
    /// belongs to one `sort` and `order`.
    #[param(example = "price")]
    sort: Option<String>,
}

/// Which categories to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicCategoryListQuery {
    /// The direct subcategories of this category (its `id`). Omitted: the root categories.
    parent: Option<Uuid>,
}

/// Bộ lọc của danh sách và của `/public/product-filters`.
pub(crate) fn public_filter(query: &PublicListQuery) -> Result<PublicFilter, Error> {
    Ok(PublicFilter {
        category_id: query.category,
        brand_id: query.brand,
        q: text::query(query.q.as_deref())?,
        attributes: attributes::filter::parse(query.attributes.as_deref())?,
        prices: PriceRange::check(query.price_min, query.price_max, ["price_min", "price_max"])?,
        in_stock: query.in_stock.unwrap_or(false),
    })
}

pub(crate) async fn view(
    service: &PublicService,
    tenant: &TenantContext,
    domain: &RequestDomain,
    query: &PublicQuery,
) -> Result<View, Error> {
    let site = SiteChoice::of(query.site.as_deref(), domain);
    service.view(tenant, site, &query.locale).await
}

// ---- endpoint ----------------------------------------------------------------------------------------------------------

/// List the products on sale.
///
/// No sign-in needed. In the order of `sort`. Only products with a text in the language asked for. Prices are those a buyer pays
/// now. When a price changes while you page through a list sorted by price, the product moves: it can come twice or not at
/// all, the others never do. A page may have fewer than `limit` products and still a `next_cursor`: go on until there is
/// none. Answers carry `Cache-Control` for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/products",
    public,
    params(PublicQuery, PublicListQuery, PublicSortQuery, PageQuery),
    responses(
        (status = 200, description = "One page of products.", body = Page<PublicProductSummary>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (`catalog.public_locale_invalid`) or not enabled (`catalog.locale_not_allowed`).", body = Problem),
        (status = 404, description = "The website shows no such category (`catalog.public_category_not_found`), does not have this language (`catalog.public_locale_not_found`), or does not exist (`catalog.site_not_found`).", body = Problem),
        (status = 451, description = "It is hidden for legal reasons; code `catalog.public_restricted`.", body = Problem),
        (status = 422, description = "A parameter is missing or invalid (paging included), or `attributes` names an attribute without a filter; see `errors`.", body = Problem),
        (status = 503, description = "The list took too long to read; code `db.query_timeout`.", body = Problem),
    )
)]
async fn list_public_products(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(query): Query<PublicQuery>,
    Query(filter): Query<PublicListQuery>,
    Query(sort): Query<PublicSortQuery>,
    Query(page): Query<PageQuery>,
) -> Public<Page<PublicProductSummary>> {
    let filter = public_filter(&filter)?;
    let sort = Sort::parse(sort.sort.as_deref(), filter.q.is_some())?;
    let request = Asked::new(sort, page)?;
    if filter.q.is_some() && request.wants_total() {
        // Tìm "chứa" không có index: đếm cả kết quả là quét mọi sản phẩm, không để endpoint không đăng nhập làm việc đó.
        return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
            "count",
            "not_allowed",
            "cannot be combined with q on the public list",
        )]));
    }
    if !filter.attributes.is_empty() && request.wants_total() {
        // Số sản phẩm khớp có ở `/public/product-filters`, đếm có trần.
        return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
            "count",
            "not_allowed",
            "cannot be combined with attributes: GET /public/product-filters has the number",
        )]));
    }
    if !filter.prices.is_open() && request.wants_total() {
        return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
            "count",
            "not_allowed",
            "cannot be combined with a price: GET /public/product-filters has the number",
        )]));
    }
    if filter.in_stock && request.wants_total() {
        return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
            "count",
            "not_allowed",
            "cannot be combined with in_stock: GET /public/product-filters has the number",
        )]));
    }
    let found = async {
        let view = view(&service, &tenant, &domain, &query).await?;
        let (listing, pagination) = service.products(&tenant, &view, &filter, &request).await?;
        let data = summaries(&service, &tenant, &view, &listing).await?;
        Ok((Page { data, pagination }, listing.prices.next_change))
    };
    answer_until(found.await)
}

/// Show a product page.
///
/// No sign-in needed. The product with this slug in the language asked for: on sale, or no longer sold (`sale_status`). A
/// former slug is not found here: `GET /public/resolve` says where it went. Answers carry `Cache-Control` for shared
/// caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/products/{slug}",
    public,
    params(("slug" = String, Path, description = "Slug of the product in the language asked for."), PublicQuery),
    responses(
        (status = 200, description = "The product.", body = Data<PublicProductResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (`catalog.public_locale_invalid`) or not enabled (`catalog.locale_not_allowed`).", body = Problem),
        (status = 404, description = "No product with a page has this slug here (`catalog.public_product_not_found`), or the website does not have this language (`catalog.public_locale_not_found`) or does not exist (`catalog.site_not_found`).", body = Problem),
        (status = 451, description = "It is hidden for legal reasons; code `catalog.public_restricted`.", body = Problem),
        (status = 422, description = "A parameter is missing; see `errors`.", body = Problem),
    )
)]
async fn public_product(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Path(slug): Path<String>,
    Query(query): Query<PublicQuery>,
) -> Public<Data<PublicProductResponse>> {
    let found = async {
        let view = view(&service, &tenant, &domain, &query).await?;
        let found = service.product(&tenant, &view, &slug).await?;
        let next_change = found.prices.next_change;
        let data = product_page(&service, &tenant, &view, found, &slug).await?;
        Ok((Data { data }, next_change))
    };
    answer_until(found.await)
}

/// List the categories of the website.
///
/// No sign-in needed. In display order. Without `parent`: the root categories. A hidden category is not listed, nor is
/// anything below it. Answers carry `Cache-Control` for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/categories",
    public,
    params(PublicQuery, PublicCategoryListQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of categories.", body = Page<PublicCategoryResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (`catalog.public_locale_invalid`) or not enabled (`catalog.locale_not_allowed`).", body = Problem),
        (status = 404, description = "The website shows no category `parent` (`catalog.public_category_not_found`), does not have this language (`catalog.public_locale_not_found`), or does not exist (`catalog.site_not_found`).", body = Problem),
        (status = 451, description = "It is hidden for legal reasons; code `catalog.public_restricted`.", body = Problem),
        (status = 422, description = "A parameter is missing or invalid (paging included); see `errors`.", body = Problem),
    )
)]
async fn list_public_categories(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(query): Query<PublicQuery>,
    Query(filter): Query<PublicCategoryListQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Public<Page<PublicCategoryResponse>> {
    let request = PageRequest::try_from(page)?;
    let found = async {
        let view = view(&service, &tenant, &domain, &query).await?;
        let page = service.categories(&tenant, &view, filter.parent, &request).await?;
        let pictures = page.data.iter().filter_map(|one| one.category.image_file_id);
        let urls = service.urls(&tenant, pictures).await?;
        Ok(page.map(|category| PublicCategoryResponse::of(category, &view, &urls)))
    };
    answer(found.await)
}

/// Show a category page.
///
/// No sign-in needed. The category with this slug in the language asked for, and the categories above it. List its products
/// with `GET /public/products?category=<id>`. Answers carry `Cache-Control` for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/categories/{slug}",
    public,
    params(("slug" = String, Path, description = "Slug of the category in the language asked for."), PublicQuery),
    responses(
        (status = 200, description = "The category.", body = Data<PublicCategoryPageResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (`catalog.public_locale_invalid`) or not enabled (`catalog.locale_not_allowed`).", body = Problem),
        (status = 404, description = "The website shows no such category (`catalog.public_category_not_found`), does not have this language (`catalog.public_locale_not_found`), or does not exist (`catalog.site_not_found`).", body = Problem),
        (status = 451, description = "It is hidden for legal reasons; code `catalog.public_restricted`.", body = Problem),
        (status = 422, description = "A parameter is missing; see `errors`.", body = Problem),
    )
)]
async fn public_category(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Path(slug): Path<String>,
    Query(query): Query<PublicQuery>,
) -> Public<Data<PublicCategoryPageResponse>> {
    let found = async {
        let view = view(&service, &tenant, &domain, &query).await?;
        let path = service.category(&tenant, &view, &slug).await?;
        Ok(Data { data: category_page(&service, &tenant, &view, path).await? })
    };
    answer(found.await)
}

/// Show a brand.
///
/// No sign-in needed. List its products with `GET /public/products?brand=<id>`. Answers carry `Cache-Control` for shared
/// caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/brands/{slug}",
    public,
    params(("slug" = String, Path, description = "Slug of the brand."), PublicQuery),
    responses(
        (status = 200, description = "The brand.", body = Data<PublicBrandResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (`catalog.public_locale_invalid`) or not enabled (`catalog.locale_not_allowed`).", body = Problem),
        (status = 404, description = "No brand has this slug here (`catalog.public_brand_not_found`), or the website does not have this language (`catalog.public_locale_not_found`) or does not exist (`catalog.site_not_found`).", body = Problem),
        (status = 422, description = "A parameter is missing; see `errors`.", body = Problem),
    )
)]
async fn public_brand(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Path(slug): Path<String>,
    Query(query): Query<PublicQuery>,
) -> Public<Data<PublicBrandResponse>> {
    let found = async {
        let view = view(&service, &tenant, &domain, &query).await?;
        let brand = service.brand(&tenant, &view, &slug).await?;
        Ok(Data { data: brand_page(&service, &tenant, &view, &brand).await? })
    };
    answer(found.await)
}
