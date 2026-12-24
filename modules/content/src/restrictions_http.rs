//! Endpoint REST và tool MCP của việc ẩn bài vì lý do pháp lý. Handler: lấy vào → kiểm permission → gọi service → trả
//! envelope; luật ở `restrictions.rs`.

use std::sync::Arc;

use autoxide_kernel::access::{ActorKind, Principal, ScopedPermission};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged, changed};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::ai_label::via_tool;
use crate::api::TakedownRequest;
use crate::api::TakedownSource as Source;
use crate::http::version;
use crate::permissions::{
    CONTENT_PUBLISH, CONTENT_READ, CONTENT_RESTRICTIONS_LIFT, CONTENT_RESTRICTIONS_MANAGE,
};
use crate::restrictions::{Lift, Restricted, Restriction, RestrictionFilter};
use crate::service::EntryService;
use crate::tools::expected_version;

pub(crate) fn routes(service: Arc<EntryService>) -> Routes {
    // Ẩn có hạn luật đặt: không dừng vì khách đang ở chế độ chỉ đọc (website của họ vẫn hiện). Gỡ ẩn cũng vậy, để ẩn nhầm
    // còn sửa lại được; riêng gỡ ẩn kèm đăng bản nháp là biên tập thường.
    let duties = routes![restrict_entry, lift_restriction].allowed_while_read_only();
    let others = routes![
        lift_restriction_and_publish,
        list_restrictions,
        get_restriction,
        erase_restriction_content,
    ];
    duties.merge(others).with_state(service)
}

// ---- kiểu ------------------------------------------------------------------------------------------------------------

/// Who said that the content breaks the law.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RestrictionSource {
    /// A competent authority asked for it.
    Authority,
    /// Someone it harms, or a rights holder, complained.
    Complaint,
    /// Found by the website itself.
    SelfFound,
}

fn source_of(source: RestrictionSource, urgent: bool) -> Result<Source, Error> {
    match (source, urgent) {
        (RestrictionSource::Authority, urgent) => Ok(Source::Authority { urgent }),
        (RestrictionSource::Complaint, false) => Ok(Source::Complaint),
        (RestrictionSource::SelfFound, false) => Ok(Source::SelfFound),
        (RestrictionSource::Complaint | RestrictionSource::SelfFound, true) => {
            Err(Error::validation(vec![FieldError::new(
                "urgent",
                "source",
                "can be `true` only for a request of the authorities",
            )]))
        }
    }
}

/// Why a post or page is hidden.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestrictEntryRequest {
    /// `authority` (a competent authority asked for it), `complaint` (someone it harms, or a rights holder) or
    /// `self_found`.
    source: RestrictionSource,
    /// Only for `authority`: an emergency request (threat to national security), due in 6 hours instead of 24.
    #[serde(default)]
    urgent: bool,
    /// `illegal`, `false_information`, `defamation`, `privacy`, `intellectual_property` or `other`.
    #[schema(example = "defamation")]
    reason: String,
    /// The law (document, article) or decision it is hidden under, 1 to 500 characters.
    basis: String,
    /// Name of the authority that asked for it, at most 200 characters; required for `authority`.
    authority: Option<String>,
    /// How the request came: `document`, `phone` or `electronic`.
    channel: Option<String>,
    /// Number of the document of the authorities, or your code of the complaint, at most 200 characters. Do not write
    /// personal data of the complainant here.
    reference: Option<String>,
    /// Note for the record, at most 1000 characters. Do not write personal data of the complainant here.
    note: Option<String>,
    /// When the request was received (within the last 30 days); the deadline counts from here. Omitted: now.
    received_at: Option<Timestamp>,
}

/// Why a restriction is lifted.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LiftRestrictionRequest {
    /// Why the content may be shown again (complaint rejected, request withdrawn, violation removed…), 1 to 1000
    /// characters.
    lift_reason: String,
    /// The document or decision that lets the content be shown again (their confirmation, a court decision…), at most 500
    /// characters. Required when the authorities asked for the restriction.
    lift_basis: Option<String>,
}

