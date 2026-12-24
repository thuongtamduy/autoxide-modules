//! Tool MCP thêm / sửa / xoá MỘT mục menu (`add_menu_item`, `update_menu_item`, `delete_menu_item`): cùng service,
//! permission, kiểm dữ liệu và phiên bản như ba endpoint REST tương ứng. Tách khỏi `tools.rs` (tool của cả menu).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::IfMatch;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::appearance::{BadgeInput, LookInput};
use crate::catalog_pages::CatalogTargetBody;
use crate::features::FeatureInput;
use crate::http::{BadgeBody, FeatureBody, ItemResponse, MenuResponse, item_response};
use crate::permissions::MENUS_WRITE;
use crate::service::{ItemChanges, MenuService, NewItem};

/// A new item of a menu. It points to one of `url`, `entry_id`, `term_id` or `catalog`; with none it is a heading.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddItemInput {
    /// Id of the menu.
    id: Uuid,
    /// The `version` of the menu you read, or `*`. If someone changed the menu since: `precondition_failed`.
    version: String,
    /// The item to nest it under; omitted: top level. At most 4 levels and 200 items.
    parent_id: Option<Uuid>,
    /// Place among the items of the same parent, from 0; omitted or beyond the end: last.
    position: Option<u32>,
    /// Text shown, 1 to 200 characters, plain text (no control or invisible characters). May be omitted only for an
    /// item with `entry_id`, `term_id` or `catalog`: the public menu then shows its title or name.
    label: Option<String>,
    /// `https://…`, `http://…`, `mailto:name@example.com`, `tel:+84281234567` or a path starting with a single `/`.
    url: Option<String>,
    /// A post or page of the `content` module; it must exist.
    entry_id: Option<Uuid>,
    /// A category or tag of the `content` module with a name in the language of the menu.
    term_id: Option<Uuid>,
    /// Something of the `catalog` module: `{"kind": "product", "id": "…"}`; `kind` is `product`, `category`, `brand` or
    /// `collection`. It must exist and you must be allowed to see it.
    #[schema(value_type = Option<Object>)]
    catalog: Option<serde_json::Value>,
    /// 1 to 50: list that many sub-categories of the category (`term_id`) under this item, only those with published
    /// posts; 0 or omitted: none.
    auto_children: Option<u32>,
    /// Icon name: `bag`, `bolt`, `book`, `calendar`, `cart`, `category`, `chat`, `fire`, `gift`, `grid`, `heart`,
    /// `help`, `home`, `info`, `mail`, `map_pin`, `news`, `percent`, `phone`, `search`, `shop`, `sparkles`, `star`,
    /// `store`, `tag`, `truck`, `user`.
    icon: Option<String>,
    /// `accent`, `brand`, `sale` or `muted`.
    highlight: Option<String>,
    /// A small label: `{"text": "New", "tone": "new", "from": "…", "until": "…"}`; `tone` is `sale`, `brand`, `new`
    /// or `neutral`; the dates are optional RFC 3339 times.
    #[schema(value_type = Option<Object>)]
    badge: Option<serde_json::Value>,
    /// A featured box: `{"title": "…", "summary": "…", "url": "/…", "image_file_id": "…"}`; only `title` is required.
    #[schema(value_type = Option<Object>)]
    feature: Option<serde_json::Value>,
}

/// Changes to one item; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateItemInput {
    /// Id of the menu.
    id: Uuid,
    /// Id of the item.
    item_id: Uuid,
    /// The `version` of the menu you read, or `*`. If someone changed the menu since: `precondition_failed`.
    version: String,
    /// New text; an empty string is allowed only for an item with `entry_id`, `term_id` or `catalog`.
    label: Option<String>,
    /// New address (replaces the target).
    url: Option<String>,
    /// New post or page (replaces the target).
    entry_id: Option<Uuid>,
    /// New category or tag (replaces the target; turns `auto_children` off unless sent too).
    term_id: Option<Uuid>,
    /// New thing of the `catalog` module (replaces the target); see `add_menu_item`.
    #[schema(value_type = Option<Object>)]
    catalog: Option<serde_json::Value>,
    /// 1 to 50: list that many sub-categories; 0: stop listing them.
    auto_children: Option<u32>,
    /// `true`: turn the item into a heading (drops its address, post or term).
    heading: Option<bool>,
    /// New icon name (see `add_menu_item`); an empty string removes it.
    icon: Option<String>,
    /// New highlight; an empty string removes it.
    highlight: Option<String>,
    /// New badge `{"text", "tone", "from", "until"}`; replaces the old one.
    #[schema(value_type = Option<Object>)]
    badge: Option<serde_json::Value>,
    /// `true`: remove the badge.
    remove_badge: Option<bool>,
    /// New featured box `{"title", "summary", "url", "image_file_id"}`; replaces the old one.
    #[schema(value_type = Option<Object>)]
    feature: Option<serde_json::Value>,
    /// `true`: remove the featured box.
    remove_feature: Option<bool>,
}

