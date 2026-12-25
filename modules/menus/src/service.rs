//! Service: MỌI luật nằm ở đây. Handler REST và tool MCP chỉ lấy dữ liệu vào, kiểm permission, gọi một hàm, nên hai
//! đường cho cùng kết quả.
//!
//! **Khoá menu:** mọi lệnh sửa mục của một menu mở transaction ghi rồi việc ĐẦU TIÊN là `UPDATE menus_menu SET
//! updated_at = now WHERE id = … [AND updated_at = <If-Match>]` ([`lock_menu`]). Câu đó (1) kiểm phiên bản như mọi
//! `If-Match` khác, và (2) trên PostgreSQL giữ khoá dòng tới hết transaction, nên hai lệnh cùng menu chạy nối tiếp:
//! kiểm "tối đa 200 mục", "tối đa 4 cấp", đánh số thứ tự không bao giờ chạy trên dữ liệu đã cũ. SQLite thì transaction
//! ghi đã giữ cả database. Hệ quả: `updated_at` của menu là phiên bản của CẢ menu (menu + mọi mục).

use std::sync::Arc;

use autoxide_files::api::Files;
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use catalog::api::{Catalog, PageRef};
use content::api::{Content, PublicImage};
use uuid::Uuid;

use crate::appearance::{Badge, LookInput, Patch, check_look};
use crate::catalog_pages::CatalogTargetBody;
use crate::config::{LocaleResolver, canonical_locale};
pub(crate) use crate::entity::{Item, Menu};
use crate::events;
use crate::features::Feature;
use crate::find::search_text;
use crate::permissions::{MENUS_DELETE, MENUS_READ, MENUS_WRITE};
use crate::pictures::Pictures;
use crate::public_cache::PublicCache;
use crate::rows::{
    count_items, find_item, find_item_latest, load_rows, lock_menu, nest, row, save_places,
    snapshot,
};
use crate::rules::{
    Given, Target, check_auto_children, check_item_label, check_label, check_locale,
    check_location, check_name, check_target, children_unsupported, item_not_found, layout_problem,
    menu_exists, menu_not_found, refusal,
};
use crate::scope;
use crate::tree::{self, LayoutNode, Place, Tree};

/// Menu mới, chưa kiểm.
#[derive(Debug, Clone)]
pub(crate) struct NewMenu {
    pub name: String,
    pub location: String,
    pub locale: String,
    /// Nút tổ chức (website) của menu; `None`: nút duy nhất người tạo được ghi (gốc khi có quyền cả khách). M9.
    pub org_id: Option<Uuid>,
}

/// Thay đổi một menu: trường `None` giữ nguyên. Ngôn ngữ không đổi được (đổi ngôn ngữ là một menu khác).
#[derive(Debug, Clone, Default)]
pub(crate) struct MenuChanges {
    pub name: Option<String>,
    pub location: Option<String>,
}

/// Mục mới, chưa kiểm. Tối đa một trong `url`, `entry_id`, `term_id`, `catalog`; không có gì là mục nhóm (tiêu đề).
#[derive(Debug, Clone)]
pub(crate) struct NewItem {
    pub parent_id: Option<Uuid>,
    /// Chỉ số trong các mục cùng cha (từ 0); không gửi hay quá lớn: cuối.
    pub position: Option<u32>,
    pub label: String,
    pub url: Option<String>,
    pub entry_id: Option<Uuid>,
    pub term_id: Option<Uuid>,
    /// Trang của module `catalog`.
    pub catalog: Option<CatalogTargetBody>,
    /// Số chuyên mục con tự liệt kê (1–50); chỉ cho mục trỏ tới chuyên mục.
    pub auto_children: Option<u32>,
    pub look: LookInput,
}

/// Đổi nhãn / đích của một mục. Gửi `url`, `entry_id`, `term_id` hay `catalog` là thay đích (gửi hai đích là lỗi).
#[derive(Debug, Clone, Default)]
pub(crate) struct ItemChanges {
    pub label: Option<String>,
    pub url: Option<String>,
    pub entry_id: Option<Uuid>,
    pub term_id: Option<Uuid>,
    pub catalog: Option<CatalogTargetBody>,
    /// Đổi `auto_children`: 1–50 là đặt, 0 là tắt; không gửi là giữ (nhưng đổi đích thì tự tắt).
    pub auto_children: Option<u32>,
    /// Đổi thành mục nhóm: bỏ đích cũ.
    pub heading: bool,
    pub look: LookInput,
}

