//! Endpoint của danh sách "cần xem lại", dưới `/api/v1/moderation/items`. Kiểu trả về dùng chung với tool MCP (`tools.rs`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Params, Path, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::http::version;
use crate::items::{Filter, ItemView};
use crate::pack::{Names, pack};
use crate::permissions::{MODERATION_READ, MODERATION_REVIEW};
use crate::service::{ModerationService, advice};

/// Chỗ khớp nhiều nhất hiện của một mục.
const MATCHES_SHOWN: usize = 50;

pub(crate) fn routes(service: Arc<ModerationService>) -> Routes {
    routes![list_items, get_item, dismiss_item, reopen_item].with_state(service)
}

/// A place where the text of a record contains a keyword.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct KeywordMatchResponse {
    /// Field of the record the text is in, such as `name` or `description`.
    #[schema(example = "name")]
    field: String,
    /// Language of the text; `null` when the field has none.
    #[schema(example = "vi")]
    locale: Option<String>,
    /// The keyword that was found.
    #[schema(example = "thuốc lá điện tử")]
    keyword: String,
    /// Code of the group of the keyword (see `groups`); `null` for a keyword of the shop without one.
    #[schema(example = "e-cigarettes")]
    group: Option<String>,
    /// `true`: the shop added the keyword. `false`: a default one.
    own: bool,
    /// The words as they are written in the record.
    #[schema(example = "Thuốc lá điện tử")]
    matched: String,
    /// The text around them, on one line. Plain text: escape it before putting it in HTML.
    excerpt: String,
}

/// A place of a record that the AI service of the shop thinks belongs to a group. It may be wrong.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AiMatchResponse {
    /// Field of the record, such as `description` or `images`.
    #[schema(example = "description")]
    field: String,
    /// Language of the text; `null` when it has none, or for a picture.
    #[schema(example = "vi")]
    locale: Option<String>,
    /// Code of the group it seems to belong to (see `groups`).
    #[schema(example = "e-cigarettes")]
    group: String,
    /// The beginning of that line of the text as it is written in the record; `null` for a picture. Plain text: escape it before putting
    /// it in HTML.
    excerpt: Option<String>,
    /// File of the picture; `null` for a text.
    picture_file_id: Option<Uuid>,
}

/// What a group of keywords is about, and what to do when one is found.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct KeywordAdviceResponse {
    /// Code of the group; `null` for the keywords of the shop without one.
    code: Option<String>,
    /// Its name, by language (`vi`, `en`).
    names: Names,
    /// What to do, by language (`vi`, `en`).
    suggestion: Names,
}

/// A record that needs a second look.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ReviewItemResponse {
    id: Uuid,
    /// Kind of the record: `<module>.<kind>`.
    #[schema(example = "catalog.product")]
    kind: String,
    /// The kind in words, singular.
    #[schema(example = "product")]
    kind_label: String,
    record_id: Uuid,
    /// Where the API answers the record.
    #[schema(example = "/api/v1/catalog/products/0198f0a0-0000-7000-8000-000000000000")]
    record_url: String,
    /// Unit of the organization tree of the record.
    org_id: Uuid,
    /// Name or title of the record as it is now. Plain text.
    title: String,
    /// Its own state makes it public: published, on sale, visible.
    public: bool,
    /// `open`: waits for someone to look. `dismissed`: someone said it is fine.
    #[schema(example = "open")]
    status: String,
    /// What keywords found, at most 50 places.
    matches: Vec<KeywordMatchResponse>,
    /// More places were found than `matches` lists.
    more_matches: bool,
    /// What the AI service of the shop found, at most 50 places: lines and pictures that no keyword of the same group points to already.
    /// Empty unless the shop turned it on (`GET /moderation/ai`).
    ai_matches: Vec<AiMatchResponse>,
    /// What the groups named in `matches` and `ai_matches` are about, and what to do.
    groups: Vec<KeywordAdviceResponse>,
    /// When it was found or last changed.
    updated_at: Timestamp,
    /// Version of the entry: the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl ReviewItemResponse {
    pub(crate) fn of(view: ItemView) -> Result<Self, Error> {
        let pack = pack()?;
        let mut groups: Vec<KeywordAdviceResponse> = Vec::new();
        let words = view.found.words.iter().map(|finding| finding.group.as_deref());
        let named = words.chain(view.found.ai.iter().map(|finding| Some(finding.group.as_str())));
        for code in named {
            // Nhóm không còn trong bộ mặc định: coi như từ của cửa hàng.
            let code = code.filter(|code| pack.group(code).is_some());
            let (names, suggestion) = advice(pack, code);
            let advice = KeywordAdviceResponse { code: code.map(str::to_owned), names, suggestion };
            if groups.iter().all(|there| there.code != advice.code) {
                groups.push(advice);
            }
        }
        let more_matches = view.found.words.len() > MATCHES_SHOWN;
        let ai = view.found.ai.into_iter().take(MATCHES_SHOWN).map(|finding| AiMatchResponse {
            field: finding.field.to_owned(),
            locale: finding.locale,
            group: finding.group,
            excerpt: finding.excerpt,
            picture_file_id: finding.picture,
        });
        let matches =
            view.found.words.into_iter().take(MATCHES_SHOWN).map(|finding| KeywordMatchResponse {
                field: finding.field.to_owned(),
                locale: finding.locale,
                keyword: finding.keyword,
                group: finding.group,
                own: finding.own,
                matched: finding.matched,
                excerpt: finding.excerpt,
            });
        Ok(ReviewItemResponse {
            id: view.item.id,
            kind_label: view.kind.label().to_owned(),
            record_url: view.kind.address(view.record.id),
            kind: view.item.kind,
            record_id: view.record.id,
            org_id: view.record.org_id,
            title: view.record.title,
            public: view.record.public,
            status: view.item.status,
            matches: matches.collect(),
            more_matches,
            ai_matches: ai.collect(),
            groups,
            version: version(view.item.updated_at),
            updated_at: view.item.updated_at,
        })
    }

    pub(crate) fn page(page: Page<ItemView>) -> Result<Page<Self>, Error> {
        let data = page.data.into_iter().map(Self::of).collect::<Result<_, Error>>()?;
        Ok(Page { data, pagination: page.pagination })
    }
}

