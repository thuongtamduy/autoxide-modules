//! Cách dùng chung khuyến mại của một nút, và thương nhân thực hiện.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version_string;
use super::views::BasisResponse;
use crate::law;
use crate::permissions::{PROMOTIONS_MANAGE, PROMOTIONS_READ};
use crate::programs::Target;
use crate::restricted::{self, Restricted};
use crate::service::{PromotionService, day_of};
use crate::settings::{Seller, SettingsInput, SettingsView};
use crate::text::percent_text;

pub(super) fn routes(service: Arc<PromotionService>) -> Routes {
    routes![get_promotion_settings, set_promotion_settings].with_state(service)
}

/// What a unit sets for itself. `null`: as the unit above, and in the end the default.
#[derive(Debug, Default, Serialize, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OwnPromotionSettings {
    /// All promotions together take at most this percent off the goods of one order: `30`, `12.5`. Not set anywhere: no such limit; the limit of the law counts
    /// in any case.
    #[schema(example = "30")]
    max_percent: Option<String>,
    /// How many codes that lower the goods one order may use, 0 to 10. Default 1. The best ones for the buyer are kept.
    #[schema(minimum = 0, maximum = 10)]
    max_codes: Option<i32>,
    /// Who runs the promotions: name, address, phone number, and where they hold. Buyers see them with every listed promotion, as the Commercial Law (Article 97)
    /// asks; a promotion cannot be turned on without them.
    seller_name: Option<String>,
    seller_address: Option<String>,
    #[schema(example = "+842812345678")]
    seller_phone: Option<String>,
    /// Where promotions hold, such as the whole country or the stores of a city.
    #[schema(example = "Toàn quốc")]
    area: Option<String>,
    /// Goods and services the law lets nobody promote, which their categories do not tell by themselves. They get no discount, are given to nobody, and earn no gift,
    /// here and in every unit below; a bundle with one of them neither. At most 500. Omitted: what was declared stays; `[]` takes it all back.
    #[schema(inline, max_items = 500)]
    restricted_goods: Option<Vec<RestrictedGoods>>,
}

/// Goods or services the shop says belong to a kind nobody may promote.
#[derive(Debug, Serialize, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestrictedGoods {
    /// Which kind: a `code` of `restricted_kinds`.
    #[schema(example = "lottery")]
    reason: String,
    /// `product`, `variant`, `category` (with everything below it) or `brand`.
    #[schema(example = "category")]
    kind: String,
    id: Uuid,
}

impl From<Restricted> for RestrictedGoods {
    fn from(one: Restricted) -> Self {
        RestrictedGoods { reason: one.reason, kind: one.target.kind, id: one.target.id }
    }
}

/// A kind of goods or services the law lets nobody promote.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RestrictedKind {
    #[schema(example = "lottery")]
    code: String,
    basis: BasisResponse,
}

impl From<OwnPromotionSettings> for SettingsInput {
    fn from(input: OwnPromotionSettings) -> Self {
        SettingsInput {
            max_percent: input.max_percent,
            max_codes: input.max_codes,
            seller: Seller {
                name: input.seller_name,
                address: input.seller_address,
                phone: input.seller_phone,
                area: input.area,
            },
            restricted: input.restricted_goods.map(|all| {
                let one = |one: RestrictedGoods| Restricted {
                    reason: one.reason,
                    target: Target { kind: one.kind, id: one.id },
                };
                all.into_iter().map(one).collect()
            }),
        }
    }
}

/// What holds at a unit, its own settings and those of the units above taken together.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EffectivePromotionSettings {
    max_percent: Option<String>,
    max_codes: i64,
    seller_name: Option<String>,
    seller_address: Option<String>,
    seller_phone: Option<String>,
    area: Option<String>,
    /// What this unit and every unit above it declared, all together.
    restricted_goods: Vec<RestrictedGoods>,
}

