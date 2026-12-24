//! Endpoint REST quản trị của module, dưới `/api/v1/menus` (module chỉ khai phần đuôi). Handler: lấy dữ liệu vào →
//! kiểm permission → gọi service → trả envelope. Dòng `///` và `description` vào tài liệu OpenAPI, viết cho người gọi
//! API (tiếng Anh). Endpoint công khai cho website ở `public_http.rs`.
//!
//! Phiên bản (`ETag`) là của CẢ menu: đổi menu hay đổi bất kỳ mục nào đều đổi nó. Mọi lệnh sửa menu hay mục bắt buộc
//! `If-Match` (thiếu: 428), nên hai người sửa cùng menu không ghi đè nhau.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::appearance::{Badge, BadgeInput, LookInput};
use crate::catalog_pages::CatalogTargetBody;
use crate::features::{Feature, FeatureInput};
use crate::permissions::{MENUS_DELETE, MENUS_READ, MENUS_WRITE};
use crate::public_http;
use crate::service::{
    Item, ItemChanges, ItemMove, Menu, MenuChanges, MenuService, MenuView, NewItem, NewMenu, Node,
};
use crate::tree::LayoutNode;

pub(crate) fn routes(service: Arc<MenuService>) -> Routes {
    routes![
        list_menus,
        create_menu,
        get_menu,
        update_menu,
        delete_menu,
        create_item,
        update_item,
        delete_item,
        move_item,
        reorder_items,
        public_http::public_menu
    ]
    .with_state(service)
}

/// Phiên bản dạng chuỗi (`ETag` không dấu ngoặc kép).
fn version_string(version: Timestamp) -> String {
    autoxide_kernel::version::etag(version).trim_matches('"').to_owned()
}

/// A menu without its items (list view).
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MenuSummary {
    id: Uuid,
    #[schema(example = "Main menu")]
    name: String,
    /// Where the website shows the menu.
    #[schema(example = "header")]
    location: String,
    /// Language of the menu (BCP 47).
    #[schema(example = "vi")]
    locale: String,
    /// Unit of the organization tree (website) the menu belongs to; the tenant's root unit for the menu shared by every
    /// website. A website without a menu at its unit uses the one of the nearest unit above it.
    org_id: Uuid,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the whole menu (changes with every change to the menu or its items): the `ETag` of the REST
    /// responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Menu> for MenuSummary {
    fn from(menu: Menu) -> Self {
        MenuSummary {
            id: menu.id,
            name: menu.name,
            location: menu.location,
            locale: menu.locale,
            org_id: menu.org_id,
            created_at: menu.created_at,
            updated_at: menu.updated_at,
            version: version_string(menu.updated_at),
        }
    }
}

/// A menu with its items as a tree.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MenuResponse {
    #[serde(flatten)]
    menu: MenuSummary,
    /// Top-level items in order, each with its sub-items.
    items: Vec<ItemNodeResponse>,
}

/// An item with its sub-items.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ItemNodeResponse {
    #[serde(flatten)]
    item: ItemFields,
    /// Sub-items in order.
    #[schema(no_recursion)]
    children: Vec<ItemNodeResponse>,
}

/// The fields of an item.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ItemFields {
    id: Uuid,
    /// `null` for a top-level item.
    parent_id: Option<Uuid>,
    /// Place among the items of the same parent, from 0.
    position: i32,
    /// Text shown for the item (plain text, not HTML).
    #[schema(example = "Contact")]
    label: String,
    /// Where the item links to when it points to an address: `http`/`https` or a path starting with `/`.
    url: Option<String>,
    /// The post or page the item points to; the website works out the address from it.
    entry_id: Option<Uuid>,
    /// The category or tag (of the `content` module) the item points to.
    term_id: Option<Uuid>,
    /// The product, category, brand or collection of the `catalog` module the item points to.
    catalog: Option<CatalogTargetBody>,
    /// How many sub-categories of the category (those with published posts) the public menu lists under this item (1 to
    /// 50), or `null` when it lists none.
    auto_children: Option<i32>,
    /// `true` for a heading: an item with no `url`, `entry_id`, `term_id` or `catalog`, which only groups its sub-items.
    heading: bool,
    /// Icon name from a fixed set, or `null`.
    #[schema(example = "category")]
    icon: Option<String>,
    /// How the item stands out (`accent`, `brand`, `sale`, `muted`), or `null`.
    highlight: Option<String>,
    /// The small label, with its dates, even when it is outside them (the public menu then leaves it out).
    badge: Option<BadgeBody>,
    /// The featured box of the drop-down panel, or `null`.
    feature: Option<FeatureBody>,
}

