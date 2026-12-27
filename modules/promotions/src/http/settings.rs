//! Cách dùng chung khuyến mại của một nút, và thương nhân thực hiện.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version_string;
use crate::permissions::{PROMOTIONS_MANAGE, PROMOTIONS_READ};
use crate::service::PromotionService;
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
}

/// How a unit combines promotions, and who runs them.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PromotionSettingsResponse {
    org_id: Uuid,
    /// What this unit sets.
    own: OwnPromotionSettings,
    /// What holds here.
    effective: EffectivePromotionSettings,
    /// Version of `own`: the `ETag` of the REST responses, without quotes.
    version: String,
}

impl From<SettingsView> for PromotionSettingsResponse {
    fn from(view: SettingsView) -> Self {
        let version = version_string(view.version());
        let own = view.own.map(|row| OwnPromotionSettings {
            max_percent: row.max_percent.map(percent_text),
            max_codes: row.max_codes,
            seller_name: row.seller_name,
            seller_address: row.seller_address,
            seller_phone: row.seller_phone,
            area: row.area,
        });
        PromotionSettingsResponse {
            org_id: view.org_id,
            own: own.unwrap_or_default(),
            effective: EffectivePromotionSettings {
                max_percent: view.sharing.max_percent.map(percent_text),
                max_codes: i64::try_from(view.sharing.max_codes).unwrap_or(i64::MAX),
                seller_name: view.seller.name,
                seller_address: view.seller.address,
                seller_phone: view.seller.phone,
                area: view.seller.area,
            },
            version,
        }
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
    Ok(Tagged { version: view.version(), data: view.into() })
}

/// Set how a unit combines promotions.
///
/// Requires `promotions.manage` at the unit and the `If-Match` header. Replaces everything the unit set; what is omitted follows the unit above. Counts for new orders. An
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
    Ok(Tagged { version: view.version(), data: view.into() })
}