/// The version of the entry an approval covers.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct EntryVersionQuery {
    /// The `version` of the entry you read, the same as in `If-Match`. Required for an AI agent: the approval of a person
    /// covers this version only, so changing the entry after the approval stops the call.
    version: Option<String>,
}

/// Phiên bản mục được hiện lại. Yêu cầu duyệt của agent gắn với địa chỉ request (core không gắn `If-Match`), nên phiên bản phải
/// nằm trong địa chỉ: không thì agent xin duyệt bản nháp A, sửa thành B rồi dùng lại lần duyệt đó.
fn version_to_show(
    principal: &Principal,
    if_match: IfMatch,
    query: &EntryVersionQuery,
) -> Result<Option<Timestamp>, Error> {
    let expected = if_match.required()?;
    let Some(version) = &query.version else {
        if principal.actor_kind() != ActorKind::Agent {
            return Ok(expected);
        }
        return Err(Error::validation(vec![FieldError::new(
            "version",
            "required",
            "must be the version of the entry to show again",
        )]));
    };
    match IfMatch::from_value(version) {
        IfMatch::Version(version) if expected.is_none_or(|expected| expected == version) => {
            Ok(Some(version))
        }
        _ => Err(changed()),
    }
}

/// Như [`version_to_show`] cho tool MCP: agent phải nêu đúng phiên bản, không nhận `*`. Core đã từ chối agent trước khi tới đây
/// (`requires_approval_for_agent`); giữ điều kiện này để tool không lỏng hơn REST nếu core cho duyệt ngay qua MCP.
fn version_to_show_by_tool(
    principal: &Principal,
    version: &str,
) -> Result<Option<Timestamp>, Error> {
    let expected = expected_version(version)?;
    let named = EntryVersionQuery { version: expected.map(|_| version.to_owned()) };
    version_to_show(principal, IfMatch::from_value(version), &named)
}

/// Why the original content is erased.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EraseContentRequest {
    /// Who asked for it and on what ground, without their personal data, 1 to 1000 characters.
    erase_reason: String,
}

/// The record of one legal restriction of a post or page.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RestrictionResponse {
    id: Uuid,
    /// Unit of the organization tree (website) of the entry.
    org_id: Uuid,
    entry_id: Uuid,
    /// `post` or `page`.
    #[schema(example = "post")]
    kind: String,
    #[schema(example = "vi")]
    locale: String,
    /// Title when it was hidden.
    title: String,
    /// Address readers used when it was hidden; `null` when it was not published. A post's is `/<slug>`, under the
    /// website's own prefix for posts.
    published_path: Option<String>,
    /// `authority`, `complaint` or `self_found`.
    #[schema(example = "authority")]
    source: String,
    urgent: bool,
    /// `illegal`, `false_information`, `defamation`, `privacy`, `intellectual_property` or `other`.
    #[schema(example = "defamation")]
    reason: String,
    basis: String,
    /// The authority that asked for it.
    authority: Option<String>,
    /// How the request came: `document`, `phone` or `electronic`.
    channel: Option<String>,
    reference: Option<String>,
    note: Option<String>,
    received_at: Timestamp,
    /// When it had to be hidden, from the source and `received_at`.
    due_at: Timestamp,
    /// When it was hidden.
    created_at: Timestamp,
    restricted_by: Uuid,
    /// Kind of caller that hid it: `user`, `agent`…
    restricted_by_kind: String,
    /// `null` while the entry is still hidden by it.
    lifted_at: Option<Timestamp>,
    lifted_by: Option<Uuid>,
    lifted_by_kind: Option<String>,
    lift_reason: Option<String>,
    /// What let the content be shown again; always set when the authorities asked for the restriction.
    lift_basis: Option<String>,
    /// When the original content (with `title` and `published_path`) was erased before its time; `null` otherwise.
    content_erased_at: Option<Timestamp>,
    content_erased_by: Option<Uuid>,
    content_erased_by_kind: Option<String>,
    erase_reason: Option<String>,
}

