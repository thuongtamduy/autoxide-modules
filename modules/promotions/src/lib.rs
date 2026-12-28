//! Module `promotions`: promotions with dates and conditions, discount codes, and the discounts of carts and orders. API only; the admin screens and the
//! website call it.
//!
//! A module crate shows two things to the outside: `pub mod api` (what other modules may use) and `pub fn module()`
//! (for the server). Everything else stays private.
//!
//! Đọc theo thứ tự: `entity.rs` (bảng) → `engine/` (phép tính, hàm thuần) → `offers/` (nạp dữ liệu cho phép tính, cắm vào `orders`) → `uses.rs` (sổ lượt dùng) → `programs/` (soạn, kiểm
//! luật, bật tắt) → `codes.rs`, `batches.rs` (mã) → `law/` (gói luật).

pub mod api;
mod batches;
mod codes;
mod config;
mod engine;
mod entity;
mod errors;
mod events;
mod files;
mod find;
mod guard;
mod http;
mod jobs;
mod law;
mod migration;
mod moderation;
mod notice;
mod offers;
mod people;
mod permissions;
mod programs;
mod provided;
mod reading;
mod relocation;
mod restricted;
mod service;
mod settings;
mod sums;
mod text;
mod tools;
mod uses;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{Job as _, JobRegistration};
use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use autoxide_kernel::privacy::{
    DataCategory, Keep, PersonalData, RetentionPolicy, SubjectData, USER_DELETED,
};
use autoxide_kernel::unstable::content::ContentSource;
use orders::api::{Discounts, Orders};

use crate::batches::{Generator, MakeCodes};
use crate::config::Config;
use crate::guard::Guesses;
use crate::jobs::{CatchUp, Moved, OrderChanged, Reconcile, StartDay};
use crate::moderation::Declared;
use crate::offers::plug::Plug;
use crate::people::{Customers, MatchBuyers, Matcher, People};
use crate::service::PromotionService;

/// The `promotions` module, for a server to register: `Autoxide::new().module(promotions::module)`. Register it AFTER `content`, `catalog`, `customers`
/// and `orders`.
pub fn module() -> impl Module {
    PromotionsModule::default()
}

#[derive(Default)]
struct PromotionsModule {
    /// Đọc ở `configure`, dùng ở `start`.
    config: Config,
    #[cfg(test)]
    opened: Arc<tests::Opened>,
}

/// Trang mô tả mã lỗi của module (`ERRORS.md`, mỗi mã một anchor): `type` của lỗi `promotions.…` trỏ tới đây.
const ERROR_DOCS: &str =
    "https://github.com/thuongtamduy/autoxide-modules/blob/main/modules/promotions/ERRORS.md";

