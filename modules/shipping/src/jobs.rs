//! Job của module. Lệnh nào cũng tự làm hết việc của nó; job chỉ dành cho lúc máy chủ dừng giữa chừng hay hãng không trả lời, và cho việc theo ngày.
//!
//! - `shipping.reconcile`: mười lăm phút một lần, cho từng khách: bước đang dở với đơn, vận đơn chưa đặt / chưa huỷ xong, tiền chưa ghi vào đơn, tin chưa làm theo; tin chờ người xem quá một ngày thì báo cửa hàng.
//! - `shipping.start_day`: so lại mọi kiện đang mở với đơn của nó, thử lại kiện đang vướng, báo hàng tới muộn, bỏ chữ tự do và tin cũ.
//! - `shipping.work_updates`: ngay sau khi một file nhập được ghi.
//! - `shipping.follow_updates`: ngay sau khi một tin của hãng được ghi.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Change, Delivered, EventHandler};
use autoxide_kernel::job::{Job, JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use orders::api::OrderInfo;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{Cash, Parcel, Update, booking, cash_state, update_state};
use crate::events::{OrderOverdue, ParcelLate, ParcelSnapshot, UpdateUndecided, parcel_subject};
use crate::moves::{Right, STUCK, lock_parcel, next, save};
use crate::problems::ORDER_CANCELLED;
use crate::service::{ShippingService, Who, day_of};
use crate::steps::{is_over, status_of};
use crate::updates::long_undecided;

pub(crate) const RECONCILE: &str = "shipping.reconcile";
pub(crate) const START_DAY: &str = "shipping.start_day";
const BATCH: u64 = 100;
/// Một hãng im chừng này lần trong một lượt thì để lượt sau.
const SILENT_MAX: usize = 3;
const CARRIER_SILENT: &str = "shipping.carrier_unavailable";

/// Làm theo các tin một file nhập vừa ghi.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct WorkUpdates {}

impl Job for WorkUpdates {
    const KIND: &'static str = "shipping.work_updates";
}

/// Làm theo các tin một hãng vừa gửi.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct FollowUpdates {
    pub ids: Vec<Uuid>,
}

impl Job for FollowUpdates {
    const KIND: &'static str = "shipping.follow_updates";
}

pub(crate) fn schedules() -> [Schedule; 2] {
    [
        Schedule::new(RECONCILE, RECONCILE, std::time::Duration::from_secs(900)).for_each_tenant(),
        // Buổi sáng, vì tin "hàng tới muộn" đi từ đây.
        Schedule::daily(START_DAY, START_DAY, "08:10", "Asia/Ho_Chi_Minh")
            .for_each_tenant()
            .spread_over(std::time::Duration::from_secs(1800)),
    ]
}

/// Một việc hỏng không chặn việc của kiện khác: ghi log, lượt sau làm lại.
fn later(result: Result<(), Error>, id: Uuid) {
    if let Err(error) = result {
        tracing::warn!(code = error.code(), %id, "unfinished work of a parcel is tried again later");
    }
}