impl From<Restriction> for RestrictionResponse {
    fn from(row: Restriction) -> Self {
        RestrictionResponse {
            id: row.id,
            org_id: row.org_id,
            entry_id: row.entry_id,
            kind: row.kind,
            locale: row.locale,
            title: row.title,
            published_path: row.published_path,
            source: row.source,
            urgent: row.urgent,
            reason: row.reason,
            basis: row.basis,
            authority: row.authority,
            channel: row.channel,
            reference: row.reference,
            note: row.note,
            received_at: row.received_at,
            due_at: row.due_at,
            created_at: row.created_at,
            restricted_by: row.restricted_by,
            restricted_by_kind: row.restricted_by_kind,
            lifted_at: row.lifted_at,
            lifted_by: row.lifted_by,
            lifted_by_kind: row.lifted_by_kind,
            lift_reason: row.lift_reason,
            lift_basis: row.lift_basis,
            content_erased_at: row.content_erased_at,
            content_erased_by: row.content_erased_by,
            content_erased_by_kind: row.content_erased_by_kind,
            erase_reason: row.erase_reason,
        }
    }
}

/// A restriction and the state of its entry after the change.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RestrictedEntryResponse {
    pub(crate) restriction: RestrictionResponse,
    /// Whether the entry is still hidden: another restriction may be left.
    entry_restricted: bool,
    /// Version of the entry: the `ETag`, without quotes, for the next change.
    #[schema(example = "1796112000000000")]
    entry_version: String,
    /// After hiding an entry: its translations readers still see. They are entries of their own: hide each one that breaks
    /// the law too.
    visible_translations: Vec<VisibleTranslationResponse>,
    /// After hiding an entry: its pictures that anyone with the address can still open, because another entry or record shows
    /// the same file, or because the file belongs to someone else and was never attached to the entry. Those that break the
    /// law too: hide the other entry, or make the file private (`DELETE /files/{file_id}/public`).
    visible_images: Vec<VisibleImageResponse>,
}

/// A picture that is still public.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct VisibleImageResponse {
    /// Id of the file in the core file service.
    file_id: Uuid,
    /// Its public address.
    url: String,
}

/// A translation that is still published.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct VisibleTranslationResponse {
    entry_id: Uuid,
    #[schema(example = "en")]
    locale: String,
}

impl From<Restricted> for RestrictedEntryResponse {
    fn from(result: Restricted) -> Self {
        RestrictedEntryResponse {
            restriction: result.restriction.into(),
            entry_restricted: result.entry_restricted,
            entry_version: version(result.entry_version),
            visible_translations: result
                .visible_translations
                .into_iter()
                .map(|(entry_id, locale)| VisibleTranslationResponse { entry_id, locale })
                .collect(),
            visible_images: result
                .visible_images
                .into_iter()
                .map(|(file_id, url)| VisibleImageResponse { file_id, url })
                .collect(),
        }
    }
}

fn tagged(result: Restricted) -> Tagged<RestrictedEntryResponse> {
    Tagged { version: result.entry_version, data: result.into() }
}

/// A restriction with the original content.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RestrictionDetailResponse {
    pub(crate) restriction: RestrictionResponse,
    /// What readers saw when it was hidden, kept as evidence until 24 months after the restriction is lifted: `title`,
    /// `excerpt`, `body` (ProseMirror / Tiptap JSON), `meta_title`, `meta_description`, `published_at`, `updated_at` and
    /// `image_ids`: files of the core file service, not public while the entry is hidden unless another record shows them.
    /// `null` when the entry was not published, or the content was erased.
    #[schema(value_type = Option<Object>)]
    pub(crate) content: Option<Value>,
}

/// Which restrictions.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct RestrictionsQuery {
    /// Only those of this entry (also after it was deleted).
    entry_id: Option<Uuid>,
    /// `true`: only those still in force; `false`: only those lifted.
    active: Option<bool>,
}

// ---- REST ------------------------------------------------------------------------------------------------------------

