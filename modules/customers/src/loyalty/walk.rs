//! Đi lại nhiều đơn để khớp sổ điểm với `orders`: khi tin về đơn có thể đã thất lạc, hay đơn và khách vừa về cùng một khách thuê.
//!
//! Mỗi job chỉ đi một chặng ([`RUN`]) rồi xếp job cho chặng sau, kèm chỗ đã tới: cửa hàng có một triệu đơn cũng đi hết, máy chủ dừng giữa chừng thì làm tiếp từ chặng đó chứ không từ đầu.

use std::collections::BTreeSet;
use std::time::{Duration as StdDuration, Instant};

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::daily::CATCH_UP;
use super::entity::{PointsOrder, order_status};
use crate::api::{PURCHASES_MAX, Purchases};
use crate::law::today;
use crate::service::CustomerService;

/// Lần đặt chưa thành sau chừng này mà `orders` không biết nó: đã bị bỏ.
const LOST: Duration = Duration::from_hours(1);
/// Đơn hoàn tất còn được đối soát mỗi ngày trong chừng này ngày.
const LATE_DAYS: i64 = 45;
/// Số đơn hỏi `orders` mỗi lần. Test chạy với lô nhỏ, để phần nhiều lô được chạy thật.
const ASKED: usize = if cfg!(test) { 2 } else { PURCHASES_MAX };
/// Một chặng đi chừng này lô, và không quá chừng này lâu: xa dưới giờ mà core dừng một job.
const PAGES: usize = if cfg!(test) { 2 } else { 100 };
const RUN: StdDuration = StdDuration::from_secs(60);

/// Đi những đơn nào.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Walk {
    /// Mọi đơn có khách mà `orders` biết, kể cả đơn chưa có trong sổ: sau khi gộp khách thuê, hay khi một trong hai module vừa chạy lại. Rồi tới [`Walk::Booked`].
    #[default]
    Everything,
    /// Mọi đơn trong sổ: `orders` có thể không còn ghi đơn là của ai (dữ liệu người mua đã xoá theo yêu cầu).
    Booked,
    /// Đơn chưa xong trong sổ, và đơn hoàn tất trong [`LATE_DAYS`] ngày qua: tin trả hàng, đảo tiền của chúng có thể đã thất lạc.
    Recent,
    /// Lần đặt chưa thành đã lâu.
    Lost,
    /// Đúng một đơn ([`Leg::after`]) mà lượt đi hết mọi đơn không ghi được: job riêng, core thử lại nhiều lần rồi báo người vận hành.
    One,
}

/// Một chặng. Core tự xếp loại job này, với thân rỗng, khi module chạy lại.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Leg {
    pub walk: Walk,
    /// Đơn cuối của chặng trước.
    pub after: Uuid,
}

impl Job for Leg {
    const KIND: &'static str = CATCH_UP;
}

impl CustomerService {
    /// Xếp một lượt đi từ đầu. Đang có lượt khác thì vẫn xếp: nó có thể đã đi qua đơn vừa đổi, và đi hai lần không đổi gì.
    pub(crate) async fn plan_walk(&self, tenant: &TenantContext, walk: Walk) -> Result<(), Error> {
        self.plan(tenant, Leg { walk, after: Uuid::nil() }).await
    }