/// The featured box shown in the drop-down panel of an item: a title, a short summary, a link and a picture.
#[derive(Debug, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FeatureBody {
    /// Title, 1 to 100 characters, plain text (no control or invisible characters).
    #[schema(example = "New collection")]
    title: String,
    /// Short text under the title, up to 300 characters, plain text; omitted or empty: none.
    summary: Option<String>,
    /// Where the box links to: same rules as the `url` of an item; omitted or empty: no link.
    #[schema(example = "/collections/new")]
    url: Option<String>,
    /// Id of the picture, a file of the core file service (the menu only keeps the id; the website fetches the file).
    image_file_id: Option<Uuid>,
}

impl From<Feature> for FeatureBody {
    fn from(feature: Feature) -> Self {
        FeatureBody {
            title: feature.title,
            summary: feature.summary,
            url: feature.url,
            image_file_id: feature.image_file_id,
        }
    }
}

impl From<FeatureBody> for FeatureInput {
    fn from(feature: FeatureBody) -> Self {
        FeatureInput {
            title: feature.title,
            summary: feature.summary,
            url: feature.url,
            image_file_id: feature.image_file_id,
        }
    }
}

/// A small label on an item, such as `-50%` or `New`. Dates are UTC and decided when the website reads the menu.
#[derive(Debug, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BadgeBody {
    /// Text shown, 1 to 40 characters, plain text.
    #[schema(example = "-50%")]
    text: String,
    /// Colour role: `sale`, `brand`, `new` or `neutral`.
    #[schema(example = "sale")]
    tone: String,
    /// Shown from this moment (inclusive); omitted: from now on.
    from: Option<Timestamp>,
    /// Hidden from this moment (exclusive); omitted: never expires. Must be later than `from`.
    until: Option<Timestamp>,
}

impl From<Badge> for BadgeBody {
    fn from(badge: Badge) -> Self {
        BadgeBody { text: badge.text, tone: badge.tone, from: badge.from, until: badge.until }
    }
}

impl From<BadgeBody> for BadgeInput {
    fn from(badge: BadgeBody) -> Self {
        BadgeInput { text: badge.text, tone: badge.tone, from: badge.from, until: badge.until }
    }
}

impl From<Item> for ItemFields {
    fn from(item: Item) -> Self {
        let badge = Badge::of(&item).map(BadgeBody::from);
        let feature = Feature::of(&item).map(FeatureBody::from);
        ItemFields {
            heading: item.is_heading(),
            catalog: item.catalog_page().map(CatalogTargetBody::from),
            term_id: item.term_id,
            auto_children: item.auto_children,
            icon: item.icon,
            highlight: item.highlight,
            badge,
            feature,
            id: item.id,
            parent_id: item.parent_id,
            position: item.position,
            label: item.label,
            url: item.url,
            entry_id: item.entry_id,
        }
    }
}

fn node_response(node: Node) -> ItemNodeResponse {
    ItemNodeResponse {
        item: node.item.into(),
        children: node.children.into_iter().map(node_response).collect(),
    }
}

impl From<MenuView> for MenuResponse {
    fn from(view: MenuView) -> Self {
        MenuResponse {
            menu: view.menu.into(),
            items: view.items.into_iter().map(node_response).collect(),
        }
    }
}

/// Một menu kèm `ETag` = phiên bản của nó.
fn tagged(view: MenuView) -> Tagged<MenuResponse> {
    Tagged { version: view.menu.updated_at, data: view.into() }
}

/// An item after a change, with the new version of its menu.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ItemResponse {
    #[serde(flatten)]
    item: ItemFields,
    /// The new version of the menu: send it in `If-Match` of the next change.
    #[schema(example = "1796112000000000")]
    menu_version: String,
}

pub(crate) fn item_response(item: Item, menu_version: Timestamp) -> ItemResponse {
    ItemResponse { item: item.into(), menu_version: version_string(menu_version) }
}