impl ShippingService {
    /// ID các kiện hợp với `wanted`, từng mẻ theo ID: việc không bao giờ xong được không được đứng chắn việc của kiện sau.
    async fn parcels_after(
        &self,
        tenant: &TenantContext,
        after: Uuid,
        wanted: impl Fn() -> Cond<Parcel>,
    ) -> Result<Vec<(Uuid, Uuid)>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Parcel>().filter(wanted()).filter(Parcel::ID.gt(after));
        let find = find.order_asc(Parcel::ID).select((Parcel::ID, Parcel::ORDER_ID));
        find.limit(BATCH).all().await
    }

    /// Làm tiếp mọi việc còn dở của khách.
    pub(crate) async fn reconcile(&self, tenant: &TenantContext) -> Result<(), Error> {
        let old = Timestamp::now() - STUCK;
        let mut after = Uuid::nil();
        loop {
            let stuck = || Cond::all().with(Parcel::DOING_AT.lte(Some(old)));
            let rows = self.parcels_after(tenant, after, stuck).await?;
            let Some((last, _)) = rows.last() else { break };
            after = *last;
            for (id, _) in rows {
                later(self.finish(tenant, id).await.map(drop), id);
            }
        }
        // Việc của riêng server làm trước việc phải chờ hãng.
        self.record_all_cash(tenant, old).await?;
        self.work_updates(tenant).await?;
        self.settle_bookings(tenant, old).await
    }

    /// Tin chờ người xem quá lâu: ghi event một lần cho mỗi tin, để cửa hàng được báo.
    async fn tell_undecided(&self, tenant: &TenantContext) -> Result<(), Error> {
        let untold = || long_undecided().with(Update::TOLD_AT.is_null());
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<Update>().filter(untold());
            let ids = find.order_asc(Update::ID).select((Update::ID,)).limit(BATCH).all().await?;
            if ids.is_empty() {
                return Ok(());
            }
            let ids = &ids;
            let work = move || async move {
                let transaction = tenant.db().begin_write().await?;
                let find = transaction.find::<Update>().filter(untold());
                let find = find.filter(Update::ID.is_in(ids.iter().map(|(id,)| *id)));
                for row in find.order_asc(Update::ID).for_update().all().await? {
                    let event = UpdateUndecided {
                        update_id: row.id,
                        org_id: row.org_id,
                        carrier: row.source,
                        problem: row.problem,
                        cash: row.collected_minor.is_some_and(|sum| sum > 0),
                    };
                    let subject = Some(format!("shipping.update:{}", row.id));
                    let who = Who::system();
                    self.outbox.record(&transaction, tenant, who.actor, subject, &event).await?;
                    let update = transaction.update::<Update>();
                    let update = update.set(Update::TOLD_AT, Some(Timestamp::now()));
                    update.filter(Update::ID.eq(row.id)).exec().await?;
                }
                transaction.commit().await
            };
            tenant.db().write_with_retry(work).await?;
        }
    }

    /// Vận đơn chưa đặt xong, chưa huỷ xong. Kiện lâu chưa hỏi nhất trước, và hỏi rồi thì xuống cuối hàng: vài kiện làm hãng treo không chặn mãi các kiện khác.
    async fn settle_bookings(&self, tenant: &TenantContext, old: Timestamp) -> Result<(), Error> {
        let mut silent: HashMap<String, usize> = HashMap::new();
        loop {
            let read = tenant.db().read_latest();
            let states = [booking::TO_BOOK, booking::TO_CANCEL].map(str::to_owned);
            let mut find = read.find::<Parcel>().filter(Parcel::BOOKING.is_in(states));
            find = find.filter(Parcel::BOOKING_AT.lte(old));
            // Hãng đang treo thì thôi hỏi trong lượt này: hãng khác không phải đứng chờ.
            for (carrier, _) in silent.iter().filter(|(_, count)| **count >= SILENT_MAX) {
                find = find.filter(Parcel::CARRIER.ne(Some(carrier.clone())));
            }
            let find = find.order_asc(Parcel::BOOKING_AT).order_asc(Parcel::ID);
            let Some(parcel) = find.limit(1).one().await? else { return Ok(()) };
            let done = self.settle_booking(tenant, parcel.id).await;
            if done.as_ref().is_err_and(|error| error.code() == CARRIER_SILENT) {
                *silent.entry(parcel.carrier.clone().unwrap_or_default()).or_default() += 1;
            }
            later(done, parcel.id);
            let (id, asked) = (parcel.id, parcel.booking_at);
            let work = move || async move {
                let transaction = tenant.db().begin_write().await?;
                let update = transaction.update::<Parcel>();
                let update = update.set(Parcel::BOOKING_AT, Timestamp::now());
                let update = update.filter(Parcel::ID.eq(id));
                update.filter(Parcel::BOOKING_AT.eq(asked)).exec().await?;
                transaction.commit().await
            };
            tenant.db().write_with_retry(work).await?;
        }
    }

    async fn settle_booking(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let who = &Who::system();
        self.book(tenant, who, id).await?;
        self.unbook(tenant, who, id).await.map(drop)
    }

    async fn record_all_cash(&self, tenant: &TenantContext, old: Timestamp) -> Result<(), Error> {
        let mut after = Uuid::nil();
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<Cash>();
            let find = find.filter(Cash::STATE.eq(cash_state::TO_RECORD.to_owned()));
            let find = find.filter(Cash::UPDATED_AT.lte(old)).filter(Cash::ID.gt(after));
            let rows = find.order_asc(Cash::ID).limit(BATCH).all().await?;
            let Some(last) = rows.last() else { return Ok(()) };
            after = last.id;
            for row in rows {
                later(self.post_cash(tenant, row.id).await.map(drop), row.parcel_id);
            }
        }
    }

    /// Làm theo mọi tin còn chờ, theo thứ tự nhận.
    pub(crate) async fn work_updates(&self, tenant: &TenantContext) -> Result<(), Error> {
        let mut after = Uuid::nil();
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<Update>();
            let find = find.filter(Update::STATE.eq(update_state::WAITING.to_owned()));
            let find = find.filter(Update::ID.gt(after));
            let rows = find.order_asc(Update::ID).limit(BATCH).all().await?;
            let Some(last) = rows.last() else { return Ok(()) };
            after = last.id;
            for row in rows {
                later(self.work_or_forward(tenant, row.id).await, row.id);
            }
        }
    }

    /// So mọi kiện đang mở với đơn của nó. `retry`: cũng thử lại kiện đang vướng.
    pub(crate) async fn compare_all(
        &self,
        tenant: &TenantContext,
        retry: bool,
    ) -> Result<(), Error> {
        // Hai lượt riêng, mỗi lượt có index của nó.
        self.compare_those(tenant, retry, || Cond::all().with(Parcel::CLOSED_AT.is_null())).await?;
        let vexed = || {
            let closed = Cond::all().with(Parcel::CLOSED_AT.is_not_null());
            closed.with(Parcel::PROBLEM.is_not_null())
        };
        self.compare_those(tenant, retry, vexed).await
    }

    async fn compare_those(
        &self,
        tenant: &TenantContext,
        retry: bool,
        wanted: impl Fn() -> Cond<Parcel>,
    ) -> Result<(), Error> {
        let mut after = Uuid::nil();
        loop {
            let rows = self.parcels_after(tenant, after, &wanted).await?;
            let Some((last, _)) = rows.last() else { return Ok(()) };
            after = *last;
            for (id, order) in rows {
                later(self.follow_order(tenant, order).await, id);
                if retry {
                    let who = &Who::system();
                    match self.retry(tenant, who, Right::System, id).await {
                        // Vẫn vướng: mã của nó đã ghi ở kiện.
                        Err(error) if crate::errors::is_refusal(&error) => {}
                        other => later(other.map(drop), id),
                    }
                }
            }
        }
    }

    /// Đơn quá ngày đã hẹn mà chưa có kiện nào: không kiện nào kêu thay nó, nên tìm ở `orders`. Event ghi trước, dấu "đã báo" ghi sau: đứt ở giữa thì lượt sau ghi lại, và tin trùng khoá
    /// chỉ đi một lần.
    async fn tell_unpacked(&self, tenant: &TenantContext) -> Result<(), Error> {
        let today = day_of(Timestamp::now());
        let mut after = None;
        loop {
            let orders = self.orders.overdue(tenant, today, after).await?;
            let Some(last) = orders.last() else { return Ok(()) };
            after = Some(last.id);
            let read = tenant.db().read_latest();
            let find = read.find::<Parcel>().filter(Parcel::STATUS.ne("cancelled".to_owned()));
            let find = find.filter(Parcel::ORDER_ID.is_in(orders.iter().map(|order| order.id)));
            let packed: Vec<(Uuid,)> = find.select((Parcel::ORDER_ID,)).all().await?;
            for order in orders.iter().filter(|order| !packed.contains(&(order.id,))) {
                later(self.mark_unpacked(tenant, order).await, order.id);
            }
        }
    }

    async fn mark_unpacked(&self, tenant: &TenantContext, order: &OrderInfo) -> Result<(), Error> {
        let Some((_, promised_by)) = order.promised else { return Ok(()) };
        let event = &OrderOverdue {
            order_id: order.id,
            org_id: order.org_id,
            order_number: order.number.clone(),
            promised_by,
        };
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let subject = Some(format!("shipping.order:{}", order.id));
            let who = Who::system();
            self.outbox.record(&transaction, tenant, who.actor, subject, event).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        self.orders.told_late(tenant, order.id).await
    }

    /// Kiện quá ngày đã hứa: ghi event một lần cho mỗi ngày hứa, để người mua và cửa hàng được báo.
    async fn tell_late(&self, tenant: &TenantContext) -> Result<(), Error> {
        let today = day_of(Timestamp::now());
        let mut after = Uuid::nil();
        loop {
            let late = || {
                Cond::all()
                    .with(Parcel::CLOSED_AT.is_null())
                    .with(Parcel::EXPECTED_TO.lt(Some(today)))
            };
            let rows = self.parcels_after(tenant, after, late).await?;
            let Some((last, _)) = rows.last() else { return Ok(()) };
            after = *last;
            for (id, _) in rows {
                later(self.mark_late(tenant, id).await, id);
            }
        }
    }

    async fn mark_late(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let who = &Who::system();
        let parcel = self.read_parcel(tenant, id).await?;
        let order = self.order_of(tenant, parcel.order_id).await?;
        // Đơn trả trước còn nợ: cửa hàng đang chờ người mua, chưa ai trễ. Cùng luật với `Orders::overdue`.
        if order.payment_method != "cod" && order.due_minor > 0 {
            return Ok(());
        }
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, id).await?;
            use crate::api::ParcelStatus as Status;
            let coming = [Status::Waiting, Status::PickedUp, Status::InTransit, Status::Failed];
            let told = before.late_told == before.expected_to;
            // Đơn đã huỷ thì không còn lời hẹn nào; cửa hàng đã được báo là phải lấy hàng về.
            let off = before.problem.as_deref() == Some(ORDER_CANCELLED);
            if told || off || is_over(&before) || !coming.contains(&status_of(&before)) {
                return Ok(());
            }
            let after = Parcel { late_told: before.expected_to, ..next(&before) };
            save(&transaction, &after).await?;
            let change = Change::updated(ParcelSnapshot::of(&before), ParcelSnapshot::of(&after));
            let event = ParcelLate(change);
            let subject = parcel_subject(id);
            self.outbox.record(&transaction, tenant, who.actor, subject, &event).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }
}

