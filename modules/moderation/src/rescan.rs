//! Quét lại dữ liệu đã có, theo lô, chạy tiếp được khi đứt.
//!
//! - Một lượt là một dòng `moderation_rescan`; mỗi lô xong thì dòng ghi chỗ đang dở, nên job chạy lại (lỗi, máy chủ tắt) làm tiếp từ lô đó.
//! - Một job làm tối đa [`BATCHES`] lô hay [`SLICE`], rồi xếp job nối tiếp: không job nào chạy lâu tới mức bị cắt.
//! - Mỗi khách một lượt: lượt mới thay lượt cũ khi từ khoá đổi (phần đã quét dùng từ khoá cũ nên phải quét lại từ đầu).
//! - Tự chạy khi: từ khoá đổi, chương trình có bộ mặc định mới (hay khách mới có module này), dữ liệu vừa sang từ khách khác,
//!   module vừa bật lại sau khi lỡ event, vừa bật AI (để xếp dữ liệu đã có vào hàng chờ của nó, `ai/scan.rs`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Expr, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, Schedule};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration as Span, Timestamp};
use autoxide_kernel::unstable::content::MAX_IDS;
use modules_common::scope::{self, target};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{Item, Rescan, State};
use crate::events::{RescanRequested, RescanSnapshot};
use crate::pack::pack;
use crate::permissions::{MODERATION_MANAGE, MODERATION_READ};
use crate::registry::Known;
use crate::service::ModerationService;

// Test chạy với lô nhỏ, để phần nối tiếp được chạy thật chứ không phải tạo hàng nghìn bản ghi.
const BATCH: usize = if cfg!(test) { 2 } else { MAX_IDS };
const BATCHES: usize = if cfg!(test) { 2 } else { 100 };
const SLICE: Duration = Duration::from_secs(60);
/// Từ khoá đổi thì chờ chừng này rồi mới quét: thêm một loạt từ khoá chỉ quét một lượt.
const SETTLE_SECONDS: i64 = 30;
/// Số lượt đã xong giữ lại mỗi khách.
const KEEP: u64 = 20;

/// Trạng thái của một lượt.
pub(crate) mod status {
    pub(crate) const WAITING: &str = "waiting";
    pub(crate) const RUNNING: &str = "running";
    pub(crate) const DONE: &str = "done";
    /// Một lượt mới hơn đã thay nó.
    pub(crate) const REPLACED: &str = "replaced";
    pub(crate) const FAILED: &str = "failed";
}

/// Vì sao quét lại.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    Manual,
    Keywords,
    Defaults,
    Moved,
    /// Module vừa bật lại sau khi lỡ event.
    Missed,
    /// Vừa bật quét bằng AI (hay thêm ảnh), hay vừa xoá nó.
    Ai,
    /// Lượt mỗi ngày ([`DAILY`]).
    Daily,
}

impl Reason {
    fn as_str(self) -> &'static str {
        match self {
            Reason::Manual => "manual",
            Reason::Keywords => "keywords",
            Reason::Defaults => "defaults",
            Reason::Moved => "moved",
            Reason::Missed => "missed",
            Reason::Ai => "ai",
            Reason::Daily => "daily",
        }
    }
}

/// Làm tiếp lượt `run`, phần nối tiếp thứ `part`.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ContinueRescan {
    run: Uuid,
    part: i32,
}

impl Job for ContinueRescan {
    const KIND: &'static str = "moderation.rescan";
}

/// Lịch của core xếp cho mỗi khách một job mỗi ngày: đi lại mọi bản ghi. Có những thay đổi không event nào nói tới đúng bản ghi: banner, bộ sưu tập,
/// nhãn menu tới ngày hiện; danh mục cha hiện lại; gói của khách có lại một module; bản mới của chương trình khai trường khác đi. Bản ghi không đổi
/// thì không ghi gì và không gọi AI.
pub(crate) const DAILY: &str = "moderation.daily_rescan";

pub(crate) fn schedule() -> Schedule {
    Schedule::new(DAILY, DAILY, Duration::from_secs(86_400)).for_each_tenant()
}

pub(crate) struct DailyHandler(pub Arc<ModerationService>);

#[autoxide_kernel::async_trait]
impl JobHandler for DailyHandler {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job.tenant.as_ref();
        let tenant = tenant.ok_or_else(|| Error::internal("a daily check needs its tenant"))?;
        let transaction = tenant.db().begin_write().await?;
        start(&self.0, &transaction, tenant, Reason::Daily).await?;
        transaction.commit().await
    }
}