/// A new, empty menu.
// Service kiểm các trường (và báo mọi lỗi một lần), nên không có `#[validate]` ở đây.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateMenuRequest {
    /// Name in the admin screens, 1 to 200 characters.
    #[schema(example = "Main menu")]
    name: String,
    /// Where the website shows it: lower-case letters and digits joined by `-` or `_`, at most 64 characters.
    #[schema(example = "header")]
    location: String,
    /// Language code (BCP 47). There is one menu per unit, location and language.
    #[schema(example = "vi")]
    locale: String,
    /// Unit of the organization tree (website) of the menu. Left out: the only unit where you may write menus (the
    /// tenant's root when you may everywhere); `org_required` when you work in several.
    org_id: Option<Uuid>,
}

/// Changes to a menu; omitted fields stay as they are. The language cannot change.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateMenuRequest {
    /// New name, 1 to 200 characters.
    name: Option<String>,
    /// New location, same rules as on creation.
    location: Option<String>,
}

/// A new item. It points to one of `url`, `entry_id`, `term_id` or `catalog`; with none it is a heading that groups sub-items.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateItemRequest {
    /// The item to nest it under; omitted: top level. A menu is at most 4 levels deep and holds at most 200 items.
    parent_id: Option<Uuid>,
    /// Place among the items of the same parent, from 0; omitted or beyond the end: last.
    position: Option<u32>,
    /// Text shown, 1 to 200 characters, plain text (the website must escape it). May be omitted or empty only for an
    /// item with `entry_id`, `term_id` or `catalog`: the public menu then shows its title or name.
    #[serde(default)]
    #[schema(example = "Contact")]
    label: String,
    /// `https://…`, `http://…`, `mailto:name@example.com` (one plain address, no `?subject=`), `tel:+84281234567` or a
    /// path on the site starting with a single `/`. Anything else (`javascript:`, `data:`, `//other.site`…) is
    /// refused.
    #[schema(example = "https://example.com/contact")]
    url: Option<String>,
    /// A post or page of the `content` module; it must exist.
    entry_id: Option<Uuid>,
    /// A category or tag of the `content` module; it must exist and have a name in the language of the menu. The
    /// public menu leaves the item out when the term is deleted or loses its name in that language.
    term_id: Option<Uuid>,
    /// Something of the `catalog` module, such as `{"kind": "category", "id": "…"}`: a product, a category of products, a brand or a
    /// collection of this unit or of one above it, that you may read (`catalog.read`) or that the website already shows. The public
    /// menu gives its address and, when `label` is empty, its name, both as they are now; it leaves the item out while the website
    /// does not show the thing (hidden, not on sale, outside its dates, no text in the language of the menu).
    catalog: Option<CatalogTargetBody>,
    /// List the direct sub-categories of the category under this item in the public menu: 1 to 50 (0 or omitted:
    /// none), oldest first. Only sub-categories with a post published in the language of the menu, in them or anywhere
    /// below them, are listed and counted; one that the item already has by hand under it counts but is not repeated. Only for an item that points to a category (`term_id`); a tag,
    /// post, link or heading refuses it. They count as one more level, so they are not shown under an item already at the deepest level.
    auto_children: Option<u32>,
    /// Icon name: `bag`, `bolt`, `book`, `calendar`, `cart`, `category`, `chat`, `fire`, `gift`, `grid`, `heart`,
    /// `help`, `home`, `info`, `mail`, `map_pin`, `news`, `percent`, `phone`, `search`, `shop`, `sparkles`, `star`,
    /// `store`, `tag`, `truck`, `user`.
    icon: Option<String>,
    /// `accent`, `brand`, `sale` or `muted`.
    highlight: Option<String>,
    /// A small label, optionally with show / hide dates.
    badge: Option<BadgeBody>,
    /// A featured box for the drop-down panel.
    feature: Option<FeatureBody>,
}

