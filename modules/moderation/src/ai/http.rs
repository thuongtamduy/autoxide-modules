//! Endpoint của phần AI, dưới `/api/v1/moderation/ai`. Kiểu trả về dùng chung với tool MCP (`tools.rs`); không kiểu nào ở đây mang khoá đi ra.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{NoContent, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::IfMatch;
use serde::{Deserialize, Serialize};

use super::notice::notice;
use super::provider::{Failure, VENDORS};
use super::settings::{AiInput, AiView, DAILY_LIMIT};
use crate::http::version;
use crate::pack::Names;
use crate::permissions::{MODERATION_AI, MODERATION_READ};
use crate::service::ModerationService;

pub(crate) fn routes(service: Arc<ModerationService>) -> Routes {
    routes![get_ai, set_ai, delete_ai, turn_off_ai, test_ai, list_ai_options].with_state(service)
}

/// How checks by an AI service are set up.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AiSettingsResponse {
    /// `off` (the default: nothing is sent), `on`, or `stopped`: it was on, and calls ended until someone corrects the settings or tests
    /// them with success; see `stopped_reason`.
    #[schema(example = "on")]
    state: String,
    /// `key` (the service refuses it), `money` (the account has none left, or a spending limit was reached), `model` (it does not know
    /// it, or the key may not use it) or `refused` (the service serves nobody here, or no answer could be used).
    #[schema(example = "money")]
    stopped_reason: Option<String>,
    stopped_at: Option<Timestamp>,
    /// Code of the service, from `GET /moderation/ai/options`; `null`: never set up.
    #[schema(example = "openai")]
    provider: Option<String>,
    model: Option<String>,
    /// A key is stored. It is never answered.
    has_key: bool,
    /// The last 4 characters of the key, for those who hold `moderation.ai`.
    #[schema(example = "x7Qa")]
    key_hint: Option<String>,
    /// Texts of what is public are sent.
    texts: bool,
    /// Pictures of what is public are sent.
    pictures: bool,
    /// Most calls per day (Vietnam time): checks, suggestions and tests together.
    daily_limit: i32,
    used_today: i32,
    /// Records that wait for a check. At the daily limit they go on the next day. 0 while the state is `off`: nothing is checked then.
    waiting: i64,
    /// Records whose check failed several times; they are checked again once they change.
    failed: i64,
    /// The service was busy: no call before this time.
    paused_until: Option<Timestamp>,
    /// Version of the notice accepted by the person who turned it on; who did is in the audit log.
    notice_version: Option<String>,
    accepted_at: Option<Timestamp>,
    /// Version of the settings, for `If-Match`; `null`: never set up.
    #[schema(example = "1796112000000000")]
    version: Option<String>,
}

impl From<AiView> for AiSettingsResponse {
    fn from(view: AiView) -> Self {
        let AiView { settings, hint, waiting, failed } = view;
        let Some(settings) = settings else {
            return AiSettingsResponse {
                state: "off".to_owned(),
                stopped_reason: None,
                stopped_at: None,
                provider: None,
                model: None,
                has_key: false,
                key_hint: None,
                texts: false,
                pictures: false,
                daily_limit: DAILY_LIMIT,
                used_today: 0,
                waiting,
                failed,
                paused_until: None,
                notice_version: None,
                accepted_at: None,
                version: None,
            };
        };
        let on = settings.texts || settings.pictures;
        let state = match (on, &settings.stopped) {
            (false, _) => "off",
            (true, None) => "on",
            (true, Some(_)) => "stopped",
        };
        AiSettingsResponse {
            state: state.to_owned(),
            used_today: settings.used_today(),
            has_key: !settings.api_key.is_empty(),
            key_hint: hint.then_some(settings.key_hint),
            version: Some(version(settings.updated_at)),
            stopped_reason: settings.stopped,
            stopped_at: settings.stopped_at,
            provider: Some(settings.provider),
            model: Some(settings.model),
            texts: settings.texts,
            pictures: settings.pictures,
            daily_limit: settings.daily_limit,
            waiting,
            failed,
            paused_until: settings.paused_until.filter(|until| *until > Timestamp::now()),
            notice_version: settings.notice_version,
            accepted_at: settings.accepted_at,
        }
    }
}

