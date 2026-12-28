//! Module `inventory`: warehouses, stock, lots with expiry dates, serial numbers, the stock ledger with what goods cost, goods held for orders,
//! suppliers and purchases, transfers and stock counts. API only; the admin screens and the website call it.
//!
//! A module crate shows two things to the outside: `pub mod api` (what other modules may use) and `pub fn module()`
//! (for the server). Everything else stays private.
//!
//! Đọc theo thứ tự: `entity.rs` (bảng) → `worth.rs` (phép tính giá vốn) → `book.rs` (chỗ duy nhất ghi số tồn, giá vốn và sổ) → `sellable.rs` (lô nào bán được, lấy lô nào trước) → `serials.rs` (từng chiếc) → `standing.rs` (lần giữ đang ở
//! đâu) → `holds.rs`, `hold_parts.rs`, `leaving.rs`, `movements.rs`, `purchases.rs`, `transfers.rs`, `settle.rs`, `counts.rs`, `costs.rs` (các lệnh dùng nó) → `availability.rs` (bán được bao nhiêu).

pub mod api;
mod availability;
mod book;
mod costs;
mod counts;
mod covered;
mod daily;
mod entity;
mod errors;
mod events;
mod expiry;
mod files;
mod find;
mod goods;
mod hold_parts;
mod holds;
mod http;
mod keys;
mod landed;
mod leaving;
mod migration;
mod moderation;
mod movements;
mod notice;
mod people;
mod permissions;
mod provided;
mod purchases;
mod reconcile;
mod relocation;
mod replay;
mod requests;
mod returns;
mod sellable;
mod serials;
mod service;
mod settle;
mod staff_holds;
mod standing;
mod stock;
mod suppliers;
mod tools;
mod transfers;
mod warehouses;
mod worth;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid, parse_in_range};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{Job as _, JobRegistration};
use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, PersonalData, RetentionPolicy, USER_DELETED};

use crate::daily::StartDay;
use crate::expiry::{LetGo, LetGoDue};
use crate::people::People;
use crate::replay::{FirstReplay, Replay, Replayer};
use crate::service::InventoryService;

/// The `inventory` module, for a server to register: `Autoxide::new().module(inventory::module)`. Register it AFTER `content` and `catalog`.
pub fn module() -> impl Module {
    InventoryModule { notice_days: 30 }
}

struct InventoryModule {
    /// Báo trước bao nhiêu ngày khi một lô sắp hết hạn: đọc ở `configure`, dùng ở `start`.
    notice_days: i64,
}

/// Trang mô tả mã lỗi của module (`ERRORS.md`, mỗi mã một anchor): `type` của lỗi `inventory.…` trỏ tới đây.
const ERROR_DOCS: &str =
    "https://github.com/thuongtamduy/autoxide-modules/blob/main/modules/inventory/ERRORS.md";

