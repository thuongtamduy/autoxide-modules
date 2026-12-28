//! Module `orders`: carts, checkout, the life of an order, payments, returns and refunds. API only; the admin screens and the website call it.
//!
//! A module crate shows two things to the outside: `pub mod api` (what other modules may use) and `pub fn module()`
//! (for the server). Everything else stays private.
//!
//! Đọc theo thứ tự: `entity.rs` (bảng) → `totals.rs` (tính tiền, hàm thuần) → `pricing.rs`, `purchase.rs` (dựng một lần mua) → `checkout.rs` (đặt hàng) → `stock.rs` (đơn và
//! kho) → `lifecycle.rs` (máy trạng thái) → `payments.rs`, `returns.rs`.

mod amend;
pub mod api;
mod balance;
mod buy;
mod cart;
mod checkout;
mod entity;
mod errors;
mod events;
mod files;
mod find;
mod history;
mod http;
mod jobs;
mod law;
mod lifecycle;
mod limits;
mod migration;
mod moderation;
mod notice;
mod numbers;
mod payments;
mod people;
mod permissions;
mod plugs;
mod points;
mod pricing;
mod provided;
mod purchase;
mod read;
mod refunds;
mod relocation;
mod returns;
mod reversals;
mod service;
mod settings;
mod shipping;
mod stock;
mod text;
mod tools;
mod totals;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_address::api::AdministrativeUnits;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{Job as _, JobRegistration};
use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use autoxide_kernel::privacy::{
    DataCategory, Keep, PersonalData, RetentionPolicy, SensitiveReads, SubjectData, USER_DELETED,
};
use autoxide_kernel::secret::SecretKey;
use inventory::api::Inventory;

use crate::jobs::{Expire, ExpireDue, Reconcile, StartDay};
use crate::people::People;
use crate::service::OrderService;

/// The `orders` module, for a server to register: `Autoxide::new().module(orders::module)`. Register it AFTER `content`, `catalog`, `customers` and
/// `inventory`.
pub fn module() -> impl Module {
    OrdersModule
}

struct OrdersModule;

/// Trang mô tả mã lỗi của module (`ERRORS.md`, mỗi mã một anchor): `type` của lỗi `orders.…` trỏ tới đây.
const ERROR_DOCS: &str =
    "https://github.com/thuongtamduy/autoxide-modules/blob/main/modules/orders/ERRORS.md";

// Hợp đồng module: `manifest` khai mọi thứ biết trước khi server chạy (kernel có thể gọi nhiều lần, nên phải rẻ);
// `start` dựng service và đăng ký thứ cần nó.
impl Module for OrdersModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "orders",
            "Orders: carts, checkout, the life of an order, payments, returns and refunds, tax worked out per rate.",
        )
        .depends_on(["address", "mail", "content", "catalog", "customers", "inventory"])
        .migrations(migration::all)
        .relocation(relocation::relocation())
        .provides::<dyn api::Orders>()
        .optional::<dyn autoxide_notifications::api::Notifier>()
        .records(entity::records())
        .tenant_settings([notice::GUEST_LINK])
        .permissions(permissions::all())
        .events(events::all())
        .schedules(jobs::schedules())
        .after_missed_events(points::CATCH_UP)
        .retention(retention())
        .translation("vi", include_str!("../locales/vi.json"))
        .error_docs(ERROR_DOCS)
        .unstable(|unstable| unstable.content([], moderation::FIELDS.iter().copied()))
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let inventory = context.require::<dyn Inventory>()?;
        start_with(context, inventory).map(drop)
    }

    // Module bị tắt vẫn phải xuất, xoá dữ liệu cá nhân nó đang giữ.
    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        context.personal_data(Arc::new(People))?;
        context.subject_data(Arc::new(People))?;
        context.on_user_deleted(Arc::new(People))
    }
}

