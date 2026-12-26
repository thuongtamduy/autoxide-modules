//! Endpoint của chính người mua đang đăng nhập (`/me…`): xem, sửa hồ sơ và sổ địa chỉ của mình. Không nhận ID khách nào từ ngoài.
//!
//! Không có tool MCP cho phần này: chỉ phiên đăng nhập của chính họ được vào (`own.rs`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, NoStore, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::addresses::{
    CreateCustomerAddressRequest, CustomerAddressResponse, UpdateCustomerAddressRequest, tagged,
};
use super::version_string;
use crate::entity::Customer;
use crate::own;
use crate::service::CustomerService;
use crate::text::ProfileInput;

pub(crate) fn routes(service: Arc<CustomerService>) -> Routes {
    routes![
        get_my_profile,
        update_my_profile,
        list_my_addresses,
        create_my_address,
        get_my_address,
        update_my_address,
        delete_my_address
    ]
    .with_state(service)
}

/// Your customer profile.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MyProfileResponse {
    id: Uuid,
    #[schema(example = "Ada Example")]
    name: String,
    /// Where the shop writes to you about your orders; not your sign-in address.
    #[schema(example = "ada@example.com")]
    email: Option<String>,
    /// In international format.
    #[schema(example = "+84912345678")]
    phone: Option<String>,
    /// `YYYY-MM-DD`.
    birth_date: Option<String>,
    /// `female`, `male` or `other`.
    gender: Option<String>,
    /// Code of the language you prefer.
    #[schema(example = "vi")]
    locale: Option<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the profile: the `ETag` of the response.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Customer> for MyProfileResponse {
    // Nhóm, nhãn, trạng thái, nghi trùng CỐ Ý không có ở đây: việc nội bộ của cửa hàng.
    fn from(row: Customer) -> Self {
        MyProfileResponse {
            id: row.id,
            name: row.name,
            email: row.email,
            phone: row.phone,
            birth_date: row.birth_date.map(|date| date.format("%Y-%m-%d")),
            gender: row.gender,
            locale: row.locale,
            created_at: row.created_at,
            updated_at: row.profile_updated_at,
            version: version_string(row.profile_updated_at),
        }
    }
}

fn mine(row: Customer) -> Tagged<MyProfileResponse> {
    Tagged { version: row.profile_updated_at, data: row.into() }
}

/// Get your customer profile.
///
/// Only the signed-in person themselves: an API key, app, AI agent or support staff is refused.
#[endpoint(
    get,
    path = "/me",
    signed_in,
    responses(
        (status = 200, description = "Your profile.", body = Data<MyProfileResponse>, etag),
        (status = 403, description = "Not a sign-in session of the person themselves; code `customers.own_session_required`.", body = Problem),
        (status = 404, description = "You have no profile yet: save it with `PATCH /customers/me`; code `customers.profile_not_found`.", body = Problem),
    )
)]
async fn get_my_profile(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Tagged<MyProfileResponse>, Error> {
    Ok(mine(service.own_profile(&tenant, &principal).await?))
}

/// Changes to your profile. Omitted fields stay as they are; an empty string clears a field (the name excepted).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateMyProfileRequest {
    /// 1 to 200 characters; required the first time.
    name: Option<String>,
    /// Where the shop writes to you about your orders.
    email: Option<String>,
    /// Written any usual way (`0912 345 678`, `+84 912…`).
    phone: Option<String>,
    /// `YYYY-MM-DD`, of a person aged 16 or more. Only when the shop collects it; clearing it always works.
    birth_date: Option<String>,
    /// `female`, `male` or `other`. Only when the shop collects it; clearing it always works.
    gender: Option<String>,
    /// Code of the language you prefer.
    locale: Option<String>,
}

