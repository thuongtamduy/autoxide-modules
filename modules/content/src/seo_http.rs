//! Endpoint REST và tool MCP của SEO / ảnh đại diện (`seo.rs`), dưới `/api/v1/content/entries/{id}/seo`. Đọc cần
//! `content.read`; sửa (bản nháp) cần `content.write` và `If-Match` theo phiên bản của mục. Tool dùng cùng service và
//! permission: `content.get_entry_seo`, `content.set_entry_seo`.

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

use crate::http::version;
use crate::permissions::{CONTENT_READ, CONTENT_WRITE};
use crate::seo::{EntrySeo, Seo, SeoInput, SeoService};
use crate::tools::{EntryId, expected_version};

pub(crate) fn routes(service: Arc<SeoService>) -> Routes {
    routes![get_entry_seo, set_entry_seo].with_state(service)
}

/// SEO fields and images of one version of an entry.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SeoFields {
    /// Title for search engines and the browser tab; empty: the entry's title. Plain text: escape it when writing
    /// HTML.
    #[schema(example = "Đà Lạt mùa hoa dã quỳ")]
    meta_title: String,
    /// Summary for search results; empty: the excerpt. Plain text: escape it when writing HTML.
    meta_description: String,
    /// The preferred address of this content (a path in the site or an `http(s)` address, stored as visible ASCII);
    /// empty: the entry's own address. Escape it when writing HTML.
    #[schema(example = "/du-lich/da-lat")]
    canonical_url: String,
    /// `true` asks search engines not to index the entry (and to leave it out of the sitemap).
    noindex: bool,
    /// Id of the sharing image (Open Graph) in the `files` module; `null` when there is none.
    og_file_id: Option<Uuid>,
    /// Id of the featured image in the `files` module; `null` when there is none.
    featured_file_id: Option<Uuid>,
}

impl From<Seo> for SeoFields {
    fn from(seo: Seo) -> Self {
        SeoFields {
            meta_title: seo.meta_title,
            meta_description: seo.meta_description,
            canonical_url: seo.canonical_url,
            noindex: seo.noindex,
            og_file_id: seo.og_file_id,
            featured_file_id: seo.featured_file_id,
        }
    }
}

/// The SEO of an entry: the draft editors change, and the published version readers see.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntrySeoResponse {
    entry_id: Uuid,
    /// The draft; publishing the entry copies it to `published`.
    draft: SeoFields,
    /// What readers see; `null` while the entry is not published.
    published: Option<SeoFields>,
    /// Version of the entry: the `ETag` of the REST responses, without quotes. Send it with the next change.
    #[schema(example = "1796112000000000")]
    version: String,
}

fn response(entry_id: Uuid, seo: EntrySeo) -> Tagged<EntrySeoResponse> {
    Tagged {
        version: seo.version,
        data: EntrySeoResponse {
            entry_id,
            draft: seo.draft.into(),
            published: seo.published.map(SeoFields::from),
            version: version(seo.version),
        },
    }
}

/// The SEO of a draft. It replaces the whole draft SEO: a field left out is cleared.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetSeoRequest {
    /// At most 300 characters, no line breaks or invisible characters. Empty: the entry's title.
    #[serde(default)]
    meta_title: String,
    /// At most 1000 characters, no line breaks or invisible characters. Empty: the excerpt.
    #[serde(default)]
    meta_description: String,
    /// A path starting with a single `/` or an `http://` / `https://` address (no `user@`, spaces, `\` or control
    /// characters), at most 2048 bytes once encoded. Empty: the entry's own address. An address of the entry itself
    /// (on the website of `content.site_url` or of `content.sites`) follows the entry: it is rewritten when that
    /// address changes, and a former address of the entry is stored as its current one.
    #[serde(default)]
    canonical_url: String,
    /// `true` asks search engines not to index the entry.
    #[serde(default)]
    noindex: bool,
    /// Id of a PNG, JPEG, GIF, WebP or AVIF file of the `files` module that you may see (your own upload, or any
    /// with `files.manage`); it is attached to the entry. `null`: no sharing image.
    #[serde(default)]
    og_file_id: Option<Uuid>,
    /// Like `og_file_id`, for the featured image.
    #[serde(default)]
    featured_file_id: Option<Uuid>,
}

impl From<SetSeoRequest> for SeoInput {
    fn from(input: SetSeoRequest) -> Self {
        SeoInput {
            meta_title: input.meta_title,
            meta_description: input.meta_description,
            canonical_url: input.canonical_url,
            noindex: input.noindex,
            og_file_id: input.og_file_id,
            featured_file_id: input.featured_file_id,
        }
    }
}

