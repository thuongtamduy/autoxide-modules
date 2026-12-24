//! `GET /public/resolve`: tra một địa chỉ của website (`public_resolve.rs`). Cache như mọi endpoint công khai
//! (`public_http.rs`).

use std::sync::Arc;

use autoxide_kernel::http::{Params, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use serde::{Deserialize, Serialize};

use crate::api::SiteChoice;
use crate::images::Images;
use crate::public::PublicService;
use crate::public_http::{Public, PublicEntryResponse, PublicTermResponse, answer};
use crate::public_resolve::{Moved, Resolved};
use crate::terms_seo::{self, TermSeo};

pub(crate) fn routes(service: Arc<PublicService>) -> Routes {
    routes![resolve].with_state(service)
}

/// What an address of the website shows.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ResolveResponse {
    #[schema(inline)]
    result: ResolveResult,
    /// The published post or page at this address; `null` for anything else.
    entry: Option<PublicEntryResponse>,
    /// The category or tag at this address; `null` for anything else. `GET /public/terms/{kind}/{slug}` lists its
    /// posts.
    term: Option<PublicTermResponse>,
    /// Where to send the reader; `null` when there is something to show.
    redirect: Option<PublicRedirectResponse>,
}

/// What the address shows: `entry` (show `entry`), `term` (show the page of the category or tag `term`) or `redirect` (send
/// the reader to `redirect.href`).
#[derive(Debug, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ResolveResult {
    Entry,
    Term,
    Redirect,
}

/// A redirect to follow.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicRedirectResponse {
    /// HTTP status to answer with: 301, 302, 307 or 308.
    #[schema(example = 301)]
    status: i32,
    /// Where to send the reader: an address of this website, language prefix included, or an `http(s)` URL. Visible
    /// ASCII only, safe for a `Location` header; escape it when you put it in HTML. It may redirect again: resolve it
    /// the same way.
    #[schema(example = "/en/bai-viet/the-road-to-da-lat")]
    href: String,
    /// The same without the language prefix (the language is the one asked for).
    #[schema(example = "/bai-viet/the-road-to-da-lat")]
    location: String,
}

/// The address to look up.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ResolveQuery {
    /// Language of the website the reader is on (BCP 47), e.g. `vi` or `en-US`. Must be enabled on the website; `path`
    /// is then without the language prefix. Omitted: `path` is the address exactly as the reader asked for it, and
    /// its language is the one of its prefix (`/en/…`), or the default language of the website. There is no fallback:
    /// an address published only in another language is not found.
    locale: Option<String>,
    /// The address within the website, starting with `/` (a query string, a fragment and a trailing `/` are ignored).
    /// It includes the website's prefix for posts, categories or tags (`/bai-viet/…`, `/chuyen-muc/…`, `/the/…`).
    path: String,
    /// Key of the website (tenant setting `content.sites`): only the content of its unit of the organization tree and
    /// of the units above it. Omitted: the website of the domain the request came
    /// through, when that domain is attached to a unit; else the content of the whole tenant.
    site: Option<String>,
}

/// Find what an address of the website shows.
///
/// No sign-in needed. The published post or page at the address, the category or tag whose page it is, or the redirect
/// to follow. Lookup order: a published page at the address, then a post, a category or a tag under the website's prefix
/// for it, then a redirect from the address, then the former address of a post, category or tag, then an address under a
/// prefix the website used before (sent on to the address of today). A category or tag with no published post is not
/// found. Never shows a draft, never falls back to another language. Answers carry `Cache-Control` for shared caches and an `ETag` (send it back in `If-None-Match` to get `304`).
#[endpoint(
    get,
    path = "/public/resolve",
    public,
    params(ResolveQuery),
    responses(
        (status = 200, description = "The published entry at this address (`result: entry`), the category or tag whose page it is (`result: term`), or the redirect to follow (`result: redirect`).", body = Data<ResolveResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (code `content.public_locale_invalid`) or not enabled (code `content.locale_not_allowed`), or the address is not a path of the website (code `content.public_path_invalid`).", body = Problem),
        (status = 404, description = "Nothing is published at this address in this language, and no redirect leaves from it (code `content.public_not_found`), or there is no website with the key `site` (code `content.site_not_found`), or it does not have this language (code `content.public_locale_not_found`). Cached briefly by shared caches.", body = Problem, etag),
        (status = 410, description = "The content at this address was taken down for good (it was unpublished, archived or deleted, or an editor marked the address as gone); code `content.public_gone`. Cached briefly by shared caches.", body = Problem, etag),
        (status = 451, description = "The content at this address is hidden for legal reasons (it may come back); code `content.public_restricted`. Answer `451` to the reader. Cached briefly by shared caches.", body = Problem, etag),
        (status = 422, description = "A parameter is missing or invalid; see `errors`.", body = Problem),
    )
)]
pub(crate) async fn resolve(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(query): Query<ResolveQuery>,
) -> Public<Data<ResolveResponse>> {
    let resolved = service
        .resolve(
            &tenant,
            SiteChoice::of(query.site.as_deref(), &domain),
            query.locale.as_deref(),
            &query.path,
        )
        .await;
    let (seo, images) = match &resolved {
        Ok(Resolved::Entry(entry)) => {
            (TermSeo::default(), service.images(&tenant, entry.image_ids()).await?)
        }
        Ok(Resolved::Term(term)) => {
            let seo = terms_seo::published(&tenant, term.text.term_id, &term.text.locale).await?;
            let images = service.images(&tenant, seo.og_file_id).await?;
            (seo, images)
        }
        _ => (TermSeo::default(), Images::new()),
    };
    answer(resolved.map(|resolved| Data { data: resolve_response(resolved, seo, &images) }))
}

fn resolve_response(resolved: Resolved, seo: TermSeo, images: &Images) -> ResolveResponse {
    match resolved {
        Resolved::Entry(entry) => ResolveResponse {
            result: ResolveResult::Entry,
            entry: Some(PublicEntryResponse::of(*entry, images)),
            term: None,
            redirect: None,
        },
        Resolved::Term(term) => ResolveResponse {
            result: ResolveResult::Term,
            entry: None,
            term: Some(PublicTermResponse::of(*term, seo, images)),
            redirect: None,
        },
        Resolved::Redirect(Moved { status, location, href }) => ResolveResponse {
            result: ResolveResult::Redirect,
            entry: None,
            term: None,
            redirect: Some(PublicRedirectResponse { status, href, location }),
        },
    }
}
