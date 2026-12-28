//! Khách, sổ địa chỉ, hồ sơ nghi trùng và gộp.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::IfMatch;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{IdInput, ItemInput, ItemVersionInput, OfCustomerInput, VersionInput};
use crate::addresses::AddressChanges;
use crate::http::addresses::CustomerAddressResponse;
use crate::http::customers::{
    CreateCustomerRequest, CustomerResponse, MergeCustomersRequest, SearchCustomersRequest,
};
use crate::permissions::{
    ACCOUNTS_DETACH, CUSTOMERS_DELETE, CUSTOMERS_MERGE, CUSTOMERS_READ, CUSTOMERS_WRITE,
};
use crate::service::{Change, CustomerFilter, CustomerService};
use crate::text::ProfileInput;

/// Filters of the customer list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct ListCustomersInput {
    /// Only customers of exactly this organization unit.
    org_id: Option<Uuid>,
    /// `active` or `blocked`.
    status: Option<String>,
    /// Only customers of this group.
    group_id: Option<Uuid>,
    /// Only customers with this label.
    label_id: Option<Uuid>,
    /// `true`: only records that may be a duplicate of another one.
    #[serde(default)]
    duplicates: bool,
    /// How many to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
}

/// Changes to a customer. Omitted fields stay as they are; an empty string clears a field (the name excepted).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct UpdateCustomerInput {
    /// Id of the customer.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed the customer since: `precondition_failed`.
    version: String,
    name: Option<String>,
    email: Option<String>,
    phone: Option<String>,
    /// `YYYY-MM-DD`; only when the shop collects it.
    birth_date: Option<String>,
    /// `female`, `male` or `other`; only when the shop collects it.
    gender: Option<String>,
    /// Code of the language they prefer.
    locale: Option<String>,
    /// `active` or `blocked` (the shop does not sell to them any more).
    status: Option<String>,
    /// `email`, `phone`: a person made sure that it belongs to this customer, so it leaves `unchecked`.
    /// Refused unless a person sends it: an AI agent cannot. Needs the version you read.
    #[serde(default)]
    checked: Vec<String>,
}

/// A merge of two records of one customer.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct MergeCustomersInput {
    /// Id of the customer that stays.
    id: Uuid,
    /// The `version` of the customer that stays, or `*`.
    version: String,
    /// Id of the customer to merge into it; that record is gone afterwards.
    source_id: Uuid,
    /// The `version` of that customer, or `*`.
    source_version: String,
    /// Fields whose value comes from the record that goes: `name`, `email`, `phone`, `birth_date`, `gender`, `locale`, `group_id`.
    #[serde(default)]
    take: Vec<String>,
    /// `true`: a person made sure that the account of one record belongs to the person of the other one.
    #[serde(default)]
    account_verified: bool,
}

/// A customer to delete, at the version you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct DeleteCustomerInput {
    /// Id of the customer.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed the record since: `precondition_failed`.
    version: String,
    /// `true`: also when points, a tier or an unfinished order of the loyalty programme are lost with it.
    #[serde(default)]
    lose_loyalty: bool,
}

/// The customer that no longer has an account.
#[derive(Debug, Serialize, Schema)]
struct Detached {
    /// Id of the customer.
    id: Uuid,
    detached: bool,
}

/// A new address of a customer.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct CreateAddressInput {
    /// Id of the customer.
    customer_id: Uuid,
    recipient_name: String,
    recipient_phone: Option<String>,
    /// ISO 3166-1 alpha-2 code; `VN` when omitted.
    country: Option<String>,
    /// Code of the province (`address.list_provinces`).
    province_code: String,
    /// Code of the commune, ward or special zone in that province.
    commune_code: String,
    /// House number, street, village…
    line: String,
    /// Omitted: `true` for the first address.
    default_shipping: Option<bool>,
    /// Omitted: `true` for the first address.
    default_billing: Option<bool>,
}

/// Changes to an address. Omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct UpdateAddressInput {
    /// Id of the customer.
    customer_id: Uuid,
    /// Id of the address.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed the address since: `precondition_failed`.
    version: String,
    recipient_name: Option<String>,
    /// An empty string clears it.
    recipient_phone: Option<String>,
    country: Option<String>,
    /// To move the address send `province_code`, `commune_code` and `line` together.
    province_code: Option<String>,
    commune_code: Option<String>,
    line: Option<String>,
    default_shipping: Option<bool>,
    default_billing: Option<bool>,
}

