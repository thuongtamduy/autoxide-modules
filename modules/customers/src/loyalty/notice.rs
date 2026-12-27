//! Báo cho chính người mua có tài khoản, qua module `notifications` của core ("nếu có"): lên, xuống hạng; điểm sắp hết hạn. Chỉ báo trong ứng dụng: đây là tin về chương trình họ tham gia,
//! không phải thư quảng cáo, và ở đây không có lời đồng ý nhận quảng cáo nào.
//!
//! Không báo nhân viên việc gì: mọi việc của chương trình tự chạy, không có gì chờ người xử lý.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Duration, Timestamp};
use autoxide_notifications::api::{
    Category, Channel, Notification, NotificationKind, NotificationTemplate, Notifier, Recipient,
};
use uuid::Uuid;

use super::entity::{Bucket, Fact, fact};
use super::program::rules_on;
use crate::entity::Customer;
use crate::law::today;

/// Báo trước chừng này ngày.
pub(crate) const NOTICE_DAYS: i64 = 30;
/// Lượt đầu ngày lỡ vài hôm thì vẫn báo bù.
const CATCH_UP_DAYS: i64 = 7;
/// Trang của người mua mở từ thông báo; website phải có trang này (`docs/DECISIONS.md`).
const PAGE: &str = "/account/membership";
const BATCH: u64 = if cfg!(test) { 2 } else { 200 };

pub(crate) const TIER_UP: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    NotificationTemplate::new(
        "customers.tier_up",
        "You are now {tier}",
        "Your purchases took you to the tier {tier}. Open your membership to see what it gives you and until when.",
        "You are now {tier}",
    ),
)
.server_only();

pub(crate) const TIER_DOWN: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    NotificationTemplate::new(
        "customers.tier_down",
        "Your membership tier changed",
        "Open your membership to see the tier you have now and what the next one needs.",
        "Your membership tier changed",
    ),
)
.server_only();

pub(crate) const POINTS_EXPIRING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    NotificationTemplate::new(
        "customers.points_expiring",
        "{points} points expire on {day}",
        "{points} of your points can be used until {day}. After that day they are gone.",
        "{points} points expire on {day}",
    ),
)
.server_only();

#[derive(Clone)]
pub(crate) struct Notices(Option<Arc<dyn Notifier>>);

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<Notices, Error> {
    let notices = Notices(context.optional::<dyn Notifier>()?);
    if let Some(notifier) = &notices.0 {
        for kind in [TIER_UP, TIER_DOWN, POINTS_EXPIRING] {
            notifier.declare(kind)?;
        }
        let listener = Arc::new(TierListener(notices.clone()));
        context.subscribe(Subscription::new("customers.tier_changed", listener))?;
    }
    Ok(notices)
}

impl Notices {
    /// Gửi cho tài khoản `user`. Tài khoản không có ở khách thuê này (nhánh đã tách, tài khoản ở lại) thì thôi.
    async fn tell(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        kind: NotificationKind,
        params: serde_json::Value,
        key: &str,
    ) -> Result<(), Error> {
        let Some(notifier) = &self.0 else { return Ok(()) };
        let message = Notification::new(kind.key(), Recipient::User(user), params, key).link(PAGE);
        match notifier.notify(tenant.id(), message).await {
            Err(error) if error.code() != "notifications.recipient_unknown" => Err(error),
            _ => Ok(()),
        }
    }

