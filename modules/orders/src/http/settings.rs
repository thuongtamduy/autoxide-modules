//! Cách bán của một nút, và các cách giao với phí cố định.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version_string;
use crate::entity::ShippingMethod;
use crate::permissions::{ORDERS_MANAGE, ORDERS_READ};
use crate::service::OrderService;
use crate::settings::{SettingsInput, SettingsView, Shop};
use crate::shipping::{MethodInput, provinces};

pub(super) fn routes(service: Arc<OrderService>) -> Routes {
    routes![
        get_order_settings,
        set_order_settings,
        list_shipping_methods,
        create_shipping_method,
        get_shipping_method,
        update_shipping_method,
        delete_shipping_method
    ]
    .with_state(service)
}

/// What a unit sets for itself. `null`: as the unit above, and in the end the default.
#[derive(Debug, Default, Serialize, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OwnOrderSettings {
    /// How tax is rounded: `per_rate` (worked out on the total of each rate, then spread over the lines; the default) or `per_line` (each line by
    /// itself). What buyers pay is the same either way; ask your accountant before you change it.
    pub(crate) tax_method: Option<String>,
    /// Whether buyers may pay in cash on delivery. Default `true`.
    pub(crate) cod: Option<bool>,
    /// Whether buyers may pay by bank transfer. Default `true`, once there are `bank_instructions`.
    pub(crate) bank_transfer: Option<bool>,
    /// Where to transfer the money: bank, account number, name. Shown to buyers. At most 1000 characters.
    pub(crate) bank_instructions: Option<String>,
    /// Hours a buyer has to pay before the order cancels itself, 1 to 720. Default 24.
    #[schema(minimum = 1, maximum = 720)]
    pub(crate) payment_hours: Option<i32>,
    /// Hours the shop has to accept a cash-on-delivery order before it cancels itself, 1 to 720. Default 72.
    #[schema(minimum = 1, maximum = 720)]
    pub(crate) answer_hours: Option<i32>,
    /// Days after the delivery within which buyers may return goods because they changed their mind, 0 to 365. Default 0: not at all. Goods that are
    /// not as promised can always be returned.
    #[schema(minimum = 0, maximum = 365)]
    pub(crate) return_days: Option<i32>,
    /// Tax category of delivery fees. Default `vat.standard_reducible`.
    pub(crate) shipping_tax_category: Option<String>,
}

impl From<OwnOrderSettings> for SettingsInput {
    fn from(input: OwnOrderSettings) -> Self {
        let OwnOrderSettings {
            tax_method,
            cod,
            bank_transfer,
            bank_instructions,
            payment_hours,
            answer_hours,
            return_days,
            shipping_tax_category,
        } = input;
        SettingsInput {
            tax_method,
            cod,
            bank_transfer,
            bank_instructions,
            payment_hours,
            answer_hours,
            return_days,
            shipping_tax_category,
        }
    }
}

/// How a unit sells now, its own settings and those of the units above taken together.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EffectiveOrderSettings {
    tax_method: String,
    cod: bool,
    bank_transfer: bool,
    bank_instructions: Option<String>,
    payment_hours: i32,
    answer_hours: i32,
    return_days: i32,
    shipping_tax_category: String,
}

impl From<Shop> for EffectiveOrderSettings {
    fn from(shop: Shop) -> Self {
        EffectiveOrderSettings {
            tax_method: shop.tax_method.as_str().to_owned(),
            cod: shop.cod,
            bank_transfer: shop.bank_transfer,
            bank_instructions: shop.bank_instructions,
            payment_hours: shop.payment_hours,
            answer_hours: shop.answer_hours,
            return_days: shop.return_days,
            shipping_tax_category: shop.shipping_tax_category,
        }
    }
}

/// How a unit sells.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct OrderSettingsResponse {
    org_id: Uuid,
    /// What this unit sets.
    own: OwnOrderSettings,
    /// What holds here.
    effective: EffectiveOrderSettings,
    /// Version of `own`: the `ETag` of the REST responses, without quotes.
    version: String,
}

impl From<SettingsView> for OrderSettingsResponse {
    fn from(view: SettingsView) -> Self {
        let version = version_string(view.version());
        let own = view.own.map(|row| OwnOrderSettings {
            tax_method: row.tax_method,
            cod: row.cod,
            bank_transfer: row.bank_transfer,
            bank_instructions: row.bank_instructions,
            payment_hours: row.payment_hours,
            answer_hours: row.answer_hours,
            return_days: row.return_days,
            shipping_tax_category: row.shipping_tax_category,
        });
        OrderSettingsResponse {
            org_id: view.org_id,
            own: own.unwrap_or_default(),
            effective: view.shop.into(),
            version,
        }
    }
}

