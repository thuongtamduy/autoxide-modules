//! Endpoint REST và tool MCP của SEO chuyên mục / thẻ (`terms_seo.rs`): `GET /terms/{id}/seo` (`content.read`),
//! `PUT /terms/{id}/seo/{locale}` (`content.manage`, `If-Match` của term). Tool `content.get_term_seo`,
//! `content.set_term_seo` dùng cùng service và permission. Phần SEO của trang công khai: [`PublicTermSeoResponse`].

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::PublicImage;
use crate::http::version;
use crate::images::{self, Images};
use crate::permissions::{CONTENT_MANAGE, CONTENT_READ};
use crate::seo::SeoInput;
use crate::terms_http::TermId;
use crate::terms_seo::{TermSeo, TermSeoService, TermSeoTexts};
use crate::tools::expected_version;

pub(crate) fn routes(service: Arc<TermSeoService>) -> Routes {
    routes![get_term_seo, set_term_seo].with_state(service)
}

/// SEO of a category or tag in one language. It shows on the website at once.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TermSeoFields {
    /// Language (BCP 47).
    #[schema(example = "vi")]
    locale: String,
    /// Title for search engines and the browser tab; empty: the term's name. Plain text: escape it when writing HTML.
    #[schema(example = "Kinh nghiệm du lịch Việt Nam")]
    meta_title: String,
    /// Summary for search results; empty: the term's description. Plain text: escape it when writing HTML.
    meta_description: String,
    /// The preferred address of the page (a path in the site or an `http(s)` address, stored as visible ASCII); empty:
    /// the term's own address. Escape it when writing HTML.
    canonical_url: String,
    /// `true` asks search engines not to index the page of the term.
    noindex: bool,
    /// Id of the sharing image (Open Graph) in the `files` module; `null` when there is none.
    og_file_id: Option<Uuid>,
}

/// The SEO of a category or tag.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TermSeoResponse {
    term_id: Uuid,
    /// One item per language the term has, ordered by language; a language with no SEO set has empty fields.
    translations: Vec<TermSeoFields>,
    /// Version of the term: the `ETag` of the REST responses, without quotes. Send it with the next change.
    #[schema(example = "1796112000000000")]
    version: String,
}

fn response(seo: TermSeoTexts) -> Tagged<TermSeoResponse> {
    let translations = seo.texts.into_iter().map(|(locale, seo)| TermSeoFields {
        locale,
        meta_title: seo.meta_title,
        meta_description: seo.meta_description,
        canonical_url: seo.canonical_url,
        noindex: seo.noindex,
        og_file_id: seo.og_file_id,
    });
    Tagged {
        version: seo.version,
        data: TermSeoResponse {
            term_id: seo.term_id,
            translations: translations.collect(),
            version: version(seo.version),
        },
    }
}

/// The SEO of a term in one language. It replaces the whole SEO of that language: a field left out is cleared.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetTermSeoRequest {
    /// At most 300 characters, no line breaks or invisible characters. Empty: the term's name.
    #[serde(default)]
    meta_title: String,
    /// At most 1000 characters, no line breaks or invisible characters. Empty: the term's description.
    #[serde(default)]
    meta_description: String,
    /// A path starting with a single `/` or an `http://` / `https://` address (no `user@`, spaces, `\` or control
    /// characters), at most 2048 bytes once encoded. Empty: the term's own address. One that names the
    /// term's own address follows it when its slug changes; any other is kept as sent.
    #[serde(default)]
    canonical_url: String,
    /// `true` asks search engines not to index the page of the term.
    #[serde(default)]
    noindex: bool,
    /// Id of a PNG, JPEG, GIF, WebP or AVIF file of the `files` module that you may see (your own upload, or any
    /// with `files.manage`); it is attached to the term. Readers see it once the file is public. `null`: no sharing
    /// image.
    #[serde(default)]
    og_file_id: Option<Uuid>,
}

impl From<SetTermSeoRequest> for SeoInput {
    fn from(input: SetTermSeoRequest) -> Self {
        SeoInput {
            meta_title: input.meta_title,
            meta_description: input.meta_description,
            canonical_url: input.canonical_url,
            noindex: input.noindex,
            og_file_id: input.og_file_id,
            featured_file_id: None,
        }
    }
}

/// Get the SEO of a category or tag.
///
/// Requires `content.read`. Every language the term has. The `ETag` header is the version of the term to send back in
/// `If-Match`.
#[endpoint(
    get,
    path = "/terms/{id}/seo",
    permission = "content.read",
    params(("id" = Uuid, Path, description = "Id of the term.")),
    responses(
        (status = 200, description = "The SEO per language; `ETag` is the version of the term.", body = Data<TermSeoResponse>, etag),
        (status = 404, description = "No term with this id; code `content.term_not_found`.", body = Problem),
    )
)]
async fn get_term_seo(
    State(service): State<Arc<TermSeoService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<TermSeoResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    Ok(response(service.get(&tenant, &principal, id).await?))
}

