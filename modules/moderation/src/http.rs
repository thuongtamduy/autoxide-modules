//! Endpoint REST của module, dưới `/api/v1/moderation`. Handler: lấy dữ liệu vào → kiểm permission → gọi service → trả envelope. Dòng `///`
//! và `description` vào tài liệu OpenAPI, viết cho người gọi API (tiếng Anh). Kiểu trả về dùng chung với tool MCP (`tools.rs`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Download, NoContent, NoStore, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Accepted, Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged, etag};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{KeywordRow, Rescan};
use crate::keywords::{Defaults, Imported, KeywordInput};
use crate::matcher;
use crate::pack::Names;
use crate::permissions::{MODERATION_MANAGE, MODERATION_READ};
use crate::service::ModerationService;

pub(crate) fn routes(service: Arc<ModerationService>) -> Routes {
    routes![
        list_keywords,
        create_keyword,
        update_keyword,
        delete_keyword,
        export_keywords,
        import_keywords,
        list_defaults,
        switch_default,
        start_rescan,
        list_rescans,
    ]
    .with_state(service)
}

/// Phiên bản dạng chuỗi (`ETag` không dấu ngoặc kép).
pub(crate) fn version(at: Timestamp) -> String {
    etag(at).trim_matches('"').to_owned()
}

/// A keyword the shop added.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct KeywordResponse {
    id: Uuid,
    #[schema(example = "hàng xách tay")]
    phrase: String,
    /// Code of the group of default keywords whose advice it uses; `null`: none.
    group: Option<String>,
    /// `true`: in a text written with Vietnamese diacritics the words must have the same ones.
    match_accents: bool,
    /// Phrases around the keyword that make it harmless.
    except: Vec<String>,
    /// `false`: kept, but not looked for.
    enabled: bool,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the keyword: the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl KeywordResponse {
    pub(crate) fn of(row: KeywordRow) -> Result<Self, Error> {
        Ok(KeywordResponse {
            except: row.except()?,
            version: version(row.updated_at),
            id: row.id,
            phrase: row.phrase,
            group: row.group_code,
            match_accents: row.match_accents,
            enabled: row.enabled,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
    }

    pub(crate) fn page(page: Page<KeywordRow>) -> Result<Page<Self>, Error> {
        let data = page.data.into_iter().map(Self::of).collect::<Result<_, Error>>()?;
        Ok(Page { data, pagination: page.pagination })
    }
}

/// A new keyword.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateKeywordRequest {
    /// One to 8 words, at most 80 characters: letters, digits, spaces and `- . / & '`. Whole words are compared, without regard to case;
    /// a text without Vietnamese diacritics matches too. Not a regular expression. One the shop shares with the default keywords replaces the default one.
    #[schema(example = "hàng xách tay")]
    phrase: String,
    /// Code of a group of default keywords, whose advice is shown with what is found; omitted: general advice.
    group: Option<String>,
    /// `true`: in a text written with diacritics the words must have the same ones (`súng` then does not match `sung`). Default `false`.
    match_accents: Option<bool>,
    /// Up to 20 longer phrases with the keyword in them that are harmless: a match inside one is ignored.
    #[schema(example = json!(["không bán hàng xách tay"]))]
    except: Option<Vec<String>>,
    /// `false`: keep it without looking for it. Default `true`.
    enabled: Option<bool>,
}

/// The new settings of a keyword: they replace all it has. Its words cannot change; add another keyword instead.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateKeywordRequest {
    /// Code of a group of default keywords; omitted or `null`: none.
    group: Option<String>,
    /// See the creation of a keyword.
    match_accents: bool,
    /// Harmless phrases with the keyword in them, up to 20.
    except: Vec<String>,
    /// `false`: keep it without looking for it.
    enabled: bool,
}

/// List the keywords the shop added.
///
/// Requires `moderation.read` for the whole tenant. By their words, A to Z. The default ones: `GET /moderation/defaults`.
#[endpoint(
    get,
    path = "/keywords",
    permission = "moderation.read",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of keywords.", body = Page<KeywordResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_keywords(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<KeywordResponse>, Error> {
    principal.may_attempt(&MODERATION_READ)?;
    let request = PageRequest::try_from(page)?;
    KeywordResponse::page(service.list_keywords(&tenant, &principal, &request).await?)
}

