//! Module `menus`: menu của website (header, footer…), mục dạng cây trỏ tới địa chỉ, bài viết / trang, hay hàng hoá. API only; trang
//! quản trị và website gọi nó.
//!
//! A module crate shows two things to the outside: `pub mod api` (what other modules may use) and `pub fn module()`
//! (for the server). Everything else stays private.

pub mod api;
mod appearance;
mod catalog_pages;
mod config;
mod entity;
mod events;
mod features;
mod find;
mod forget;
mod http;
mod link;
mod migration;
mod moderation;
mod permissions;
mod pictures;
mod public;
mod public_cache;
mod public_http;
mod rows;
mod rules;
mod scope;
mod service;
mod targets;
mod tools;
mod tools_items;
mod tree;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::find::FinderSource;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{Relocation, SettingGuard};
use autoxide_kernel::unstable::content::ContentSource;

use crate::config::{Config, LocaleResolver};
use crate::service::MenuService;

/// The `menus` module, for a server to register: `Autoxide::new().module(menus::module)`. Register it AFTER `content`.
pub fn module() -> impl Module {
    MenusModule { config: Config::default() }
}

struct MenusModule {
    /// Cấu hình chung của chương trình: đọc ở `configure`, dùng ở `start`.
    config: Config,
}

/// Trang mô tả mã lỗi của module (`ERRORS.md`, mỗi mã một anchor): `type` của lỗi `menus.…` trỏ tới đây.
const ERROR_DOCS: &str =
    "https://github.com/thuongtamduy/autoxide-modules/blob/main/modules/menus/ERRORS.md";

// Hợp đồng module: `manifest` khai mọi thứ biết trước khi server chạy (kernel có thể gọi nhiều lần, nên phải rẻ);
// `start` dựng service và đăng ký thứ cần nó (route, tool MCP, event).
impl Module for MenusModule {
    fn manifest(&self) -> Manifest {
        // Tên là tiền tố của mọi thứ module sở hữu: bảng (`menus_…`), route (`/api/v1/menus`), permission, event,
        // mã lỗi, tool MCP (`menus.…`).
        Manifest::new("menus", "Menus: website menus made of nested items.")
            // `content`: mục menu trỏ tới bài viết / trang qua `content::api::Content`, nên `content` phải khởi
            // động trước.
            .depends_on(["auth", "content"])
            // `catalog` "nếu có": mục trỏ tới sản phẩm, danh mục… Kernel khởi động nó trước, dù khai theo thứ tự nào.
            .optional::<dyn catalog::api::Catalog>()
            .migrations(migration::all)
            // Tách / gộp khách: menu theo website (nút) của nó, mục theo menu; ảnh ô nổi bật theo liên kết file (`pictures.rs`).
            // Menu ở nút trên ở lại (`docs/DECISIONS.md`). Module không có job nào.
            .relocation(Relocation::new().by_org(&["menus_menu"]).follow(
                "menus_item",
                "menu_id",
                "menus_menu",
            ))
            .records([RecordInfo::of::<entity::Menu>(), RecordInfo::of::<entity::Item>()])
            .tenant_settings(config::tenant_settings())
            .permissions(permissions::all())
            .events(events::all())
            .translation("vi", include_str!("../locales/vi.json"))
            .error_docs(ERROR_DOCS)
            .unstable(|unstable| {
                let (kinds, fields) = (moderation::KINDS, moderation::FIELDS);
                unstable.content(kinds.iter().copied(), fields.iter().copied())
            })
    }

    // `configure` chạy trước `start`: biến cấu hình sai thì khởi động báo nêu tên biến.
    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Config::read(reader)?;
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn FinderSource>(Arc::new(find::Menus))?;
        // Module khác chỉ thấy trait: lấy `dyn Content`, không biết gì về bảng của `content`.
        let content = context.require::<dyn content::api::Content>()?;
        // `context.kernel()?` trao một handle của kernel; kiểu service cần (`Outbox`) cho compiler biết handle nào.
        // Cài đặt theo khách do kernel công bố; thiếu (chương trình rút gọn) thì chỉ dùng cấu hình chung.
        let settings = context.require::<dyn autoxide_kernel::tenancy::TenantSettings>().ok();
        context.contribute::<dyn SettingGuard>(Arc::new(self.config.clone()))?;
        let locales = LocaleResolver::new(self.config.clone(), settings);
        let cache = public_cache::PublicCache::new(self.config.public_cache_seconds);
        // `files` dùng "nếu có": thiếu thì menu công khai không có địa chỉ ảnh.
        let files = context.require::<dyn autoxide_files::api::Files>().ok();
        let service = MenuService::new(context.kernel()?, content, locales, cache);
        let attachments = context.require::<dyn autoxide_files::api::Attachments>().ok();
        let pictures = pictures::Pictures::new(attachments);
        for event in pictures::watched_events() {
            // Cả khi khách chỉ đọc: event bị bỏ qua thì không giao lại.
            let settle = Subscription::new(event, Arc::new(pictures.clone()));
            context.subscribe(settle.allowed_while_read_only())?;
        }
        let catalog = context.optional::<dyn catalog::api::Catalog>()?;
        let of_catalog = if catalog.is_some() { catalog::api::PUBLIC_PAGE_EVENTS } else { &[] };
        let watched: BTreeSet<&'static str> =
            forget::WATCHED.iter().chain(of_catalog).copied().collect();
        let forget = Arc::new(forget::Forget(service.cache()));
        for event in watched {
            context
                .subscribe(Subscription::new(event, forget.clone()).allowed_while_read_only())?;
        }
        let service = service.with_files(files).with_pictures(pictures).with_catalog(catalog);
        let service = Arc::new(service);
        // `moderation` dùng "nếu có": không cài thì không ai đọc phần khai này.
        let declared = Arc::new(moderation::Declared(service.clone()));
        context.contribute::<dyn ContentSource>(declared)?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))
    }
}
// Dòng thử đo CI theo phạm vi; sẽ được đảo lại.