/// An item to delete, with its sub-items.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteItemInput {
    /// Id of the menu.
    id: Uuid,
    /// Id of the item.
    item_id: Uuid,
    /// The `version` of the menu you read, or `*`. If someone changed the menu since: `precondition_failed`.
    version: String,
}

/// Đầu vào tool không lồng kiểu schema khác (client MCP không hiểu `$ref`) nên `badge` / `feature` nhận JSON thường
/// rồi đọc bằng ĐÚNG kiểu thân REST (cùng tên trường, trường lạ bị từ chối). `DeserializeOwned` vì kết quả không mượn
/// gì của `value`.
fn parse<T: DeserializeOwned>(
    value: Option<serde_json::Value>,
    problem: FieldError,
) -> Result<Option<T>, Error> {
    value
        .map(|value| serde_json::from_value(value).map_err(|_| Error::validation(vec![problem])))
        .transpose()
}

fn catalog_target(value: Option<serde_json::Value>) -> Result<Option<CatalogTargetBody>, Error> {
    let problem = FieldError::new("catalog", "invalid", "must be an object with `kind` and `id`");
    parse(value, problem)
}

fn look(
    icon: Option<String>,
    highlight: Option<String>,
    badge: Option<serde_json::Value>,
    feature: Option<serde_json::Value>,
) -> Result<LookInput, Error> {
    let badge: Option<BadgeBody> = parse(
        badge,
        FieldError::new(
            "badge",
            "invalid",
            "must be an object with `text`, `tone` and optional `from`, `until`",
        ),
    )?;
    let feature: Option<FeatureBody> = parse(
        feature,
        FieldError::new(
            "feature",
            "invalid",
            "must be an object with `title` and optional `summary`, `url`, `image_file_id`",
        ),
    )?;
    Ok(LookInput {
        icon,
        highlight,
        badge: badge.map(BadgeInput::from),
        clear_badge: false,
        feature: feature.map(FeatureInput::from),
        clear_feature: false,
    })
}

pub(crate) fn all(service: &Arc<MenuService>) -> Vec<Tool> {
    let (add, update, delete) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "add_menu_item",
            "Add one item to a menu. Send the `version` of the menu you read (`get_menu`); the answer carries the new \
             one in `menu_version`.",
            move |tenant: TenantContext, principal: Principal, input: AddItemInput| {
                let service = add.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let new = NewItem {
                        parent_id: input.parent_id,
                        position: input.position,
                        label: input.label.unwrap_or_default(),
                        url: input.url,
                        entry_id: input.entry_id,
                        term_id: input.term_id,
                        catalog: catalog_target(input.catalog)?,
                        auto_children: input.auto_children,
                        look: look(input.icon, input.highlight, input.badge, input.feature)?,
                    };
                    let (item, version) =
                        service.create_item(&tenant, &principal, input.id, new, expected).await?;
                    Ok::<ItemResponse, Error>(item_response(item, version))
                }
            },
        )
        .requires(MENUS_WRITE),
        Tool::new(
            "update_menu_item",
            "Change the text, target or look of one menu item; omitted fields stay. Send the `version` of the menu you \
             read; the answer carries the new one in `menu_version`.",
            move |tenant: TenantContext, principal: Principal, input: UpdateItemInput| {
                let service = update.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let mut look = look(input.icon, input.highlight, input.badge, input.feature)?;
                    look.clear_badge = input.remove_badge.unwrap_or(false);
                    look.clear_feature = input.remove_feature.unwrap_or(false);
                    let changes = ItemChanges {
                        label: input.label,
                        url: input.url,
                        entry_id: input.entry_id,
                        term_id: input.term_id,
                        catalog: catalog_target(input.catalog)?,
                        auto_children: input.auto_children,
                        heading: input.heading.unwrap_or(false),
                        look,
                    };
                    let (item, version) = service
                        .update_item(&tenant, &principal, input.id, input.item_id, changes, expected)
                        .await?;
                    Ok::<ItemResponse, Error>(item_response(item, version))
                }
            },
        )
        .idempotent()
        .requires(MENUS_WRITE),
        Tool::new(
            "delete_menu_item",
            "Delete one menu item and all its sub-items; it cannot be restored. Send the `version` of the menu you \
             read. Returns the menu with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: DeleteItemInput| {
                let service = delete.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let view = service
                        .delete_item(&tenant, &principal, input.id, input.item_id, expected)
                        .await?;
                    Ok::<MenuResponse, Error>(MenuResponse::from(view))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(MENUS_WRITE),
    ]
}