/// How a unit combines promotions, and who runs them.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PromotionSettingsResponse {
    org_id: Uuid,
    /// What this unit sets.
    own: OwnPromotionSettings,
    /// What holds here.
    effective: EffectivePromotionSettings,
    /// The kinds `restricted_goods` may name today; empty on a server that does not follow Vietnamese law.
    restricted_kinds: Vec<RestrictedKind>,
    /// Version of `own`: the `ETag` of the REST responses, without quotes.
    version: String,
}

impl PromotionSettingsResponse {
    pub(crate) fn of(service: &PromotionService, view: SettingsView) -> Result<Self, Error> {
        let version = version_string(view.version());
        let listed = |all: Vec<Restricted>| all.into_iter().map(Into::into).collect();
        let kinds = match service.config.law {
            true => law::bans(day_of(Timestamp::now()))?,
            false => Vec::new(),
        };
        let kinds = kinds.into_iter().map(|(code, basis)| {
            Ok(RestrictedKind { code: code.to_owned(), basis: BasisResponse::of(basis)? })
        });
        let goods = view.own.as_ref().map_or(Ok(Vec::new()), |row| restricted::all_in([row]))?;
        let own = view.own.map(|row| OwnPromotionSettings {
            max_percent: row.max_percent.map(percent_text),
            max_codes: row.max_codes,
            seller_name: row.seller_name,
            seller_address: row.seller_address,
            seller_phone: row.seller_phone,
            area: row.area,
            restricted_goods: Some(listed(goods)),
        });
        Ok(PromotionSettingsResponse {
            org_id: view.org_id,
            own: own.unwrap_or_else(|| OwnPromotionSettings {
                restricted_goods: Some(Vec::new()),
                ..OwnPromotionSettings::default()
            }),
            effective: EffectivePromotionSettings {
                max_percent: view.sharing.max_percent.map(percent_text),
                max_codes: i64::try_from(view.sharing.max_codes).unwrap_or(i64::MAX),
                seller_name: view.seller.name,
                seller_address: view.seller.address,
                seller_phone: view.seller.phone,
                area: view.seller.area,
                restricted_goods: listed(view.restricted),
            },
            restricted_kinds: kinds.collect::<Result<_, Error>>()?,
            version,
        })
    }
}

/// Get how a unit combines promotions.
///
/// Requires `promotions.read` at the unit.
#[endpoint(
    get,
    path = "/settings/{org_id}",
    permission = "promotions.read",
    params(("org_id" = Uuid, Path, description = "Id of the unit.")),
    responses(
        (status = 200, description = "The settings.", body = Data<PromotionSettingsResponse>, etag),
    )
)]
async fn get_promotion_settings(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(org): Path<Uuid>,
) -> Result<Tagged<PromotionSettingsResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_READ)?;
    let view = service.settings_of(&tenant, &principal, org).await?;
    let version = view.version();
    Ok(Tagged { version, data: PromotionSettingsResponse::of(&service, view)? })
}

/// Set how a unit combines promotions.
///
/// Requires `promotions.manage` at the unit and the `If-Match` header. Replaces everything the unit set; what is omitted follows the unit above, except `restricted_goods`, which then stays as it is. Counts for new orders. An
/// AI agent's call waits for a person's approval.
#[endpoint(
    put,
    path = "/settings/{org_id}",
    permission = "promotions.manage", approval = "agent",
    params(("org_id" = Uuid, Path, description = "Id of the unit."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = OwnPromotionSettings,
    responses(
        (status = 200, description = "The settings after the change.", body = Data<PromotionSettingsResponse>, etag),
        (status = 412, description = "The settings changed since you read them; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_promotion_settings(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(org): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<OwnPromotionSettings>,
) -> Result<Tagged<PromotionSettingsResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_MANAGE)?;
    let expected = if_match.required()?;
    let view = service.save_settings(&tenant, &principal, org, input.into(), expected).await?;
    let version = view.version();
    Ok(Tagged { version, data: PromotionSettingsResponse::of(&service, view)? })
}