pub(crate) struct Reconcile(pub(crate) Arc<ShippingService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Reconcile {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let done = self.0.reconcile(tenant).await;
        // Không làm trong `reconcile`: việc sau tách / gộp cũng gọi nó lúc khách còn chỉ đọc, khi đó tin báo không tới ai mà vẫn bị đánh dấu là đã báo.
        self.0.tell_undecided(tenant).await?;
        done
    }
}

/// Khách vừa nhận dữ liệu của khách khác (tách, gộp): job chờ không sang cùng, và event của đơn có thể đã bị lỡ.
#[autoxide_kernel::async_trait]
impl EventHandler for Reconcile {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        crate::webhooks::raise_accounts(&event.tenant).await?;
        self.0.reconcile(&event.tenant).await?;
        self.0.compare_all(&event.tenant, false).await
    }
}

pub(crate) struct Import(pub(crate) Arc<ShippingService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Import {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        self.0.work_updates(tenant).await
    }
}

pub(crate) struct Follow(pub(crate) Arc<ShippingService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Follow {
    /// Tin nào chưa làm được thì vẫn đang chờ: `shipping.reconcile` làm tiếp, nên một tin hỏng không chặn tin sau.
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let work = serde_json::from_value(job.payload.clone());
        let FollowUpdates { ids } = work.map_err(Error::internal)?;
        for id in ids {
            later(self.0.work_or_forward(tenant, id).await, id);
        }
        Ok(())
    }
}

pub(crate) struct StartDay(pub(crate) Arc<ShippingService>);

#[autoxide_kernel::async_trait]
impl JobHandler for StartDay {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        self.0.compare_all(tenant, true).await?;
        self.0.tell_late(tenant).await?;
        crate::webhooks::raise_accounts(tenant).await?;
        self.0.tell_unpacked(tenant).await?;
        crate::people::forget_due(tenant).await
    }
}