/// Chỗ đến của một mục được chuyển: cha (`None` = gốc) và chỉ số giữa các mục cùng cha (`None` = cuối).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ItemMove {
    pub parent_id: Option<Uuid>,
    pub position: Option<u32>,
}

/// Một mục kèm các mục con, theo thứ tự.
#[derive(Debug, Clone)]
pub(crate) struct Node {
    pub item: Item,
    pub children: Vec<Node>,
}

/// Một menu kèm cây mục.
#[derive(Debug, Clone)]
pub(crate) struct MenuView {
    pub menu: Menu,
    pub items: Vec<Node>,
}

/// Menu công khai, đã lọc: chỉ mục còn hợp lệ.
#[derive(Debug, Clone)]
pub(crate) struct PublicMenu {
    pub location: String,
    pub locale: String,
    pub items: Vec<PublicNode>,
    /// Lúc sớm nhất một badge bắt đầu hay hết hạn: từ lúc đó câu trả lời này sai, không cache nào được giữ qua nó.
    pub changes_at: Option<Timestamp>,
}

#[derive(Debug, Clone)]
pub(crate) struct PublicNode {
    pub label: String,
    /// Địa chỉ của mục `url`, hay đường dẫn đã ghép của bài / chuyên mục / thẻ; `None` với mục nhóm.
    pub href: Option<String>,
    pub entry_id: Option<Uuid>,
    /// Chuyên mục / thẻ mục trỏ tới (đang hiện ở ngôn ngữ của menu).
    pub term_id: Option<Uuid>,
    /// Trang của `catalog` mục trỏ tới (website đang hiện nó).
    pub catalog: Option<PageRef>,
    pub icon: Option<String>,
    pub highlight: Option<String>,
    /// Chỉ có khi badge đang trong hạn lúc đọc.
    pub badge: Option<Badge>,
    /// Ô nổi bật, chỉ khi còn qua kiểm lúc đọc.
    pub feature: Option<Feature>,
    /// Ảnh ô nổi bật kèm các cỡ; `None` khi không có ảnh hay file không công khai.
    pub feature_image: Option<PublicImage>,
    pub children: Vec<PublicNode>,
}

// Service không giữ database: database thuộc khách của từng lần gọi.
// `pub(super)`: các phần của service ở file khác (`targets.rs`, `public.rs`) dùng chung các trường này.
pub(crate) struct MenuService {
    pub(super) outbox: Outbox,
    pub(super) content: Arc<dyn Content>,
    pub(super) locales: LocaleResolver,
    pub(super) cache: Arc<PublicCache>,
    /// Module `catalog` (có thể vắng mặt).
    pub(super) catalog: Option<Arc<dyn Catalog>>,
    /// Module `files` của core (có thể vắng mặt: khi đó không có địa chỉ ảnh).
    pub(super) files: Option<Arc<dyn Files>>,
    /// Giữ ảnh ô nổi bật cho menu.
    pictures: Pictures,
}

impl MenuService {
    pub(crate) fn new(
        outbox: Outbox,
        content: Arc<dyn Content>,
        locales: LocaleResolver,
        cache: PublicCache,
    ) -> Self {
        MenuService {
            outbox,
            content,
            locales,
            cache: Arc::new(cache),
            catalog: None,
            files: None,
            pictures: Pictures::default(),
        }
    }

    /// Cho mục trỏ tới trang của `catalog`.
    pub(crate) fn with_catalog(mut self, catalog: Option<Arc<dyn Catalog>>) -> Self {
        self.catalog = catalog;
        self
    }

    /// Bộ nhớ đệm menu công khai, để xoá khi thứ được trỏ tới đổi (`forget.rs`).
    pub(crate) fn cache(&self) -> Arc<PublicCache> {
        self.cache.clone()
    }

    /// Lấy địa chỉ ảnh công khai từ `files`.
    pub(crate) fn with_files(mut self, files: Option<Arc<dyn Files>>) -> Self {
        self.files = files;
        self
    }

    pub(crate) fn with_pictures(mut self, pictures: Pictures) -> Self {
        self.pictures = pictures;
        self
    }

