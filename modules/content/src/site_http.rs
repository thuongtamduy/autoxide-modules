//! Endpoint công khai trả XML cho website, dưới `/api/v1/content/public/…`: sitemap (`sitemap.xml`) và feed Atom
//! (`feed.xml`). Không cần đăng nhập; khách xác định như mọi route công khai của core (tên miền đã xác minh hay header
//! `Autoxide-Tenant`). Website chuyển `/sitemap.xml` và `/feed.xml` của nó (kèm nguyên query) tới hai endpoint này.
//!
//! Cache như C12a (`public_http.rs`): thành công `Cache-Control: public, no-cache` (`http::PublicCache`,
//! ngoại lệ đã ghi ở `docs/DECISIONS.md`) để lớp cache của kernel đổi thành chính sách CDN; ETag yếu là dấu vân SHA-256
//! của thân, tự tính ở đây (lớp cache chỉ tự tính cho thân tới 4 MiB, sitemap có thể lớn hơn) — gửi lại
//! `If-None-Match` được `304`. 404 cũng cache ngắn, có ETag (`public_http::cached_problem`); 400 / 422 / 500 không
//! cache.

use std::sync::Arc;

use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::http::{
    Download, Params, PublicCache, Query, Routes, Schema, State, endpoint,
};
use autoxide_kernel::response::Problem;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::SiteChoice;
use crate::feed::{FeedFilter, FeedService};
use crate::public_http::{cached_problem, weak_etag};
use crate::service::EntryKind;
use crate::sitemap::{PageKind, SitemapQuery, SitemapService};
use crate::terms_model::TermKind;

/// Hai service của trạng thái route.
pub(crate) struct SiteFiles {
    pub sitemap: SitemapService,
    pub feed: FeedService,
}

pub(crate) fn routes(files: Arc<SiteFiles>) -> Routes {
    routes![public_sitemap, public_feed].with_state(files)
}

/// Như `public_http.rs`: nhánh `Ok` mang header cache công khai (thành công và 404), nhánh `Err` là lỗi không cache.
type Public<T> = Result<PublicCache<Result<T, Error>>, Error>;

const SITEMAP_TYPE: &str = "application/xml; charset=utf-8";
const FEED_TYPE: &str = "application/atom+xml; charset=utf-8";

/// Thân XML → response: kiểu nội dung, hiển thị trong trình duyệt (`inline`), ETag yếu từ thân.
fn answer(result: Result<String, Error>, content_type: &str, file: &str) -> Public<Download> {
    match result {
        Ok(body) => {
            let etag = weak_etag(body.as_bytes());
            let download = Download::new(body.into_bytes(), content_type, file).inline();
            Ok(PublicCache::revalidate(Ok(download)).with_etag(Some(etag)))
        }
        Err(error) if matches!(error.kind(), ErrorKind::NotFound) => Ok(cached_problem(error)),
        Err(error) => Err(error),
    }
}

/// Kind of a page of the website.
#[derive(Debug, Clone, Copy, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SitemapKind {
    /// Posts.
    Post,
    /// Pages (about, contact…).
    Page,
    /// Categories with published posts.
    Category,
    /// Tags with published posts.
    Tag,
}

impl From<SitemapKind> for PageKind {
    fn from(kind: SitemapKind) -> Self {
        match kind {
            SitemapKind::Post => PageKind::Entry(EntryKind::Post),
            SitemapKind::Page => PageKind::Entry(EntryKind::Page),
            SitemapKind::Category => PageKind::Term(TermKind::Category),
            SitemapKind::Tag => PageKind::Term(TermKind::Tag),
        }
    }
}

/// Which part of the sitemap to send.
// Tham số lạ là 422: không cho thêm `?x=…` để né cache CDN và bắt server dựng lại sitemap / feed.
#[derive(Debug, Deserialize, Params)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(crate) struct SitemapParams {
    /// Only this language (BCP 47), e.g. `vi`; must be enabled on the website. Default: every enabled language.
    locale: Option<String>,
    /// Only `post`, `page`, `category` or `tag`.
    #[param(inline)]
    kind: Option<SitemapKind>,
    /// Only entries (or categories, tags) whose id comes after this one. Sent by the links of a sitemap index.
    after: Option<Uuid>,
    /// Only entries (or categories, tags) whose id is at most this one. Sent by the links of a sitemap index.
    to: Option<Uuid>,
    /// Key of the website (tenant setting `content.sites`): only the content of its unit and of the units above it,
    /// at that website's address. Omitted: the website of the domain the request came
    /// through, when that domain is attached to a unit; else the whole tenant, at `content.site_url`.
    site: Option<String>,
}

