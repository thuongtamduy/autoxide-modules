//! Khai trường nhập của module cho module `moderation` ("nếu có"): trường nào được quét, trường nào không và vì sao; và nạp chữ, ảnh của
//! menu. Thêm trường nhập mới thì khai ở [`FIELDS`]: test `khai_du_moi_truong_nhap` đỏ khi thiếu.

use std::collections::HashMap;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use moderation::api::{Field, Kind, Record, Source, Want};
use uuid::Uuid;

use crate::entity::{Item, Menu};
use crate::permissions::MENUS_READ;

pub(crate) struct Declared;

const MENU: &str = "menus.menu";

// Mục không có trang riêng: event và phiên bản là của cả menu, nên bản ghi là menu.
const KINDS: &[Kind] = &[Kind::new(MENU, "menu", "/api/v1/menus/{id}", &MENUS_READ)
    .changed_by(&["menus.menu_created", "menus.menu_updated"])
    .removed_by(&["menus.menu_deleted"])];

const FIELDS: &[Field] = &[
    Field::ai(MENU, "label", &["CreateItemRequest.label", "UpdateItemRequest.label"]),
    Field::ai(MENU, "badge", &["BadgeBody.text"]),
    Field::ai(MENU, "feature_title", &["FeatureBody.title"]),
    Field::ai(MENU, "feature_summary", &["FeatureBody.summary"]),
    Field::ai(MENU, "feature_image", &["FeatureBody.image_file_id"]),
    Field::skip(
        "A code, a language, a place on the page or a fixed choice: not text people write.",
        &[
            "BadgeBody.tone",
            "CatalogTargetBody.kind",
            "CreateItemRequest.highlight",
            "CreateItemRequest.icon",
            "CreateMenuRequest.locale",
            "CreateMenuRequest.location",
            "UpdateItemRequest.highlight",
            "UpdateItemRequest.icon",
            "UpdateMenuRequest.location",
        ],
    ),
    Field::skip(
        "An address: what it shows is read where that page is kept.",
        &["CreateItemRequest.url", "FeatureBody.url", "UpdateItemRequest.url"],
    ),
    Field::skip(
        "For staff only: the name of the menu in the admin screens, never shown to readers.",
        &["CreateMenuRequest.name", "UpdateMenuRequest.name"],
    ),
];

#[autoxide_kernel::async_trait]
impl Source for Declared {
    fn module(&self) -> &'static str {
        "menus"
    }

    fn kinds(&self) -> &'static [Kind] {
        KINDS
    }

    fn fields(&self) -> &'static [Field] {
        FIELDS
    }

    async fn load(
        &self,
        tenant: &TenantContext,
        _: &str,
        ids: &[Uuid],
        want: Want,
    ) -> Result<Vec<Record>, Error> {
        let read = tenant.db().read_latest();
        let menus = read.find::<Menu>().filter(Menu::ID.is_in(ids.iter().copied())).all().await?;
        let items = read.find::<Item>().filter(Item::MENU_ID.is_in(ids.iter().copied()));
        let mut of: HashMap<Uuid, Vec<Item>> = HashMap::new();
        for item in items.order_asc(Item::ID).all().await? {
            of.entry(item.menu_id).or_default().push(item);
        }
        let records = menus.into_iter().map(|menu| {
            let locale = Some(menu.locale.as_str());
            let mut record = Record::new(menu.id, menu.org_id, menu.name.as_str(), true);
            for item in of.remove(&menu.id).unwrap_or_default() {
                record.text("label", locale, item.label);
                record.text("badge", locale, item.badge_text.unwrap_or_default());
                record.text("feature_title", locale, item.feature_title.unwrap_or_default());
                record.text("feature_summary", locale, item.feature_summary.unwrap_or_default());
                if let (Want::TextsAndPictures, Some(image)) = (want, item.feature_file_id) {
                    record.picture("feature_image", image);
                }
            }
            record
        });
        Ok(records.collect())
    }

    async fn ids_after(
        &self,
        tenant: &TenantContext,
        _: &str,
        after: Uuid,
        limit: u64,
    ) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Menu>().filter(Menu::ID.gt(after)).order_asc(Menu::ID).limit(limit);
        let ids: Vec<(Uuid,)> = find.select((Menu::ID,)).all().await?;
        Ok(ids.into_iter().map(|(id,)| id).collect())
    }
}

#[cfg(test)]
mod tests;