    async fn plan(&self, tenant: &TenantContext, leg: Leg) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        self.jobs.enqueue(&transaction, tenant, &leg, EnqueueOptions::default()).await?;
        transaction.commit().await
    }

    /// Đi một chặng rồi xếp chặng sau. `false`: đã tới đơn cuối.
    pub(crate) async fn walk_on(&self, tenant: &TenantContext, leg: Leg) -> Result<bool, Error> {
        let next = match (self.walk(tenant, leg).await?, leg.walk) {
            (Some(after), _) => Leg { after, ..leg },
            (None, Walk::Everything) => Leg { walk: Walk::Booked, after: Uuid::nil() },
            (None, _) => return Ok(false),
        };
        self.plan(tenant, next).await?;
        Ok(true)
    }

    /// Đi một chặng. Trả đơn cuối đã đi; `None`: hết đơn.
    pub(crate) async fn walk(
        &self,
        tenant: &TenantContext,
        leg: Leg,
    ) -> Result<Option<Uuid>, Error> {
        let Some(purchases) = self.purchases() else { return Ok(None) };
        if leg.walk == Walk::One {
            for purchase in purchases.purchases(tenant, &[leg.after]).await? {
                self.settle_purchase(tenant, &purchase, true).await?;
            }
            return Ok(None);
        }
        let started = Instant::now();
        let mut after = leg.after;
        for _ in 0..PAGES {
            let page = match leg.walk {
                Walk::Everything => self.walk_known(tenant, &**purchases, after).await?,
                walk => self.walk_book(tenant, &**purchases, walk, after).await?,
            };
            let Some(last) = page else { return Ok(None) };
            after = last;
            if started.elapsed() > RUN {
                break;
            }
        }
        Ok(Some(after))
    }

    /// Một trang đơn mà `orders` biết.
    async fn walk_known(
        &self,
        tenant: &TenantContext,
        purchases: &dyn Purchases,
        after: Uuid,
    ) -> Result<Option<Uuid>, Error> {
        let ids = purchases.ids_after(tenant, after).await?;
        for ids in ids.chunks(ASKED) {
            for purchase in purchases.purchases(tenant, ids).await? {
                if let Err(error) = self.settle_purchase(tenant, &purchase, true).await {
                    // Không lượt nào sau này chắc chắn đi qua đơn này nữa.
                    later(Err(error), purchase.id);
                    self.plan(tenant, Leg { walk: Walk::One, after: purchase.id }).await?;
                }
            }
        }
        Ok(ids.last().copied())
    }

    /// Một trang đơn trong sổ.
    async fn walk_book(
        &self,
        tenant: &TenantContext,
        purchases: &dyn Purchases,
        walk: Walk,
        after: Uuid,
    ) -> Result<Option<Uuid>, Error> {
        let old = Timestamp::now() - LOST;
        let read = tenant.db().read_latest();
        let find = read.find::<PointsOrder>().filter(PointsOrder::ID.gt(after));
        let open = PointsOrder::STATUS.eq(order_status::OPEN.to_owned());
        let find = match walk {
            Walk::Lost => {
                let find = find.filter(open).filter(PointsOrder::PLACED.eq(false));
                find.filter(PointsOrder::CREATED_AT.lte(old))
            }
            Walk::Booked => find,
            _ => {
                let since = today().checked_sub_days(LATE_DAYS).unwrap_or_default();
                let late = Cond::all()
                    .with(PointsOrder::STATUS.eq(order_status::DONE.to_owned()))
                    .with(PointsOrder::COUNTED_ON.gte(Some(since)));
                find.filter(Cond::any().with(open).with(late))
            }
        };
        let limit = u64::try_from(ASKED).unwrap_or(1);
        let rows = find.order_asc(PointsOrder::ID).limit(limit).all().await?;
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let known = purchases.purchases(tenant, &ids).await?;
        let found: BTreeSet<Uuid> = known.iter().map(|purchase| purchase.id).collect();
        for purchase in &known {
            let settled = self.settle_purchase(tenant, purchase, false).await;
            if settled.is_err() && walk == Walk::Booked {
                self.plan(tenant, Leg { walk: Walk::One, after: purchase.id }).await?;
            }
            later(settled, purchase.id);
        }
        for row in rows.iter().filter(|row| !row.placed && row.created_at <= old) {
            if found.contains(&row.id) {
                continue;
            }
            // Nút bán không còn ở khách thuê này: lần đặt đã đi theo nó lúc tách, và có thể đã thành ở đó. Giữ điểm lại.
            let unit = OrgId::from_uuid(row.unit_id);
            if OrgTree::contains(&read, tenant.id(), unit).await? {
                later(self.drop_purchase(tenant, row.id).await, row.id);
            }
        }
        Ok(ids.last().copied())
    }
}

/// Một đơn hỏng không chặn các đơn khác: ghi log, lượt sau làm lại.
fn later(result: Result<(), Error>, order: Uuid) {
    if let Err(error) = result {
        tracing::warn!(code = error.code(), %order, "the points of an order are checked again later");
    }
}
