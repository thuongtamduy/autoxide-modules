//! `GET /public/resolve` và `GET /public/sitemap.xml`. Cache như mọi endpoint công khai của module (`public_http.rs`).

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Download, Params, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use content::api::SiteChoice;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::resolve::Resolved;
use super::sitemap::{PER_FILE, SitemapQuery};
use crate::addresses::Page;
use crate::collections::public_http::{PublicCollectionPageResponse, collection_page};
use crate::public::PublicService;
use crate::public_http::{
    Public, PublicBrandResponse, PublicCategoryPageResponse, PublicProductResponse, answer,
    answer_until, brand_page, category_page, product_page,
};

pub(crate) fn routes(service: Arc<PublicService>) -> Routes {
    routes![resolve_address, public_sitemap].with_state(service)
}

/// What the address shows: `product`, `category`, `brand` or `collection` (show the one that is not `null`), or `redirect` (send the
/// reader to `redirect.href`).
#[derive(Debug, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CatalogResolveResult {
    Product,
    Category,
    Brand,
    Collection,
    Redirect,
}

/// Where a page went.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicCatalogRedirectResponse {
    /// HTTP status to answer with: always 301.
    #[schema(example = 301)]
    status: u16,
    /// The address of today within the website, language prefix included. Visible ASCII only, safe for a `Location` header.
    #[schema(example = "/en/san-pham/cast-iron-pan")]
    href: String,
    /// The same without the language prefix.
    #[schema(example = "/san-pham/cast-iron-pan")]
    location: String,
}

/// What an address of the website shows.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogResolveResponse {
    #[schema(inline)]
    result: CatalogResolveResult,
    product: Option<PublicProductResponse>,
    category: Option<PublicCategoryPageResponse>,
    brand: Option<PublicBrandResponse>,
    collection: Option<PublicCollectionPageResponse>,
    redirect: Option<PublicCatalogRedirectResponse>,
}

impl CatalogResolveResponse {
    fn new(result: CatalogResolveResult) -> Self {
        CatalogResolveResponse {
            result,
            product: None,
            category: None,
            brand: None,
            collection: None,
            redirect: None,
        }
    }
}

/// The address to look up.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct CatalogResolveQuery {
    /// Language of the website the reader is on (BCP 47); `path` is then without the language prefix. Omitted: `path` is the
    /// address exactly as the reader asked for it, and its language is the one of its prefix (`/en/…`), or the default
    /// language of the website.
    locale: Option<String>,
    /// The address within the website, starting with `/` (a query string, a fragment and a trailing `/` are ignored).
    path: String,
    /// Key of the website (tenant setting `content.sites`): only what belongs to its unit of the organization tree and to
    /// the units above it. Omitted: the website of the domain the request came through, when that domain is attached to a
    /// unit; else the whole tenant.
    site: Option<String>,
}

/// Find the product, category, brand or collection at an address.
///
/// No sign-in needed. Lookup order: what is shown at the address now, then the former address of a product, category,
/// brand or collection, then an address under a prefix the website used before; both of these redirect straight to the address of today.
/// Never says anything about a draft, a hidden category or what belongs to another website: those are not found. Pages and
/// posts are at `GET /api/v1/content/public/resolve`: ask there when this answers 404. Answers carry `Cache-Control` for
/// shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/resolve",
    public,
    params(CatalogResolveQuery),
    responses(
        (status = 200, description = "What is at this address, or the redirect to follow.", body = Data<CatalogResolveResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (`catalog.public_locale_invalid`) or not enabled (`catalog.locale_not_allowed`), or the address is not a path of the website (`catalog.public_path_invalid`).", body = Problem),
        (status = 404, description = "Nothing of the catalog is at this address (`catalog.public_not_found`), or the website does not have this language (`catalog.public_locale_not_found`) or does not exist (`catalog.site_not_found`).", body = Problem),
        (status = 451, description = "It is hidden for legal reasons; code `catalog.public_restricted`.", body = Problem),
        (status = 410, description = "The page at this address was removed for good: its category, brand or collection was deleted, or the language was taken out; code `catalog.public_gone`.", body = Problem),
        (status = 422, description = "A parameter is missing; see `errors`.", body = Problem),
    )
)]
async fn resolve_address(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(query): Query<CatalogResolveQuery>,
) -> Public<Data<CatalogResolveResponse>> {
    let found = async {
        let site = SiteChoice::of(query.site.as_deref(), &domain);
        let (view, resolved) =
            service.resolve(&tenant, site, query.locale.as_deref(), &query.path).await?;
        // Trang sản phẩm có giá: CDN giữ tới lúc giá đổi thôi.
        let next_change = match &resolved {
            Resolved::Product(found) => found.prices.next_change,
            Resolved::Collection(found) => found.row.ends_at,
            _ => None,
        };
        let data = match resolved {
            Resolved::Product(found) => CatalogResolveResponse {
                product: Some(product_page(&service, &tenant, &view, *found, &query.path).await?),
                ..CatalogResolveResponse::new(CatalogResolveResult::Product)
            },
            Resolved::Category(path) => CatalogResolveResponse {
                category: Some(category_page(&service, &tenant, &view, path).await?),
                ..CatalogResolveResponse::new(CatalogResolveResult::Category)
            },
            Resolved::Brand(brand) => CatalogResolveResponse {
                brand: Some(brand_page(&service, &tenant, &view, &brand).await?),
                ..CatalogResolveResponse::new(CatalogResolveResult::Brand)
            },
            Resolved::Collection(found) => CatalogResolveResponse {
                collection: Some(collection_page(*found, &view)),
                ..CatalogResolveResponse::new(CatalogResolveResult::Collection)
            },
            Resolved::Moved(place) => CatalogResolveResponse {
                redirect: Some(PublicCatalogRedirectResponse {
                    status: 301,
                    href: place.href,
                    location: place.path,
                }),
                ..CatalogResolveResponse::new(CatalogResolveResult::Redirect)
            },
        };
        Ok((Data { data }, next_change))
    };
    answer_until(found.await)
}