/// Save your customer profile.
///
/// Creates it the first time (`name` is then required). Only the signed-in person themselves: an API key, app, AI agent or support
/// staff is refused.
#[endpoint(
    patch,
    path = "/me",
    signed_in,
    params(("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if the profile did not change since; otherwise `412`.")),
    request_body = UpdateMyProfileRequest,
    responses(
        (status = 200, description = "Your profile after the change.", body = Data<MyProfileResponse>, etag),
        (status = 403, description = "Not a sign-in session of the person themselves (`customers.own_session_required`), or this website does not take new customers now (`org_frozen`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the profile changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn update_my_profile(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    domain: RequestDomain,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateMyProfileRequest>,
) -> Result<Tagged<MyProfileResponse>, Error> {
    own::account(&principal)?;
    let expected = if_match.expected()?;
    let input = ProfileInput {
        name: input.name,
        email: input.email,
        phone: input.phone,
        birth_date: input.birth_date,
        gender: input.gender,
        locale: input.locale,
    };
    let saved =
        service.save_own_profile(&tenant, &principal, domain.org(), input, expected).await?;
    Ok(mine(saved))
}

/// List your addresses.
///
/// Only the signed-in person themselves. At most 50 addresses.
#[endpoint(
    get,
    path = "/me/addresses",
    signed_in,
    params(PageQuery),
    responses(
        (status = 200, description = "One page of your addresses, newest first.", body = Page<CustomerAddressResponse>),
        (status = 403, description = "Not a sign-in session of the person themselves; code `customers.own_session_required`.", body = Problem),
        (status = 404, description = "You have no profile yet; code `customers.profile_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_my_addresses(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<NoStore<Page<CustomerAddressResponse>>, Error> {
    own::account(&principal)?;
    let page = PageRequest::try_from(query)?;
    let found = service.own_addresses(&tenant, &principal, &page).await?;
    Ok(NoStore(found.map(CustomerAddressResponse::from)))
}

/// Get one of your addresses.
///
/// Only the signed-in person themselves.
#[endpoint(
    get,
    path = "/me/addresses/{id}",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of the address.")),
    responses(
        (status = 200, description = "The address.", body = Data<CustomerAddressResponse>, etag),
        (status = 403, description = "Not a sign-in session of the person themselves; code `customers.own_session_required`.", body = Problem),
        (status = 404, description = "You have no profile yet (`customers.profile_not_found`), or no address with this id (`customers.address_not_found`).", body = Problem),
    )
)]
async fn get_my_address(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CustomerAddressResponse>, Error> {
    Ok(tagged(service.own_address(&tenant, &principal, id).await?))
}

/// Add an address to your address book.
///
/// Only the signed-in person themselves; save your profile first. The province and commune are checked against the units in force
/// today. The first address becomes the default for parcels and invoices.
#[endpoint(
    post,
    path = "/me/addresses",
    signed_in,
    request_body = CreateCustomerAddressRequest,
    responses(
        (status = 201, description = "Added.", body = Data<CustomerAddressResponse>),
        (status = 403, description = "Not a sign-in session of the person themselves; code `customers.own_session_required`.", body = Problem),
        (status = 404, description = "You have no profile yet; code `customers.profile_not_found`.", body = Problem),
        (status = 409, description = "You already have 50 addresses; code `customers.too_many_addresses`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 503, description = "The list of administrative units cannot be read now; code `address.unavailable`.", body = Problem),
    )
)]
async fn create_my_address(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateCustomerAddressRequest>,
) -> Result<Created<CustomerAddressResponse>, Error> {
    let made = service.add_own_address(&tenant, &principal, input.into()).await?;
    Ok(Created::new(format!("/customers/me/addresses/{}", made.id), made.into()))
}

/// Change one of your addresses.
///
/// Only the signed-in person themselves.
#[endpoint(
    patch,
    path = "/me/addresses/{id}",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of the address."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if the address did not change since; otherwise `412`.")),
    request_body = UpdateCustomerAddressRequest,
    responses(
        (status = 200, description = "The address after the change.", body = Data<CustomerAddressResponse>, etag),
        (status = 403, description = "Not a sign-in session of the person themselves; code `customers.own_session_required`.", body = Problem),
        (status = 404, description = "You have no profile yet (`customers.profile_not_found`), or no address with this id (`customers.address_not_found`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the address changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 503, description = "The list of administrative units cannot be read now; code `address.unavailable`.", body = Problem),
    )
)]
async fn update_my_address(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateCustomerAddressRequest>,
) -> Result<Tagged<CustomerAddressResponse>, Error> {
    let expected = if_match.expected()?;
    let input = input.into();
    Ok(tagged(service.update_own_address(&tenant, &principal, id, input, expected).await?))
}

/// Delete one of your addresses.
///
/// Only the signed-in person themselves.
#[endpoint(
    delete,
    path = "/me/addresses/{id}",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of the address."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the address is deleted only if it did not change since; otherwise `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 403, description = "Not a sign-in session of the person themselves; code `customers.own_session_required`.", body = Problem),
        (status = 404, description = "You have no profile yet (`customers.profile_not_found`), or no address with this id (`customers.address_not_found`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the address changed since you read it; code `precondition_failed`.", body = Problem),
    )
)]
async fn delete_my_address(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    service.delete_own_address(&tenant, &principal, id, if_match.expected()?).await?;
    Ok(NoContent)
}