/// Add a keyword.
///
/// Requires `moderation.manage` for the whole tenant. Everything there already is checked again within a minute or so. Retry safely with an
/// `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/keywords",
    permission = "moderation.manage",
    request_body = CreateKeywordRequest,
    responses(
        (status = 201, description = "Created.", body = Data<KeywordResponse>),
        (status = 409, description = "It is there already, code `moderation.keyword_exists`; or there are 500, code `moderation.keywords_full`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_keyword(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateKeywordRequest>,
) -> Result<Created<KeywordResponse>, Error> {
    principal.may_attempt(&MODERATION_MANAGE)?;
    let settings = KeywordInput {
        group: input.group,
        match_accents: input.match_accents.unwrap_or(false),
        except: input.except.unwrap_or_default(),
        enabled: input.enabled.unwrap_or(true),
    };
    let row = service.create_keyword(&tenant, &principal, &input.phrase, settings).await?;
    Ok(Created::new(format!("/moderation/keywords/{}", row.id), KeywordResponse::of(row)?))
}

/// Replace the settings of a keyword.
///
/// Requires `moderation.manage` for the whole tenant and the `If-Match` header. Everything is checked again within a minute or so.
#[endpoint(
    put,
    path = "/keywords/{id}",
    permission = "moderation.manage",
    params(("id" = Uuid, Path, description = "Id of the keyword."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateKeywordRequest,
    responses(
        (status = 200, description = "The keyword after the change.", body = Data<KeywordResponse>, etag),
        (status = 404, description = "No keyword with this id; code `moderation.keyword_not_found`.", body = Problem),
        (status = 412, description = "The keyword changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_keyword(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateKeywordRequest>,
) -> Result<Tagged<KeywordResponse>, Error> {
    principal.may_attempt(&MODERATION_MANAGE)?;
    let expected = if_match.required()?;
    let UpdateKeywordRequest { group, match_accents, except, enabled } = input;
    let settings = KeywordInput { group, match_accents, except, enabled };
    let row = service.update_keyword(&tenant, &principal, id, settings, expected).await?;
    Ok(Tagged { version: row.updated_at, data: KeywordResponse::of(row)? })
}

/// Delete a keyword.
///
/// Requires `moderation.manage` for the whole tenant and the `If-Match` header. What only it found leaves the list within a minute or so.
#[endpoint(
    delete,
    path = "/keywords/{id}",
    permission = "moderation.manage",
    params(("id" = Uuid, Path, description = "Id of the keyword."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No keyword with this id; code `moderation.keyword_not_found`.", body = Problem),
        (status = 412, description = "The keyword changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_keyword(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&MODERATION_MANAGE)?;
    service.delete_keyword(&tenant, &principal, id, if_match.required()?).await?;
    Ok(NoContent)
}

/// Download the keywords the shop added.
///
/// Requires `moderation.read` for the whole tenant. A CSV file, UTF-8 with a byte order mark, with the columns `phrase`, `group`,
/// `accents`, `except` (phrases separated by `|`) and `enabled`: `POST /moderation/keywords/import` reads it back.
#[endpoint(
    get,
    path = "/keywords/export",
    permission = "moderation.read",
    responses(
        (status = 200, description = "The file.", body = String, content_type = "text/csv"),
    )
)]
async fn export_keywords(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<NoStore<Download>, Error> {
    principal.may_attempt(&MODERATION_READ)?;
    let file = service.export_keywords(&tenant, &principal).await?;
    let kind = "text/csv; charset=utf-8";
    Ok(NoStore(Download::new(file.into_bytes(), kind, "moderation-keywords.csv")))
}

/// Keywords in a CSV file.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportKeywordsRequest {
    /// The content of the file: comma separated, the column names on the first line (`phrase`, and any of `group`, `accents`, `except`,
    /// `enabled`), at most 500 keywords. In `except`, separate the phrases with `|`.
    #[schema(example = "phrase,except\nhàng xách tay,không bán hàng xách tay")]
    csv: String,
    /// `true`: only say what would happen. Default `false`.
    dry_run: Option<bool>,
}

/// What reading a file of keywords did, or would do.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ImportKeywordsResponse {
    /// Keywords that were not there.
    added: i64,
    /// Keywords whose settings changed.
    changed: i64,
    /// Keywords that were there already, the same.
    unchanged: i64,
    /// Nothing was written.
    dry_run: bool,
}

impl ImportKeywordsResponse {
    pub(crate) fn of(done: Imported, dry_run: bool) -> Self {
        let Imported { added, changed, unchanged } = done;
        ImportKeywordsResponse { added, changed, unchanged, dry_run }
    }
}

/// Read keywords from a CSV file.
///
/// Requires `moderation.manage` for the whole tenant. A keyword that is not there is added, one that is gets the settings of the file, one
/// the file does not name stays. When a line is wrong nothing is written, and `errors` names each one (`lines.<line of the file>.<column>`).
#[endpoint(
    post,
    path = "/keywords/import",
    permission = "moderation.manage",
    request_body = ImportKeywordsRequest,
    responses(
        (status = 200, description = "What was written, or would be.", body = Data<ImportKeywordsResponse>),
        (status = 409, description = "There would be more than 500 keywords; code `moderation.keywords_full`.", body = Problem),
        (status = 422, description = "Lines of the file are wrong; see `errors`.", body = Problem),
    )
)]
async fn import_keywords(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<ImportKeywordsRequest>,
) -> Result<Data<ImportKeywordsResponse>, Error> {
    principal.may_attempt(&MODERATION_MANAGE)?;
    let dry_run = input.dry_run.unwrap_or(false);
    let done = service.import_keywords(&tenant, &principal, &input.csv, dry_run).await?;
    Ok(Data { data: ImportKeywordsResponse::of(done, dry_run) })
}

/// A default keyword.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DefaultKeywordResponse {
    /// Turns it on or off (`PUT /moderation/defaults/{code}`).
    #[schema(example = "tobacco.cigar")]
    code: String,
    phrase: String,
    /// See the keywords of the shop.
    match_accents: bool,
    /// Phrases around it that make it harmless.
    except: Vec<String>,
    /// It is looked for. `false` too when its whole group is off, or when the shop has a keyword of its own with the same words.
    enabled: bool,
    /// The shop has a keyword of its own with the same words, on or off, which counts instead of this one.
    replaced: bool,
}