/// Hide a post or page for legal reasons.
///
/// Requires `content.restrictions.manage`, `content.read` and the `If-Match` header. Readers get `451` at its address at
/// once; a shared cache in front of the server may show the old answer for a few minutes more (by default up to 60 seconds,
/// then up to 300 while it refreshes), so purge the address there when `content.entry_restricted` arrives. The entry leaves
/// lists, search, menus, the sitemap, the feed and the links of its translations. The published version stays as it is
/// but cannot be published again, deleted or transferred until the restriction is lifted; a waiting publish schedule is
/// canceled. An entry can have several restrictions: it is hidden while one is in force. Translations are entries of
/// their own: hide each one. The pictures of the entry stop being public at their own addresses, until the restriction is
/// lifted; `visible_images` in the answer names those that something else keeps open. Works while the tenant is read-only.
/// Sends `content.entry_restricted`.
#[endpoint(
    post,
    path = "/entries/{id}/restrictions",
    permission = "content.restrictions.manage",
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` of the entry you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`.")),
    request_body = RestrictEntryRequest,
    responses(
        (status = 200, description = "The restriction; the `ETag` is the new version of the entry.", body = Data<RestrictedEntryResponse>, etag),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The input is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn restrict_entry(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<RestrictEntryRequest>,
) -> Result<Tagged<RestrictedEntryResponse>, Error> {
    may_read_and(&principal, &CONTENT_RESTRICTIONS_MANAGE)?;
    let expected = if_match.required()?;
    let new = TakedownRequest {
        source: source_of(input.source, input.urgent)?,
        reason: input.reason,
        basis: input.basis,
        authority: input.authority,
        channel: input.channel,
        reference: input.reference,
        note: input.note,
        received_at: input.received_at,
    };
    Ok(tagged(service.restrict(&tenant, &principal, id, new, expected).await?))
}

/// Lift a legal restriction.
///
/// Requires `content.restrictions.lift`, `content.read` and `If-Match` with the version of the ENTRY. With no other
/// restriction left, readers see the same published version again; to show a corrected version instead, use
/// `POST /restrictions/{id}/lift-and-publish`. An entry that was taken down meanwhile stays a draft. Works while the
/// tenant is read-only. An AI agent waits for a person's approval and must send `version`, or the approved call is refused.
/// Sends `content.entry_restriction_lifted`.
#[endpoint(
    post,
    path = "/restrictions/{id}/lift",
    permission = "content.restrictions.lift",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the restriction."), ("If-Match" = String, Header, description = "The `ETag` of the entry (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`."), EntryVersionQuery),
    request_body = LiftRestrictionRequest,
    responses(
        (status = 200, description = "The lifted restriction; the `ETag` is the new version of the entry.", body = Data<RestrictedEntryResponse>, etag),
        (status = 404, description = "No restriction with this id; code `content.restriction_not_found`.", body = Problem),
        (status = 409, description = "It was already lifted; code `content.restriction_lifted`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The input is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn lift_restriction(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(version): Query<EntryVersionQuery>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<LiftRestrictionRequest>,
) -> Result<Tagged<RestrictedEntryResponse>, Error> {
    may_read_and(&principal, &CONTENT_RESTRICTIONS_LIFT)?;
    let expected = version_to_show(&principal, if_match, &version)?;
    let lift = Lift { reason: input.lift_reason, basis: input.lift_basis, publish: false };
    let lifted = service.lift_restriction(&tenant, &principal, id, lift, expected).await?;
    Ok(tagged(lifted))
}

/// Lift a legal restriction and publish the corrected draft.
///
/// Like `POST /restrictions/{id}/lift`, but the current draft replaces the published version in the same step, so readers
/// never see the old one again. Requires `content.publish` as well, and follows every rule of
/// `POST /entries/{id}/publish`. An AI agent waits for a person's approval and must send `version`, or the approved call is
/// refused. Sends `content.entry_restriction_lifted` and `content.entry_published`.
#[endpoint(
    post,
    path = "/restrictions/{id}/lift-and-publish",
    permission = "content.restrictions.lift",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the restriction."), ("If-Match" = String, Header, description = "The `ETag` of the entry (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`."), EntryVersionQuery),
    request_body = LiftRestrictionRequest,
    responses(
        (status = 200, description = "The lifted restriction; the `ETag` is the new version of the entry.", body = Data<RestrictedEntryResponse>, etag),
        (status = 404, description = "No restriction with this id; code `content.restriction_not_found`.", body = Problem),
        (status = 409, description = "It was already lifted; code `content.restriction_lifted`. Another restriction of the entry is in force; code `content.entry_restricted`. Or a rule of `POST /entries/{id}/publish` refuses the draft; nothing is lifted then.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The input is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn lift_restriction_and_publish(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(version): Query<EntryVersionQuery>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<LiftRestrictionRequest>,
) -> Result<Tagged<RestrictedEntryResponse>, Error> {
    may_read_and(&principal, &CONTENT_RESTRICTIONS_LIFT)?;
    principal.may_attempt(&CONTENT_PUBLISH)?;
    let expected = version_to_show(&principal, if_match, &version)?;
    let lift = Lift { reason: input.lift_reason, basis: input.lift_basis, publish: true };
    let lifted = service.lift_restriction(&tenant, &principal, id, lift, expected).await?;
    Ok(tagged(lifted))
}

/// List legal restrictions.
///
/// Requires `content.read` and `content.restrictions.manage` or `content.restrictions.lift`. Those of the caller's units, newest first; kept until 24 months after they are
/// lifted, also when the entry was deleted.
#[endpoint(
    get,
    path = "/restrictions",
    permission = ["content.restrictions.manage", "content.restrictions.lift"],
    params(RestrictionsQuery, PageQuery),
    responses(
        (status = 200, description = "One page of restrictions.", body = Page<RestrictionResponse>),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_restrictions(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<RestrictionsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<RestrictionResponse>, Error> {
    may_read_ledger(&principal)?;
    let request = PageRequest::try_from(page)?;
    let filter = RestrictionFilter { entry_id: query.entry_id, active: query.active };
    let found = service.restrictions(&tenant, &principal, &filter, &request).await?;
    Ok(found.map(RestrictionResponse::from))
}

/// Get a legal restriction with the original content.
///
/// Requires `content.read` and `content.restrictions.manage` or `content.restrictions.lift`.
#[endpoint(
    get,
    path = "/restrictions/{id}",
    permission = ["content.restrictions.manage", "content.restrictions.lift"],
    params(("id" = Uuid, Path, description = "Id of the restriction.")),
    responses(
        (status = 200, description = "The restriction.", body = Data<RestrictionDetailResponse>),
        (status = 404, description = "No restriction with this id; code `content.restriction_not_found`.", body = Problem),
    )
)]
async fn get_restriction(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<RestrictionDetailResponse>, Error> {
    may_read_ledger(&principal)?;
    let (restriction, content) = service.restriction(&tenant, &principal, id).await?;
    Ok(Data { data: RestrictionDetailResponse { restriction: restriction.into(), content } })
}

/// Erase the original content kept with a legal restriction.
///
/// Requires `content.restrictions.lift` and `content.read`. Erases the kept copy (with its title and address) for good,
/// before its retention period ends: for someone who has the right to have it destroyed (personal data, honor). Only after
/// the restriction was lifted: until then it is evidence. The rest of the record stays, with who erased it and why. The
/// entry itself, its published version and its revisions are not touched: change or delete them with their own
/// endpoints. Again does nothing. Sends `content.restriction_content_erased`.
#[endpoint(
    post,
    path = "/restrictions/{id}/erase-content",
    permission = "content.restrictions.lift",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the restriction.")),
    request_body = EraseContentRequest,
    responses(
        (status = 200, description = "The restriction without its content.", body = Data<RestrictionResponse>),
        (status = 404, description = "No restriction with this id; code `content.restriction_not_found`.", body = Problem),
        (status = 409, description = "The restriction is still in force; code `content.restriction_active`.", body = Problem),
        (status = 422, description = "The input is invalid; see `errors`.", body = Problem),
    )
)]
async fn erase_restriction_content(
    State(service): State<Arc<EntryService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<EraseContentRequest>,
) -> Result<Data<RestrictionResponse>, Error> {
    may_read_and(&principal, &CONTENT_RESTRICTIONS_LIFT)?;
    let why = &input.erase_reason;
    let erased = service.erase_restriction_content(&tenant, &principal, id, why).await?;
    Ok(Data { data: erased.into() })
}

/// Chốt sớm: `content.read` và `permission` ở đâu đó. Hỏi `content.read` TRƯỚC khi tìm dòng: không thì người thiếu nó nhận 403
/// với id có thật và 404 với id không có, tức là dò được dòng nào tồn tại.
fn may_read_and(principal: &Principal, permission: &ScopedPermission) -> Result<(), Error> {
    principal.may_attempt(&CONTENT_READ)?;
    principal.may_attempt(permission)
}

/// Như [`may_read_and`] cho việc đọc sổ: quyền ẩn hay quyền gỡ ẩn.
fn may_read_ledger(principal: &Principal) -> Result<(), Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let either = [&CONTENT_RESTRICTIONS_MANAGE, &CONTENT_RESTRICTIONS_LIFT];
    crate::scope::may_attempt_any(principal, &either)
}

// ---- MCP -------------------------------------------------------------------------------------------------------------

/// Why an entry is hidden, at the version you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestrictEntryInput {
    /// Id of the entry.
    entry_id: Uuid,
    /// The `version` of the entry you read (`get_entry`), or `*`.
    version: String,
    /// `authority` (a competent authority asked for it), `complaint` (someone it harms, or a rights holder) or
    /// `self_found`.
    source: String,
    /// Only for `authority`: an emergency request, due in 6 hours instead of 24.
    #[serde(default)]
    urgent: bool,
    /// `illegal`, `false_information`, `defamation`, `privacy`, `intellectual_property` or `other`.
    reason: String,
    /// The law (document, article) or decision it is hidden under, 1 to 500 characters.
    basis: String,
    /// Name of the authority that asked for it; required for `authority`.
    authority: Option<String>,
    /// How the request came: `document`, `phone` or `electronic`.
    channel: Option<String>,
    /// Number of the document of the authorities, or your code of the complaint. No personal data of the complainant.
    reference: Option<String>,
    /// Note for the record, at most 1000 characters. No personal data of the complainant.
    note: Option<String>,
    /// When the request was received (within the last 30 days). Omitted: now.
    received_at: Option<Timestamp>,
}

