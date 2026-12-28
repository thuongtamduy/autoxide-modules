//! Module `catalog`: products, variants, list prices, categories and brands. API only; the admin screens and the website
//! call it.
//!
//! A module crate shows two things to the outside: `pub mod api` (what other modules may use) and `pub fn module()`
//! (for the server). Everything else stays private.
//!
//! Phần thêm sau (`attributes`, `seo`, `price_plans`, `transfers`) tự khai và tự đăng ký trong file gốc cùng tên
//! (`declare`, `start`), nhận service của phần nền qua [`Core`]: các phần làm song song không cùng sửa file này.

mod addresses;
mod advice;
mod ai_label;
pub mod api;
mod attributes;
mod brands;
mod bundles;
mod categories;
mod categories_http;
mod closing;
mod codes;
mod collections;
mod config;
mod digital;
mod documents;
mod entity;
mod events;
mod images;
mod migration;
mod moderation;
mod options;
mod pages;
mod people;
mod permissions;
mod price_plans;
mod price_spans;
mod prices;
mod products;
mod products_check;
mod products_diff;
mod products_dto;
mod products_edit;
mod products_http;
mod products_new;
mod products_requests;
mod products_trash;
mod products_write;
mod public;
mod public_http;
mod public_list;
mod reader;
mod readiness;
mod related;
mod relocation;
mod restrictions;
mod rules;
mod scope;
mod search;
mod seo;
mod stock;
mod taxes;
mod text;
mod tools;
mod tools_manage;
mod transfers;
mod tree;
mod twin_id;
mod variants_facts;
mod variants_http;
mod variants_label;
mod variants_lookup;
mod variants_tools;
mod variants_warranty;
mod versions;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod variants_tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::db::trash::Trash;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, PersonalData, RetentionPolicy, USER_DELETED};
use autoxide_kernel::tenancy::{CrossTenant, TenantSettings};
use autoxide_kernel::unstable::content::{ContentChecker, ContentSource};
use autoxide_kernel::unstable::tenancy::RelocationCheck;

use crate::advice::AdviceService;
use crate::brands::BrandService;
use crate::categories::CategoryService;
use crate::config::{Shop, Shops};
use crate::images::ProductImages;
use crate::products::ProductService;
use crate::search::refresh::Refresher;

/// The `catalog` module, for a server to register: `Autoxide::new().module(catalog::module)`. Register it AFTER `content`.
pub fn module() -> impl Module {
    CatalogModule { shop: Shop::default() }
}

/// Service của phần nền, dựng một lần ở `start`, cho mọi phần dùng chung.
pub(crate) struct Core {
    pub(crate) shops: Shops,
    pub(crate) content: Arc<dyn content::api::Content>,
    pub(crate) images: ProductImages,
    pub(crate) categories: Arc<CategoryService>,
    pub(crate) brands: Arc<BrandService>,
    pub(crate) products: Arc<ProductService>,
    /// Tính lại khoá tìm và giá để sắp của nhiều sản phẩm (`search/refresh.rs`).
    pub(crate) refresher: Refresher,
}

struct CatalogModule {
    /// Cấu hình chung của chương trình: đọc ở `configure`, dùng ở `start`.
    shop: Shop,
}

/// Trang mô tả mã lỗi của module (`ERRORS.md`, mỗi mã một anchor): `type` của lỗi `catalog.…` trỏ tới đây.
const ERROR_DOCS: &str =
    "https://github.com/thuongtamduy/autoxide-modules/blob/main/modules/catalog/ERRORS.md";

/// Job dọn thùng rác (cũng là tên lịch, chạy hằng ngày).
const PURGE_TRASH: &str = "catalog.purge_trash";

const PURGE_TRASH_REASON: CrossTenant = CrossTenant::new(
    "catalog.purge_trash",
    "The trash purge (one job per database) finds the products of every tenant kept in the trash past the retention \
     period, then deletes each one for good in the tenant it belongs to.",
);