    /// Báo ai có điểm hết hạn trong [`NOTICE_DAYS`] ngày tới, và ai vừa có điểm quay về với hạn gần hơn thế. Mỗi ngày hết hạn một tin: khoá của tin là khách và ngày đó.
    pub(crate) async fn expiring_soon(&self, tenant: &TenantContext) -> Result<(), Error> {
        if self.0.is_none() {
            return Ok(());
        }
        let today = today();
        let last = today.checked_add_days(NOTICE_DAYS).unwrap_or(today);
        let first = last.checked_sub_days(CATCH_UP_DAYS).unwrap_or(today);
        let since = Timestamp::now() - Duration::from_days(CATCH_UP_DAYS);
        let mut failed = None;
        for returned in [false, true] {
            let from = if returned { today } else { first };
            let mut after = Uuid::nil();
            loop {
                let read = tenant.db().read_latest();
                let ids = if returned {
                    let find = read.find::<Fact>().filter(Fact::KIND.eq(fact::BACK.to_owned()));
                    let find = find.filter(Fact::HAPPENED_AT.gte(since));
                    let find = find.filter(Fact::EXPIRES_ON.gte(from));
                    let find = find.filter(Fact::EXPIRES_ON.lt(first));
                    let find = find.filter(Fact::CUSTOMER_ID.gt(after));
                    let find = find.select((Fact::CUSTOMER_ID,)).group_by(Fact::CUSTOMER_ID);
                    find.order_asc(Fact::CUSTOMER_ID).limit(BATCH).all().await?
                } else {
                    let find = read.find::<Bucket>().filter(Bucket::POINTS.gt(0));
                    let find = find.filter(Bucket::EXPIRES_ON.gte(from));
                    let find = find.filter(Bucket::EXPIRES_ON.lte(last));
                    let find = find.filter(Bucket::CUSTOMER_ID.gt(after));
                    let find = find.select((Bucket::CUSTOMER_ID,)).group_by(Bucket::CUSTOMER_ID);
                    find.order_asc(Bucket::CUSTOMER_ID).limit(BATCH).all().await?
                };
                let Some((next,)) = ids.last() else { break };
                after = *next;
                let ids = ids.into_iter().map(|(id,)| id).collect();
                // Một người không gửi được thì những người sau vẫn được báo.
                if let Err(error) = self.tell_expiring(tenant, ids, (from, last)).await? {
                    failed.get_or_insert(error);
                }
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// Báo cho các khách `ids` điểm hết hạn từ ngày `from` tới `last`. Lỗi bên trong: có người chưa được báo.
    async fn tell_expiring(
        &self,
        tenant: &TenantContext,
        ids: Vec<Uuid>,
        (from, last): (Date, Date),
    ) -> Result<Result<(), Error>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Customer>().filter(Customer::ID.is_in(ids));
        let find = find.filter(Customer::USER_ID.is_not_null());
        let mut told = Ok(());
        for (id, user) in find.select((Customer::ID, Customer::USER_ID)).all().await? {
            let Some(user) = user else { continue };
            let find = read.find::<Bucket>().filter(Bucket::CUSTOMER_ID.eq(id));
            let find = find.filter(Bucket::POINTS.gt(0)).filter(Bucket::EXPIRES_ON.gte(from));
            let buckets = find.filter(Bucket::EXPIRES_ON.lte(last)).all().await?;
            let mut days: BTreeMap<Date, i64> = BTreeMap::new();
            for one in buckets {
                *days.entry(one.expires_on).or_default() += one.points;
            }
            for (day, points) in days {
                let params = serde_json::json!({"points": points, "day": day.format("%d/%m/%Y")});
                let key = format!("points-expiring:{id}:{}", day.format("%Y-%m-%d"));
                if let Err(error) = self.tell(tenant, user, POINTS_EXPIRING, params, &key).await {
                    tracing::warn!(code = error.code(), "a member was not told about points");
                    told = Err(error);
                }
            }
        }
        Ok(told)
    }
}

struct TierListener(Notices);

#[autoxide_kernel::async_trait]
impl EventHandler for TierListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let payload = &event.payload;
        let id = |field: &str| payload[field].as_str().and_then(|raw| Uuid::parse_str(raw).ok());
        let customer = id("customer_id");
        let customer = customer.ok_or_else(|| Error::internal("a tier event has no customer"))?;
        // Tự rời, hay vừa gộp hồ sơ: họ, hay nhân viên đang nói chuyện với họ, đã biết.
        if !matches!(payload["cause"].as_str(), Some("reached" | "not_kept" | "staff" | "removed"))
        {
            return Ok(());
        }
        let read = event.tenant.db().read_latest();
        let find = read.find::<Customer>().filter(Customer::ID.eq(customer));
        let user = find.one().await?.and_then(|customer| customer.user_id);
        let Some(user) = user else { return Ok(()) };
        let key = format!("tier:{}", event.id);
        if payload["up"] != true {
            let params = serde_json::json!({});
            return self.0.tell(&event.tenant, user, TIER_DOWN, params, &key).await;
        }
        let rules = rules_on(&read, today()).await?;
        let name = rules.as_ref().and_then(|rules| rules.tier(id("to_tier_id")));
        // Quy tắc vừa đổi và hạng này không còn tên: tin sau sẽ nói hạng mới.
        let Some(tier) = name else { return Ok(()) };
        let params = serde_json::json!({"tier": tier.name});
        self.0.tell(&event.tenant, user, TIER_UP, params, &key).await
    }
}