/// Xem, tìm, thêm, sửa khách.
pub(super) fn records(service: &Arc<CustomerService>) -> Vec<Tool> {
    let list_customers = service.clone();
    let search_customers = service.clone();
    let get_customer = service.clone();
    let create_customer = service.clone();
    let update_customer = service.clone();
    vec![
        Tool::new(
            "list_customers",
            "List customers (personal data), newest first; follow `pagination.next_cursor` for more. Find one by name, email or phone with `search_customers`.",
            move |tenant: TenantContext, principal: Principal, input: ListCustomersInput| {
                let service = list_customers.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let filter = CustomerFilter {
                        org_id: input.org_id,
                        status: input.status,
                        group_id: input.group_id,
                        label_id: input.label_id,
                        duplicates: input.duplicates,
                    };
                    let found = service.list(&tenant, &principal, &filter, &page).await?;
                    Ok::<Page<CustomerResponse>, Error>(found.map(CustomerResponse::from))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "search_customers",
            "Search customers (personal data) by words of their name, or by a whole email address or phone number, best match first.",
            move |tenant: TenantContext, principal: Principal, input: SearchCustomersRequest| {
                let service = search_customers.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, None).page()?;
                    let found = service.search(&tenant, &principal, &input.q, &page).await?;
                    Ok::<Page<CustomerResponse>, Error>(found.map(CustomerResponse::from))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "get_customer",
            "Get a customer (personal data) by id, with its `version`. Group and labels are ids: see `list_groups` and `list_labels`.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get_customer.clone();
                async move {
                    let view = service.get(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(CustomerResponse::from(view))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "create_customer",
            "Add a customer. The email address and phone number must be new: search first.",
            move |tenant: TenantContext, principal: Principal, input: CreateCustomerRequest| {
                let service = create_customer.clone();
                async move {
                    let (org, profile) = input.split();
                    let view = service.create(&tenant, &principal, org, profile).await?;
                    Ok::<_, Error>(CustomerResponse::from(view))
                }
            },
        )
        .requires(CUSTOMERS_WRITE),
        Tool::new(
            "update_customer",
            "Change a customer, or block them (`status`); needs `customers.read` too. Send the `version` you read. Group and labels are changed with `change_group_members` and `change_label_members`.",
            move |tenant: TenantContext, principal: Principal, input: UpdateCustomerInput| {
                let service = update_customer.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let profile = ProfileInput {
                        name: input.name,
                        email: input.email,
                        phone: input.phone,
                        birth_date: input.birth_date,
                        gender: input.gender,
                        locale: input.locale,
                    };
                    let change = Change { profile, status: input.status, checked: input.checked };
                    let view =
                        service.update(&tenant, &principal, input.id, change, expected).await?;
                    Ok::<_, Error>(CustomerResponse::from(view))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_WRITE),
    ]
}

/// Hồ sơ nghi trùng, gộp, xoá.
pub(super) fn cleaning(service: &Arc<CustomerService>) -> Vec<Tool> {
    let list_duplicates = service.clone();
    let merge_customers = service.clone();
    let delete_customer = service.clone();
    let detach_account = service.clone();
    vec![
        Tool::new(
            "list_duplicates",
            "List the other customers (personal data) with the same email address or phone number as this one.",
            move |tenant: TenantContext, principal: Principal, input: OfCustomerInput| {
                let service = list_duplicates.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let found = service
                        .duplicates(&tenant, &principal, input.customer_id, &page)
                        .await?;
                    Ok::<Page<CustomerResponse>, Error>(found.map(CustomerResponse::from))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "merge_customers",
            "Merge one customer record into another for good. Needs `customers.read` too, and `customers.groups.manage` when they are not in the same group. Addresses, notes and labels move; the id that goes keeps leading to the one that stays. Send both versions.",
            move |tenant: TenantContext, principal: Principal, input: MergeCustomersInput| {
                let service = merge_customers.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).required()?;
                    let request = MergeCustomersRequest {
                        source_id: input.source_id,
                        source_version: input.source_version,
                        take: input.take,
                        account_verified: input.account_verified,
                    };
                    let request = request.input()?;
                    let view =
                        service.merge(&tenant, &principal, input.id, &request, expected).await?;
                    Ok::<_, Error>(CustomerResponse::from(view))
                }
            },
        )
        .destructive()
        .requires_approval_for_agent()
        .requires(CUSTOMERS_MERGE),
        Tool::new(
            "delete_customer",
            "Delete a customer for good, with their addresses, notes, labels and points. When they have points, a tier or an unfinished order, it needs `lose_loyalty`: true; two records of one person are merged instead.",
            move |tenant: TenantContext, principal: Principal, input: DeleteCustomerInput| {
                let service = delete_customer.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let lose = input.lose_loyalty;
                    service.delete(&tenant, &principal, input.id, expected, lose).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires_approval_for_agent()
        .requires(CUSTOMERS_DELETE),
        Tool::new(
            "detach_account",
            "Detach the account from a customer record, so that it can be merged with the record of the account the person uses now. The record keeps everything; the owner of the detached account no longer sees it. Make sure who it is first.",
            move |tenant: TenantContext, principal: Principal, input: VersionInput| {
                let service = detach_account.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    service.detach_account(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(Detached { id: input.id, detached: true })
                }
            },
        )
        .destructive()
        .requires_approval_for_agent()
        .requires(ACCOUNTS_DETACH),
    ]
}

/// Sổ địa chỉ.
pub(super) fn addresses(service: &Arc<CustomerService>) -> Vec<Tool> {
    let list_addresses = service.clone();
    let get_address = service.clone();
    let create_address = service.clone();
    let update_address = service.clone();
    let delete_address = service.clone();
    vec![
        Tool::new(
            "list_addresses",
            "List the addresses of a customer (personal data), newest first.",
            move |tenant: TenantContext, principal: Principal, input: OfCustomerInput| {
                let service = list_addresses.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let found = service
                        .list_addresses(&tenant, &principal, input.customer_id, &page)
                        .await?;
                    Ok::<Page<CustomerAddressResponse>, Error>(found.map(CustomerAddressResponse::from))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "get_address",
            "Get an address of a customer (personal data) by id, with its `version`.",
            move |tenant: TenantContext, principal: Principal, input: ItemInput| {
                let service = get_address.clone();
                async move {
                    let found = service
                        .get_address(&tenant, &principal, input.customer_id, input.id)
                        .await?;
                    Ok::<_, Error>(CustomerAddressResponse::from(found))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "create_address",
            "Add an address to a customer. Province and commune are codes of the units in force today (module `address`).",
            move |tenant: TenantContext, principal: Principal, input: CreateAddressInput| {
                let service = create_address.clone();
                async move {
                    let changes = AddressChanges {
                        recipient_name: Some(input.recipient_name),
                        recipient_phone: input.recipient_phone,
                        country: input.country,
                        province_code: Some(input.province_code),
                        commune_code: Some(input.commune_code),
                        line: Some(input.line),
                        default_shipping: input.default_shipping,
                        default_billing: input.default_billing,
                    };
                    let made = service
                        .add_address(&tenant, &principal, input.customer_id, changes)
                        .await?;
                    Ok::<_, Error>(CustomerAddressResponse::from(made))
                }
            },
        )
        .requires(CUSTOMERS_WRITE),
        Tool::new(
            "update_address",
            "Change an address of a customer; needs `customers.read` too. Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: UpdateAddressInput| {
                let service = update_address.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let changes = AddressChanges {
                        recipient_name: input.recipient_name,
                        recipient_phone: input.recipient_phone,
                        country: input.country,
                        province_code: input.province_code,
                        commune_code: input.commune_code,
                        line: input.line,
                        default_shipping: input.default_shipping,
                        default_billing: input.default_billing,
                    };
                    let (customer, id) = (input.customer_id, input.id);
                    let changed = service
                        .update_address(&tenant, &principal, customer, id, changes, expected)
                        .await?;
                    Ok::<_, Error>(CustomerAddressResponse::from(changed))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_WRITE),
        Tool::new(
            "delete_address",
            "Delete an address of a customer.",
            move |tenant: TenantContext, principal: Principal, input: ItemVersionInput| {
                let service = delete_address.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let (customer, id) = (input.customer_id, input.id);
                    service.delete_address(&tenant, &principal, customer, id, expected).await?;
                    Ok::<_, Error>(Deleted::new(id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(CUSTOMERS_WRITE),
    ]
}
