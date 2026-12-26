//! Sổ địa chỉ của một khách, phía quản trị. Kiểu vào / ra dùng chung với phần của chính người mua (`own.rs`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, NoStore, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version_string;
use crate::addresses::AddressChanges;
use crate::entity::Address;
use crate::permissions::{CUSTOMERS_READ, CUSTOMERS_WRITE};
use crate::service::CustomerService;

pub(crate) fn routes(service: Arc<CustomerService>) -> Routes {
    routes![list_addresses, create_address, get_address, update_address, delete_address]
        .with_state(service)
}

/// An address of a customer.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CustomerAddressResponse {
    id: Uuid,
    /// Who receives the parcel; not always the customer.
    #[schema(example = "Ada Example", extensions(("x-data-class" = json!("personal"))))]
    recipient_name: String,
    #[schema(example = "+84912345678", extensions(("x-data-class" = json!("personal"))))]
    recipient_phone: Option<String>,
    /// ISO 3166-1 alpha-2 code.
    #[schema(example = "VN")]
    country: String,
    #[schema(example = "01")]
    province_code: String,
    /// Name of the province when the address was written.
    province_name: String,
    /// Code of the commune, ward or special zone.
    #[schema(example = "00004")]
    commune_code: String,
    /// Name of the commune when the address was written.
    commune_name: String,
    /// House number, street, village…
    #[schema(example = "12 Trang Tien", extensions(("x-data-class" = json!("personal"))))]
    line: String,
    /// Parcels go here unless the customer says otherwise; at most one address.
    default_shipping: bool,
    /// Invoices go here unless the customer says otherwise; at most one address.
    default_billing: bool,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the address: the `ETag` of the REST responses, and the `version` MCP tools take.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Address> for CustomerAddressResponse {
    fn from(row: Address) -> Self {
        CustomerAddressResponse {
            id: row.id,
            recipient_name: row.recipient_name,
            recipient_phone: row.recipient_phone,
            country: row.country,
            province_code: row.province_code,
            province_name: row.province_name,
            commune_code: row.commune_code,
            commune_name: row.commune_name,
            line: row.line,
            default_shipping: row.default_shipping,
            default_billing: row.default_billing,
            created_at: row.created_at,
            updated_at: row.updated_at,
            version: version_string(row.updated_at),
        }
    }
}

pub(super) fn tagged(row: Address) -> Tagged<CustomerAddressResponse> {
    Tagged { version: row.updated_at, data: row.into() }
}

/// A new address.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCustomerAddressRequest {
    /// 1 to 200 characters.
    #[schema(example = "Ada Example")]
    recipient_name: String,
    #[schema(example = "0912 345 678")]
    recipient_phone: Option<String>,
    /// ISO 3166-1 alpha-2 code; `VN` when omitted.
    #[schema(example = "VN")]
    country: Option<String>,
    /// Code of the province (`GET /api/v1/address/provinces`).
    #[schema(example = "01")]
    province_code: String,
    /// Code of the commune, ward or special zone in that province.
    #[schema(example = "00004")]
    commune_code: String,
    /// House number, street, village…, 1 to 300 characters.
    #[schema(example = "12 Trang Tien")]
    line: String,
    /// Omitted: `true` for the first address of the customer, `false` for the next ones.
    default_shipping: Option<bool>,
    /// As `default_shipping`, for invoices.
    default_billing: Option<bool>,
}

impl From<CreateCustomerAddressRequest> for AddressChanges {
    fn from(input: CreateCustomerAddressRequest) -> Self {
        AddressChanges {
            recipient_name: Some(input.recipient_name),
            recipient_phone: input.recipient_phone,
            country: input.country,
            province_code: Some(input.province_code),
            commune_code: Some(input.commune_code),
            line: Some(input.line),
            default_shipping: input.default_shipping,
            default_billing: input.default_billing,
        }
    }
}

/// Changes to an address. Omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCustomerAddressRequest {
    /// 1 to 200 characters.
    recipient_name: Option<String>,
    /// An empty string clears it.
    recipient_phone: Option<String>,
    /// Sent only together with the three fields below.
    country: Option<String>,
    /// To move the address send `province_code`, `commune_code` and `line` together.
    province_code: Option<String>,
    commune_code: Option<String>,
    /// 1 to 300 characters.
    line: Option<String>,
    /// `true` takes the mark from the address that had it.
    default_shipping: Option<bool>,
    /// `true` takes the mark from the address that had it.
    default_billing: Option<bool>,
}

impl From<UpdateCustomerAddressRequest> for AddressChanges {
    fn from(input: UpdateCustomerAddressRequest) -> Self {
        AddressChanges {
            recipient_name: input.recipient_name,
            recipient_phone: input.recipient_phone,
            country: input.country,
            province_code: input.province_code,
            commune_code: input.commune_code,
            line: input.line,
            default_shipping: input.default_shipping,
            default_billing: input.default_billing,
        }
    }
}

