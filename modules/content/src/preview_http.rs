//! Endpoint xem trước bản nháp: xin token (`POST /entries/{id}/preview-token`, cần `content.write`) và đọc bản nháp
//! bằng token (`GET /public/preview?token=…`, không cần đăng nhập). Luật token ở `preview.rs`.
//!
//! Cả hai route mang `Cache-Control: no-store` (`Routes::no_store`) và `X-Robots-Tag: noindex` (`Routes::no_index`), kể
//! cả câu lỗi (trừ query sai dạng, core làm rơi header của route: `docs/CORE-REQUESTS.md`): token là thứ bí mật, bản nháp chưa công khai — không proxy, trình duyệt hay lớp
//! idempotency nào được giữ, và máy tìm kiếm có lỡ tới link thì cũng không đưa vào kết quả.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Params, Path, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::http::stored_body;
use crate::permissions::CONTENT_WRITE;
use crate::preview::PreviewService;
use crate::public_http::PublicAiResponse;
use crate::service::Entry;

pub(crate) fn routes(service: Arc<PreviewService>) -> Routes {
    routes![create_preview_token, preview_draft].no_store().no_index().with_state(service)
}

/// A link to show the draft of an entry to someone without an account.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PreviewTokenResponse {
    /// Give it to `GET /api/v1/content/public/preview?token=…`. Anyone who has it can read the draft until
    /// `expires_at`: share it only with the people who should see the draft.
    pub(crate) token: String,
    /// When the token stops working (UTC).
    pub(crate) expires_at: Timestamp,
}

/// The draft of a post or page, as a preview link shows it: only its content, not who wrote it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PreviewEntryResponse {
    id: Uuid,
    /// `post` or `page`.
    #[schema(example = "post")]
    kind: String,
    /// Language of the entry (BCP 47).
    #[schema(example = "vi")]
    locale: String,
    #[schema(example = "Đường đến Đà Lạt")]
    title: String,
    #[schema(example = "duong-den-da-lat")]
    slug: String,
    /// Short summary; empty when not set.
    excerpt: String,
    /// The draft body: a ProseMirror / Tiptap JSON document. Render every string in it as text, never as HTML.
    #[schema(value_type = Object, example = json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Xin chào."}]}]}))]
    body: Value,
    /// Words in the body.
    word_count: i32,
    /// Minutes to read the body, rounded up.
    reading_time_minutes: i32,
    /// `draft`, `published` or `archived`. The preview always shows the draft, whatever the status.
    #[schema(example = "draft")]
    status: String,
    /// Whether the draft differs from what readers see now (only while published).
    has_unpublished_changes: bool,
    /// First publication date; `null` when never published.
    published_at: Option<Timestamp>,
    /// When the draft was last changed.
    updated_at: Timestamp,
    /// The AI label of the draft, shaped as the public endpoints show it once published, so the preview can show the
    /// same AI notice. `reviewed` is always `false`: a person reviews an AI-labelled version by publishing it.
    ai: PublicAiResponse,
}

impl From<(Entry, String)> for PreviewEntryResponse {
    fn from((entry, ai_label): (Entry, String)) -> Self {
        let body = stored_body(&entry);
        PreviewEntryResponse {
            ai: PublicAiResponse::of(&ai_label, false),
            body,
            id: entry.id,
            kind: entry.kind,
            locale: entry.locale,
            title: entry.title,
            slug: entry.slug,
            excerpt: entry.excerpt,
            word_count: entry.word_count,
            reading_time_minutes: entry.reading_time_minutes,
            status: entry.status,
            has_unpublished_changes: entry.has_unpublished_changes,
            published_at: entry.published_at,
            updated_at: entry.updated_at,
        }
    }
}

/// Query of `GET /public/preview`.
#[derive(Debug, Deserialize, Params)]
pub(crate) struct PreviewQuery {
    /// The token from `POST /api/v1/content/entries/{id}/preview-token`.
    token: String,
}

/// Make a preview link for the draft of a post or page.
///
/// Requires `content.write`. Returns a signed token that opens the current draft through
/// `GET /api/v1/content/public/preview` without signing in, until it expires (10 minutes by default,
/// `APP_CONTENT_PREVIEW_TTL_SECONDS`). The token works only on this tenant (its domain or `Autoxide-Tenant` header).
#[endpoint(
    post,
    path = "/entries/{id}/preview-token",
    permission = "content.write",
    params(("id" = Uuid, Path, description = "Id of the entry.")),
    responses(
        (status = 200, description = "The token and when it expires. Sent with `Cache-Control: no-store`.", body = Data<PreviewTokenResponse>),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 409, description = "The entry is hidden for legal reasons; code `content.entry_restricted`.", body = Problem),
        (status = 503, description = "Previews are off: the server has no `APP_CONTENT_PREVIEW_SECRET`; code `content.preview_disabled`.", body = Problem),
    )
)]
async fn create_preview_token(
    State(service): State<Arc<PreviewService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<PreviewTokenResponse>, Error> {
    principal.may_attempt(&CONTENT_WRITE)?;
    let (token, expires_at) = service.issue(&tenant, &principal, id).await?;
    Ok(Data { data: PreviewTokenResponse { token, expires_at } })
}

/// Read the draft of a post or page with a preview token.
///
/// Public: no sign-in, the token is the permission. Shows the latest draft (changes saved after the token was made
/// included). Sent with `Cache-Control: no-store` and `X-Robots-Tag: noindex`. Call it on the tenant the token was made
/// in (its domain or `Autoxide-Tenant` header).
#[endpoint(
    get,
    path = "/public/preview",
    public,
    params(PreviewQuery),
    responses(
        (status = 200, description = "The draft.", body = Data<PreviewEntryResponse>),
        (status = 404, description = "The token is invalid, has expired, was made on another tenant, or its entry was deleted; code `content.preview_token_invalid`.", body = Problem),
        (status = 451, description = "The entry is hidden for legal reasons; code `content.public_restricted`.", body = Problem),
        (status = 503, description = "Previews are off: the server has no `APP_CONTENT_PREVIEW_SECRET`; code `content.preview_disabled`.", body = Problem),
    )
)]
async fn preview_draft(
    State(service): State<Arc<PreviewService>>,
    tenant: TenantContext,
    Query(query): Query<PreviewQuery>,
) -> Result<Data<PreviewEntryResponse>, Error> {
    let entry = service.open(&tenant, &query.token).await?;
    Ok(Data { data: entry.into() })
}