/// A way to deliver for a fixed fee, offered at its unit and the units below. Not used while a delivery module works out the fees.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ShippingMethodResponse {
    id: Uuid,
    org_id: Uuid,
    #[schema(example = "Giao tiêu chuẩn")]
    name: String,
    /// `true`: buyers fetch the goods at the shop.
    pickup: bool,
    /// Tax included.
    #[schema(example = 30000)]
    fee_minor: i64,
    #[schema(example = "VND")]
    currency: String,
    /// Free when the goods cost at least this much after discounts, before what is paid with points.
    free_from_minor: Option<i64>,
    /// Codes of the provinces it goes to; empty: everywhere.
    province_codes: Vec<String>,
    active: bool,
    /// Shown in this order, lowest first.
    position: i32,
    updated_at: Timestamp,
    /// Version of the method: the `ETag` of the REST responses, without quotes.
    version: String,
}

impl From<ShippingMethod> for ShippingMethodResponse {
    fn from(row: ShippingMethod) -> Self {
        ShippingMethodResponse {
            version: version_string(row.updated_at),
            province_codes: provinces(&row),
            id: row.id,
            org_id: row.org_id,
            name: row.name,
            pickup: row.pickup,
            fee_minor: row.fee_minor,
            currency: row.currency,
            free_from_minor: row.free_from_minor,
            active: row.active,
            position: row.position,
            updated_at: row.updated_at,
        }
    }
}

/// Everything about a way to deliver except its unit.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShippingMethodRequest {
    /// Buyers see it; at most 200 characters.
    #[schema(example = "Giao tiêu chuẩn")]
    name: String,
    /// `true`: buyers fetch the goods at the shop. Default `false`.
    pickup: Option<bool>,
    /// Tax included, in the smallest unit of the currency of the shop.
    #[schema(minimum = 0, example = 30000)]
    fee_minor: i64,
    /// Free when the goods cost at least this much after discounts, before what is paid with points. A member of the
    /// loyalty programme with prices of their own counts at the price everyone pays. Omitted: never.
    free_from_minor: Option<i64>,
    /// Codes of the provinces it goes to. Omitted or empty: everywhere.
    province_codes: Option<Vec<String>>,
    /// Default `true`.
    active: Option<bool>,
    /// 0 to 10000, lowest first. Default 100.
    #[schema(minimum = 0, maximum = 10000)]
    position: Option<i32>,
}

impl From<ShippingMethodRequest> for MethodInput {
    fn from(input: ShippingMethodRequest) -> Self {
        MethodInput {
            name: input.name,
            pickup: input.pickup.unwrap_or(false),
            fee_minor: input.fee_minor,
            free_from_minor: input.free_from_minor,
            province_codes: input.province_codes.unwrap_or_default(),
            active: input.active.unwrap_or(true),
            position: input.position.unwrap_or(100),
        }
    }
}

/// A new way to deliver.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateShippingMethodRequest {
    /// Unit of the organization tree; omitted: your only unit. It cannot be changed later.
    pub(crate) org_id: Option<Uuid>,
    #[schema(inline)]
    pub(crate) method: ShippingMethodRequest,
}

/// The way to deliver as it should be; it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateShippingMethodRequest {
    #[schema(inline)]
    pub(crate) method: ShippingMethodRequest,
}

/// Which ways to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ShippingMethodListQuery {
    /// Only those of exactly this unit of the organization tree.
    org_id: Option<Uuid>,
}

/// Get how a unit sells.
///
/// Requires `orders.read` at the unit.
#[endpoint(
    get,
    path = "/settings/{org_id}",
    permission = "orders.read",
    params(("org_id" = Uuid, Path, description = "Id of the unit.")),
    responses(
        (status = 200, description = "The settings.", body = Data<OrderSettingsResponse>, etag),
    )
)]
async fn get_order_settings(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(org): Path<Uuid>,
) -> Result<Tagged<OrderSettingsResponse>, Error> {
    principal.may_attempt(&ORDERS_READ)?;
    let view = service.settings_of(&tenant, &principal, org).await?;
    Ok(Tagged { version: view.version(), data: view.into() })
}