/// List the addresses of a customer.
///
/// Requires `customers.read` covering the customer (personal data; the read is logged). At most 50 addresses.
#[endpoint(
    get,
    path = "/{id}/addresses",
    permission = "customers.read",
    params(("id" = Uuid, Path, description = "Id of the customer."), PageQuery),
    responses(
        (status = 200, description = "One page of addresses, newest first.", body = Page<CustomerAddressResponse>),
        (status = 404, description = "No customer with this id in your scope; code `customers.customer_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_addresses(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<NoStore<Page<CustomerAddressResponse>>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    let page = PageRequest::try_from(query)?;
    let found = service.list_addresses(&tenant, &principal, id, &page).await?;
    Ok(NoStore(found.map(CustomerAddressResponse::from)))
}

/// Get an address of a customer.
///
/// Requires `customers.read` covering the customer (personal data; the read is logged).
#[endpoint(
    get,
    path = "/{id}/addresses/{address_id}",
    permission = "customers.read",
    params(("id" = Uuid, Path, description = "Id of the customer."), ("address_id" = Uuid, Path, description = "Id of the address.")),
    responses(
        (status = 200, description = "The address.", body = Data<CustomerAddressResponse>, etag),
        (status = 404, description = "No such customer in your scope (`customers.customer_not_found`), or no such address (`customers.address_not_found`).", body = Problem),
    )
)]
async fn get_address(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, address_id)): Path<(Uuid, Uuid)>,
) -> Result<Tagged<CustomerAddressResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    Ok(tagged(service.get_address(&tenant, &principal, id, address_id).await?))
}

/// Add an address to a customer.
///
/// Requires `customers.write` covering the customer. The province and commune are checked against the units in force today, and their
/// names are filled in. The first address becomes the default for parcels and invoices.
#[endpoint(
    post,
    path = "/{id}/addresses",
    permission = "customers.write",
    params(("id" = Uuid, Path, description = "Id of the customer.")),
    request_body = CreateCustomerAddressRequest,
    responses(
        (status = 201, description = "Added.", body = Data<CustomerAddressResponse>),
        (status = 403, description = "Missing permission `customers.write` (`permission_denied`), it does not cover this customer (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No customer with this id in your scope; code `customers.customer_not_found`.", body = Problem),
        (status = 409, description = "The customer already has 50 addresses; code `customers.too_many_addresses`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 503, description = "The list of administrative units cannot be read now; code `address.unavailable`.", body = Problem),
    )
)]
async fn create_address(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CreateCustomerAddressRequest>,
) -> Result<Created<CustomerAddressResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_WRITE)?;
    let made = service.add_address(&tenant, &principal, id, input.into()).await?;
    Ok(Created::new(format!("/customers/{id}/addresses/{}", made.id), made.into()))
}

/// Change an address of a customer.
///
/// Requires `customers.write` and `customers.read` covering the customer (the answer holds personal data; logged as a read).
#[endpoint(
    patch,
    path = "/{id}/addresses/{address_id}",
    permission = "customers.write",
    params(("id" = Uuid, Path, description = "Id of the customer."), ("address_id" = Uuid, Path, description = "Id of the address."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the address since; otherwise `412`.")),
    request_body = UpdateCustomerAddressRequest,
    responses(
        (status = 200, description = "The address after the change.", body = Data<CustomerAddressResponse>, etag),
        (status = 403, description = "Missing permission `customers.write` or `customers.read` (`permission_denied`), it does not cover this customer (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No such customer in your scope (`customers.customer_not_found`), or no such address (`customers.address_not_found`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the address changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 503, description = "The list of administrative units cannot be read now; code `address.unavailable`.", body = Problem),
    )
)]
async fn update_address(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, address_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateCustomerAddressRequest>,
) -> Result<Tagged<CustomerAddressResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_WRITE)?;
    let expected = if_match.expected()?;
    let changed =
        service.update_address(&tenant, &principal, id, address_id, input.into(), expected).await?;
    Ok(tagged(changed))
}

/// Delete an address of a customer.
///
/// Requires `customers.write` covering the customer. After the default address is deleted the customer has no default until one is
/// marked.
#[endpoint(
    delete,
    path = "/{id}/addresses/{address_id}",
    permission = "customers.write",
    params(("id" = Uuid, Path, description = "Id of the customer."), ("address_id" = Uuid, Path, description = "Id of the address."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the address is deleted only if nobody changed it since; otherwise `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 403, description = "Missing permission `customers.write` (`permission_denied`), it does not cover this customer (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No such customer in your scope (`customers.customer_not_found`), or no such address (`customers.address_not_found`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the address changed since you read it; code `precondition_failed`.", body = Problem),
    )
)]
async fn delete_address(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, address_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CUSTOMERS_WRITE)?;
    let expected = if_match.expected()?;
    service.delete_address(&tenant, &principal, id, address_id, expected).await?;
    Ok(NoContent)
}
