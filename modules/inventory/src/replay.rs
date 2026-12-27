//! Phát lại tình trạng kho cho module giữ bản ghi riêng từ event (`catalog` lọc hàng còn / hết): mỗi kho, và mỗi dòng tồn còn hay hết, như LÚC NÀY.
//! Event cũ không được giao lại, nên bên nghe cài sau kho thì không biết gì về kho đã có.
//!
//! Tự chạy HAI lượt cho mỗi khách (bảng `inventory_replay`), lượt sau cách lượt đầu một ngày: nâng kiểu cuốn chiếu thì tiến trình bản cũ còn sống có
//! thể nhận mất event của lượt đầu mà không ai nghe. Làm lại từ đầu khi khách vừa nhận dữ liệu của khách khác; người vận hành bấm lúc nào cũng được. Chạy
//! lại bao nhiêu lần cũng vô hại: event mang số thứ tự sổ, bên nghe bỏ thứ cũ hơn. Event riêng chứ không phải `inventory.stock_out`: không có gì
//! vừa hết, nên không ai được báo.

use std::sync::Arc;
use std::time::{Duration, Instant};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Executor, Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue, Schedule};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{Stock, Warehouse};
use crate::events::{RestatedStock, StateRestated, WarehouseSnapshot};
use crate::permissions::INVENTORY_MANAGE;
use crate::service::InventoryService;

/// Tên lịch, cũng là loại job: xem khách nào chưa được phát lại.
pub(crate) const FIRST: &str = "inventory.first_replay";
/// Lịch mới thì core chạy lượt đầu ngay khi máy chủ lên; khách đã xong tốn một câu đọc mỗi ngày.
const EVERY: Duration = Duration::from_secs(24 * 3600);
/// Lượt thứ hai phải cách lượt đầu chừng này: bản cũ đã tắt hẳn. Ngắn hơn [`EVERY`] để lượt kế của lịch là đủ.
const APART: autoxide_kernel::time::Duration = autoxide_kernel::time::Duration::from_hours(12);
/// Số dòng mỗi event, mỗi transaction.
const BATCH: u64 = if cfg!(test) { 2 } else { 200 };
/// Quá chừng này thì để phần còn lại cho job kế: không chiếm máy chạy job của việc khác.
const SLICE: Duration = Duration::from_secs(20);

/// Khách đã được phát lại hết ít nhất một lượt.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "inventory_replay", scope = tenant)]
pub(crate) struct Replayed {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Lượt đầu xong lúc nào.
    pub done_at: Timestamp,
    /// Lượt thứ hai cũng đã xong: lịch thôi phát lại.
    pub settled: bool,
}

/// Đã phát tới đâu.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) enum At {
    /// Sau kho này.
    Houses(Uuid),
    /// Mọi kho đã xong; sau dòng tồn này.
    Stocks(Uuid),
}

/// Phát lại từ chỗ `at` tới hết.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Replay {
    at: At,
}

impl Job for Replay {
    const KIND: &'static str = "inventory.replay";
}

pub(crate) fn schedule() -> Schedule {
    Schedule::new(FIRST, FIRST, EVERY).for_each_tenant()
}

/// Xếp một lượt phát lại từ đầu. Đang có một lượt chờ thì thôi.
pub(crate) async fn queue<D: Executor>(
    jobs: &JobQueue,
    transaction: &D,
    tenant: &TenantContext,
) -> Result<(), Error> {
    let start = Replay { at: At::Houses(Uuid::nil()) };
    let options = EnqueueOptions::default().unique_while_pending(Replay::KIND.to_owned());
    jobs.enqueue(transaction, tenant, &start, options).await.map(drop)
}

/// Khách vừa nhận dữ liệu của khách khác: coi như chưa phát lượt nào. Lượt đang chạy có thể đã đi qua chỗ của kho mới, nên lịch hôm sau còn phát nữa.
pub(crate) async fn start_over(jobs: &JobQueue, tenant: &TenantContext) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    transaction.delete::<Replayed>().filter(Replayed::ID.is_not_null()).exec().await?;
    queue(jobs, &transaction, tenant).await?;
    transaction.commit().await
}

