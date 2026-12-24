//! Tool MCP cho AI agent. Mỗi tool có kiểu đầu vào (kiểm như thân REST), permission của endpoint REST tương ứng, và
//! thân là MỘT lần gọi service — tool không làm được gì REST cùng permission không làm được. Core đặt tên
//! `menus.<tool>`. Tool ghi có `version` (tương đương `If-Match` của REST) — bắt buộc, thiếu là lỗi đầu vào.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::IfMatch;
use serde::Deserialize;
use uuid::Uuid;

use crate::http::{MenuResponse, MenuSummary};
use crate::permissions::{MENUS_DELETE, MENUS_READ, MENUS_WRITE};
use crate::service::{MenuChanges, MenuService, NewMenu};
use crate::tree::LayoutNode;

/// A menu to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MenuId {
    /// Id of the menu.
    id: Uuid,
}

/// A new, empty menu.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateMenuInput {
    /// Name in the admin screens, 1 to 200 characters.
    name: String,
    /// Where the website shows it: lower-case letters and digits joined by `-` or `_`, at most 64 characters.
    location: String,
    /// Language code (BCP 47). There is one menu per unit, location and language.
    locale: String,
    /// Unit of the organization tree (website) of the menu. Omitted: the only unit where you may write menus;
    /// `org_required` when you work in several.
    org_id: Option<Uuid>,
}

/// Changes to a menu itself; omitted values stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateMenuInput {
    /// Id of the menu.
    id: Uuid,
    /// The `version` of the menu you read, or `*`. If someone changed the menu since: `precondition_failed`.
    version: String,
    /// New name in the admin screens, 1 to 200 characters.
    name: Option<String>,
    /// New place on the website, same rules as in `create_menu`.
    location: Option<String>,
}

/// An item in the new order, with its sub-items.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LayoutNodeInput {
    id: Uuid,
    children: Option<Vec<LayoutNodeInput>>,
}

fn layout_node(node: LayoutNodeInput) -> LayoutNode {
    LayoutNode {
        id: node.id,
        children: node.children.unwrap_or_default().into_iter().map(layout_node).collect(),
    }
}

/// Đầu vào tool không được lồng kiểu schema khác (client MCP không hiểu `$ref`), nên `items` nhận JSON thường
/// rồi đọc ở đây; sai dạng thì báo lỗi kiểm đầu vào như thân REST sai.
fn parse_layout(items: serde_json::Value) -> Result<Vec<LayoutNode>, Error> {
    let nodes: Vec<LayoutNodeInput> = serde_json::from_value(items).map_err(|_| {
        Error::validation(vec![FieldError::new(
            "items",
            "invalid",
            "must be a list of items, each with an `id` and optional `children`",
        )])
    })?;
    Ok(nodes.into_iter().map(layout_node).collect())
}

/// The whole tree of a menu in the order you want.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReplaceItemsInput {
    /// Id of the menu.
    id: Uuid,
    /// The `version` of the menu you read. If someone changed the menu since, the error is `precondition_failed`.
    /// `*` changes it whatever its version.
    version: String,
    /// Top-level items in order, each `{"id": "<item id>", "children": [ …same shape… ]}` (`children` optional).
    /// Every item of the menu must appear exactly once.
    #[schema(value_type = Vec<Object>)]
    items: serde_json::Value,
}

/// A menu to delete.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteMenuInput {
    /// Id of the menu.
    id: Uuid,
    /// The `version` of the menu you read, or `*`. If someone changed the menu since: `precondition_failed`.
    version: String,
}

pub(crate) fn all(service: &Arc<MenuService>) -> Vec<Tool> {
    // Mỗi tool giữ một `Arc` riêng tới service (sao `Arc` chỉ tăng bộ đếm).
    let (list, get, create, replace, delete) =
        (service.clone(), service.clone(), service.clone(), service.clone(), service.clone());
    let update = service.clone();
    let mut tools = vec![
        Tool::new(
            "list_menus",
            "List menus without their items, newest first; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let service = list.clone();
                async move {
                    let page = service.list_menus(&tenant, &principal, &input.page()?).await?;
                    Ok::<Page<MenuSummary>, Error>(page.map(MenuSummary::from))
                }
            },
        )
        .requires(MENUS_READ)
        .read_only(),
        Tool::new(
            "get_menu",
            "Get one menu by id, with its items as a tree and its `version`.",
            move |tenant: TenantContext, principal: Principal, input: MenuId| {
                let service = get.clone();
                async move { Ok::<_, Error>(MenuResponse::from(service.get_menu(&tenant, &principal, input.id).await?)) }
            },
        )
        .requires(MENUS_READ)
        .read_only(),
        Tool::new(
            "create_menu",
            "Create an empty menu. There is one menu per unit of the organization tree, location and language (`menus.menu_exists`). \
             Add items with `add_menu_item`; `replace_menu_items` reorders them.",
            move |tenant: TenantContext, principal: Principal, input: CreateMenuInput| {
                let service = create.clone();
                async move {
                    let new = NewMenu {
                        name: input.name,
                        location: input.location,
                        locale: input.locale,
                        org_id: input.org_id,
                    };
                    let menu = service.create_menu(&tenant, &principal, new).await?;
                    Ok::<_, Error>(MenuSummary::from(menu))
                }
            },
        )
        .requires(MENUS_WRITE),
        Tool::new(
            "update_menu",
            "Rename a menu or move it to another place of the website; its items stay. Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: UpdateMenuInput| {
                let service = update.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let changes = MenuChanges { name: input.name, location: input.location };
                    let menu =
                        service.update_menu(&tenant, &principal, input.id, changes, expected).await?;
                    Ok::<_, Error>(MenuSummary::from(menu))
                }
            },
        )
        .idempotent()
        .requires(MENUS_WRITE),
        Tool::new(
            "replace_menu_items",
            "Put the items of a menu in a new order and nesting; every existing item must appear exactly once. \
             Send the `version` you read (`get_menu`) so that you do not overwrite a change someone else made \
             (`precondition_failed`). Returns the menu with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: ReplaceItemsInput| {
                let service = replace.clone();
                async move {
                    // Cùng kiểm phiên bản như `If-Match` của REST, cùng lỗi 412.
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let layout = parse_layout(input.items)?;
                    let view = service.reorder(&tenant, &principal, input.id, layout, expected).await?;
                    Ok::<_, Error>(MenuResponse::from(view))
                }
            },
        )
        .idempotent()
        .requires(MENUS_WRITE),
        Tool::new(
            "delete_menu",
            "Delete a menu and all its items for good; it cannot be restored. Send the `version` you read, or `*`.",
            move |tenant: TenantContext, principal: Principal, input: DeleteMenuInput| {
                let service = delete.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    service.delete_menu(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(MENUS_DELETE),
    ];
    tools.extend(crate::tools_items::all(service));
    tools
}
