//! Module `shipping`: ways to deliver and their fees, parcels and where they are, connections to carriers, cash collected on delivery. API only; the
//! admin screens and the website call it.
//!
//! A module crate shows two things to the outside: `pub mod api` (what other modules may use) and `pub fn module()`
//! (for the server). Everything else stays private.
//!
//! Đọc theo thứ tự: `entity.rs` (bảng) → `fees.rs` (tính phí, hàm thuần) → `rates.rs` (phí lúc đặt hàng) → `steps.rs` (máy trạng thái, hàm thuần) → `moves.rs` (kiện đi, đơn đi theo) →
//! `follow.rs` (đơn đi trước, kiện theo sau) → `bookings.rs`, `webhooks.rs`, `updates.rs` (hãng vận chuyển) → `cash.rs` (tiền thu hộ).

pub mod api;
mod bookings;
mod carriers;
mod cash;
mod entity;
mod errors;
mod events;
mod fees;
mod files;
mod find;
mod follow;
mod http;
mod jobs;
mod migration;
mod moderation;
mod moves;
mod notice;
mod own;
mod parcels;
mod people;
mod permissions;
mod problems;
mod provided;
mod rates;
mod relocation;
mod said;
mod senders;
mod service;
mod services;
mod steps;
mod tariffs;
mod text;
mod tools;
mod updates;
mod webhooks;
mod zones;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_address::api::AdministrativeUnits;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{Job as _, JobRegistration};
use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use autoxide_kernel::privacy::{
    DataCategory, Keep, PersonalData, RetentionPolicy, SensitiveReads, USER_DELETED,
};
use autoxide_kernel::public_url::PublicUrl;
use autoxide_kernel::secret::SecretKey;

use crate::follow::Follower;
use crate::jobs::{Import, Reconcile, StartDay, WorkUpdates};
use crate::people::People;
use crate::service::ShippingService;

/// The `shipping` module, for a server to register: `Autoxide::new().module(shipping::module)`. Register it AFTER `content`, `catalog` and `orders`, and
/// before the modules that connect carriers.
pub fn module() -> impl Module {
    ShippingModule
}

struct ShippingModule;

/// Trang mô tả mã lỗi của module (`ERRORS.md`, mỗi mã một anchor): `type` của lỗi `shipping.…` trỏ tới đây.
const ERROR_DOCS: &str =
    "https://github.com/thuongtamduy/autoxide-modules/blob/main/modules/shipping/ERRORS.md";

// Hợp đồng module: `manifest` khai mọi thứ biết trước khi server chạy (kernel có thể gọi nhiều lần, nên phải rẻ);
// `start` dựng service và đăng ký thứ cần nó.
impl Module for ShippingModule {
    fn manifest(&self) -> Manifest {
        let manifest = Manifest::new(
            "shipping",
            "Shipping: ways to deliver and their fees, parcels and where they are, carriers, cash collected on delivery.",
        )
        .depends_on(["address", "content", "catalog", "orders"])
        .migrations(migration::all)
        .relocation(relocation::relocation())
        .provides::<dyn api::Shipping>()
        .optional::<dyn autoxide_notifications::api::Notifier>()
        .records(entity::records())
        .permissions(permissions::all())
        .events(events::all())
        .schedules(jobs::schedules())
        .cross_tenant([webhooks::RECEIVE])
        .retention(retention())
        .translation("vi", include_str!("../locales/vi.json"))
        .error_docs(ERROR_DOCS)
        // Event của đơn bị lỡ lúc module tắt: so lại mọi kiện đang mở với đơn.
        .after_missed_events(jobs::START_DAY)
        .unstable(|unstable| unstable.content([], moderation::FIELDS.iter().copied()));
        files::declare(manifest)
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let orders = context.require::<dyn orders::api::Orders>()?;
        let service = Arc::new(ShippingService {
            catalog: context.require::<dyn catalog::api::Catalog>()?,
            content: context.require::<dyn content::api::Content>()?,
            orders: orders.clone(),
            addresses: context.require::<dyn AdministrativeUnits>()?,
            outbox: context.kernel()?,
            jobs: context.kernel()?,
            reads: (*context.require::<SensitiveReads>()?).clone(),
            secret: context.require::<SecretKey>()?,
            directory: context.kernel()?,
            public_url: (*context.require::<PublicUrl>()?).clone(),
            carriers: carriers::Carriers::default(),
            plans: context.kernel()?,
        });
        orders.plug_shipping(Arc::new(rates::Fees(Arc::downgrade(&service))))?;
        let reconcile = Arc::new(Reconcile(service.clone()));
        context.job(JobRegistration::new(jobs::RECONCILE, reconcile.clone()))?;
        context.job(JobRegistration::new(jobs::START_DAY, Arc::new(StartDay(service.clone()))))?;
        context.job(JobRegistration::new(WorkUpdates::KIND, Arc::new(Import(service.clone()))))?;
        // Cả khi gói của khách đang chỉ đọc: event bị bỏ qua thì không giao lại, và kiện vừa sang có thể đang dở một bước với đơn.
        let moved = Subscription::new(relocation::FINISHED, reconcile);
        context.subscribe(moved.allowed_while_read_only())?;
        for event in follow::EVENTS {
            context.subscribe(Subscription::new(event, Arc::new(Follower(service.clone()))))?;
        }
        notice::start(context, &service)?;
        find::start(context)?;
        files::start(context, &service)?;
        context.contribute::<dyn PersonalData>(Arc::new(People))?;
        context.subscribe(Subscription::new(USER_DELETED, Arc::new(People)))?;
        context.routes(http::routes(&service)?)?;
        context.tools(tools::all(&service))?;
        context.provide::<dyn api::Shipping>(Arc::new(provided::Provided(service)))
    }

    // Module bị tắt vẫn phải bỏ dấu người đã xoá tài khoản, và vẫn xuất được dữ liệu về họ.
    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        context.personal_data(Arc::new(People))?;
        context.on_user_deleted(Arc::new(People))
    }
}

/// Giữ gì, tới bao giờ (`docs/DECISIONS.md`, mục Module `shipping`).
fn retention() -> [RetentionPolicy; 4] {
    [
        RetentionPolicy::new(
            "shipping.doers",
            "The account that made a parcel or a fee table, recorded a step or checked cash: kept with it until that account is deleted. Names and \
             addresses of buyers are not kept here: they are in the order.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        ),
        RetentionPolicy::new(
            "shipping.notes",
            "Notes of staff about a parcel, which may mention its buyer: removed 90 days after the parcel is closed.",
            DataCategory::Basic,
            Keep::Days(people::WORDS_DAYS),
        ),
        RetentionPolicy::new(
            "shipping.updates",
            "What carriers and imported files said about parcels, with the account that imported it: deleted 60 days after it was worked on.",
            DataCategory::Basic,
            Keep::Days(60),
        ),
        RetentionPolicy::new(
            "shipping.request_counters",
            "How often a network address looked for a parcel, as a keyed hash: deleted within a day after the counted hour.",
            DataCategory::Security,
            Keep::Days(2),
        ),
    ]
}