impl InventoryService {
    /// Người vận hành bấm phát lại: cả khách, nên cần quyền quản lý kho ở nút gốc.
    pub(crate) async fn replay_stock(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let root = scope::target(scope::root(tenant));
        principal.require_write_at(&transaction, &INVENTORY_MANAGE, root).await?;
        queue(&self.jobs, &transaction, tenant).await?;
        transaction.commit().await
    }

    /// Phát một event cho lô kế sau `at`. `None`: hết.
    async fn replay_batch(&self, tenant: &TenantContext, at: At) -> Result<Option<At>, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá chia sẻ: không ai đổi dòng giữa lúc đọc nó và lúc event được ghi, nên event này không bao giờ kể chuyện cũ hơn giờ của nó.
        let (event, next) = match at {
            At::Houses(after) => {
                let find = transaction.find::<Warehouse>().filter(Warehouse::ID.gt(after));
                let find = find.order_asc(Warehouse::ID).limit(BATCH);
                let rows = find.for_share().all().await?;
                let next = rows.last().map_or(At::Stocks(Uuid::nil()), |row| At::Houses(row.id));
                let warehouses = rows.iter().map(WarehouseSnapshot::of).collect();
                (StateRestated { warehouses, stocks: Vec::new() }, Some(next))
            }
            At::Stocks(after) => {
                let find = transaction.find::<Stock>().filter(Stock::ID.gt(after));
                let find = find.order_asc(Stock::ID).limit(BATCH);
                let rows = find.for_share().all().await?;
                let next = rows.last().map(|row| At::Stocks(row.id));
                // Dòng chưa có dòng sổ nào (mới đặt ngưỡng) thì chưa từng có hàng: `inventory` cũng chưa phát gì về nó.
                let told = rows.iter().filter(|row| row.sequence > 0);
                let stocks = told.map(RestatedStock::of).collect();
                (StateRestated { warehouses: Vec::new(), stocks }, next)
            }
        };
        if !(event.warehouses.is_empty() && event.stocks.is_empty()) {
            self.outbox.record(&transaction, tenant, Actor::system(), None, &event).await?;
        }
        if next.is_none() {
            done(&transaction, tenant).await?;
        }
        transaction.commit().await?;
        Ok(next)
    }

    /// Phát từ `at` tới hết, hay tới khi hết giờ của job này: phần còn lại thành job kế.
    async fn replay_from(&self, tenant: &TenantContext, at: At) -> Result<(), Error> {
        let started = Instant::now();
        let mut at = at;
        loop {
            let from = at;
            let work = move || self.replay_batch(tenant, from);
            let Some(next) = tenant.db().write_with_retry(work).await? else { return Ok(()) };
            at = next;
            if started.elapsed() > SLICE {
                let transaction = tenant.db().begin_write().await?;
                let options = EnqueueOptions::default();
                self.jobs.enqueue(&transaction, tenant, &Replay { at }, options).await?;
                return transaction.commit().await;
            }
        }
    }
}

async fn done(transaction: &TenantTx, tenant: &TenantContext) -> Result<(), Error> {
    let now = Timestamp::now();
    let again = transaction.update::<Replayed>().set(Replayed::SETTLED, true);
    if again.filter(Replayed::DONE_AT.lte(now - APART)).exec().await? > 0 {
        return Ok(());
    }
    let row = Replayed {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        done_at: now,
        settled: false,
    };
    let target = [Replayed::TENANT_ID.key()];
    transaction.insert(row).on_conflict_do_nothing(target).exec().await.map(drop)
}

/// Chạy job [`Replay`].
pub(crate) struct Replayer(pub(crate) Arc<InventoryService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Replayer {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let Replay { at } = serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.replay_from(tenant, at).await
    }
}

/// Chạy lịch [`FIRST`].
pub(crate) struct FirstReplay(pub(crate) Arc<InventoryService>);

#[autoxide_kernel::async_trait]
impl JobHandler for FirstReplay {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let read = tenant.db().read_latest();
        if read.find::<Replayed>().filter(Replayed::SETTLED.eq(true)).exists().await? {
            return Ok(());
        }
        let transaction = tenant.db().begin_write().await?;
        queue(&self.0.jobs, &transaction, tenant).await?;
        transaction.commit().await
    }
}