/// Set the SEO of a category or tag in one language.
///
/// Requires `content.manage` and the `If-Match` header with the term's `ETag`. The body replaces the whole SEO of that
/// language; the website shows it at once. A new image must be a file you may see; it is attached to the term, and an
/// image no longer used is detached. The term gets a new version: the `ETag` of this response. What an AI agent sends
/// makes the texts of that language `ai_generated`.
#[endpoint(
    put,
    path = "/terms/{id}/seo/{locale}",
    permission = "content.manage",
    params(("id" = Uuid, Path, description = "Id of the term."), ("locale" = String, Path, description = "A language the term has, e.g. `vi`."), ("If-Match" = String, Header, description = "The `ETag` of the term you read (`*`: whatever the version). Missing: `428`; someone changed the term since: `412`.")),
    request_body = SetTermSeoRequest,
    responses(
        (status = 200, description = "The SEO of every language after the change; `ETag` is the new version of the term.", body = Data<TermSeoResponse>, etag),
        (status = 404, description = "No term with this id; code `content.term_not_found`.", body = Problem),
        (status = 412, description = "The term changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A field is invalid, the term has no text in this language, or the image is missing, not yours to see or not a picture; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
        (status = 503, description = "The files module is not running, so images cannot be set; code `content.files_unavailable`.", body = Problem),
    )
)]
async fn set_term_seo(
    State(service): State<Arc<TermSeoService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, locale)): Path<(Uuid, String)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetTermSeoRequest>,
) -> Result<Tagged<TermSeoResponse>, Error> {
    principal.may_attempt(&CONTENT_MANAGE)?;
    let expected = if_match.required()?;
    Ok(response(service.set(&tenant, &principal, id, &locale, input.into(), expected).await?))
}

// ---- tool MCP -------------------------------------------------------------------------------------------------

/// The SEO of a term in one language to set, at the version of the term you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetTermSeoInput {
    /// Id of the term.
    id: Uuid,
    /// The `version` of the term you read (`get_term_seo` or `get_term`), or `*`. If someone changed the term since, the
    /// error is `precondition_failed`.
    version: String,
    /// A language the term has, e.g. `vi`.
    locale: String,
    // Các trường như `SetTermSeoRequest` của REST, viết phẳng: MCP không nhận kiểu lồng (`$ref`) hay `flatten`.
    /// At most 300 characters, no line breaks or invisible characters. Omitted or empty: the term's name.
    #[serde(default)]
    meta_title: String,
    /// At most 1000 characters, no line breaks or invisible characters. Omitted or empty: the term's description.
    #[serde(default)]
    meta_description: String,
    /// A path starting with a single `/` or an `http://` / `https://` address. Omitted or empty: the term's own address.
    #[serde(default)]
    canonical_url: String,
    /// `true` asks search engines not to index the page of the term.
    #[serde(default)]
    noindex: bool,
    /// Id of a PNG, JPEG, GIF, WebP or AVIF file of the files module that you may see. Omitted or `null`: none.
    #[serde(default)]
    og_file_id: Option<Uuid>,
}

impl From<SetTermSeoInput> for SeoInput {
    fn from(input: SetTermSeoInput) -> Self {
        SeoInput {
            meta_title: input.meta_title,
            meta_description: input.meta_description,
            canonical_url: input.canonical_url,
            noindex: input.noindex,
            og_file_id: input.og_file_id,
            featured_file_id: None,
        }
    }
}

pub(crate) fn tools(service: &Arc<TermSeoService>) -> Vec<Tool> {
    let (get, set) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "get_term_seo",
            "Get the SEO fields and sharing image of a category or tag in every language it has, with the term's \
             `version`. Read them before `set_term_seo`, which replaces the whole SEO of one language.",
            move |tenant: TenantContext, principal: Principal, input: TermId| {
                let service = get.clone();
                async move {
                    let seo = service.get(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(response(seo).data)
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "set_term_seo",
            "Replace the WHOLE SEO of a category or tag in one language (a field left out is cleared, so read it first \
             with `get_term_seo`): `meta_title`, `meta_description`, `canonical_url` (a `/` path or an http(s) address), \
             `noindex`, `og_file_id` (a PNG, JPEG, GIF, WebP or AVIF file you may see). The website shows it at once. \
             Send the term's `version` you read (`precondition_failed` if it changed); returns the SEO and the term's \
             new `version`.",
            move |tenant: TenantContext, principal: Principal, input: SetTermSeoInput| {
                let service = set.clone();
                // Qua MCP là một AI agent (nhãn AI, `ai_label.rs`).
                let principal = crate::ai_label::via_tool(principal);
                async move {
                    let expected = expected_version(&input.version)?;
                    let (id, locale) = (input.id, input.locale.clone());
                    let seo = service
                        .set(&tenant, &principal, id, &locale, input.into(), expected)
                        .await?;
                    Ok::<_, Error>(response(seo).data)
                }
            },
        )
        .idempotent()
        .requires(CONTENT_MANAGE),
    ]
}

// ---- trang công khai --------------------------------------------------------------------------------------------

/// Search engine and sharing data of a category or tag page.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicTermSeoResponse {
    /// Title for search engines; empty: use the term's name. Plain text.
    meta_title: String,
    /// Description for search engines; empty: use the term's description. Plain text.
    meta_description: String,
    /// Canonical address; empty: the term's own address. Escape it when you put it in HTML.
    canonical_url: String,
    /// Ask search engines not to index the page.
    noindex: bool,
    /// Id of the sharing picture (a file of the core file service), or `null`.
    og_file_id: Option<Uuid>,
    /// Address of the sharing picture, open to everyone; relative to this API when the server has no public address
    /// configured. `null`: no picture, or its file is not public.
    og_image_url: Option<String>,
    /// The sharing picture with its sizes; `null` like `og_image_url`.
    og_image: Option<PublicImage>,
}

impl PublicTermSeoResponse {
    pub(crate) fn of(seo: TermSeo, images: &Images) -> Self {
        PublicTermSeoResponse {
            meta_title: seo.meta_title,
            meta_description: seo.meta_description,
            canonical_url: seo.canonical_url,
            noindex: seo.noindex,
            og_image_url: images::url_of(images, seo.og_file_id),
            og_image: images::image_of(images, seo.og_file_id),
            og_file_id: seo.og_file_id,
        }
    }
}