/// How to check with an AI service. Replaces all settings but the key.
// `Debug` viết tay bên dưới: bản tự sinh sẽ in khoá.
#[derive(Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetAiRequest {
    /// Code of the service, from `GET /moderation/ai/options`.
    #[schema(example = "openai")]
    provider: String,
    /// Name of the model, as the service writes it. For pictures it must accept them.
    model: String,
    /// Key of the shop's own account at that service, which pays for the calls. Stored encrypted and never shown again. Omitted: the
    /// stored one stays; needed the first time and for another service.
    #[schema(write_only)]
    api_key: Option<String>,
    /// Send the texts of what is public.
    texts: bool,
    /// Send the pictures of what is public: at most 3 of a record, each up to 4 MB.
    pictures: bool,
    /// Most calls per day, 1 to 20000. Omitted: the stored one, or 500.
    #[schema(minimum = 1, maximum = 20000)]
    daily_limit: Option<i32>,
    /// `version` of the notice in `GET /moderation/ai/options`, read and accepted by the person who sends this. Needed when texts or
    /// pictures begin to be sent, or go to another service.
    accept_notice: Option<String>,
}

impl std::fmt::Debug for SetAiRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SetAiRequest").field("provider", &self.provider).finish_non_exhaustive()
    }
}

/// How a call with the stored settings went.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AiTestResponse {
    /// The service answered as it should; calls that had stopped go on.
    works: bool,
    /// Why not: `key`, `money`, `model`, `refused` (see `stopped_reason`), `busy` or `slow` (try again later), or `broken` (the model does
    /// not answer in the needed form, or does not accept pictures: choose another one).
    #[schema(example = "key")]
    problem: Option<String>,
}

impl From<Result<(), Failure>> for AiTestResponse {
    fn from(result: Result<(), Failure>) -> Self {
        let problem = result.err().map(|failure| failure.as_str().to_owned());
        AiTestResponse { works: problem.is_none(), problem }
    }
}

/// An AI service the shop can use.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AiProviderResponse {
    #[schema(example = "openai")]
    code: String,
    #[schema(example = "OpenAI")]
    name: String,
    /// The company that receives the data.
    company: String,
    /// Country the data goes to (ISO 3166-1); `null`: not known, ask the service where its servers are.
    #[schema(example = "US")]
    country: Option<String>,
    /// Where to make a key.
    keys_url: String,
    /// Where its models are listed.
    models_url: String,
}

/// What to read before turning it on.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AiNoticeResponse {
    /// Send it back in `accept_notice`.
    #[schema(example = "2026-12-24")]
    version: String,
    /// By language (`vi`, `en`).
    title: Names,
    /// One paragraph each, by language (`vi`, `en`).
    points: Vec<Names>,
}

/// What the shop can choose, and must know, before setting it up.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AiOptionsResponse {
    providers: Vec<AiProviderResponse>,
    notice: AiNoticeResponse,
}

pub(crate) fn options() -> Result<AiOptionsResponse, Error> {
    let notice = notice()?;
    let providers = VENDORS.iter().map(|vendor| AiProviderResponse {
        code: vendor.code.to_owned(),
        name: vendor.name.to_owned(),
        company: vendor.company.to_owned(),
        country: vendor.country.map(str::to_owned),
        keys_url: vendor.keys_url.to_owned(),
        models_url: vendor.models_url.to_owned(),
    });
    Ok(AiOptionsResponse {
        providers: providers.collect(),
        notice: AiNoticeResponse {
            version: notice.version.clone(),
            title: notice.title.clone(),
            points: notice.points.clone(),
        },
    })
}

