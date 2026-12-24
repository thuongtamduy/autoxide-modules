//! Hàm đọc / ghi dòng của service, tách ra cho `service.rs` ngắn: khoá menu, đọc mục, lưu chỗ đứng, dựng cây lồng.

use std::collections::HashMap;

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::events::MenuSnapshot;
use crate::rules::{item_not_found, menu_not_found};
use crate::service::{Item, Menu, Node};
use crate::tree::{MAX_DEPTH, Place, Tree};

/// Khoá menu (xem đầu file): bump `updated_at`, kiểm `expected`. Trả menu sau khi bump.
pub(crate) async fn lock_menu(
    transaction: &TenantTx,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<Menu, Error> {
    let mut update = transaction
        .update::<Menu>()
        .set(Menu::UPDATED_AT, Timestamp::now())
        .filter(Menu::ID.eq(id));
    if let Some(expected) = expected {
        update = update.filter(Menu::UPDATED_AT.eq(expected));
    }
    if let Some(menu) = update.returning().await?.into_iter().next() {
        return Ok(menu);
    }
    // 0 dòng: hoặc không có menu, hoặc phiên bản đã đổi.
    let exists = transaction.find::<Menu>().filter(Menu::ID.eq(id)).count().await? > 0;
    Err(if exists { version::changed() } else { menu_not_found(id) })
}

pub(crate) async fn load_rows(transaction: &TenantTx, menu_id: Uuid) -> Result<Vec<Item>, Error> {
    transaction.find::<Item>().filter(Item::MENU_ID.eq(menu_id)).order_asc(Item::ID).all().await
}

pub(crate) async fn find_item(
    transaction: &TenantTx,
    menu_id: Uuid,
    id: Uuid,
) -> Result<Item, Error> {
    transaction
        .find::<Item>()
        .filter(Item::ID.eq(id))
        .filter(Item::MENU_ID.eq(menu_id))
        .one()
        .await?
        .ok_or_else(|| item_not_found(id))
}

/// Mục `item_id` của menu, đọc bản mới nhất (dữ liệu dẫn tới ghi).
pub(crate) async fn find_item_latest(
    tenant: &TenantContext,
    menu_id: Uuid,
    item_id: Uuid,
) -> Result<Item, Error> {
    tenant
        .db()
        .read_latest()
        .find::<Item>()
        .filter(Item::ID.eq(item_id))
        .filter(Item::MENU_ID.eq(menu_id))
        .one()
        .await?
        .ok_or_else(|| item_not_found(item_id))
}

pub(crate) async fn count_items(transaction: &TenantTx, menu_id: Uuid) -> Result<i64, Error> {
    transaction.find::<Item>().filter(Item::MENU_ID.eq(menu_id)).count().await
}

/// Ghi lại các mục đổi chỗ (cha hay số thứ tự) giữa hai lần đặt cây.
pub(crate) async fn save_places(
    transaction: &TenantTx,
    before: &HashMap<Uuid, Place>,
    after: &HashMap<Uuid, Place>,
) -> Result<(), Error> {
    for (id, place) in after {
        // Mục mới (không có ở `before`) đã được ghi đúng chỗ khi thêm.
        if before.get(id).is_some_and(|old| old != place) {
            transaction
                .update::<Item>()
                .set(Item::PARENT_ID, place.parent)
                .set(Item::POSITION, place.position)
                .filter(Item::ID.eq(*id))
                .exec()
                .await?;
        }
    }
    Ok(())
}

pub(crate) fn row(item: &Item) -> (Uuid, Option<Uuid>, i32) {
    (item.id, item.parent_id, item.position)
}

/// Các dòng phẳng thành cây lồng nhau, theo `position`.
pub(crate) fn nest(items: Vec<Item>) -> Vec<Node> {
    let tree = Tree::from_rows(items.iter().map(row).collect());
    let mut by_id: HashMap<Uuid, Item> = items.into_iter().map(|item| (item.id, item)).collect();
    fn build(
        tree: &Tree,
        by_id: &mut HashMap<Uuid, Item>,
        parent: Option<Uuid>,
        level: usize,
    ) -> Vec<Node> {
        // Giới hạn cấp phòng dữ liệu hỏng; ghi qua service không bao giờ vượt `MAX_DEPTH`.
        if level > MAX_DEPTH * 2 {
            return Vec::new();
        }
        tree.children_of(parent)
            .iter()
            .filter_map(|id| {
                let item = by_id.remove(id)?;
                Some(Node { children: build(tree, by_id, Some(*id), level + 1), item })
            })
            .collect()
    }
    build(&tree, &mut by_id, None, 1)
}

pub(crate) fn snapshot(menu: &Menu, item_count: i64) -> MenuSnapshot {
    MenuSnapshot {
        name: menu.name.clone(),
        location: menu.location.clone(),
        locale: menu.locale.clone(),
        item_count,
    }
}