/// What the feed shows.
// Tham số lạ là 422: không cho thêm `?x=…` để né cache CDN và bắt server dựng lại sitemap / feed.
#[derive(Debug, Deserialize, Params)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(crate) struct FeedParams {
    /// Language (BCP 47), required: only posts published in it.
    locale: String,
    /// Only posts that carry this category or tag (its `id`). A category includes the posts of its subcategories, at
    /// every level; each post is listed once.
    term: Option<Uuid>,
    /// Only posts of this author (their `id`).
    author: Option<Uuid>,
    /// Key of the website (tenant setting `content.sites`): only the content of its unit and of the units above it,
    /// at that website's address. Omitted: the website of the domain the request came
    /// through, when that domain is attached to a unit; else the whole tenant, at `content.site_url`.
    site: Option<String>,
}

/// Get the sitemap of the website.
///
/// No sign-in needed. An XML sitemap of every published page and post, and of every category and tag that has a published post (a category: at any level below it), in the enabled languages (or the one asked
/// for), except those marked `noindex` and those whose SEO `canonical_url` points somewhere else than their
/// own address (a `/` path there counts from the domain root, language prefix included): absolute addresses built from the tenant setting `content.site_url`, the
/// language prefix (none for the default language, `/<language>` for the others) and the path; `lastmod` (posts and pages);
/// `xhtml:link` alternates for the published translations. When the entries do not fit in one file it answers a
/// sitemap index whose files are at `<site_url>/sitemap.xml?…`: the website forwards its `/sitemap.xml`, query string
/// included, to this endpoint. Answers carry `Cache-Control` for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/sitemap.xml",
    public,
    params(SitemapParams),
    responses(
        (status = 200, description = "The sitemap (`urlset`) or the sitemap index (`sitemapindex`), as XML.", body = String, content_type = "application/xml", etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (code `content.public_locale_invalid`) or not enabled (code `content.locale_not_allowed`).", body = Problem),
        (status = 404, description = "The website's address is not set (tenant setting `content.site_url`, or `url` of the website in `content.sites`; code `content.public_site_url_missing`), or there is no website with the key `site` (code `content.site_not_found`), or it does not have this language (code `content.public_locale_not_found`). Cached briefly by shared caches.", body = Problem, etag),
        (status = 422, description = "A parameter is invalid or unknown; see `errors`.", body = Problem),
    )
)]
pub(crate) async fn public_sitemap(
    State(files): State<Arc<SiteFiles>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(params): Query<SitemapParams>,
) -> Public<Download> {
    let site = SiteChoice::of(params.site.as_deref(), &domain);
    let query = SitemapQuery {
        locale: params.locale,
        kind: params.kind.map(PageKind::from),
        after: params.after,
        to: params.to,
    };
    answer(files.sitemap.sitemap(&tenant, site, &query).await, SITEMAP_TYPE, "sitemap.xml")
}

/// Get the Atom feed of the newest posts.
///
/// No sign-in needed. An Atom feed of the newest posts published in the language asked for (how many: tenant setting
/// `content.feed_size`, default 20), optionally only those of a category / tag or of an author. Titles, summaries
/// and names are plain text (`type="text"`); bodies are never included. Addresses are absolute, built like those of
/// the sitemap. A post with an AI label carries a `<category>` with scheme `urn:autoxide:content:ai-label` (term:
/// the label; label: a notice for readers), an `<ai:disclosure label reviewed notice_required>` element in namespace
/// `urn:autoxide:content:ai` (as `ai` of the public list), and, when a notice is required, a summary that starts with
/// the notice. Answers carry `Cache-Control` for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/feed.xml",
    public,
    params(FeedParams),
    responses(
        (status = 200, description = "The Atom feed.", body = String, content_type = "application/atom+xml", etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (code `content.public_locale_invalid`) or not enabled (code `content.locale_not_allowed`).", body = Problem),
        (status = 404, description = "The website's address is not set (tenant setting `content.site_url`, or `url` of the website in `content.sites`; code `content.public_site_url_missing`), or there is no website with the key `site` (code `content.site_not_found`), or it does not have this language (code `content.public_locale_not_found`). Cached briefly by shared caches.", body = Problem, etag),
        (status = 422, description = "A parameter is missing, invalid or unknown; see `errors`.", body = Problem),
    )
)]
pub(crate) async fn public_feed(
    State(files): State<Arc<SiteFiles>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(params): Query<FeedParams>,
) -> Public<Download> {
    let filter = FeedFilter { term: params.term, author: params.author };
    answer(
        files
            .feed
            .feed(&tenant, SiteChoice::of(params.site.as_deref(), &domain), &params.locale, filter)
            .await,
        FEED_TYPE,
        "feed.xml",
    )
}