/// A group of default keywords.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DefaultGroupResponse {
    /// Turns the whole group on or off (`PUT /moderation/defaults/{code}`).
    #[schema(example = "tobacco")]
    code: String,
    /// Its name, by language (`vi`, `en`).
    names: Names,
    /// What to do when one of its keywords is found, by language (`vi`, `en`).
    suggestion: Names,
    enabled: bool,
    keywords: Vec<DefaultKeywordResponse>,
}

/// The keywords that come with the program.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DefaultsResponse {
    /// Changes when a new version of the program has other keywords.
    #[schema(example = "2026-12-24.1")]
    pack_version: String,
    groups: Vec<DefaultGroupResponse>,
}

impl From<Defaults> for DefaultsResponse {
    fn from(defaults: Defaults) -> Self {
        let Defaults { pack, off, own } = defaults;
        let groups = pack.groups.iter().map(|group| {
            let on = !off.contains(&group.code);
            let keywords = group.keywords.iter().map(|word| {
                let code = group.code_of(word);
                let replaced = own.contains(&matcher::key(&word.phrase));
                DefaultKeywordResponse {
                    enabled: on && !replaced && !off.contains(&code),
                    replaced,
                    code,
                    phrase: word.phrase.clone(),
                    match_accents: word.accents,
                    except: word.except.clone(),
                }
            });
            DefaultGroupResponse {
                code: group.code.clone(),
                names: group.names.clone(),
                suggestion: group.suggestion.clone(),
                enabled: on,
                keywords: keywords.collect(),
            }
        });
        DefaultsResponse { pack_version: pack.version.clone(), groups: groups.collect() }
    }
}