/// A restriction to lift, at the version of the entry you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LiftRestrictionInput {
    /// Id of the restriction.
    id: Uuid,
    /// The `version` of the ENTRY you read (`get_entry`); `*` (whatever the version) is refused for an AI agent.
    version: String,
    /// Why the content may be shown again, 1 to 1000 characters.
    lift_reason: String,
    /// The document or decision that lets it be shown again; required when the authorities asked for the restriction.
    lift_basis: Option<String>,
}

/// Which restrictions.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListRestrictionsInput {
    /// Only those of this entry.
    entry_id: Option<Uuid>,
    /// `true`: only those still in force; `false`: only those lifted.
    active: Option<bool>,
    /// Most rows to return.
    limit: Option<u32>,
    /// `pagination.next_cursor` of the page before.
    cursor: Option<String>,
}

fn source_named(source: &str, urgent: bool) -> Result<Source, Error> {
    let source = match source {
        "authority" => RestrictionSource::Authority,
        "complaint" => RestrictionSource::Complaint,
        "self_found" => RestrictionSource::SelfFound,
        _ => {
            return Err(Error::validation(vec![FieldError::new(
                "source",
                "choice",
                "must be `authority`, `complaint` or `self_found`",
            )]));
        }
    };
    source_of(source, urgent)
}

