//! Event module phát, dạng chung `{"before": …, "after": …}`. Module `audit` ghi lại, `webhooks` gửi đi. Event ghi
//! CÙNG transaction với thay đổi nó kể. Đổi mục của menu được kể là "menu đã sửa" (`item_count` đổi theo).

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;

pub(crate) const MENU_CREATED: EventInfo = EventInfo::of::<MenuCreated>("A menu was created.");
pub(crate) const MENU_UPDATED: EventInfo =
    EventInfo::of::<MenuUpdated>("A menu or one of its items was changed.");
pub(crate) const MENU_DELETED: EventInfo = EventInfo::of::<MenuDeleted>("A menu was deleted.");

/// A menu, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MenuSnapshot {
    pub name: String,
    pub location: String,
    pub locale: String,
    pub item_count: i64,
}

/// Payload of `menus.menu_created`: `after` is the new menu.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MenuCreated(pub Change<MenuSnapshot>);

impl Event for MenuCreated {
    const NAME: &'static str = "menus.menu_created";
}

/// Payload of `menus.menu_updated`: the menu `before` and `after` the change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MenuUpdated(pub Change<MenuSnapshot>);

impl Event for MenuUpdated {
    const NAME: &'static str = "menus.menu_updated";
}

/// Payload of `menus.menu_deleted`: `before` is the deleted menu.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MenuDeleted(pub Change<MenuSnapshot>);

impl Event for MenuDeleted {
    const NAME: &'static str = "menus.menu_deleted";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![MENU_CREATED, MENU_UPDATED, MENU_DELETED]
}

/// Subject của event về menu `id`: `<loại>:<id>`.
pub(crate) fn subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("menus.menu:{id}"))
}