// Hợp đồng module: `manifest` khai mọi thứ biết trước khi server chạy (kernel có thể gọi nhiều lần, nên phải rẻ);
// `start` dựng service và đăng ký thứ cần nó.
impl Module for InventoryModule {
    fn manifest(&self) -> Manifest {
        let manifest = Manifest::new(
            "inventory",
            "Inventory: warehouses, stock with lots, expiry dates and serial numbers, a stock ledger with costs, goods held for orders, suppliers and \
             purchases, transfers, stock counts.",
        )
        .depends_on(["content", "catalog"])
        .migrations(migration::all)
        .relocation(relocation::relocation())
        .provides::<dyn api::Inventory>()
        // "Nếu có": báo sắp hết hàng, lô sắp hết hạn. Khai ở đây thì kernel khởi động `notifications` trước module này.
        .optional::<dyn autoxide_notifications::api::Notifier>()
        .records([
            RecordInfo::of::<entity::Warehouse>(),
            RecordInfo::of::<entity::Stock>(),
            RecordInfo::of::<entity::Lot>(),
            RecordInfo::of::<entity::Entry>(),
            RecordInfo::of::<entity::Movement>(),
            RecordInfo::of::<entity::Reservation>(),
            RecordInfo::of::<entity::ReservationLine>(),
            RecordInfo::of::<entity::Transfer>(),
            RecordInfo::of::<entity::TransferLine>(),
            RecordInfo::of::<entity::Count>(),
            RecordInfo::of::<entity::CountLine>(),
            RecordInfo::of::<replay::Replayed>(),
            RecordInfo::of::<entity::Supplier>(),
            RecordInfo::of::<entity::Purchase>(),
            RecordInfo::of::<entity::PurchaseLine>(),
            RecordInfo::of::<entity::Serial>(),
            RecordInfo::of::<entity::SerialMove>(),
            RecordInfo::of::<entity::Request>(),
        ])
        .permissions(permissions::all())
        .events(events::all())
        .schedules([daily::schedule(), replay::schedule()])
        .translation("vi", include_str!("../locales/vi.json"))
        .error_docs(ERROR_DOCS)
        .retention([RetentionPolicy::new(
            "inventory.doers",
            "The account that wrote a line of the stock ledger, or made or closed a movement, a purchase, a hold, a transfer or a stock count: kept with it \
             until that account is deleted. The quantities stay: they are the books of the shop.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        ), RetentionPolicy::new(
            "inventory.suppliers",
            "Code, name and tax code of a supplier: about a person only when the supplier trades in their own name. Kept with the purchases until staff \
             overwrites them.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        )])
        .unstable(|unstable| unstable.content([], moderation::FIELDS.iter().copied()));
        files::declare(manifest)
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.notice_days =
            reader.get_with(&daily::EXPIRY_NOTICE_DAYS, |raw| parse_in_range(raw, 1, 365))?;
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let content = context.require::<dyn content::api::Content>()?;
        let service = Arc::new(InventoryService {
            catalog: context.require::<dyn catalog::api::Catalog>()?,
            outbox: context.kernel()?,
            jobs: context.kernel()?,
        });
        let notices = notice::start(context)?;
        let let_go = Arc::new(LetGo(service.clone()));
        context.job(JobRegistration::new(LetGoDue::KIND, let_go.clone()))?;
        // Cả khi gói của khách đang chỉ đọc: event bị bỏ qua thì không giao lại, lần giữ vừa sang nằm lại tới lượt đầu ngày.
        let moved = Subscription::new(relocation::FINISHED, let_go);
        context.subscribe(moved.allowed_while_read_only())?;
        let start_day =
            StartDay { service: service.clone(), notices, notice_days: self.notice_days };
        context.job(JobRegistration::new(daily::START_DAY, Arc::new(start_day)))?;
        // Cả khi gói của khách đang chỉ đọc: website của họ vẫn lọc hàng, và ở đây không đổi số nào.
        let replay = JobRegistration::new(Replay::KIND, Arc::new(Replayer(service.clone())));
        context.job(replay.allowed_while_read_only())?;
        let first = JobRegistration::new(replay::FIRST, Arc::new(FirstReplay(service.clone())));
        context.job(first.allowed_while_read_only())?;
        find::start(context)?;
        files::start(context, &service)?;
        context.contribute::<dyn PersonalData>(Arc::new(People))?;
        context.subscribe(Subscription::new(USER_DELETED, Arc::new(People)))?;
        context.routes(http::routes(service.clone()))?;
        let public = http::public::PublicStock { service: service.clone(), content };
        context.routes(http::public::routes(Arc::new(public)))?;
        context.tools(tools::all(&service))?;
        context.provide::<dyn api::Inventory>(Arc::new(provided::Provided(service)))
    }

    // Module bị tắt vẫn phải bỏ dấu người dùng đã xoá tài khoản, và vẫn xuất được dữ liệu về họ.
    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        context.personal_data(Arc::new(People))?;
        context.on_user_deleted(Arc::new(People))
    }
}
