//! Nhóm và nhãn khách.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, Tool};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::IfMatch;
use serde::Deserialize;
use uuid::Uuid;

use super::{IdInput, VersionInput};
use crate::http::groups::{
    CreateCustomerGroupRequest, CustomerGroupResponse, CustomerMembersResponse,
    UpdateCustomerGroupRequest,
};
use crate::http::labels::{CreateCustomerLabelRequest, CustomerLabelResponse};
use crate::members::MemberChanges;
use crate::permissions::{CUSTOMERS_READ, GROUPS_MANAGE};
use crate::service::CustomerService;

/// A page of a list sorted A to Z.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct SortedPageInput {
    /// How many to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (A to Z, the default) or `desc`.
    order: Option<String>,
}

impl SortedPageInput {
    fn page(self) -> Result<PageRequest, Error> {
        let limit = self.limit.map(|limit| limit.to_string());
        PageRequest::try_from(NaturalOrderPageQuery::new(limit, self.cursor, self.order))
    }
}

/// Changes to a customer group. Omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct UpdateGroupInput {
    /// Id of the group.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed the group since: `precondition_failed`.
    version: String,
    name: Option<String>,
    description: Option<String>,
    /// Another price list of `catalog`: it applies to every member at their next purchase.
    price_list_id: Option<Uuid>,
    /// `true`: the members pay the prices for everyone again.
    #[serde(default)]
    remove_price_list: bool,
}

/// The new name of a label.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct UpdateLabelInput {
    /// Id of the label.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed the label since: `precondition_failed`.
    version: String,
    name: String,
}

/// Customers to put in a group or label, and to take out of it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct MembersInput {
    /// Id of the group or label.
    id: Uuid,
    /// Ids of customers to put in, at most 500.
    #[serde(default)]
    add: Vec<Uuid>,
    /// Ids of customers to take out, at most 500.
    #[serde(default)]
    remove: Vec<Uuid>,
}

/// Nhóm: mỗi khách tối đa một, quyết bảng giá.
pub(super) fn groups(service: &Arc<CustomerService>) -> Vec<Tool> {
    let list_groups = service.clone();
    let get_group = service.clone();
    let create_group = service.clone();
    let update_group = service.clone();
    let delete_group = service.clone();
    let change_group_members = service.clone();
    vec![
        Tool::new(
            "list_groups",
            "List customer groups, A to Z. The group of a customer decides the price list they buy from.",
            move |tenant: TenantContext, principal: Principal, input: SortedPageInput| {
                let service = list_groups.clone();
                async move {
                    let found = service.list_groups(&tenant, &principal, &input.page()?).await?;
                    Ok::<Page<CustomerGroupResponse>, Error>(found.map(CustomerGroupResponse::from))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "get_group",
            "Get a customer group by id, with its `version`.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get_group.clone();
                async move {
                    let found = service.get_group(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(CustomerGroupResponse::from(found))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "create_group",
            "Create a customer group, with the price list its members buy from.",
            move |tenant: TenantContext, principal: Principal, input: CreateCustomerGroupRequest| {
                let service = create_group.clone();
                async move {
                    let (org, changes) = input.split();
                    let made = service.create_group(&tenant, &principal, org, changes).await?;
                    Ok::<_, Error>(CustomerGroupResponse::from(made))
                }
            },
        )
        .requires(GROUPS_MANAGE),
        Tool::new(
            "update_group",
            "Change a customer group or its price list. Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: UpdateGroupInput| {
                let service = update_group.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let request = UpdateCustomerGroupRequest {
                        name: input.name,
                        description: input.description,
                        price_list_id: input.price_list_id,
                        remove_price_list: input.remove_price_list,
                    };
                    let changes = request.changes()?;
                    let changed =
                        service.update_group(&tenant, &principal, input.id, changes, expected).await?;
                    Ok::<_, Error>(CustomerGroupResponse::from(changed))
                }
            },
        )
        .idempotent()
        .requires(GROUPS_MANAGE),
        Tool::new(
            "delete_group",
            "Delete a customer group nobody is in any more.",
            move |tenant: TenantContext, principal: Principal, input: VersionInput| {
                let service = delete_group.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    service.delete_group(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(GROUPS_MANAGE),
        Tool::new(
            "change_group_members",
            "Put customers in a group (they leave the group they were in) or take them out. When one id is wrong nothing changes.",
            move |tenant: TenantContext, principal: Principal, input: MembersInput| {
                let service = change_group_members.clone();
                async move {
                    let changes = MemberChanges { add: input.add, remove: input.remove };
                    let done = service
                        .change_group_members(&tenant, &principal, input.id, &changes)
                        .await?;
                    Ok::<_, Error>(CustomerMembersResponse::from(done))
                }
            },
        )
        .idempotent()
        .requires(GROUPS_MANAGE),
    ]
}

/// Nhãn: bao nhiêu cũng được.
pub(super) fn labels(service: &Arc<CustomerService>) -> Vec<Tool> {
    let list_labels = service.clone();
    let get_label = service.clone();
    let create_label = service.clone();
    let update_label = service.clone();
    let delete_label = service.clone();
    let change_label_members = service.clone();
    vec![
        Tool::new(
            "list_labels",
            "List customer labels, A to Z.",
            move |tenant: TenantContext, principal: Principal, input: SortedPageInput| {
                let service = list_labels.clone();
                async move {
                    let found = service.list_labels(&tenant, &principal, &input.page()?).await?;
                    Ok::<Page<CustomerLabelResponse>, Error>(found.map(CustomerLabelResponse::from))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "get_label",
            "Get a customer label by id, with its `version`.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get_label.clone();
                async move {
                    let found = service.get_label(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(CustomerLabelResponse::from(found))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "create_label",
            "Create a customer label.",
            move |tenant: TenantContext,
                  principal: Principal,
                  input: CreateCustomerLabelRequest| {
                let service = create_label.clone();
                async move {
                    let made = service
                        .create_label(&tenant, &principal, input.org_id, &input.name)
                        .await?;
                    Ok::<_, Error>(CustomerLabelResponse::from(made))
                }
            },
        )
        .requires(GROUPS_MANAGE),
        Tool::new(
            "update_label",
            "Rename a customer label. Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: UpdateLabelInput| {
                let service = update_label.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let (id, name) = (input.id, input.name);
                    let changed =
                        service.rename_label(&tenant, &principal, id, &name, expected).await?;
                    Ok::<_, Error>(CustomerLabelResponse::from(changed))
                }
            },
        )
        .idempotent()
        .requires(GROUPS_MANAGE),
        Tool::new(
            "delete_label",
            "Delete a customer label; it comes off every customer.",
            move |tenant: TenantContext, principal: Principal, input: VersionInput| {
                let service = delete_label.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    service.delete_label(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(GROUPS_MANAGE),
        Tool::new(
            "change_label_members",
            "Put a label on customers or take it off. When one id is wrong nothing changes.",
            move |tenant: TenantContext, principal: Principal, input: MembersInput| {
                let service = change_label_members.clone();
                async move {
                    let changes = MemberChanges { add: input.add, remove: input.remove };
                    let done = service
                        .change_label_members(&tenant, &principal, input.id, &changes)
                        .await?;
                    Ok::<_, Error>(CustomerMembersResponse::from(done))
                }
            },
        )
        .idempotent()
        .requires(GROUPS_MANAGE),
    ]
}