/// Set how a unit sells.
///
/// Requires `orders.manage` at the unit and the `If-Match` header. Replaces everything the unit set; what is omitted follows the unit above. Orders
/// placed before keep how they were worked out, except that the tax of undelivered ones is rounded the new way when they are delivered.
#[endpoint(
    put,
    path = "/settings/{org_id}",
    permission = "orders.manage",
    params(("org_id" = Uuid, Path, description = "Id of the unit."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = OwnOrderSettings,
    responses(
        (status = 200, description = "The settings after the change.", body = Data<OrderSettingsResponse>, etag),
        (status = 412, description = "The settings changed since you read them; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_order_settings(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(org): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<OwnOrderSettings>,
) -> Result<Tagged<OrderSettingsResponse>, Error> {
    principal.may_attempt(&ORDERS_MANAGE)?;
    let expected = if_match.required()?;
    let view = service.save_settings(&tenant, &principal, org, input.into(), expected).await?;
    Ok(Tagged { version: view.version(), data: view.into() })
}

/// List ways to deliver.
///
/// Requires `orders.read`; its scope decides which units count. In the order buyers see them.
#[endpoint(
    get,
    path = "/shipping-methods",
    permission = "orders.read",
    params(ShippingMethodListQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of ways to deliver.", body = Page<ShippingMethodResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_shipping_methods(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ShippingMethodListQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<ShippingMethodResponse>, Error> {
    principal.may_attempt(&ORDERS_READ)?;
    let page = PageRequest::try_from(page)?;
    let page = service.list_methods(&tenant, &principal, query.org_id, &page).await?;
    Ok(page.map(Into::into))
}

/// Add a way to deliver.
///
/// Requires `orders.manage` at its unit. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/shipping-methods",
    permission = "orders.manage",
    request_body = CreateShippingMethodRequest,
    responses(
        (status = 201, description = "Created.", body = Data<ShippingMethodResponse>),
        (status = 409, description = "The unit has too many; code `orders.too_many_shipping_methods`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_shipping_method(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateShippingMethodRequest>,
) -> Result<Created<ShippingMethodResponse>, Error> {
    principal.may_attempt(&ORDERS_MANAGE)?;
    let (org, method) = (input.org_id, input.method.into());
    let row = service.create_method(&tenant, &principal, org, method).await?;
    Ok(Created::new(format!("/orders/shipping-methods/{}", row.id), row.into()))
}

/// Get a way to deliver.
///
/// Requires `orders.read` at its unit.
#[endpoint(
    get,
    path = "/shipping-methods/{id}",
    permission = "orders.read",
    params(("id" = Uuid, Path, description = "Id of the way to deliver.")),
    responses(
        (status = 200, description = "The way to deliver.", body = Data<ShippingMethodResponse>, etag),
        (status = 404, description = "Nothing with this id; code `orders.shipping_method_not_found`.", body = Problem),
    )
)]
async fn get_shipping_method(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<ShippingMethodResponse>, Error> {
    principal.may_attempt(&ORDERS_READ)?;
    let row = service.get_method(&tenant, &principal, id).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Change a way to deliver.
///
/// Requires `orders.manage` at its unit and the `If-Match` header. Orders already placed keep their fee.
#[endpoint(
    put,
    path = "/shipping-methods/{id}",
    permission = "orders.manage",
    params(("id" = Uuid, Path, description = "Id of the way to deliver."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateShippingMethodRequest,
    responses(
        (status = 200, description = "The way to deliver after the change.", body = Data<ShippingMethodResponse>, etag),
        (status = 404, description = "Nothing with this id; code `orders.shipping_method_not_found`.", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_shipping_method(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateShippingMethodRequest>,
) -> Result<Tagged<ShippingMethodResponse>, Error> {
    principal.may_attempt(&ORDERS_MANAGE)?;
    let expected = if_match.required()?;
    let method = input.method.into();
    let row = service.update_method(&tenant, &principal, id, method, expected).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Delete a way to deliver.
///
/// Requires `orders.manage` at its unit and the `If-Match` header. Orders keep a copy of its name and fee.
#[endpoint(
    delete,
    path = "/shipping-methods/{id}",
    permission = "orders.manage",
    params(("id" = Uuid, Path, description = "Id of the way to deliver."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "Nothing with this id; code `orders.shipping_method_not_found`.", body = Problem),
        (status = 412, description = "It changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_shipping_method(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&ORDERS_MANAGE)?;
    let expected = if_match.required()?;
    service.delete_method(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}
