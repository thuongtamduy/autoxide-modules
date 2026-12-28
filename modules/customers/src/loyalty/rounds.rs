//! Việc mỗi ngày chạm tới nhiều hội viên: bỏ điểm quá hạn, báo điểm sắp hết hạn, xét hạng.
//!
//! Mỗi việc là một vòng riêng, đi theo ID khách. Một job chỉ đi một chặng ([`PAGES`] lô, không quá [`RUN`]) rồi xếp job cho chặng sau: core dừng một job sau vài phút, mà một chương trình có thể có hàng trăm nghìn hội viên cùng hết hạn cuối tháng.
//! Vòng này chậm hay hỏng không giữ vòng kia lại, và một hội viên hỏng không giữ người sau: người đó thành job riêng, core thử lại nhiều lần rồi báo người vận hành.

use std::time::{Duration as StdDuration, Instant};

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{EnqueueOptions, Job};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::book::Book;
use super::daily::ROUND;
use super::entity::{Bucket, Member};
use super::notice::Notices;
use super::program::rules_on;
use super::walk::{Leg, Walk};
use crate::entity::Customer;
use crate::law::today;
use crate::service::CustomerService;

/// Số khách mỗi lần tìm. Test chạy với lô nhỏ, để phần nhiều lô, nhiều chặng được chạy thật.
pub(crate) const BATCH: u64 = if cfg!(test) { 2 } else { 200 };
/// Một chặng đi chừng này lô, và không quá chừng này lâu.
pub(crate) const PAGES: usize = if cfg!(test) { 2 } else { 50 };
const RUN: StdDuration = StdDuration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Round {
    /// Bỏ điểm đã quá hạn.
    Expire,
    /// Báo điểm sắp hết hạn.
    Expiring,
    /// Báo điểm vừa quay về với hạn gần.
    Returned,
    /// Xét hạng của ai hết hạn giữ, và của mọi người khi quy tắc vừa đổi.
    Review,
}

/// Một chặng.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Stretch {
    pub round: Round,
    /// Khách cuối của chặng trước.
    pub after: Uuid,
    /// Chỉ làm cho khách này: lượt đi chung không làm được.
    pub only: Option<Uuid>,
}

impl Job for Stretch {
    const KIND: &'static str = ROUND;
}