/// Get the SEO of an entry.
///
/// Requires `content.read`. The `ETag` header is the version of the entry to send back in `If-Match`.
#[endpoint(
    get,
    path = "/entries/{id}/seo",
    permission = "content.read",
    params(("id" = Uuid, Path, description = "Id of the entry.")),
    responses(
        (status = 200, description = "The draft and published SEO; `ETag` is the version of the entry.", body = Data<EntrySeoResponse>, etag),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
    )
)]
async fn get_entry_seo(
    State(service): State<Arc<SeoService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<EntrySeoResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    Ok(response(id, service.get(&tenant, &principal, id).await?))
}

/// Set the SEO of an entry's draft.
///
/// Requires `content.write` and the `If-Match` header with the entry's `ETag`. The body replaces the whole draft SEO;
/// readers see it once the entry is published again. A new image must be a file you may see; it is attached to the
/// entry, and images no longer used are detached. The entry gets a new version: the `ETag` of this response.
#[endpoint(
    put,
    path = "/entries/{id}/seo",
    permission = "content.write",
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` of the entry you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`.")),
    request_body = SetSeoRequest,
    responses(
        (status = 200, description = "The SEO after the change; `ETag` is the new version of the entry.", body = Data<EntrySeoResponse>, etag),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A field is invalid, or an image is missing, not yours to see or not a picture; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
        (status = 503, description = "The files module is not running, so images cannot be set; code `content.files_unavailable`.", body = Problem),
    )
)]
async fn set_entry_seo(
    State(service): State<Arc<SeoService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetSeoRequest>,
) -> Result<Tagged<EntrySeoResponse>, Error> {
    principal.may_attempt(&CONTENT_WRITE)?;
    let expected = if_match.required()?;
    Ok(response(id, service.set(&tenant, &principal, id, input.into(), expected).await?))
}

/// The SEO of a draft to set, at the version of the entry you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetEntrySeoInput {
    /// Id of the entry.
    id: Uuid,
    /// The `version` of the entry you read (`get_entry_seo` or `get_entry`), or `*`. If someone changed the entry
    /// since, the error is `precondition_failed`.
    version: String,
    // Các trường như `SetSeoRequest` của REST, viết phẳng: MCP không nhận kiểu lồng (`$ref`) hay `flatten`.
    /// At most 300 characters, no line breaks or invisible characters. Omitted or empty: the entry's title.
    #[serde(default)]
    meta_title: String,
    /// At most 1000 characters, no line breaks or invisible characters. Omitted or empty: the excerpt.
    #[serde(default)]
    meta_description: String,
    /// A path starting with a single `/` or an `http://` / `https://` address. Omitted or empty: the entry's own
    /// address.
    #[serde(default)]
    canonical_url: String,
    /// `true` asks search engines not to index the entry.
    #[serde(default)]
    noindex: bool,
    /// Id of a PNG, JPEG, GIF, WebP or AVIF file of the files module that you may see. Omitted or `null`: none.
    #[serde(default)]
    og_file_id: Option<Uuid>,
    /// Like `og_file_id`, for the featured image.
    #[serde(default)]
    featured_file_id: Option<Uuid>,
}

impl From<SetEntrySeoInput> for SeoInput {
    fn from(input: SetEntrySeoInput) -> Self {
        SeoInput {
            meta_title: input.meta_title,
            meta_description: input.meta_description,
            canonical_url: input.canonical_url,
            noindex: input.noindex,
            og_file_id: input.og_file_id,
            featured_file_id: input.featured_file_id,
        }
    }
}

pub(crate) fn tools(service: &Arc<SeoService>) -> Vec<Tool> {
    let (get, set) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "get_entry_seo",
            "Get the SEO fields and images (`og_file_id`, `featured_file_id`) of a post or page: the draft, the \
             published version, and the entry's `version`. Read them before `set_entry_seo`, which replaces the whole \
             draft SEO.",
            move |tenant: TenantContext, principal: Principal, input: EntryId| {
                let service = get.clone();
                async move {
                    let seo = service.get(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(response(input.id, seo).data)
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "set_entry_seo",
            "Replace the WHOLE draft SEO of a post or page (a field left out is cleared, so read it first with \
             `get_entry_seo`): `meta_title`, `meta_description`, `canonical_url` (a `/` path or an http(s) address), \
             `noindex`, and image ids of the files module (`og_file_id`, `featured_file_id`: PNG, JPEG, GIF, WebP or \
             AVIF files you may see). Readers see it once the entry is published again. Send the entry's `version` \
             you read (`precondition_failed` if it changed); returns the SEO and the entry's new `version`.",
            move |tenant: TenantContext, principal: Principal, input: SetEntrySeoInput| {
                let service = set.clone();
                // Qua MCP là một AI agent (nhãn AI, không tính là người duyệt; `ai_label.rs`).
                let principal = crate::ai_label::via_tool(principal);
                async move {
                    let expected = expected_version(&input.version)?;
                    let id = input.id;
                    let seo = service.set(&tenant, &principal, id, input.into(), expected).await?;
                    Ok::<_, Error>(response(id, seo).data)
                }
            },
        )
        .idempotent()
        .requires(CONTENT_WRITE),
    ]
}