/// Changes to an item; omitted fields stay as they are. Sending `url`, `entry_id`, `term_id` or `catalog` replaces the target.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateItemRequest {
    /// New text, 1 to 200 characters; an empty string is allowed only for an item that points to a post or page
    /// (the public menu then shows its title).
    label: Option<String>,
    /// New address, same rules as on creation.
    url: Option<String>,
    /// New post or page.
    entry_id: Option<Uuid>,
    /// New category or tag; same rules as on creation. Changing the target turns `auto_children` off unless it is
    /// sent too.
    term_id: Option<Uuid>,
    /// New product, category, brand or collection of the `catalog` module; same rules as on creation.
    catalog: Option<CatalogTargetBody>,
    /// 1 to 50: list that many sub-categories of the category the item points to; 0: stop listing them; omitted:
    /// keep.
    auto_children: Option<u32>,
    /// `true`: turn the item into a heading (drops its address, post or term). Cannot go with `url`, `entry_id`,
    /// `term_id` or `catalog`.
    heading: Option<bool>,
    /// New icon name; an empty string removes it.
    icon: Option<String>,
    /// New highlight; an empty string removes it.
    highlight: Option<String>,
    /// New badge; replaces the old one.
    badge: Option<BadgeBody>,
    /// `true`: remove the badge. Cannot go with `badge`.
    remove_badge: Option<bool>,
    /// New featured box; replaces the old one.
    feature: Option<FeatureBody>,
    /// `true`: remove the featured box. Cannot go with `feature`.
    remove_feature: Option<bool>,
}

/// Where to move an item (with its sub-items).
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveItemRequest {
    /// The new parent; `null` or omitted: top level. It cannot be the item itself or one of its sub-items.
    parent_id: Option<Uuid>,
    /// Place among the items of the new parent, from 0; omitted or beyond the end: last.
    position: Option<u32>,
}

/// The whole tree in the order you want.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LayoutRequest {
    /// Top-level items in order. Every item of the menu must appear exactly once.
    items: Vec<LayoutNodeRequest>,
}

/// An item in the new order, with its sub-items.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LayoutNodeRequest {
    id: Uuid,
    /// Sub-items in order; omitted: none.
    #[schema(no_recursion)]
    children: Option<Vec<LayoutNodeRequest>>,
}

fn layout_node(node: LayoutNodeRequest) -> LayoutNode {
    LayoutNode {
        id: node.id,
        children: node.children.unwrap_or_default().into_iter().map(layout_node).collect(),
    }
}