/// Dựng module trên kho `inventory`. Tách riêng để test đưa vào một kho biết dừng, biết hỏng đúng chỗ (`tests/late.rs`).
fn start_with(
    context: &mut StartContext<'_>,
    inventory: Arc<dyn Inventory>,
) -> Result<Arc<OrderService>, Error> {
    let service = Arc::new(OrderService {
        catalog: context.require::<dyn catalog::api::Catalog>()?,
        content: context.require::<dyn content::api::Content>()?,
        customers: context.require::<dyn customers::api::Customers>()?,
        loyalty: context.require::<dyn customers::api::Loyalty>()?,
        inventory,
        addresses: context.require::<dyn AdministrativeUnits>()?,
        outbox: context.kernel()?,
        jobs: context.kernel()?,
        reads: (*context.require::<SensitiveReads>()?).clone(),
        secret: context.require::<SecretKey>()?,
        plugs: plugs::Plugs::new(context),
    });
    service.loyalty.plug_purchases(Arc::new(points::Bought(Arc::downgrade(&service))))?;
    let told = Arc::new(points::Told(service.clone()));
    for event in points::EVENTS {
        // Cả khi gói của khách thuê đang chỉ đọc: event bị bỏ qua thì không giao lại.
        let heard = Subscription::new(event, told.clone());
        context.subscribe(heard.allowed_while_read_only())?;
    }
    let moved = Arc::new(points::Moved(service.clone()));
    let moved = Subscription::new(relocation::FINISHED, moved);
    context.subscribe(moved.allowed_while_read_only())?;
    let missed = Arc::new(points::Missed(service.clone()));
    context.job(JobRegistration::new(points::CATCH_UP, missed))?;
    let again = Arc::new(points::TellAgain(service.clone()));
    context.job(JobRegistration::new(points::TellPoints::KIND, again))?;
    let expire = Arc::new(Expire(service.clone()));
    context.job(JobRegistration::new(ExpireDue::KIND, expire.clone()))?;
    context.job(JobRegistration::new(jobs::RECONCILE, Arc::new(Reconcile(service.clone()))))?;
    context.job(JobRegistration::new(jobs::START_DAY, Arc::new(StartDay(service.clone()))))?;
    // Cả khi gói của khách đang chỉ đọc: event bị bỏ qua thì không giao lại, đơn vừa sang không tự hết hạn cho tới lượt đầu ngày.
    let moved = Subscription::new(relocation::FINISHED, expire);
    context.subscribe(moved.allowed_while_read_only())?;
    let teller = notice::start(context, &service)?;
    find::start(context, &service)?;
    context.contribute::<dyn PersonalData>(Arc::new(People))?;
    context.contribute::<dyn SubjectData>(Arc::new(People))?;
    context.subscribe(Subscription::new(USER_DELETED, Arc::new(People)))?;
    let merged =
        Subscription::new(people::CUSTOMER_MERGED, Arc::new(people::Merged(service.clone())));
    context.subscribe(merged.allowed_while_read_only())?;
    let deleted = Subscription::new(people::CUSTOMER_DELETED, Arc::new(people::Deleted));
    context.subscribe(deleted.allowed_while_read_only())?;
    context.routes(http::routes(&service)?)?;
    context.tools(tools::all(&service))?;
    context.provide::<dyn api::Orders>(Arc::new(provided::Provided(service.clone(), teller)))?;
    Ok(service)
}

/// Giữ gì, tới bao giờ (`docs/DECISIONS.md`, mục Module `orders`).
fn retention() -> [RetentionPolicy; 3] {
    [
        RetentionPolicy::new(
            "orders.order",
            "Orders with the name, contacts and address of the buyer. Contacts and notes are removed when the person asks for it and the order is \
             closed; name and address after 3 years then, since a contract made online has to be kept that long (Law 122/2025/QH15). Without a request \
             everything personal is removed after 11 years, once accounting papers no longer have to be kept (Law 88/2015/QH13, Article 41).",
            DataCategory::Basic,
            Keep::Days(11 * 366),
        ),
        RetentionPolicy::new(
            "orders.cart",
            "What people put in their cart: 30 days after the last change without an account, 180 days with one.",
            DataCategory::Basic,
            Keep::Days(180),
        ),
        RetentionPolicy::new(
            "orders.request_counters",
            "How often a network address looked for an order or placed one, as a keyed hash: deleted within a day after the counted hour.",
            DataCategory::Security,
            Keep::Days(2),
        ),
    ]
}