impl CustomerService {
    /// Mọi việc đầu ngày, trong MỘT transaction: chạy lại job đầu ngày không xếp thiếu hay thừa vòng nào.
    pub(crate) async fn plan_day(&self, tenant: &TenantContext) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let (after, only) = (Uuid::nil(), None);
        for round in [Round::Expire, Round::Expiring, Round::Returned, Round::Review] {
            let first = Stretch { round, after, only };
            self.jobs.enqueue(&transaction, tenant, &first, EnqueueOptions::default()).await?;
        }
        let recent = Leg { walk: Walk::Recent, after };
        self.jobs.enqueue(&transaction, tenant, &recent, EnqueueOptions::default()).await?;
        transaction.commit().await
    }

    /// Xếp các chặng `stretches`.
    async fn plan_stretches(
        &self,
        tenant: &TenantContext,
        stretches: &[Stretch],
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        for one in stretches {
            self.jobs.enqueue(&transaction, tenant, one, EnqueueOptions::default()).await?;
        }
        transaction.commit().await
    }

    /// Xét hạng của mọi người cần xét, từ đầu.
    pub(crate) async fn plan_review(&self, tenant: &TenantContext) -> Result<(), Error> {
        let first = Stretch { round: Round::Review, after: Uuid::nil(), only: None };
        self.plan_stretches(tenant, &[first]).await
    }

    /// Đi một chặng rồi xếp chặng sau.
    pub(crate) async fn go_round(
        &self,
        tenant: &TenantContext,
        notices: &Notices,
        stretch: Stretch,
    ) -> Result<(), Error> {
        let round = stretch.round;
        if let Some(id) = stretch.only {
            return self.do_round(tenant, notices, round, id).await;
        }
        let (started, mut after) = (Instant::now(), stretch.after);
        // Người hỏng và chặng sau được xếp cùng một transaction ở cuối: chặng này dừng giữa chừng thì chạy lại từ đầu chặng, không xếp trùng.
        let mut next = Vec::new();
        for page in 1.. {
            let found = self.due_in(tenant, notices, round, after).await?;
            let Some(last) = found.last() else { break };
            after = *last;
            for id in &found {
                if let Err(error) = self.do_round(tenant, notices, round, *id).await {
                    tracing::warn!(code = error.code(), customer = %id, ?round, "a member is tried again on their own");
                    next.push(Stretch { only: Some(*id), ..stretch });
                }
            }
            if page >= PAGES || started.elapsed() > RUN {
                next.push(Stretch { after, ..stretch });
                break;
            }
        }
        if next.is_empty() { Ok(()) } else { self.plan_stretches(tenant, &next).await }
    }

    /// Các khách sau `after` mà vòng này phải làm, theo ID.
    async fn due_in(
        &self,
        tenant: &TenantContext,
        notices: &Notices,
        round: Round,
        after: Uuid,
    ) -> Result<Vec<Uuid>, Error> {
        let (read, today) = (tenant.db().read_latest(), today());
        let found = match round {
            Round::Expiring | Round::Returned => {
                return notices.to_tell(tenant, round, after).await;
            }
            Round::Expire => {
                let find = read.find::<Bucket>().filter(Bucket::POINTS.gt(0));
                let find = find.filter(Bucket::EXPIRES_ON.lt(today));
                let find = find.filter(Bucket::CUSTOMER_ID.gt(after));
                let find = find.select((Bucket::CUSTOMER_ID,)).group_by(Bucket::CUSTOMER_ID);
                find.order_asc(Bucket::CUSTOMER_ID).limit(BATCH).all().await?
            }
            Round::Review => {
                let Some(rules) = rules_on(&read, today).await? else { return Ok(Vec::new()) };
                let due = Cond::any()
                    .with(Member::TIER_UNTIL.lt(Some(today)))
                    .with(Member::EARNED_UNTIL.lt(Some(today)))
                    .with(Member::REVIEWED_VERSION.is_null())
                    .with(Member::REVIEWED_VERSION.ne(Some(rules.version.id)));
                let find = read.find::<Member>().filter(Member::LEFT_AT.is_null()).filter(due);
                let find = find.filter(Member::CUSTOMER_ID.gt(after));
                let find = find.order_asc(Member::CUSTOMER_ID).limit(BATCH);
                find.select((Member::CUSTOMER_ID,)).all().await?
            }
        };
        Ok(found.into_iter().map(|(id,)| id).collect())
    }

    async fn do_round(
        &self,
        tenant: &TenantContext,
        notices: &Notices,
        round: Round,
        id: Uuid,
    ) -> Result<(), Error> {
        match round {
            Round::Expiring | Round::Returned => notices.tell_expiring(tenant, round, id).await,
            Round::Expire => self.expire_points(tenant, id).await,
            Round::Review => self.review_one(tenant, id).await,
        }
    }

    /// Bỏ điểm đã quá hạn của một khách.
    async fn expire_points(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let find = transaction.find::<Customer>().filter(Customer::ID.eq(id));
            let Some(customer) = find.for_update().one().await? else { return Ok(()) };
            let actor = Actor::system();
            // Mở sổ là bỏ điểm quá hạn.
            let book = Book::open(&transaction, tenant, &actor, customer.id, today()).await?;
            let Some(book) = book else { return Ok(()) };
            let (change, member) = book.close().await?;
            let told = (change, member.points);
            self.tell_points(&transaction, tenant, actor, &customer, told, None).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }

    async fn review_one(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let find = transaction.find::<Customer>().filter(Customer::ID.eq(id));
            let Some(customer) = find.for_update().one().await? else { return Ok(()) };
            let find = transaction.find::<Member>().filter(Member::CUSTOMER_ID.eq(id));
            let Some(member) = find.one().await? else { return Ok(()) };
            let today = today();
            let Some(rules) = rules_on(&transaction, today).await? else { return Ok(()) };
            self.review_member(&transaction, tenant, &customer, member, &rules, today).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }
}
