//! Endpoint công khai của bộ sưu tập. Cache như mọi endpoint công khai của module (`public_http.rs`); CDN không giữ quá lúc một bộ tới
//! giờ hiện hay thôi hiện, hay một giá trong trang đổi.

use std::sync::Arc;

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Params, Path, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::public::PublicCollection;
use crate::addresses;
use crate::public::{PublicService, View};
use crate::public_http::{
    Public, PublicCatalogAiResponse, PublicCatalogSeoResponse, PublicCatalogTranslationResponse,
    PublicProductSummary, PublicQuery, answer_until, summaries, view,
};
use crate::public_list::Sort;
use crate::seo::meta::Seo;

pub(crate) fn routes(service: Arc<PublicService>) -> Routes {
    routes![list_public_collections, public_collection, list_public_collection_products]
        .with_state(service)
}

/// Order of the products of a collection.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicCollectionSortQuery {
    /// `newest` (when the product was first put on sale) or `price` (`price_from`; `order` is then `asc`, cheapest first, unless
    /// you send `desc`). Default: the order the seller chose, or `newest` for a collection with conditions. A cursor belongs to
    /// one `sort` and `order`.
    #[param(example = "price")]
    sort: Option<String>,
}

/// A collection of products. Texts are plain: escape them when you put them in HTML.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicCollectionResponse {
    id: Uuid,
    #[schema(example = "Quà Tết")]
    name: String,
    #[schema(example = "qua-tet")]
    slug: String,
    /// An empty line separates paragraphs; empty when not set.
    description: String,
    /// Address within the website, without the language prefix.
    #[schema(example = "/bo-suu-tap/qua-tet")]
    path: String,
    /// `path` with the language prefix (none for the default language of the website): put it in links.
    #[schema(example = "/bo-suu-tap/qua-tet")]
    href: String,
    /// The website stops showing it at this moment; `null`: never.
    ends_at: Option<Timestamp>,
    /// AI disclosure of the texts of the collection.
    ai: PublicCatalogAiResponse,
}

impl PublicCollectionResponse {
    fn of(found: &PublicCollection, view: &View) -> Self {
        let text = &found.text;
        let place = view.place(addresses::Page::Collection, &text.slug, &view.locale);
        PublicCollectionResponse {
            id: found.row.id,
            name: text.name.clone(),
            slug: text.slug.clone(),
            description: text.description.clone(),
            path: place.path,
            href: place.href,
            ends_at: found.row.ends_at,
            ai: PublicCatalogAiResponse::of(&text.ai_label, false),
        }
    }
}

/// The page of a collection. Its products are at `GET /public/collections/{slug}/products`.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicCollectionPageResponse {
    collection: PublicCollectionResponse,
    /// The same page in the other languages of the website.
    translations: Vec<PublicCatalogTranslationResponse>,
    seo: PublicCatalogSeoResponse,
}

pub(crate) fn collection_page(
    found: PublicCollection,
    view: &View,
) -> PublicCollectionPageResponse {
    let collection = PublicCollectionResponse::of(&found, view);
    let translations = found.translations.into_iter();
    PublicCollectionPageResponse {
        collection,
        translations: translations
            .map(|(locale, place)| PublicCatalogTranslationResponse::new(locale, place))
            .collect(),
        seo: Seo {
            meta_title: found.text.meta_title,
            meta_description: found.text.meta_description,
            canonical_url: String::new(),
            noindex: found.text.noindex,
        }
        .into(),
    }
}