fn active() -> Cond<Rescan> {
    Rescan::STATUS.is_in([status::WAITING.to_owned(), status::RUNNING.to_owned()])
}

/// Dòng trạng thái của khách, đã khoá tới hết transaction; chưa có thì lập.
pub(crate) async fn lock_state(
    transaction: &TenantTx,
    tenant: &TenantContext,
) -> Result<State, Error> {
    let fresh = State {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        revision: 0,
        pack_version: String::new(),
        notified_at: None,
        notice_at: None,
    };
    let insert = transaction.insert(fresh).on_conflict_do_nothing([State::TENANT_ID.key()]);
    insert.exec().await?;
    let state = transaction.find::<State>().for_update().one().await?;
    state.ok_or_else(|| Error::internal("the state row of `moderation` just written is missing"))
}

/// Lập một lượt mới trong `transaction`. Người bấm tay khi đang có lượt chạy thì nhận lại chính lượt đó; từ khoá đổi khi lượt trước chưa bắt
/// đầu cũng vậy, vì nó đọc từ khoá lúc chạy.
pub(crate) async fn start(
    service: &ModerationService,
    transaction: &TenantTx,
    tenant: &TenantContext,
    reason: Reason,
) -> Result<Rescan, Error> {
    let state = lock_state(transaction, tenant).await?;
    let now = Timestamp::now();
    // Khoá dòng của lượt đang có: job đánh dấu "đang chạy" xong rồi mới đọc từ khoá, nên hoặc nó chờ transaction này commit và đọc từ khoá MỚI,
    // hoặc ở đây thấy nó đang chạy và lập lượt khác.
    let current = transaction.find::<Rescan>().filter(active()).order_desc(Rescan::ID);
    let current = current.for_update().all().await?.into_iter().next();
    if let Some(current) = current {
        if matches!(reason, Reason::Manual | Reason::Daily) || current.status == status::WAITING {
            return Ok(current);
        }
        let update = transaction.update::<Rescan>().filter(active());
        let update = update.set(Rescan::STATUS, status::REPLACED.to_owned());
        update.set(Rescan::UPDATED_AT, now).set(Rescan::FINISHED_AT, Some(now)).exec().await?;
    }
    let version = &pack()?.version;
    if state.pack_version != *version {
        let update = transaction.update::<State>().filter(State::ID.eq(state.id));
        update.set(State::PACK_VERSION, version.clone()).exec().await?;
    }
    let run = Rescan {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        reason: reason.as_str().to_owned(),
        status: status::WAITING.to_owned(),
        kind: String::new(),
        after_id: Uuid::nil(),
        part: 0,
        checked: 0,
        created_at: now,
        updated_at: now,
        finished_at: None,
    };
    transaction.insert(run.clone()).exec().await?;
    let at = match reason {
        Reason::Keywords => now + Span::from_secs(SETTLE_SECONDS),
        Reason::Manual
        | Reason::Defaults
        | Reason::Moved
        | Reason::Missed
        | Reason::Ai
        | Reason::Daily => now,
    };
    enqueue(service, transaction, tenant, run.id, 0, at).await?;
    // Chỉ giữ vài lượt gần nhất: đây là tiến độ, không phải sổ (event đã vào nhật ký).
    let old = transaction.find::<Rescan>().order_desc(Rescan::ID).limit(KEEP);
    if let Some((oldest,)) = old.select((Rescan::ID,)).all().await?.last() {
        transaction.delete::<Rescan>().filter(Rescan::ID.lt(*oldest)).exec().await?;
    }
    Ok(run)
}

async fn enqueue(
    service: &ModerationService,
    transaction: &TenantTx,
    tenant: &TenantContext,
    run: Uuid,
    part: i32,
    at: Timestamp,
) -> Result<(), Error> {
    // Khoá theo lượt và phần: job chạy lại sau sự cố không sinh hai phần nối tiếp.
    let options = EnqueueOptions::default().run_at(at).unique_key(format!("rescan:{run}:{part}"));
    service.jobs.enqueue(transaction, tenant, &ContinueRescan { run, part }, options).await?;
    Ok(())
}