/// Which entries to list.
#[derive(Debug, Default, Deserialize, Params)]
pub(crate) struct ItemListQuery {
    /// `open` (the default): what waits for someone to look. `dismissed`: what someone said is fine.
    status: Option<String>,
    /// Only records of this kind, such as `catalog.product`.
    kind: Option<String>,
}

pub(crate) fn filter(status: Option<&str>, kind: Option<String>) -> Result<Filter, Error> {
    let dismissed = match status.map(str::trim) {
        None | Some("" | "open") => false,
        Some("dismissed") => true,
        Some(_) => {
            let problem = FieldError::new("status", "choice", "must be `open` or `dismissed`");
            return Err(Error::validation(vec![problem]));
        }
    };
    let kind = kind.map(|kind| kind.trim().to_owned()).filter(|kind| !kind.is_empty());
    Ok(Filter { dismissed, kind })
}

/// List what needs a second look.
///
/// Requires `moderation.read`, and for each record the permission that shows it in its own module (`catalog.read` for a product), both
/// at its unit: what you may not read is not listed. Newest first. The words come from the records as they are now; one deleted or
/// corrected a moment ago is left out, so a page may hold fewer entries than `limit`: go on while `next_cursor` is not `null`. This
/// module only warns: it never hides or changes a record.
#[endpoint(
    get,
    path = "/items",
    permission = "moderation.read",
    params(ItemListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of entries.", body = Page<ReviewItemResponse>),
        (status = 422, description = "A filter or paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_items(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ItemListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ReviewItemResponse>, Error> {
    principal.may_attempt(&MODERATION_READ)?;
    let filter = filter(query.status.as_deref(), query.kind)?;
    let request = PageRequest::try_from(page)?;
    ReviewItemResponse::page(service.list_items(&tenant, &principal, &filter, &request).await?)
}

/// Get one record that needs a second look.
///
/// Requires `moderation.read` and the permission that shows the record in its own module, both at its unit.
#[endpoint(
    get,
    path = "/items/{id}",
    permission = "moderation.read",
    params(("id" = Uuid, Path, description = "Id of the entry.")),
    responses(
        (status = 200, description = "The entry.", body = Data<ReviewItemResponse>, etag),
        (status = 404, description = "No entry with this id that you may see, or its record was corrected or deleted; code `moderation.item_not_found`.", body = Problem),
    )
)]
async fn get_item(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<ReviewItemResponse>, Error> {
    principal.may_attempt(&MODERATION_READ)?;
    let view = service.get_item(&tenant, &principal, id).await?;
    Ok(Tagged { version: view.item.updated_at, data: ReviewItemResponse::of(view)? })
}

/// Mark an entry as fine.
///
/// Requires `moderation.review` at the unit of the record, besides what shows the entry. It is not reported again until a line that was
/// found changes, or something new is found in the record. Nothing changes in the record itself. Done twice, the second time changes
/// nothing.
#[endpoint(
    post,
    path = "/items/{id}/dismiss",
    permission = "moderation.review",
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = Option<String>, Header, description = "The `version` you read: `412` when more was found since. Left out: whatever is found now is accepted.")),
    responses(
        (status = 200, description = "The entry, now `dismissed`.", body = Data<ReviewItemResponse>, etag),
        (status = 404, description = "No entry with this id that you may see; code `moderation.item_not_found`.", body = Problem),
        (status = 409, description = "The unit of the record is frozen; code `org_frozen`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
    )
)]
async fn dismiss_item(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<ReviewItemResponse>, Error> {
    principal.may_attempt(&MODERATION_REVIEW)?;
    let view = service.review(&tenant, &principal, id, true, if_match.expected()?).await?;
    Ok(Tagged { version: view.item.updated_at, data: ReviewItemResponse::of(view)? })
}

/// Put an entry marked as fine back on the list.
///
/// Requires `moderation.review` at the unit of the record, besides what shows the entry.
#[endpoint(
    post,
    path = "/items/{id}/reopen",
    permission = "moderation.review",
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = Option<String>, Header, description = "The `version` you read: `412` when it changed since.")),
    responses(
        (status = 200, description = "The entry, now `open`.", body = Data<ReviewItemResponse>, etag),
        (status = 404, description = "No entry with this id that you may see; code `moderation.item_not_found`.", body = Problem),
        (status = 409, description = "The unit of the record is frozen; code `org_frozen`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
    )
)]
async fn reopen_item(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<ReviewItemResponse>, Error> {
    principal.may_attempt(&MODERATION_REVIEW)?;
    let view = service.review(&tenant, &principal, id, false, if_match.expected()?).await?;
    Ok(Tagged { version: view.item.updated_at, data: ReviewItemResponse::of(view)? })
}