/// See how checks by an AI service are set up.
///
/// Requires `moderation.read` for the whole tenant. Off unless the shop set it up with its own key. What it finds is in the entries of
/// `GET /moderation/items`, next to what keywords found.
#[endpoint(
    get,
    path = "/ai",
    permission = "moderation.read",
    responses(
        (status = 200, description = "The settings, and how far the checks are.", body = Data<AiSettingsResponse>),
    )
)]
async fn get_ai(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<AiSettingsResponse>, Error> {
    principal.may_attempt(&MODERATION_READ)?;
    Ok(Data { data: service.ai_view(&tenant, &principal).await?.into() })
}

/// Set up checks by an AI service.
///
/// Requires `moderation.ai` for the whole tenant, and a person: whoever turns it on decides, for the shop, that data goes to another
/// company. The shop uses its own key and pays the service itself. Once on, what is public already is checked too, up to the daily limit
/// each day. Test the key afterwards with `POST /moderation/ai/test`. Only warns: nothing is ever hidden or changed.
#[endpoint(
    put,
    path = "/ai",
    permission = "moderation.ai",
    params(("If-Match" = Option<String>, Header, description = "The `version` you read: `412` when someone changed the settings since.")),
    request_body = SetAiRequest,
    responses(
        (status = 200, description = "The settings after the change.", body = Data<AiSettingsResponse>),
        (status = 403, description = "Only a person may do this; code `moderation.ai_person_required`.", body = Problem),
        (status = 412, description = "The settings changed since you read them; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid, a key is needed, or the notice was not accepted; see `errors`.", body = Problem),
    )
)]
async fn set_ai(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetAiRequest>,
) -> Result<Data<AiSettingsResponse>, Error> {
    principal.may_attempt(&MODERATION_AI)?;
    let SetAiRequest { provider, model, api_key, texts, pictures, daily_limit, accept_notice } =
        input;
    let input = AiInput { provider, model, api_key, texts, pictures, daily_limit, accept_notice };
    let view = service.set_ai(&tenant, &principal, input, if_match.expected()?).await?;
    Ok(Data { data: view.into() })
}

/// Turn off checks by an AI service.
///
/// Requires `moderation.ai` for the whole tenant. Nothing more is sent. The key, the settings and what was found stay; turn it on again
/// with `PUT /moderation/ai`, or delete all of it with `DELETE /moderation/ai`.
#[endpoint(
    post,
    path = "/ai/turn-off",
    permission = "moderation.ai",
    responses(
        (status = 200, description = "The settings, now `off`.", body = Data<AiSettingsResponse>),
        (status = 409, description = "It was never set up; code `moderation.ai_not_set_up`.", body = Problem),
    )
)]
async fn turn_off_ai(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<AiSettingsResponse>, Error> {
    principal.may_attempt(&MODERATION_AI)?;
    Ok(Data { data: service.turn_off_ai(&tenant, &principal).await?.into() })
}

/// Delete the settings of the AI service.
///
/// Requires `moderation.ai` for the whole tenant. Deletes the key and everything the AI found; entries only it had opened leave the list
/// within a minute or so. Withdraw the key at the service too. Done twice, the second time changes nothing.
#[endpoint(
    delete,
    path = "/ai",
    permission = "moderation.ai",
    responses(
        (status = 204, description = "Deleted."),
    )
)]
async fn delete_ai(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<NoContent, Error> {
    principal.may_attempt(&MODERATION_AI)?;
    service.delete_ai(&tenant, &principal).await?;
    Ok(NoContent)
}

/// Test the AI service.
///
/// Requires `moderation.ai` for the whole tenant. Makes one call with a made-up product, never with data of the shop; it counts towards the
/// daily limit and costs what a small call costs. When it works, checks that had stopped go on.
#[endpoint(
    post,
    path = "/ai/test",
    permission = "moderation.ai",
    responses(
        (status = 200, description = "Whether it works, and why not.", body = Data<AiTestResponse>),
        (status = 409, description = "It was never set up, code `moderation.ai_not_set_up`; or the calls of today are used, code `moderation.ai_limit_reached`.", body = Problem),
    )
)]
async fn test_ai(
    State(service): State<Arc<ModerationService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<AiTestResponse>, Error> {
    principal.may_attempt(&MODERATION_AI)?;
    Ok(Data { data: service.test_ai(&tenant, &principal).await?.into() })
}

/// List the AI services, and what to know before using one.
///
/// Requires `moderation.read` for the whole tenant. Show the notice to the person who turns it on: they accept it in `accept_notice`.
#[endpoint(
    get,
    path = "/ai/options",
    permission = "moderation.read",
    responses(
        (status = 200, description = "The services and the notice.", body = Data<AiOptionsResponse>),
    )
)]
async fn list_ai_options(principal: Principal) -> Result<Data<AiOptionsResponse>, Error> {
    principal.may_attempt(&MODERATION_READ)?;
    Ok(Data { data: options()? })
}