    /// Tạo menu rỗng. Đã có menu cùng vị trí và ngôn ngữ: `menus.menu_exists`.
    pub(crate) async fn create_menu(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewMenu,
    ) -> Result<Menu, Error> {
        let mut problems = Vec::new();
        let name = check_name(&input.name, &mut problems);
        let location = check_location(&input.location, &mut problems);
        // Chuẩn hoá hoa / thường trước khi kiểm: `en-us` và `en-US` là một menu.
        let locale = check_locale(&canonical_locale(&input.locale), &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let locales = self.locales.for_tenant(tenant).await?;
        if !locales.allows(&locale) {
            return Err(locales.not_allowed(&locale));
        }
        let org = match input.org_id {
            Some(org) => org,
            None => {
                principal.default_unit(&tenant.db().read_latest(), &MENUS_WRITE).await?.as_uuid()
            }
        };
        let now = Timestamp::now();
        let menu = Menu {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            search_text: search_text(&name),
            name,
            location,
            locale,
            created_at: now,
            updated_at: now,
        };
        let transaction = tenant.db().begin_write().await?;
        // `menus.write` ở nút của menu (nút đang khoá → `org_frozen`).
        principal.require_write_at(&transaction, &MENUS_WRITE, scope::target(org)).await?;
        // Unique index quyết, không phải một câu đọc trước khi ghi: hai request cùng lúc không thể cùng qua.
        transaction.insert(menu.clone()).exec().await.map_err(|error| menu_exists(error, &menu))?;
        let event = events::MenuCreated(Change::created(snapshot(&menu, 0)));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), events::subject(menu.id), &event)
            .await?;
        transaction.commit().await?;
        // Menu của khách đã đổi: bỏ bản công khai đang giữ (sau commit, để người đọc kế tiếp thấy dữ liệu mới).
        self.cache.invalidate(tenant.id());
        tracing::info!(menu_id = %menu.id, location = %menu.location, "menu created");
        Ok(menu)
    }

    /// Một trang danh sách menu, mới nhất trước trừ khi request nói khác.
    /// Chỉ menu trong phạm vi `menus.read` của người gọi (index `(tenant_id, org_id, id)`).
    pub(crate) async fn list_menus(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Menu>, Error> {
        let no_owner: Option<autoxide_kernel::db::Col<Menu, Uuid>> = None;
        let scope = principal.scope(&MENUS_READ, Menu::ORG_ID, no_owner)?;
        // `read()` trả một handle tạm; giữ nó trong biến để `find` (mượn handle) sống đủ lâu — luật mượn của Rust.
        let read = tenant.db().read();
        read.find::<Menu>().filter(scope).page(Menu::ID, page).await
    }

    /// Menu `id` kèm cây mục. Không có (hay của khách khác): `menus.menu_not_found`.
    pub(crate) async fn get_menu(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<MenuView, Error> {
        // Dữ liệu dẫn tới ghi (`ETag` cho `If-Match`): đọc bản mới nhất, không đọc bản sao có thể trễ.
        let read = tenant.db().read_latest();
        let menu = read
            .find::<Menu>()
            .filter(Menu::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| menu_not_found(id))?;
        // Ngoài phạm vi `menus.read`: như không có.
        scope::read(principal, &read, &MENUS_READ, &menu).await?;
        let items =
            read.find::<Item>().filter(Item::MENU_ID.eq(id)).order_asc(Item::ID).all().await?;
        Ok(MenuView { menu, items: nest(items) })
    }

    /// Đổi tên / vị trí của menu. `expected`: phiên bản đọc được (`If-Match`).
    pub(crate) async fn update_menu(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: MenuChanges,
        expected: Option<Timestamp>,
    ) -> Result<Menu, Error> {
        let mut problems = Vec::new();
        let name = changes.name.as_deref().map(|name| check_name(name, &mut problems));
        let location =
            changes.location.as_deref().map(|location| check_location(location, &mut problems));
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = tenant.db().begin_write().await?;
        let before = scope::writable(&transaction, principal, &MENUS_WRITE, id).await?;
        let mut update = transaction
            .update::<Menu>()
            .set(Menu::UPDATED_AT, Timestamp::now())
            .filter(Menu::ID.eq(id));
        if let Some(name) = name {
            update = update.set(Menu::SEARCH_TEXT, search_text(&name)).set(Menu::NAME, name);
        }
        if let Some(location) = &location {
            update = update.set(Menu::LOCATION, location.clone());
        }
        if let Some(expected) = expected {
            // Kiểm phiên bản ngay trong câu `UPDATE`: người khác vừa sửa thì 0 dòng.
            update = update.filter(Menu::UPDATED_AT.eq(expected));
        }
        let changed = update.returning().await.map_err(|error| {
            let attempted = Menu {
                location: location.clone().unwrap_or_else(|| before.location.clone()),
                ..before.clone()
            };
            menu_exists(error, &attempted)
        })?;
        let Some(after) = changed.into_iter().next() else {
            return Err(version::changed());
        };
        let count = count_items(&transaction, id).await?;
        self.record_updated(&transaction, tenant, principal, &before, &after, (count, count))
            .await?;
        transaction.commit().await?;
        // Menu của khách đã đổi: bỏ bản công khai đang giữ (sau commit, để người đọc kế tiếp thấy dữ liệu mới).
        self.cache.invalidate(tenant.id());
        self.pictures.settle(tenant, principal, id).await;
        Ok(after)
    }

    /// Xoá menu và mọi mục của nó.
    pub(crate) async fn delete_menu(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        scope::writable(&transaction, principal, &MENUS_DELETE, id).await?;
        let menu = lock_menu(&transaction, id, expected).await?;
        let count = count_items(&transaction, id).await?;
        transaction.delete::<Item>().filter(Item::MENU_ID.eq(id)).exec().await?;
        transaction.delete::<Menu>().filter(Menu::ID.eq(id)).exec().await?;
        let event = events::MenuDeleted(Change::deleted(snapshot(&menu, count)));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), events::subject(id), &event)
            .await?;
        transaction.commit().await?;
        // Menu của khách đã đổi: bỏ bản công khai đang giữ (sau commit, để người đọc kế tiếp thấy dữ liệu mới).
        self.cache.invalidate(tenant.id());
        self.pictures.settle(tenant, principal, id).await;
        Ok(())
    }

    /// Thêm một mục. Trả mục và phiên bản mới của menu.
    pub(crate) async fn create_item(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        menu_id: Uuid,
        input: NewItem,
        expected: Option<Timestamp>,
    ) -> Result<(Item, Timestamp), Error> {
        let mut problems = Vec::new();
        let given = Given {
            url: input.url.as_deref(),
            entry_id: input.entry_id,
            term_id: input.term_id,
            catalog: input.catalog.as_ref(),
        };
        let to_object = given.is_object();
        let target = check_target(given, false, &mut problems);
        let label = check_item_label(&input.label, to_object, &mut problems);
        let auto_children = check_auto_children(input.auto_children, &mut problems);
        let look = check_look(&input.look, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let target = target.unwrap_or_default();
        let badge = look.badge.into_new();
        let feature = look.feature.into_new();
        // Quyền ở nút của menu trước khi hỏi `content` về đích; lệnh ghi kiểm lại trong transaction.
        let menu = self.menu_for_write(tenant, principal, menu_id).await?;
        self.check_entry_exists(tenant, &menu, &target).await?;
        self.check_catalog(tenant, principal, &menu, target.catalog).await?;
        if let Some(term_id) = target.term_id {
            let term = self.check_term(tenant, &menu, term_id).await?;
            if auto_children.is_some() && term.kind != "category" {
                return Err(children_unsupported());
            }
        } else if auto_children.is_some() {
            return Err(children_unsupported());
        }

        let transaction = tenant.db().begin_write().await?;
        scope::writable(&transaction, principal, &MENUS_WRITE, menu_id).await?;
        let menu = lock_menu(&transaction, menu_id, expected).await?;
        let rows = load_rows(&transaction, menu_id).await?;
        let mut tree = Tree::from_rows(rows.iter().map(row).collect());
        let before = tree.places();
        let id = Uuid::now_v7();
        let index = input.position.map(|position| usize::try_from(position).unwrap_or(usize::MAX));
        tree.add(id, input.parent_id, index).map_err(refusal)?;
        let places = tree.places();
        let place = places.get(&id).copied().unwrap_or(Place { parent: None, position: 0 });
        let item = Item {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            menu_id,
            parent_id: place.parent,
            position: place.position,
            label,
            url: target.url,
            entry_id: target.entry_id,
            term_id: target.term_id,
            catalog_kind: target.catalog.map(|page| page.kind.as_str().to_owned()),
            catalog_id: target.catalog.map(|page| page.id),
            auto_children,
            icon: look.icon.into_new(),
            highlight: look.highlight.into_new(),
            badge_text: badge.as_ref().map(|badge| badge.text.clone()),
            badge_tone: badge.as_ref().map(|badge| badge.tone.clone()),
            badge_from: badge.as_ref().and_then(|badge| badge.from),
            badge_until: badge.as_ref().and_then(|badge| badge.until),
            feature_title: feature.as_ref().map(|feature| feature.title.clone()),
            feature_summary: feature.as_ref().and_then(|feature| feature.summary.clone()),
            feature_url: feature.as_ref().and_then(|feature| feature.url.clone()),
            feature_file_id: feature.as_ref().and_then(|feature| feature.image_file_id),
            created_at: Timestamp::now(),
        };
        transaction.insert(item.clone()).exec().await?;
        save_places(&transaction, &before, &places).await?;
        let count = places.len() as i64;
        self.record_updated(&transaction, tenant, principal, &menu, &menu, (count - 1, count))
            .await?;
        transaction.commit().await?;
        // Menu của khách đã đổi: bỏ bản công khai đang giữ (sau commit, để người đọc kế tiếp thấy dữ liệu mới).
        self.cache.invalidate(tenant.id());
        self.pictures.settle(tenant, principal, menu_id).await;
        Ok((item, menu.updated_at))
    }

    /// Đổi nhãn / đích của một mục. Không gửi gì để đổi thì chỉ trả mục như đang có.
    pub(crate) async fn update_item(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        menu_id: Uuid,
        item_id: Uuid,
        changes: ItemChanges,
        expected: Option<Timestamp>,
    ) -> Result<(Item, Timestamp), Error> {
        let mut problems = Vec::new();
        let given = Given {
            url: changes.url.as_deref(),
            entry_id: changes.entry_id,
            term_id: changes.term_id,
            catalog: changes.catalog.as_ref(),
        };
        let target = check_target(given, changes.heading, &mut problems);
        // `None`: giữ; `Some(None)`: tắt; `Some(Some(n))`: đặt n.
        let auto_patch = changes.auto_children.map(|n| check_auto_children(Some(n), &mut problems));
        // Nhãn rỗng chỉ hợp lệ khi mục (sau khi sửa) trỏ tới bài. Không đổi đích thì phải biết đích cũ: để sau khi đọc mục.
        let empty_label = changes.label.as_deref().is_some_and(|label| label.trim().is_empty());
        let defer_empty = empty_label && target.is_none();
        let label = changes.label.as_deref().map(|label| {
            let to_object = target.as_ref().is_some_and(Target::is_object);
            if defer_empty {
                String::new()
            } else {
                check_item_label(label, to_object, &mut problems)
            }
        });
        let look = check_look(&changes.look, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // Quyền ở nút của menu trước khi hỏi `content` về đích; lệnh ghi kiểm lại trong transaction.
        let checked_menu = self.menu_for_write(tenant, principal, menu_id).await?;
        if let Some(target) = &target {
            self.check_entry_exists(tenant, &checked_menu, target).await?;
            self.check_catalog(tenant, principal, &checked_menu, target.catalog).await?;
        }
        // Mục trỏ tới term nào sau khi sửa, và term đó (đã kiểm) có phải chuyên mục không: để chặn `auto_children`
        // trên mục không có mục con. Không đổi đích mà đặt `auto_children` thì phải đọc đích hiện có.
        let mut seen_term = None;
        let after_term = match &target {
            Some(target) => target.term_id,
            None if matches!(auto_patch, Some(Some(_))) => {
                let current = find_item_latest(tenant, menu_id, item_id).await?;
                seen_term = Some(current.term_id);
                current.term_id
            }
            None => None,
        };
        if let Some(term_id) = after_term {
            let term = self.check_term(tenant, &checked_menu, term_id).await?;
            if matches!(auto_patch, Some(Some(_))) && term.kind != "category" {
                return Err(children_unsupported());
            }
        } else if matches!(auto_patch, Some(Some(_))) {
            return Err(children_unsupported());
        }
        let transaction = tenant.db().begin_write().await?;
        scope::writable(&transaction, principal, &MENUS_WRITE, menu_id).await?;
        let menu = lock_menu(&transaction, menu_id, expected).await?;
        let mut item = find_item(&transaction, menu_id, item_id).await?;
        // Mục đã đổi đích giữa lúc kiểm và lúc ghi: kiểm đã cũ, báo như phiên bản đổi.
        if seen_term.is_some_and(|seen| seen != item.term_id) {
            return Err(version::changed());
        }
        // Đích và nhãn hiệu lực SAU khi sửa: nhãn rỗng chỉ hợp lệ với mục bài (kể cả khi đổi đích mà không gửi nhãn).
        let to_object = target.as_ref().map_or(item.points_to_object(), Target::is_object);
        let empty_after =
            changes.label.as_deref().map_or(item.label.is_empty(), |l| l.trim().is_empty());
        if (defer_empty || empty_after) && !to_object {
            let mut problems = Vec::new();
            check_label("", &mut problems);
            return Err(Error::validation(problems));
        }
        if label.is_some() || target.is_some() || auto_patch.is_some() || !look.is_unchanged() {
            let mut update = transaction.update::<Item>().filter(Item::ID.eq(item_id));
            // Ghi phần "cách vẽ": chỉ cột nào có đổi.
            match look.icon {
                Patch::Keep => {}
                Patch::Clear => update = update.set(Item::ICON, None::<String>),
                Patch::Set(icon) => update = update.set(Item::ICON, Some(icon)),
            }
            match look.highlight {
                Patch::Keep => {}
                Patch::Clear => update = update.set(Item::HIGHLIGHT, None::<String>),
                Patch::Set(highlight) => update = update.set(Item::HIGHLIGHT, Some(highlight)),
            }
            match look.badge {
                Patch::Keep => {}
                Patch::Clear => {
                    update = update
                        .set(Item::BADGE_TEXT, None::<String>)
                        .set(Item::BADGE_TONE, None::<String>)
                        .set(Item::BADGE_FROM, None::<Timestamp>)
                        .set(Item::BADGE_UNTIL, None::<Timestamp>);
                }
                Patch::Set(badge) => {
                    update = update
                        .set(Item::BADGE_TEXT, Some(badge.text))
                        .set(Item::BADGE_TONE, Some(badge.tone))
                        .set(Item::BADGE_FROM, badge.from)
                        .set(Item::BADGE_UNTIL, badge.until);
                }
            }
            match look.feature {
                Patch::Keep => {}
                Patch::Clear => {
                    update = update
                        .set(Item::FEATURE_TITLE, None::<String>)
                        .set(Item::FEATURE_SUMMARY, None::<String>)
                        .set(Item::FEATURE_URL, None::<String>)
                        .set(Item::FEATURE_FILE_ID, None::<Uuid>);
                }
                Patch::Set(feature) => {
                    update = update
                        .set(Item::FEATURE_TITLE, Some(feature.title))
                        .set(Item::FEATURE_SUMMARY, feature.summary)
                        .set(Item::FEATURE_URL, feature.url)
                        .set(Item::FEATURE_FILE_ID, feature.image_file_id);
                }
            }
            if let Some(label) = label {
                update = update.set(Item::LABEL, label);
            }
            // Đổi đích: đặt mọi cột đích, để đích mới thay hẳn đích cũ.
            // Đổi đích thì `auto_children` cũ không còn nghĩa: tắt, trừ khi gửi giá trị mới cùng lúc.
            let auto_after = match (&target, auto_patch) {
                (_, Some(set)) => Some(set),
                // Gửi lại đúng term đang có (form quản trị hay gửi cả bộ trường) thì giữ `auto_children`.
                (Some(t), None) if t.term_id.is_some() && t.term_id == item.term_id => None,
                (Some(_), None) => Some(None),
                (None, None) => None,
            };
            if let Some(target) = target {
                update = update
                    .set(Item::URL, target.url)
                    .set(Item::ENTRY_ID, target.entry_id)
                    .set(Item::TERM_ID, target.term_id)
                    .set(
                        Item::CATALOG_KIND,
                        target.catalog.map(|page| page.kind.as_str().to_owned()),
                    )
                    .set(Item::CATALOG_ID, target.catalog.map(|page| page.id));
            }
            if let Some(auto) = auto_after {
                update = update.set(Item::AUTO_CHILDREN, auto);
            }
            item = update
                .returning()
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| item_not_found(item_id))?;
        }
        let count = count_items(&transaction, menu_id).await?;
        self.record_updated(&transaction, tenant, principal, &menu, &menu, (count, count)).await?;
        transaction.commit().await?;
        // Menu của khách đã đổi: bỏ bản công khai đang giữ (sau commit, để người đọc kế tiếp thấy dữ liệu mới).
        self.cache.invalidate(tenant.id());
        self.pictures.settle(tenant, principal, menu_id).await;
        Ok((item, menu.updated_at))
    }

    /// Chuyển mục (cùng cây con của nó) tới `parent`, ở vị trí `position`. Trả cả menu sau khi chuyển.
    pub(crate) async fn move_item(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        menu_id: Uuid,
        item_id: Uuid,
        to: ItemMove,
        expected: Option<Timestamp>,
    ) -> Result<MenuView, Error> {
        let (parent, position) = (to.parent_id, to.position);
        let index = position.map(|position| usize::try_from(position).unwrap_or(usize::MAX));
        self.change_layout(tenant, principal, menu_id, expected, |tree| {
            if !tree.contains(item_id) {
                return Err(item_not_found(item_id));
            }
            tree.relocate(item_id, parent, index).map_err(refusal)?;
            Ok(Vec::new())
        })
        .await
    }

    /// Xoá một mục cùng các mục con. Trả cả menu sau khi xoá.
    pub(crate) async fn delete_item(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        menu_id: Uuid,
        item_id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<MenuView, Error> {
        self.change_layout(tenant, principal, menu_id, expected, |tree| {
            if !tree.contains(item_id) {
                return Err(item_not_found(item_id));
            }
            Ok(tree.remove(item_id))
        })
        .await
    }

    /// Sắp lại cả cây một lần: `layout` phải nhắc đúng mỗi mục của menu một lần.
    pub(crate) async fn reorder(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        menu_id: Uuid,
        layout: Vec<LayoutNode>,
        expected: Option<Timestamp>,
    ) -> Result<MenuView, Error> {
        self.change_layout(tenant, principal, menu_id, expected, |tree| {
            *tree = tree::from_layout(tree, &layout).map_err(layout_problem)?;
            Ok(Vec::new())
        })
        .await
    }

    /// Khung chung của lệnh đổi cách xếp (chuyển, xoá, sắp lại): khoá menu, đọc cây, để `change` sửa cây trong bộ nhớ
    /// (trả các id phải xoá), ghi phần đã đổi, ghi event.
    async fn change_layout(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        menu_id: Uuid,
        expected: Option<Timestamp>,
        change: impl FnOnce(&mut Tree) -> Result<Vec<Uuid>, Error>,
    ) -> Result<MenuView, Error> {
        let transaction = tenant.db().begin_write().await?;
        scope::writable(&transaction, principal, &MENUS_WRITE, menu_id).await?;
        let menu = lock_menu(&transaction, menu_id, expected).await?;
        let rows = load_rows(&transaction, menu_id).await?;
        let before_count = rows.len() as i64;
        let mut tree = Tree::from_rows(rows.iter().map(row).collect());
        let before = tree.places();
        let removed = change(&mut tree)?;
        if !removed.is_empty() {
            transaction.delete::<Item>().filter(Item::ID.is_in(removed)).exec().await?;
        }
        let places = tree.places();
        save_places(&transaction, &before, &places).await?;
        self.record_updated(
            &transaction,
            tenant,
            principal,
            &menu,
            &menu,
            (before_count, places.len() as i64),
        )
        .await?;
        let items = load_rows(&transaction, menu_id).await?;
        transaction.commit().await?;
        // Menu của khách đã đổi: bỏ bản công khai đang giữ (sau commit, để người đọc kế tiếp thấy dữ liệu mới).
        self.cache.invalidate(tenant.id());
        self.pictures.settle(tenant, principal, menu_id).await;
        Ok(MenuView { menu, items: nest(items) })
    }

    async fn record_updated(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        before: &Menu,
        menu: &Menu,
        (before_count, after_count): (i64, i64),
    ) -> Result<(), Error> {
        let event = events::MenuUpdated(Change::updated(
            snapshot(before, before_count),
            snapshot(menu, after_count),
        ));
        self.outbox
            .record(transaction, tenant, Actor::from(principal), events::subject(menu.id), &event)
            .await
    }
}