impl ModerationService {
    /// Người có quyền bấm quét lại tất cả.
    pub(crate) async fn request_rescan(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Rescan, Error> {
        let transaction = tenant.db().begin_write().await?;
        let root = target(scope::root(tenant));
        principal.require_write_at(&transaction, &MODERATION_MANAGE, root).await?;
        let run = start(self, &transaction, tenant, Reason::Manual).await?;
        let event = RescanRequested(Change::created(RescanSnapshot { id: run.id }));
        let subject = Some(format!("moderation.rescan:{}", run.id));
        let actor = Actor::from(principal);
        self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        transaction.commit().await?;
        Ok(run)
    }

    /// Các lượt gần đây, mới trước.
    pub(crate) async fn list_rescans(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Rescan>, Error> {
        let read = tenant.db().read();
        principal.require_at(&read, &MODERATION_READ, target(scope::root(tenant))).await?;
        read.find::<Rescan>().page(Rescan::ID, page).await
    }

    /// Chưa từng quét dữ liệu đã có bằng bộ mặc định đang chạy thì lập một lượt.
    pub(crate) async fn catch_up(
        &self,
        tenant: &TenantContext,
        reason: Reason,
    ) -> Result<(), Error> {
        let version = &pack()?.version;
        let state = tenant.db().read_latest().find::<State>().one().await?;
        if state.is_some_and(|state| state.pack_version == *version) {
            return Ok(());
        }
        let transaction = tenant.db().begin_write().await?;
        // Hai event cùng lúc: bên sau thấy bên trước đã lập, dưới khoá.
        if lock_state(&transaction, tenant).await?.pack_version == *version {
            return transaction.rollback().await;
        }
        start(self, &transaction, tenant, reason).await?;
        transaction.commit().await
    }

    /// Làm một phần của lượt. `Ok` cả khi lượt đã bị thay: không còn việc gì.
    async fn continue_rescan(
        &self,
        tenant: &TenantContext,
        job: &ContinueRescan,
    ) -> Result<(), Error> {
        let mine = || active_part(job);
        let read = tenant.db().read_latest();
        let run = read.find::<Rescan>().filter(mine()).one().await?;
        let Some(run) = run else { return Ok(()) };
        // Đánh dấu đang chạy TRƯỚC khi đọc từ khoá: từ khoá đổi từ lúc này thì `start` lập lượt mới, không thì lô đang quét bằng từ khoá cũ bị
        // bỏ sót.
        if !self.progress(tenant, job, &run.kind, run.after_id, 0).await? {
            return Ok(());
        }
        // Module mà gói của khách tạm không có thì để yên: mục đã có của nó không bị đóng.
        let kinds = self.registry.kinds_for(tenant).await?;
        // Loại đang dở không còn (module vừa bị tắt): quét lại từ đầu, không bỏ sót.
        let at = kinds.iter().position(|known| known.kind.key() == run.kind);
        let mut after = if at.is_some() { run.after_id } else { Uuid::nil() };
        let (started, mut batches) = (Instant::now(), 0);
        for known in kinds.iter().skip(at.unwrap_or(0)) {
            let key = known.kind.key();
            loop {
                if batches == BATCHES || started.elapsed() > SLICE {
                    return self.hand_over(tenant, job).await;
                }
                batches += 1;
                let ids = known.contents.ids_after(tenant, key, after, BATCH).await?;
                let Some(last) = ids.last().copied() else { break };
                self.check(tenant, *known, &ids).await?;
                let count = i64::try_from(ids.len()).map_err(Error::internal)?;
                if !self.progress(tenant, job, key, last, count).await? {
                    return Ok(());
                }
                after = last;
            }
            self.close_gone(tenant, *known).await?;
            self.forget_gone(tenant, *known, u64::try_from(BATCH).map_err(Error::internal)?)
                .await?;
            after = Uuid::nil();
        }
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        let update = transaction.update::<Rescan>().filter(mine());
        let update = update.set(Rescan::STATUS, status::DONE.to_owned());
        update.set(Rescan::UPDATED_AT, now).set(Rescan::FINISHED_AT, Some(now)).exec().await?;
        transaction.commit().await?;
        let checked = read.find::<Rescan>().filter(Rescan::ID.eq(job.run)).one().await?;
        let checked = checked.map_or(0, |run| run.checked);
        tracing::info!(run = %job.run, checked, "every old record was checked again");
        Ok(())
    }

    /// Ghi chỗ đang dở. `false`: lượt đã bị thay.
    async fn progress(
        &self,
        tenant: &TenantContext,
        job: &ContinueRescan,
        kind: &str,
        after: Uuid,
        count: i64,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let update = transaction.update::<Rescan>().filter(active_part(job));
        let written = update
            .set(Rescan::STATUS, status::RUNNING.to_owned())
            .set(Rescan::KIND, kind.to_owned())
            .set(Rescan::AFTER_ID, after)
            .set_expr(Rescan::CHECKED, Rescan::CHECKED.expr() + Expr::value(count))
            .set(Rescan::UPDATED_AT, Timestamp::now())
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(written == 1)
    }

    async fn hand_over(&self, tenant: &TenantContext, job: &ContinueRescan) -> Result<(), Error> {
        let part = job.part + 1;
        let transaction = tenant.db().begin_write().await?;
        let update = transaction.update::<Rescan>().filter(active_part(job));
        if update.set(Rescan::PART, part).exec().await? == 0 {
            return transaction.rollback().await;
        }
        enqueue(self, &transaction, tenant, job.run, part, Timestamp::now()).await?;
        transaction.commit().await
    }

    /// Bỏ mục của bản ghi không còn, kể cả mục đã nói không sao: event xoá có thể đã lỡ trong lúc module này bị tắt, và dấu băm không được
    /// sống mãi hơn bản ghi. Bản ghi đang trong thùng rác cũng không nạp ra được, nên lấy ra sau lượt này thì phải xem lại.
    ///
    /// Chỉ xoá dòng đúng như vừa đọc, rồi quét lại chính các bản ghi đó: bản ghi có thể vừa được lấy ra khỏi thùng rác giữa lúc nạp và lúc xoá.
    async fn close_gone(&self, tenant: &TenantContext, known: Known<'_>) -> Result<(), Error> {
        let mut after = Uuid::nil();
        let read = tenant.db().read_latest();
        loop {
            let find = read
                .find::<Item>()
                .filter(Item::KIND.eq(known.kind.key().to_owned()))
                .filter(Item::ID.gt(after))
                .order_asc(Item::ID)
                .limit(u64::try_from(BATCH).map_err(Error::internal)?);
            let columns = (Item::ID, Item::RECORD_ID, Item::UPDATED_AT);
            let mut rows: Vec<(Uuid, Uuid, Timestamp)> = find.select(columns).all().await?;
            let Some((last, ..)) = rows.last() else { return Ok(()) };
            after = *last;
            let ids: Vec<Uuid> = rows.iter().map(|(_, record, _)| *record).collect();
            let there = known.load(tenant, &ids).await?;
            rows.retain(|(_, record, _)| !there.contains_key(record));
            if rows.is_empty() {
                continue;
            }
            let transaction = tenant.db().begin_write().await?;
            for (id, _, read_at) in &rows {
                let same = Item::UPDATED_AT.eq(*read_at);
                transaction.delete::<Item>().filter(Item::ID.eq(*id)).filter(same).exec().await?;
            }
            transaction.commit().await?;
            let ids: Vec<Uuid> = rows.iter().map(|(_, record, _)| *record).collect();
            self.check(tenant, known, &ids).await?;
        }
    }
}

fn active_part(job: &ContinueRescan) -> Cond<Rescan> {
    Cond::all().with(Rescan::ID.eq(job.run)).with(Rescan::PART.eq(job.part)).with(active())
}

pub(crate) struct RescanHandler(pub Arc<ModerationService>);

#[autoxide_kernel::async_trait]
impl JobHandler for RescanHandler {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (tenant, work) = of(job)?;
        self.0.continue_rescan(tenant, &work).await
    }

    // Hết lượt thử: ghi là hỏng để không ai chờ mãi, và để lần bấm sau lập lượt mới.
    async fn gave_up(&self, job: &JobContext, _: &str) {
        let failed = async {
            let (tenant, work) = of(job)?;
            let now = Timestamp::now();
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<Rescan>().filter(active_part(&work));
            let update = update.set(Rescan::STATUS, status::FAILED.to_owned());
            update.set(Rescan::UPDATED_AT, now).set(Rescan::FINISHED_AT, Some(now)).exec().await?;
            transaction.commit().await
        };
        if let Err(error) = failed.await {
            tracing::error!(
                code = error.code(),
                "a failed check of old records could not be marked"
            );
        }
    }
}

fn of(job: &JobContext) -> Result<(&TenantContext, ContinueRescan), Error> {
    let work = serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
    let tenant = job.tenant.as_ref();
    Ok((tenant.ok_or_else(|| Error::internal("a check of old records needs its tenant"))?, work))
}
