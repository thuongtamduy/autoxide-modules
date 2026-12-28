//! Lượt kiểm đầu ngày của từng khách (giờ Việt Nam): lô vừa hết hạn làm đổi mức tồn, lô sắp hết hạn thì báo, lần giữ quá hạn còn sót thì nhả, hàng đang giữ thì đối soát, đơn mua
//! trễ hẹn thì báo.
//!
//! Bán hay không KHÔNG chờ lượt này: số bán được tính theo ngày lúc hỏi. Lượt này chỉ làm mới thứ ghi sẵn (`Stock::level`) và báo người.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::config::Setting;
use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use crate::book::{Book, Who};
use crate::entity::{Lot, Purchase, Stock, level, purchase_status};
use crate::notice::{Expiring, Notices};
use crate::sellable::today;
use crate::service::{InventoryService, skipped};

/// Tên lịch, cũng là loại job.
pub(crate) const START_DAY: &str = "inventory.start_day";
const ZONE: &str = "Asia/Ho_Chi_Minh";

pub(crate) const EXPIRY_NOTICE_DAYS: Setting = Setting::new(
    "APP_INVENTORY_EXPIRY_NOTICE_DAYS",
    "How many days before a lot expires the shop is told, while some of it is still in the warehouse (1 to 365).",
)
.with_default("30");

/// `Lot::told`.
const WARNED: i32 = 1;
const GONE: i32 = 2;

pub(crate) fn schedule() -> Schedule {
    // 00:10, không phải 00:00: đồng hồ của máy chạy job lệch vài giây thì vẫn đã sang ngày mới.
    Schedule::daily(START_DAY, START_DAY, "00:10", ZONE)
        .for_each_tenant()
        .spread_over(Duration::from_secs(30 * 60))
}

pub(crate) struct StartDay {
    pub(crate) service: Arc<InventoryService>,
    pub(crate) notices: Notices,
    pub(crate) notice_days: i64,
}

#[autoxide_kernel::async_trait]
impl JobHandler for StartDay {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let day = today(Timestamp::now());
        // Việc nào cũng chạy, dù việc trước hỏng; rồi mới báo lỗi đầu tiên để core chạy lại cả lượt.
        let held = self.service.check_holds(tenant).await;
        let due = self.service.release_due(tenant).await.map(drop);
        let expired = self.service.refresh_expired(tenant, day).await;
        let told = self.tell(tenant, day).await;
        let late = self.tell_late(tenant, day).await;
        held.and(due).and(expired).and(told).and(late)
    }
}

impl InventoryService {
    /// Tính lại mức tồn của những dòng có lô đã qua ngày cuối được bán mà vẫn ghi là còn hàng. Mỗi dòng một transaction ngắn; dòng nào lỗi thì ghi log và đi tiếp.
    pub(crate) async fn refresh_expired(
        &self,
        tenant: &TenantContext,
        day: Date,
    ) -> Result<(), Error> {
        let who = Who::system();
        let mut after = Uuid::nil();
        loop {
            let read = tenant.db().read_latest();
            let gone = read.sub(Lot::STOCK_ID).filter(Lot::SELL_UNTIL.lt(Some(day)));
            let gone = gone.filter(Lot::ON_HAND.gt(0));
            let find = read.find::<Stock>().filter(Stock::ID.gt(after));
            let find =
                find.filter(Stock::LEVEL.ne(level::OUT.to_owned())).filter(Stock::ID.in_sub(gone));
            let rows = find.order_asc(Stock::ID).limit(200).select((Stock::ID,)).all().await?;
            let Some((last,)) = rows.last() else { return Ok(()) };
            after = *last;
            for (id,) in rows {
                let who = &who;
                let work = move || async move {
                    let transaction = tenant.db().begin_write().await?;
                    let book =
                        Book::open_rows(&transaction, tenant, &self.outbox, who, [id]).await?;
                    book.close().await?;
                    transaction.commit().await
                };
                if let Err(error) = tenant.db().write_with_retry(work).await {
                    skipped("refresh_expired", id, &error);
                }
            }
        }
    }
}

impl StartDay {
    /// Báo về các lô vừa vào khoảng sắp hết hạn, và các lô vừa hết hạn mà còn hàng. Đánh dấu và xếp job gửi trong một transaction: mỗi lô được kể
    /// nhiều nhất hai lần trong đời nó.
    async fn tell(&self, tenant: &TenantContext, day: Date) -> Result<(), Error> {
        let soon = day.checked_add_days(self.notice_days).unwrap_or(day);
        let new = |told: i32| {
            let (from, until) = if told == GONE { (None, day) } else { (Some(day), soon) };
            let mut lots = Cond::all().with(Lot::ON_HAND.gt(0)).with(Lot::TOLD.lt(told));
            if let Some(from) = from {
                lots = lots.with(Lot::EXPIRES_ON.gte(Some(from)));
                return lots.with(Lot::EXPIRES_ON.lte(Some(until)));
            }
            lots.with(Lot::EXPIRES_ON.lt(Some(until)))
        };
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let mut units: BTreeMap<Uuid, Expiring> = BTreeMap::new();
            for told in [WARNED, GONE] {
                // Đếm đúng những lô vừa đánh dấu, trong một câu: đếm trước rồi mới đánh dấu thì lô vừa nhập xen vào giữa bị coi là đã báo mà không ai được kể.
                let update = transaction.update::<Lot>().set(Lot::TOLD, told);
                for lot in update.filter(new(told)).returning().await? {
                    let unit = units.entry(lot.org_id).or_default();
                    if told == GONE { unit.expired += 1 } else { unit.soon += 1 }
                }
            }
            self.notices.lots_expiring(&transaction, tenant, day, units).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Báo về các đơn mua vừa qua ngày hẹn mà hàng chưa về đủ. Mỗi đơn một lần cho mỗi ngày hẹn.
    async fn tell_late(&self, tenant: &TenantContext, day: Date) -> Result<(), Error> {
        let late = || {
            Cond::all()
                .with(Purchase::STATUS.eq(purchase_status::OPEN.to_owned()))
                .with(Purchase::TOLD.eq(false))
                .with(Purchase::EXPECTED_ON.lt(Some(day)))
        };
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            // Như ở trên: đếm đúng những đơn vừa đánh dấu.
            let update = transaction.update::<Purchase>().set(Purchase::TOLD, true);
            let mut units: BTreeMap<Uuid, i64> = BTreeMap::new();
            for order in update.filter(late()).returning().await? {
                *units.entry(order.org_id).or_default() += 1;
            }
            let units = units.into_iter().collect();
            self.notices.purchases_late(&transaction, tenant, day, units).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }
}