// Hợp đồng module: `manifest` khai mọi thứ biết trước khi server chạy (kernel có thể gọi nhiều lần, nên phải rẻ);
// `start` dựng service và đăng ký thứ cần nó.
impl Module for PromotionsModule {
    fn manifest(&self) -> Manifest {
        let manifest = Manifest::new(
            "promotions",
            "Promotions: discounts with dates and conditions, discount codes, buy-X-get-Y, quantity prices, cheaper delivery, within the limits of the law.",
        )
        .depends_on(["content", "catalog", "customers", "orders"])
        .migrations(migration::all)
        .relocation(relocation::relocation())
        .provides::<dyn api::Promotions>()
        .provides::<dyn Discounts>()
        .optional::<dyn autoxide_notifications::api::Notifier>()
        .records(entity::records())
        .permissions(permissions::all())
        .events(events::all())
        .schedules(jobs::schedules())
        .after_missed_events(jobs::CATCH_UP)
        .retention(retention())
        .translation("vi", include_str!("../locales/vi.json"))
        .error_docs(ERROR_DOCS)
        .unstable(|unstable| {
            unstable.content(moderation::KINDS.iter().copied(), moderation::FIELDS.iter().copied())
        });
        files::declare(manifest)
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Config::read(reader)?;
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        // Gói luật hỏng thì server không khởi động: thà vậy còn hơn bán quá hạn mức.
        law::pack()?;
        let service = Arc::new(PromotionService {
            catalog: context.require::<dyn catalog::api::Catalog>()?,
            content: context.require::<dyn content::api::Content>()?,
            customers: context.require::<dyn customers::api::Customers>()?,
            orders: context.require::<dyn Orders>()?,
            inventory: context.later::<dyn inventory::api::Inventory>(),
            outbox: context.kernel()?,
            jobs: context.kernel()?,
            guesses: Guesses::new()?,
            config: self.config,
        });
        #[cfg(test)]
        self.opened.set(&service);
        context.provide::<dyn Discounts>(Arc::new(Plug(service.clone())))?;
        let changed = Arc::new(OrderChanged(service.clone()));
        for event in jobs::ORDER_EVENTS {
            // Cả khi gói của khách đang chỉ đọc: event bị bỏ qua thì không giao lại.
            let heard = Subscription::new(event, changed.clone());
            context.subscribe(heard.allowed_while_read_only())?;
        }
        let moved = Subscription::new(relocation::FINISHED, Arc::new(Moved(service.clone())));
        context.subscribe(moved.allowed_while_read_only())?;
        context.job(JobRegistration::new(MakeCodes::KIND, Arc::new(Generator(service.clone()))))?;
        context.job(JobRegistration::new(jobs::RECONCILE, Arc::new(Reconcile(service.clone()))))?;
        context.job(JobRegistration::new(jobs::CATCH_UP, Arc::new(CatchUp(service.clone()))))?;
        context.job(JobRegistration::new(MatchBuyers::KIND, Arc::new(Matcher(service.clone()))))?;
        let notices = notice::start(context)?;
        let start_day = StartDay { service: service.clone(), notices };
        context.job(JobRegistration::new(jobs::START_DAY, Arc::new(start_day)))?;
        find::start(context)?;
        files::start(context, &service)?;
        context.contribute::<dyn PersonalData>(Arc::new(People))?;
        context.contribute::<dyn SubjectData>(Arc::new(People))?;
        context.subscribe(Subscription::new(USER_DELETED, Arc::new(People)))?;
        let customers = Arc::new(Customers(service.clone()));
        for event in [people::CUSTOMER_MERGED, people::CUSTOMER_DELETED] {
            let heard = Subscription::new(event, customers.clone());
            context.subscribe(heard.allowed_while_read_only())?;
        }
        context.routes(http::routes(&service))?;
        context.tools(tools::all(&service))?;
        context.contribute::<dyn ContentSource>(Arc::new(Declared))?;
        context.provide::<dyn api::Promotions>(Arc::new(provided::Provided))
    }

    // Module bị tắt vẫn phải xuất, xoá dữ liệu cá nhân nó đang giữ.
    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        context.personal_data(Arc::new(People))?;
        context.subject_data(Arc::new(People))?;
        context.on_user_deleted(Arc::new(People))
    }
}

/// Giữ gì, tới bao giờ (`docs/DECISIONS.md`, mục Module `promotions`).
fn retention() -> [RetentionPolicy; 3] {
    [
        RetentionPolicy::new(
            "promotions.uses",
            "Which customer or account used which promotion in which order, ids only: to keep the limit per buyer. The ids are removed when the person asks for it or \
             the account or customer is deleted; the numbers stay.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        ),
        RetentionPolicy::new(
            "promotions.makers",
            "The account that drafted a promotion or added codes: kept with it until that account is deleted.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        ),
        RetentionPolicy::new(
            "promotions.attempts",
            "How many wrong discount codes an account or a network address typed, as a keyed hash: deleted within a day after the counted hour.",
            DataCategory::Security,
            Keep::Days(2),
        ),
    ]
}