/// List the collections of the website.
///
/// No sign-in needed. In display order, only those shown now with a name in the language asked for. Answers carry
/// `Cache-Control` for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/collections",
    public,
    params(PublicQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of collections.", body = Page<PublicCollectionResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (`catalog.public_locale_invalid`) or not enabled (`catalog.locale_not_allowed`).", body = Problem),
        (status = 404, description = "The website does not have this language (`catalog.public_locale_not_found`) or does not exist (`catalog.site_not_found`).", body = Problem),
        (status = 422, description = "A parameter is missing or invalid (paging included); see `errors`.", body = Problem),
    )
)]
async fn list_public_collections(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(query): Query<PublicQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Public<Page<PublicCollectionResponse>> {
    let request = PageRequest::try_from(page)?;
    let found = async {
        let view = view(&service, &tenant, &domain, &query).await?;
        let (page, next_change) = service.collections(&tenant, &view, &request).await?;
        Ok((page.map(|one| PublicCollectionResponse::of(&one, &view)), next_change))
    };
    answer_until(found.await)
}

/// Show a collection page.
///
/// No sign-in needed. The collection with this slug in the language asked for, when it is shown now. List its products with
/// `GET /public/collections/{slug}/products`. A former slug is not found here: `GET /public/resolve` says where it went.
/// Answers carry `Cache-Control` for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/collections/{slug}",
    public,
    params(("slug" = String, Path, description = "Slug of the collection in the language asked for."), PublicQuery),
    responses(
        (status = 200, description = "The collection.", body = Data<PublicCollectionPageResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (`catalog.public_locale_invalid`) or not enabled (`catalog.locale_not_allowed`).", body = Problem),
        (status = 404, description = "The website shows no such collection now (`catalog.public_collection_not_found`), does not have this language (`catalog.public_locale_not_found`), or does not exist (`catalog.site_not_found`).", body = Problem),
        (status = 422, description = "A parameter is missing; see `errors`.", body = Problem),
    )
)]
async fn public_collection(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Path(slug): Path<String>,
    Query(query): Query<PublicQuery>,
) -> Public<Data<PublicCollectionPageResponse>> {
    let found = async {
        let view = view(&service, &tenant, &domain, &query).await?;
        let found = service.collection(&tenant, &view, &slug).await?;
        let ends_at = found.row.ends_at;
        Ok((Data { data: collection_page(found, &view) }, ends_at))
    };
    answer_until(found.await)
}

/// List the products of a collection.
///
/// No sign-in needed. Only products on sale, with the prices the website shows. Products chosen by hand come in the order
/// the seller chose, those found by conditions newest first, unless you send `sort`; `order=asc` reverses both. In a
/// collection with conditions on price or attributes, `price_from` is the price of the cheapest variant that meets them. A page
/// may have fewer than `limit` products and still a `next_cursor`: go on until there is none. Answers carry `Cache-Control`
/// for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/collections/{slug}/products",
    public,
    params(("slug" = String, Path, description = "Slug of the collection in the language asked for."), PublicQuery, PublicCollectionSortQuery, PageQuery),
    responses(
        (status = 200, description = "One page of products.", body = Page<PublicProductSummary>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (`catalog.public_locale_invalid`) or not enabled (`catalog.locale_not_allowed`).", body = Problem),
        (status = 404, description = "The website shows no such collection now (`catalog.public_collection_not_found`), does not have this language (`catalog.public_locale_not_found`), or does not exist (`catalog.site_not_found`).", body = Problem),
        (status = 422, description = "A parameter is missing or invalid (paging included; `count` is not possible here); see `errors`.", body = Problem),
        (status = 503, description = "Finding the products took too long; code `db.query_timeout`.", body = Problem),
    )
)]
async fn list_public_collection_products(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Path(slug): Path<String>,
    Query(query): Query<PublicQuery>,
    Query(sort): Query<PublicCollectionSortQuery>,
    Query(page): Query<PageQuery>,
) -> Public<Page<PublicProductSummary>> {
    let sort = sort.sort.map(|sort| Sort::parse(Some(&sort), false)).transpose()?;
    if page.count.as_deref() == Some("true") {
        // Đếm là xét mọi sản phẩm của điều kiện: không để endpoint không đăng nhập làm việc đó, như danh sách đang lọc.
        return Err(Error::validation(vec![FieldError::new(
            "count",
            "not_allowed",
            "is not possible for the products of a collection",
        )]));
    }
    let found = async {
        let view = view(&service, &tenant, &domain, &query).await?;
        let (listing, pagination, next_change) =
            service.collection_products(&tenant, &view, &slug, sort, page).await?;
        let data = summaries(&service, &tenant, &view, &listing).await?;
        Ok((Page { data, pagination }, next_change))
    };
    answer_until(found.await)
}