pub(crate) fn tools(service: &Arc<EntryService>) -> Vec<Tool> {
    let (hide, lift, publish, list) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "restrict_entry",
            "Hide a post or page from readers for legal reasons (request of the authorities, complaint, own finding): \
             its address answers 451 and it cannot be published, deleted or transferred until the restriction is lifted. \
             Give the legal `basis`. Translations are entries of their own: hide each one.",
            move |tenant: TenantContext, principal: Principal, input: RestrictEntryInput| {
                let service = hide.clone();
                let principal = via_tool(principal);
                async move {
                    let expected = expected_version(&input.version)?;
                    let new = TakedownRequest {
                        source: source_named(&input.source, input.urgent)?,
                        reason: input.reason,
                        basis: input.basis,
                        authority: input.authority,
                        channel: input.channel,
                        reference: input.reference,
                        note: input.note,
                        received_at: input.received_at,
                    };
                    let done =
                        service.restrict(&tenant, &principal, input.entry_id, new, expected).await?;
                    Ok::<_, Error>(RestrictedEntryResponse::from(done))
                }
            },
        )
        .allowed_while_read_only()
        .requires(CONTENT_RESTRICTIONS_MANAGE)
        .also_requires(CONTENT_READ),
        // Đưa nội dung từng bị yêu cầu gỡ trở lại website là việc người chịu trách nhiệm quyết: agent chờ duyệt.
        Tool::new(
            "lift_restriction",
            "Lift a legal restriction of a post or page: with no other one left, readers see the same published version \
             again. Send the `version` of the entry.",
            move |tenant: TenantContext, principal: Principal, input: LiftRestrictionInput| {
                let service = lift.clone();
                let expected = version_to_show_by_tool(&principal, &input.version);
                let principal = via_tool(principal);
                async move {
                    let expected = expected?;
                    let lift =
                        Lift { reason: input.lift_reason, basis: input.lift_basis, publish: false };
                    let done = service
                        .lift_restriction(&tenant, &principal, input.id, lift, expected)
                        .await?;
                    Ok::<_, Error>(RestrictedEntryResponse::from(done))
                }
            },
        )
        .requires_approval_for_agent()
        .allowed_while_read_only()
        .requires(CONTENT_RESTRICTIONS_LIFT)
        .also_requires(CONTENT_READ),
        Tool::new(
            "lift_restriction_and_publish",
            "Lift a legal restriction and publish the corrected draft in the same step, so that readers never see the old \
             version again. Needs `content.publish` too. Send the `version` of the entry.",
            move |tenant: TenantContext, principal: Principal, input: LiftRestrictionInput| {
                let service = publish.clone();
                let expected = version_to_show_by_tool(&principal, &input.version);
                let principal = via_tool(principal);
                async move {
                    let expected = expected?;
                    let lift =
                        Lift { reason: input.lift_reason, basis: input.lift_basis, publish: true };
                    let done = service
                        .lift_restriction(&tenant, &principal, input.id, lift, expected)
                        .await?;
                    Ok::<_, Error>(RestrictedEntryResponse::from(done))
                }
            },
        )
        .requires_approval_for_agent()
        .requires(CONTENT_RESTRICTIONS_LIFT)
        .also_requires(CONTENT_READ)
        .also_requires(CONTENT_PUBLISH),
        Tool::new(
            "list_restrictions",
            "List the legal restrictions of posts and pages, newest first (`active=true`: still in force); follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListRestrictionsInput| {
                let service = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, None);
                    let filter =
                        RestrictionFilter { entry_id: input.entry_id, active: input.active };
                    let found =
                        service.restrictions(&tenant, &principal, &filter, &page.page()?).await?;
                    Ok::<Page<RestrictionResponse>, Error>(found.map(RestrictionResponse::from))
                }
            },
        )
        .requires(CONTENT_RESTRICTIONS_MANAGE)
        .or_requires(CONTENT_RESTRICTIONS_LIFT)
        .also_requires(CONTENT_READ)
        .read_only(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Người gỡ ẩn qua tool được nói "bản nào cũng được", agent thì phải nêu đúng bản đã đọc.
    #[test]
    fn agent_phai_neu_phien_ban() {
        let user = Uuid::from_u128(0xada);
        let person = Principal::new(user, Vec::<String>::new());
        let agent = person.clone().with_actor_kind(ActorKind::Agent);
        assert_eq!(version_to_show_by_tool(&person, "*").unwrap(), None);
        let read = Timestamp::now();
        let version = crate::http::version(read);
        for caller in [&person, &agent] {
            let named = version_to_show_by_tool(caller, &version).unwrap();
            assert_eq!(named.map(crate::http::version), Some(version.clone()));
        }
        assert_eq!(version_to_show_by_tool(&agent, "*").unwrap_err().code(), "validation_failed");
    }
}