/// List menus.
///
/// Requires `menus.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/",
    permission = "menus.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of menus, without their items.", body = Page<MenuSummary>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_menus(
    State(service): State<Arc<MenuService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<MenuSummary>, Error> {
    principal.may_attempt(&MENUS_READ)?;
    let request = PageRequest::try_from(page)?;
    Ok(service.list_menus(&tenant, &principal, &request).await?.map(MenuSummary::from))
}

/// Create an empty menu.
///
/// Requires `menus.write`. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/",
    permission = "menus.write",
    request_body = CreateMenuRequest,
    responses(
        (status = 201, description = "Created.", body = Data<MenuResponse>),
        (status = 409, description = "This unit already has a menu for this location and language; code `menus.menu_exists`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_menu(
    State(service): State<Arc<MenuService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateMenuRequest>,
) -> Result<Created<MenuResponse>, Error> {
    principal.may_attempt(&MENUS_WRITE)?;
    let menu = service
        .create_menu(
            &tenant,
            &principal,
            NewMenu {
                name: input.name,
                location: input.location,
                locale: input.locale,
                org_id: input.org_id,
            },
        )
        .await?;
    let location = format!("/menus/{}", menu.id);
    Ok(Created::new(location, MenuView { menu, items: Vec::new() }.into()))
}

/// Get a menu with its items.
///
/// Requires `menus.read`. The `ETag` header is the version of the whole menu, to send back in `If-Match`.
#[endpoint(
    get,
    path = "/{id}",
    permission = "menus.read",
    params(("id" = Uuid, Path, description = "Id of the menu.")),
    responses(
        (status = 200, description = "The menu and its items as a tree.", body = Data<MenuResponse>, etag),
        (status = 404, description = "No menu with this id; code `menus.menu_not_found`.", body = Problem),
    )
)]
async fn get_menu(
    State(service): State<Arc<MenuService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<MenuResponse>, Error> {
    principal.may_attempt(&MENUS_READ)?;
    Ok(tagged(service.get_menu(&tenant, &principal, id).await?))
}

/// Rename a menu or change its location.
///
/// Requires `menus.write` and the `If-Match` header (the `ETag` you read, or `*`).
#[endpoint(
    patch,
    path = "/{id}",
    permission = "menus.write",
    params(("id" = Uuid, Path, description = "Id of the menu."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the menu since: `412`.")),
    request_body = UpdateMenuRequest,
    responses(
        (status = 200, description = "The menu after the change, without items.", body = Data<MenuSummary>, etag),
        (status = 404, description = "No menu with this id; code `menus.menu_not_found`.", body = Problem),
        (status = 409, description = "This unit already has a menu for this location and language; code `menus.menu_exists`.", body = Problem),
        (status = 412, description = "The menu changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_menu(
    State(service): State<Arc<MenuService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateMenuRequest>,
) -> Result<Tagged<MenuSummary>, Error> {
    principal.may_attempt(&MENUS_WRITE)?;
    let expected = if_match.required()?;
    let changes = MenuChanges { name: input.name, location: input.location };
    let menu = service.update_menu(&tenant, &principal, id, changes, expected).await?;
    Ok(Tagged { version: menu.updated_at, data: menu.into() })
}

/// Delete a menu and all its items for good.
///
/// Requires `menus.delete` and the `If-Match` header. It cannot be restored.
#[endpoint(
    delete,
    path = "/{id}",
    permission = "menus.delete",
    params(("id" = Uuid, Path, description = "Id of the menu."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the menu since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No menu with this id; code `menus.menu_not_found`.", body = Problem),
        (status = 412, description = "The menu changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_menu(
    State(service): State<Arc<MenuService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&MENUS_DELETE)?;
    let expected = if_match.required()?;
    service.delete_menu(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

/// Add an item to a menu.
///
/// Requires `menus.write` and the `If-Match` header with the version of the menu. The answer carries the new
/// version in `menu_version`.
#[endpoint(
    post,
    path = "/{id}/items",
    permission = "menus.write",
    params(("id" = Uuid, Path, description = "Id of the menu."), ("If-Match" = String, Header, description = "The `ETag` of the menu you read (`*`: whatever the version). Missing: `428`; the menu changed since: `412`.")),
    request_body = CreateItemRequest,
    responses(
        (status = 201, description = "Created.", body = Data<ItemResponse>),
        (status = 404, description = "No menu with this id; code `menus.menu_not_found`.", body = Problem),
        (status = 412, description = "The menu changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid (a link that is not allowed, a post, term or product that does not exist, `auto_children` on something that is not a category, too deep, too many items); see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn create_item(
    State(service): State<Arc<MenuService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<CreateItemRequest>,
) -> Result<Created<ItemResponse>, Error> {
    principal.may_attempt(&MENUS_WRITE)?;
    let expected = if_match.required()?;
    let new = NewItem {
        parent_id: input.parent_id,
        position: input.position,
        label: input.label,
        url: input.url,
        entry_id: input.entry_id,
        term_id: input.term_id,
        catalog: input.catalog,
        auto_children: input.auto_children,
        look: LookInput {
            icon: input.icon,
            highlight: input.highlight,
            badge: input.badge.map(BadgeInput::from),
            clear_badge: false,
            feature: input.feature.map(FeatureInput::from),
            clear_feature: false,
        },
    };
    let (item, version) = service.create_item(&tenant, &principal, id, new, expected).await?;
    Ok(Created::new(format!("/menus/{id}"), item_response(item, version)))
}

/// Change the text or target of an item.
///
/// Requires `menus.write` and the `If-Match` header with the version of the menu.
#[endpoint(
    patch,
    path = "/{id}/items/{item_id}",
    permission = "menus.write",
    params(("id" = Uuid, Path, description = "Id of the menu."), ("item_id" = Uuid, Path, description = "Id of the item."), ("If-Match" = String, Header, description = "The `ETag` of the menu you read (`*`: whatever the version). Missing: `428`; the menu changed since: `412`.")),
    request_body = UpdateItemRequest,
    responses(
        (status = 200, description = "The item after the change; the `ETag` is the new version of the menu.", body = Data<ItemResponse>, etag),
        (status = 404, description = "No such menu or item; code `menus.menu_not_found` or `menus.item_not_found`.", body = Problem),
        (status = 412, description = "The menu changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_item(
    State(service): State<Arc<MenuService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, item_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateItemRequest>,
) -> Result<Tagged<ItemResponse>, Error> {
    principal.may_attempt(&MENUS_WRITE)?;
    let expected = if_match.required()?;
    let changes = ItemChanges {
        label: input.label,
        url: input.url,
        entry_id: input.entry_id,
        term_id: input.term_id,
        catalog: input.catalog,
        auto_children: input.auto_children,
        heading: input.heading.unwrap_or(false),
        look: LookInput {
            icon: input.icon,
            highlight: input.highlight,
            badge: input.badge.map(BadgeInput::from),
            clear_badge: input.remove_badge.unwrap_or(false),
            feature: input.feature.map(FeatureInput::from),
            clear_feature: input.remove_feature.unwrap_or(false),
        },
    };
    let (item, version) =
        service.update_item(&tenant, &principal, id, item_id, changes, expected).await?;
    Ok(Tagged { version, data: item_response(item, version) })
}

/// Delete an item and its sub-items.
///
/// Requires `menus.write` and the `If-Match` header with the version of the menu. The answer is the whole menu
/// after the deletion.
#[endpoint(
    delete,
    path = "/{id}/items/{item_id}",
    permission = "menus.write",
    params(("id" = Uuid, Path, description = "Id of the menu."), ("item_id" = Uuid, Path, description = "Id of the item."), ("If-Match" = String, Header, description = "The `ETag` of the menu you read (`*`: whatever the version). Missing: `428`; the menu changed since: `412`.")),
    responses(
        (status = 200, description = "The menu after the deletion.", body = Data<MenuResponse>, etag),
        (status = 404, description = "No such menu or item; code `menus.menu_not_found` or `menus.item_not_found`.", body = Problem),
        (status = 412, description = "The menu changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_item(
    State(service): State<Arc<MenuService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, item_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
) -> Result<Tagged<MenuResponse>, Error> {
    principal.may_attempt(&MENUS_WRITE)?;
    let expected = if_match.required()?;
    Ok(tagged(service.delete_item(&tenant, &principal, id, item_id, expected).await?))
}

/// Move an item, with its sub-items, to another parent or place.
///
/// Requires `menus.write` and the `If-Match` header with the version of the menu. The answer is the whole menu
/// after the move. A move under the item itself or one of its sub-items is refused (field `parent_id`, code
/// `cycle`), as is one that makes the menu deeper than 4 levels.
#[endpoint(
    post,
    path = "/{id}/items/{item_id}/move",
    permission = "menus.write",
    params(("id" = Uuid, Path, description = "Id of the menu."), ("item_id" = Uuid, Path, description = "Id of the item."), ("If-Match" = String, Header, description = "The `ETag` of the menu you read (`*`: whatever the version). Missing: `428`; the menu changed since: `412`.")),
    request_body = MoveItemRequest,
    responses(
        (status = 200, description = "The menu after the move.", body = Data<MenuResponse>, etag),
        (status = 404, description = "No such menu or item; code `menus.menu_not_found` or `menus.item_not_found`.", body = Problem),
        (status = 412, description = "The menu changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The new parent is not allowed; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn move_item(
    State(service): State<Arc<MenuService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, item_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<MoveItemRequest>,
) -> Result<Tagged<MenuResponse>, Error> {
    principal.may_attempt(&MENUS_WRITE)?;
    let expected = if_match.required()?;
    let view = service
        .move_item(
            &tenant,
            &principal,
            id,
            item_id,
            ItemMove { parent_id: input.parent_id, position: input.position },
            expected,
        )
        .await?;
    Ok(tagged(view))
}

/// Put the whole tree in a new order.
///
/// Requires `menus.write` and the `If-Match` header with the version of the menu. Send every item of the menu
/// exactly once, nested as you want it: an item left out, listed twice or not in this menu is refused (field
/// `items`). The answer is the whole menu.
#[endpoint(
    put,
    path = "/{id}/layout",
    permission = "menus.write",
    params(("id" = Uuid, Path, description = "Id of the menu."), ("If-Match" = String, Header, description = "The `ETag` of the menu you read (`*`: whatever the version). Missing: `428`; the menu changed since: `412`.")),
    request_body = LayoutRequest,
    responses(
        (status = 200, description = "The menu in its new order.", body = Data<MenuResponse>, etag),
        (status = 404, description = "No menu with this id; code `menus.menu_not_found`.", body = Problem),
        (status = 412, description = "The menu changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The tree is not valid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn reorder_items(
    State(service): State<Arc<MenuService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<LayoutRequest>,
) -> Result<Tagged<MenuResponse>, Error> {
    principal.may_attempt(&MENUS_WRITE)?;
    let expected = if_match.required()?;
    let layout = input.items.into_iter().map(layout_node).collect();
    Ok(tagged(service.reorder(&tenant, &principal, id, layout, expected).await?))
}
