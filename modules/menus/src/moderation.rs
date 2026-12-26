//! Khai trường nhập của module cho bộ quét nội dung (hợp đồng `unstable::content` của core; bộ quét là module `moderation`): trường nào được quét, trường nào không và vì sao; và nạp chữ, ảnh của
//! menu. Thêm trường nhập mới thì khai ở [`FIELDS`]: test `khai_du_moi_truong_nhap` đỏ khi thiếu.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::content::{
    ContentField, ContentKind, ContentRecord, ContentSource, Want,
};
use uuid::Uuid;

use crate::appearance::Badge;
use crate::entity::{Item, Menu};
use crate::permissions::MENUS_READ;
use crate::service::MenuService;

pub(crate) struct Declared(pub Arc<MenuService>);

const MENU: &str = "menus.menu";

// Mục không có trang riêng: event và phiên bản là của cả menu, nên bản ghi là menu.
pub(crate) const KINDS: &[ContentKind] =
    &[ContentKind::new(MENU, "menu", "/api/v1/menus/{id}", MENUS_READ.permission())
        .changed_by(&["menus.menu_created", "menus.menu_updated"])
        .removed_by(&["menus.menu_deleted"])];

pub(crate) const FIELDS: &[ContentField] = &[
    ContentField::outside(MENU, "label", &["CreateItemRequest.label", "UpdateItemRequest.label"]),
    ContentField::outside(MENU, "badge", &["BadgeBody.text"]),
    ContentField::outside(MENU, "feature_title", &["FeatureBody.title"]),
    ContentField::outside(MENU, "feature_summary", &["FeatureBody.summary"]),
    ContentField::outside(MENU, "feature_image", &["FeatureBody.image_file_id"]),
    ContentField::never(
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
    ContentField::never(
        "An address: what it shows is read where that page is kept.",
        &["CreateItemRequest.url", "FeatureBody.url", "UpdateItemRequest.url"],
    ),
    ContentField::never(
        "For staff only: the name of the menu in the admin screens, never shown to readers.",
        &["CreateMenuRequest.name", "UpdateMenuRequest.name"],
    ),
];

#[autoxide_kernel::async_trait]
impl ContentSource for Declared {
    async fn load(
        &self,
        tenant: &TenantContext,
        _: &str,
        ids: &[Uuid],
        want: Want,
    ) -> Result<Vec<ContentRecord>, Error> {
        let read = tenant.db().read_latest();
        let menus = read.find::<Menu>().filter(Menu::ID.is_in(ids.iter().copied())).all().await?;
        let items = read.find::<Item>().filter(Item::MENU_ID.is_in(ids.iter().copied()));
        let mut of: HashMap<Uuid, Vec<Item>> = HashMap::new();
        for item in items.order_asc(Item::ID).all().await? {
            of.entry(item.menu_id).or_default().push(item);
        }
        let now = Timestamp::now();
        // Mục mà website đang bỏ (đích chưa đăng, chưa bán) thì chữ và ảnh của nó chưa ai ngoài cửa hàng thấy.
        let locales = self.0.locales.for_tenant(tenant).await?;
        let shown = self.0.shown_now(tenant, &menus, &of).await?;
        let records = menus.into_iter().map(|menu| {
            let locale = Some(menu.locale.as_str());
            let served = locales.allows(&menu.locale);
            let mut record = ContentRecord::new(menu.id, menu.org_id, menu.name.as_str(), served);
            for item in of.remove(&menu.id).unwrap_or_default() {
                let from = record.texts.len();
                let on = served && shown.contains(&item.id);
                let badge = on && Badge::of(&item).is_some_and(|badge| badge.is_active(now));
                record.text("label", locale, item.label);
                let at = record.texts.len();
                record.text("badge", locale, item.badge_text.unwrap_or_default());
                let after = record.texts.len();
                record.text("feature_title", locale, item.feature_title.unwrap_or_default());
                record.text("feature_summary", locale, item.feature_summary.unwrap_or_default());
                record.texts[from..].iter_mut().for_each(|text| text.public = on);
                record.texts[at..after].iter_mut().for_each(|text| text.public = badge);
                if let (Want::TextsAndPictures, Some(image)) = (want, item.feature_file_id) {
                    record.picture("feature_image", image);
                    record.pictures.iter_mut().rev().take(1).for_each(|one| one.public = on);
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
mod public_tests;
#[cfg(test)]
mod tests;