/// Kind of a page of the catalog.
#[derive(Debug, Clone, Copy, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CatalogPageKind {
    /// Products on sale.
    Product,
    /// Categories.
    Category,
    /// Brands.
    Brand,
    /// Collections shown now.
    Collection,
}

impl From<CatalogPageKind> for Page {
    fn from(kind: CatalogPageKind) -> Self {
        match kind {
            CatalogPageKind::Product => Page::Product,
            CatalogPageKind::Category => Page::Category,
            CatalogPageKind::Brand => Page::Brand,
            CatalogPageKind::Collection => Page::Collection,
        }
    }
}

/// Which part of the sitemap to send.
// Tham số lạ là 422: không cho thêm `?x=…` để né cache CDN và bắt server dựng lại sitemap.
#[derive(Debug, Deserialize, Params)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(crate) struct CatalogSitemapParams {
    /// Only this language (BCP 47). Default: every language of the website.
    locale: Option<String>,
    /// Only `product`, `category`, `brand` or `collection`.
    #[param(inline)]
    kind: Option<CatalogPageKind>,
    /// Only what has an id after this one. Sent by the links of a sitemap index.
    after: Option<Uuid>,
    /// Only what has an id up to this one. Sent by the links of a sitemap index.
    to: Option<Uuid>,
    /// Key of the website (tenant setting `content.sites`), as in `GET /public/products`.
    site: Option<String>,
}

/// Get the sitemap of the catalog.
///
/// No sign-in needed. An XML sitemap of the products on sale, the categories and collections shown and the brands, in
/// the languages of the website, except pages marked `noindex` and those whose canonical address is somewhere else:
/// absolute addresses (tenant setting `content.site_url`, or `url` of the website in `content.sites`), `lastmod` of
/// products, `xhtml:link` alternates for the other languages. When it does not fit in one file it answers a sitemap index
/// whose files are at `<website>/catalog-sitemap.xml?…`: the website forwards its `/catalog-sitemap.xml`, query string
/// included, to this endpoint, and names it in `robots.txt` next to `/sitemap.xml`. Answers carry `Cache-Control` for shared
/// caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/sitemap.xml",
    public,
    params(CatalogSitemapParams),
    responses(
        (status = 200, description = "The sitemap (`urlset`) or the sitemap index (`sitemapindex`), as XML.", body = String, content_type = "application/xml", etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (`catalog.public_locale_invalid`) or not enabled (`catalog.locale_not_allowed`).", body = Problem),
        (status = 404, description = "The website's address is not set (`catalog.public_site_url_missing`), or the website does not have this language (`catalog.public_locale_not_found`) or does not exist (`catalog.site_not_found`).", body = Problem),
        (status = 422, description = "A parameter is invalid or unknown; see `errors`.", body = Problem),
    )
)]
async fn public_sitemap(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(params): Query<CatalogSitemapParams>,
) -> Public<Download> {
    let query = SitemapQuery {
        locale: params.locale,
        page: params.kind.map(Page::from),
        after: params.after,
        to: params.to,
    };
    let site = SiteChoice::of(params.site.as_deref(), &domain);
    let found: Result<Download, Error> =
        service.sitemap(&tenant, site, &query, PER_FILE).await.map(|xml| {
            let kind = "application/xml; charset=utf-8";
            Download::new(xml.into_bytes(), kind, "catalog-sitemap.xml").inline()
        });
    answer(found)
}