/// Show the default keywords.
///
/// Requires `moderation.read` for the whole tenant. They come with the program: goods Vietnamese law bans or is about to ban. A shop
/// turns off what it does not need, and adds its own (`POST /moderation/keywords`).
#[endpoint(
    get,
    path = "/defaults",
    permission = "moderation.read",
    responses(
        (status = 200, description = "Every group with its keywords.", body = Data<DefaultsResponse>),
    )
)]
async fn list_defaults(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<DefaultsResponse>, Error> {
    principal.may_attempt(&MODERATION_READ)?;
    Ok(Data { data: service.defaults(&tenant, &principal).await?.into() })
}

/// Whether a default keyword or group is looked for.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SwitchDefaultRequest {
    enabled: bool,
}

/// Turn a default keyword or a whole group on or off.
///
/// Requires `moderation.manage` for the whole tenant. Everything is checked again within a minute or so.
#[endpoint(
    put,
    path = "/defaults/{code}",
    permission = "moderation.manage",
    params(("code" = String, Path, description = "Code of a group (`tobacco`) or of a keyword (`tobacco.cigar`), from `GET /moderation/defaults`.")),
    request_body = SwitchDefaultRequest,
    responses(
        (status = 204, description = "Done, or it was so already."),
        (status = 404, description = "No default keyword or group has this code; code `moderation.default_not_found`.", body = Problem),
    )
)]
async fn switch_default(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(code): Path<String>,
    ValidJson(input): ValidJson<SwitchDefaultRequest>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&MODERATION_MANAGE)?;
    service.switch_default(&tenant, &principal, &code, input.enabled).await?;
    Ok(NoContent)
}

/// A check of everything that was there before.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RescanResponse {
    id: Uuid,
    /// `manual` (someone asked), `keywords` (they changed), `defaults` (first use, or new default keywords), `moved` (data arrived from
    /// another tenant), `missed` (the module was off and came back) or `ai` (checks by an AI service were turned on or deleted).
    #[schema(example = "manual")]
    reason: String,
    /// `waiting`, `running`, `done`, `replaced` (a later one took its place) or `failed`.
    #[schema(example = "running")]
    status: String,
    created_at: Timestamp,
    updated_at: Timestamp,
    finished_at: Option<Timestamp>,
}

impl From<Rescan> for RescanResponse {
    fn from(run: Rescan) -> Self {
        RescanResponse {
            id: run.id,
            reason: run.reason,
            status: run.status,
            created_at: run.created_at,
            updated_at: run.updated_at,
            finished_at: run.finished_at,
        }
    }
}

/// Check everything again.
///
/// Requires `moderation.manage` for the whole tenant. Runs in the background, a batch at a time, and goes on where it stopped after an
/// interruption; follow it with `GET /moderation/rescans`. When one is waiting or running already, that one is answered. Seldom needed:
/// a change is checked by itself, and new keywords start one.
#[endpoint(
    post,
    path = "/rescans",
    permission = "moderation.manage",
    responses(
        (status = 202, description = "It waits or runs.", body = Data<RescanResponse>),
    )
)]
async fn start_rescan(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Accepted<RescanResponse>, Error> {
    principal.may_attempt(&MODERATION_MANAGE)?;
    Ok(Accepted(service.request_rescan(&tenant, &principal).await?.into()))
}

/// List the last checks of everything.
///
/// Requires `moderation.read` for the whole tenant. Newest first; the last 20 or so are kept.
#[endpoint(
    get,
    path = "/rescans",
    permission = "moderation.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of checks.", body = Page<RescanResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_rescans(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<RescanResponse>, Error> {
    principal.may_attempt(&MODERATION_READ)?;
    let request = PageRequest::try_from(page)?;
    Ok(service.list_rescans(&tenant, &principal, &request).await?.map(RescanResponse::from))
}