// Hợp đồng module: `manifest` khai mọi thứ biết trước khi server chạy (kernel có thể gọi nhiều lần, nên phải rẻ);
// `start` dựng service và đăng ký thứ cần nó.
impl Module for CatalogModule {
    fn manifest(&self) -> Manifest {
        let manifest = Manifest::new("catalog", "Catalog: products with variants and list prices, categories, brands.")
            // `content`: website theo `site` / tên miền tra qua `content::api::Content`.
            .depends_on(["auth", "content"])
            .migrations(migration::all)
            .relocation(relocation::relocation())
            .after_missed_events(relocation::CATCH_UP)
            // `menus` dùng "nếu có" (`optional`): kernel khởi động module này trước nó, dù khai theo thứ tự nào.
            .provides::<dyn api::Catalog>()
            // "Nếu có": báo hàng bị ngừng bán. Khai ở đây thì kernel khởi động `notifications` trước module này.
            .optional::<dyn autoxide_notifications::api::Notifier>()
            .records([
                RecordInfo::of::<entity::Category>(),
                RecordInfo::of::<entity::CategoryText>(),
                RecordInfo::of::<entity::Brand>(),
                RecordInfo::of::<entity::Product>(),
                RecordInfo::of::<entity::ProductText>(),
                RecordInfo::of::<entity::ProductTextLine>(),
                RecordInfo::of::<entity::Variant>(),
                RecordInfo::of::<entity::Price>(),
                RecordInfo::of::<entity::ProductCategory>(),
                RecordInfo::of::<entity::ProductImage>(),
                RecordInfo::of::<price_spans::PriceSpan>(),
            ])
            .tenant_settings(config::tenant_settings())
            .permissions(permissions::all())
            .events(events::all())
            .schedules([Trash::schedule(PURGE_TRASH)])
            .cross_tenant([PURGE_TRASH_REASON])
            .translation("vi", include_str!("../locales/vi.json"))
            .error_docs(ERROR_DOCS)
            .unstable(|unstable| {
                let (kinds, fields) = (moderation::KINDS, moderation::FIELDS);
                unstable.content(kinds.iter().copied(), fields.iter().copied())
            })
            .retention([RetentionPolicy::new(
                "catalog.trash",
                "The account that moved a product to the trash: kept with the product until it is restored or deleted for \
                 good (`AUTOXIDE_TRASH_RETENTION_DAYS`), or until that account is deleted.",
                DataCategory::Basic,
                Keep::UntilDeleted,
            )])
            .retention([RetentionPolicy::new(
                "catalog.creators",
                "The account that created a product: kept with the product, so that `catalog.write_own` and \
                 `catalog.delete_own` can tell whose draft it is, until the product or that account is deleted.",
                DataCategory::Basic,
                Keep::UntilDeleted,
            )]);
        let manifest = seo::declare(attributes::declare(manifest));
        let manifest = readiness::declare(documents::declare(rules::declare(manifest)));
        let manifest = digital::declare(related::declare(bundles::declare(manifest)));
        let manifest = search::declare(collections::declare(manifest));
        let manifest = versions::declare(restrictions::declare(manifest));
        stock::declare(transfers::declare(price_plans::declare(manifest)))
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.shop = config::read(reader)?;
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let content = context.require::<dyn content::api::Content>()?;
        // Cài đặt theo khách do kernel công bố; thiếu (chương trình rút gọn) thì chỉ dùng cấu hình chung.
        let settings = context.require::<dyn TenantSettings>().ok();
        let shops = Shops::new(self.shop.clone(), settings);
        // `moderation` dùng "nếu có": không cài thì không ai đọc phần khai này.
        let declared = Arc::new(moderation::Declared { shops: shops.clone() });
        context.contribute::<dyn ContentSource>(declared)?;
        // `files` dùng "nếu có": thiếu thì không đặt được ảnh, website không có địa chỉ ảnh.
        let images = ProductImages::new(
            context.require::<dyn autoxide_files::api::Files>().ok(),
            context.require::<dyn autoxide_files::api::Attachments>().ok(),
            Some(autoxide_files::api::RecordFiles::new(context)),
            Some(shops.clone()),
        );
        for job in closing::jobs(&images) {
            context.job(job)?;
        }
        for event in images::WATCHED {
            context.subscribe(Subscription::new(event, Arc::new(images.clone())))?;
        }
        let trash: Trash = context.kernel()?;
        let products =
            ProductService::new(context.kernel()?, shops.clone(), images.clone(), trash.clone());
        let refresher = Refresher::new(context.kernel()?);
        let core = Core {
            categories: Arc::new(CategoryService::new(
                context.kernel()?,
                context.kernel()?,
                shops.clone(),
                images.clone(),
            )),
            brands: Arc::new(BrandService::new(
                context.kernel()?,
                refresher.clone(),
                images.clone(),
            )),
            products: Arc::new(products),
            refresher,
            shops,
            content,
            images,
        };
        context.tools(tools::categories(&core.categories))?;
        context.tools(tools_manage::categories(&core.categories))?;
        context.routes(categories_http::category_routes(core.categories.clone()))?;
        context.tools(tools::brands(&core.brands))?;
        context.tools(tools_manage::brands(&core.brands))?;
        context.routes(categories_http::brand_routes(core.brands.clone()))?;
        context.job(trash.purge_job::<entity::Product>(
            PURGE_TRASH,
            PURGE_TRASH_REASON,
            core.products.clone(),
        ))?;
        context.tools(tools::products(&core.products))?;
        context.tools(tools_manage::products(&core.products))?;
        context.routes(products_http::routes(core.products.clone()))?;
        // Bộ quét có thể khởi động sau module này: chỉ hỏi được nó lúc đang phục vụ.
        let advice = Arc::new(AdviceService(context.later::<dyn ContentChecker>()));
        context.tools(vec![advice::tool(&advice)])?;
        context.routes(advice::routes(advice))?;
        let public = public::PublicService::new(
            core.shops.clone(),
            core.content.clone(),
            core.images.clone(),
        );
        let public = Arc::new(public);
        context.routes(public_http::routes(public.clone()))?;
        search::start(context, &core, public.clone())?;
        attributes::start(context, &core)?;
        seo::start(context, &core)?;
        rules::start(context, &core)?;
        documents::start(context, &core)?;
        readiness::start(context, &core)?;
        bundles::start(context, &core)?;
        related::start(context, &core)?;
        digital::start(context, &core)?;
        context.tools(variants_tools::all(&core.products))?;
        context.routes(variants_http::routes(core.products.clone()))?;
        collections::start(context, &core)?;
        price_plans::start(context, &core)?;
        stock::start(context)?;
        taxes::start(context, &core)?;
        transfers::start(context, &core)?;
        restrictions::start(context, &core)?;
        versions::start(context, &core)?;
        context.contribute::<dyn PersonalData>(Arc::new(people::People))?;
        context.subscribe(Subscription::new(USER_DELETED, Arc::new(people::People)))?;
        // Cả khi gói của khách đang chỉ đọc: event bị bỏ qua thì không giao lại, danh mục mồ côi nằm khuất mãi.
        let moved = Subscription::new(relocation::FINISHED, Arc::new(relocation::FixAfter));
        context.subscribe(moved.allowed_while_read_only())?;
        context.job(relocation::catch_up(core.refresher.clone()))?;
        context.contribute::<dyn RelocationCheck>(Arc::new(relocation::TwinsElsewhere))?;
        let reader = Arc::new(reader::Reader::new(core.shops, core.images, public));
        context.tools(vec![variants_lookup::tool(&reader)])?;
        context.routes(variants_lookup::routes(reader.clone()))?;
        context.provide::<dyn api::Catalog>(reader)
    }

    // Module bị tắt vẫn phải bỏ dấu người dùng đã xoá tài khoản, và vẫn xuất được dữ liệu về họ. Dữ liệu của nó vẫn được tách, gộp.
    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        context.relocation_check(Arc::new(relocation::TwinsElsewhere));
        context.personal_data(Arc::new(people::People))?;
        context.on_user_deleted(Arc::new(people::People))
    }
}
