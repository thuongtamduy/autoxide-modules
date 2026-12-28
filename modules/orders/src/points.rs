//! Điểm thưởng của khách trên đơn, qua `customers::api::Loyalty`: module này không biết quy tắc nào của chương trình, chỉ hỏi "chừng này điểm bớt được bao nhiêu ở dòng nào", báo lúc đặt và lúc bỏ
//! lần đặt, và trả lời các câu hỏi về đơn.
//!
//! Điểm đứng SAU mọi khoản giảm khác trên tiền hàng, trước phí giao: hạn mức giảm giá của luật tính chung mọi khoản trên cùng một món, nên điểm chỉ lấy phần chỗ còn lại. Không bao giờ trừ vào phí giao.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use catalog::api::MAX_IDS;
use customers::api::{
    PURCHASES_MAX, PointsLine, PointsOffer, PointsQuery, PointsSpent, Purchase, PurchasePart,
    Purchases,
};
use modules_common::{caller, scope};
use modules_money::Money;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::balance;
use crate::entity::{Line, Order, OrderDiscount, Part, line_kind, status};
use crate::pricing::PricedLine;
use crate::purchase::Applied;
use crate::read::{parts_by_order, placed};
use crate::service::OrderService;
use crate::totals::{self, Cut, DraftLine, Rules, unexpected};

/// `OrderDiscount::source` của khoản trả bằng điểm.
pub(crate) const POINTS: &str = "points";

/// Lời giải thích chép vào đơn, theo ngôn ngữ của người mua.
fn explained(points: i64, locale: Option<&str>) -> String {
    if locale.is_some_and(|locale| locale.starts_with("en")) {
        format!("{points} points used")
    } else {
        format!("Dùng {points} điểm")
    }
}

/// Khoản trả bằng điểm thành phép trừ và dòng ghi vào đơn.
pub(crate) fn applied(offer: &PointsOffer, locale: Option<&str>) -> Option<(Cut, Applied)> {
    if offer.used == 0 {
        return None;
    }
    let row = Applied {
        source: POINTS,
        code: None,
        label: offer.label.chars().take(crate::text::NAME_MAX).collect(),
        amount_minor: 0,
        on_shipping: false,
        reference: None,
        base_minor: None,
        explanation: Some(explained(offer.used, locale)),
        points: Some(offer.used),
        lines: offer.lines.clone(),
    };
    Some((Cut::Lines(offer.lines.clone()), row))
}

/// Nhân viên trả đơn bằng điểm của khách: đó là tiêu thứ của người khác, nên cần quyền riêng ở nút của khách, và không giao cho AI agent.
pub(crate) async fn may_spend(
    principal: &Principal,
    tenant: &TenantContext,
    unit: Uuid,
) -> Result<(), Error> {
    if caller::kind(principal) == ActorKind::Agent {
        return Err(Error::forbidden(
            "orders.points_need_person",
            "An AI agent may not spend the points of a customer. A person enters this order, or the buyer orders it.",
        ));
    }
    let read = tenant.db().read_latest();
    principal.require_at(&read, &customers::api::REDEEM, scope::target(unit)).await
}

/// Lần mua đang xét, như phần điểm cần.
pub(crate) struct Buying<'a> {
    pub customer: Option<Uuid>,
    pub currency: Currency,
    /// Các dòng mua được, và bản nháp của chúng, cùng thứ tự.
    pub good: &'a [PricedLine],
    pub drafts: &'a [DraftLine],
    /// Mọi khoản giảm khác trên tiền hàng.
    pub cuts: &'a [Cut],
    pub rules: Rules,
    pub wanted: Option<i64>,
    pub locale: Option<&'a str>,
    pub preview: bool,
}

impl OrderService {
    /// Điểm của người mua bớt được bao nhiêu. `None`: họ không có điểm nào để nói tới.
    pub(crate) async fn points_offer(
        &self,
        tenant: &TenantContext,
        buying: Buying<'_>,
    ) -> Result<Option<PointsOffer>, Error> {
        let wanted = buying.wanted.unwrap_or(0);
        if wanted < 0 {
            let problem = FieldError::new("points", "range", "must not be negative");
            return Err(Error::validation(vec![problem]));
        }
        let currency = buying.currency;
        let (Some(customer), false) = (buying.customer, buying.drafts.is_empty()) else {
            if wanted > 0 && !buying.preview {
                return Err(Error::conflict(
                    "orders.no_points",
                    "Only a customer with a profile, signed in or chosen by staff, can pay with points.",
                ));
            }
            return Ok(None);
        };
        let left = totals::total(currency, buying.drafts, None, buying.cuts, buying.rules)?;
        let mut lines = Vec::with_capacity(buying.good.len());
        for (line, parts) in buying.good.iter().zip(&left.lines) {
            let amount = totals::add(currency, parts.iter().map(|part| part.total_minor))?;
            let plain = totals::add(currency, parts.iter().map(|part| part.amount_minor))?;
            // Giá ngay trước mọi khuyến mại, cả giá tạm thời của hàng.
            let regular = line.price.as_ref().and_then(|price| price.regular_minor);
            let regular = regular.map(|one| totals::times(currency, one, line.quantity));
            let normal = regular.transpose()?.map_or(plain, |regular| regular.max(plain));
            let groups = line.conditions.as_ref().map(|rules| rules.groups.clone());
            lines.push(PointsLine::new(amount, normal, groups.unwrap_or_default()));
        }
        let query = PointsQuery::new(customer, currency, wanted, &lines);
        let query = query.looking(buying.preview).in_language(buying.locale);
        self.loyalty.price_points(tenant, query).await
    }

    /// Báo lần đặt `order` cho chương trình của khách: lấy điểm, và để đơn này được tích điểm sau. Gọi lại bao nhiêu lần cũng được.
    pub(crate) async fn open_points(
        &self,
        tenant: &TenantContext,
        order: &Order,
    ) -> Result<(), Error> {
        if order.customer_id.is_none() {
            return Ok(());
        }
        let read = tenant.db().read_latest();
        let find = read.find::<OrderDiscount>().filter(OrderDiscount::ORDER_ID.eq(order.id));
        let find = find.filter(OrderDiscount::SOURCE.eq(POINTS.to_owned()));
        let used = find.one().await?;
        let spent = used.map(|row| PointsSpent {
            points: row.points.unwrap_or_default(),
            amount_minor: row.amount_minor,
        });
        for purchase in self.purchases_of(tenant, vec![order.clone()]).await? {
            self.loyalty.open_order(tenant, &purchase, spent).await?;
        }
        Ok(())
    }

    /// Các đơn có khách, như `customers` cần: hàng đã tách combo, tiền đã trả lại, phần trả bằng điểm của từng món.
    async fn purchases_of(
        &self,
        tenant: &TenantContext,
        orders: Vec<Order>,
    ) -> Result<Vec<Purchase>, Error> {
        let read = tenant.db().read_latest();
        let ids: Vec<Uuid> = orders.iter().map(|order| order.id).collect();
        let mut parts = parts_by_order(&read, &ids).await?;
        let find = read.find::<OrderDiscount>();
        let find = find.filter(OrderDiscount::ORDER_ID.is_in(ids.iter().copied()));
        let find = find.filter(OrderDiscount::SOURCE.eq(POINTS.to_owned()));
        let used = find.all().await?;
        // Vị trí dòng → ID dòng, chỉ cho các đơn trả bằng điểm.
        let with_points = used.iter().map(|row| row.order_id);
        let find = read.find::<Line>().filter(Line::ORDER_ID.is_in(with_points));
        let find = find.select((Line::ORDER_ID, Line::POSITION, Line::ID)).all().await?;
        let lines: HashMap<(Uuid, i32), Uuid> =
            find.into_iter().map(|(order, at, id)| ((order, at), id)).collect();
        let groups = self.groups(tenant, parts.values().flatten()).await?;
        let mut found = Vec::with_capacity(orders.len());
        for order in orders {
            let currency = balance::currency(&order)?;
            let own = parts.remove(&order.id).unwrap_or_default();
            let mut points: HashMap<Uuid, i64> = HashMap::new();
            for row in used.iter().filter(|row| row.order_id == order.id) {
                for (at, minor) in shares(row)? {
                    let position = i32::try_from(at).map_err(Error::internal)?;
                    let Some(line) = lines.get(&(order.id, position)) else { continue };
                    let inside: Vec<&Part> =
                        own.iter().filter(|part| part.line_id == *line).collect();
                    let weights: Vec<i64> = inside.iter().map(|part| part.amount_minor).collect();
                    let split = Money::new(minor, currency).allocate(&weights);
                    for (part, share) in inside.iter().zip(split.map_err(unexpected)?) {
                        *points.entry(part.id).or_default() += share.minor();
                    }
                }
            }
            let goods = own.iter().filter(|part| part.kind != line_kind::SHIPPING);
            let goods = goods.map(|part| {
                let known = part.variant_id.and_then(|id| groups.get(&id).cloned());
                let back = part.returned_quantity;
                let sold = (part.net_minor, part.tax_minor);
                let returned = match back {
                    0 => 0,
                    _ => totals::share(currency, sold, part.quantity, 0, back)?.total_minor,
                };
                let paid = points.get(&part.id).copied().unwrap_or_default();
                let paid_back = pieces(Money::new(paid, currency), part.quantity, back)?;
                let row = PurchasePart::new(part.id, part.total_minor, known).returned(returned);
                Ok(row.paid_with_points(paid, paid_back))
            });
            let goods = goods.collect::<Result<Vec<_>, Error>>()?;
            let at = order.placed_at.unwrap_or(order.created_at);
            let unit = OrgId::from_uuid(order.org_id);
            let purchase = Purchase::new(order.id, unit, order.customer_id, currency, at);
            // Đơn đọc trước, phần đọc sau: phần có mới hơn thì tin sau vẫn ghi đè.
            let purchase = purchase.as_of(order.updated_at).with_parts(goods);
            found.push(match (order.status.as_str(), order.completed_at) {
                (status::CANCELLED, _) => purchase.cancelled(),
                (status::COMPLETED, at) => {
                    let paid = balance::of(&order)?.due == 0;
                    purchase.completed(at.unwrap_or(order.updated_at), paid)
                }
                _ => purchase,
            });
        }
        Ok(found)
    }

    /// Nhóm hàng theo luật của mọi món, lúc này. Hàng không còn thì vắng mặt.
    async fn groups<'a>(
        &self,
        tenant: &TenantContext,
        parts: impl Iterator<Item = &'a Part>,
    ) -> Result<HashMap<Uuid, Vec<String>>, Error> {
        let mut ids: Vec<Uuid> = parts.filter_map(|part| part.variant_id).collect();
        ids.sort_unstable();
        ids.dedup();
        let mut found = HashMap::new();
        for ids in ids.chunks(MAX_IDS) {
            let rows = self.catalog.sale_conditions(tenant, ids, None).await?;
            found.extend(rows.into_iter().map(|row| (row.variant_id, row.groups)));
        }
        Ok(found)
    }
}

/// Khoản giảm chia theo dòng, như đã ghi.
fn shares(row: &OrderDiscount) -> Result<Vec<(usize, i64)>, Error> {
    row.lines
        .as_deref()
        .map_or_else(|| Ok(Vec::new()), |raw| serde_json::from_str(raw).map_err(Error::internal))
}

/// Phần của `back` cái đầu trong `quantity` cái, chia từng cái: trả hết thì cộng lại đúng bằng cả phần.
fn pieces(whole: Money, quantity: i64, back: i64) -> Result<i64, Error> {
    if back == 0 || whole.is_zero() {
        return Ok(0);
    }
    let count = |value: i64| usize::try_from(value).map_err(Error::internal);
    let split = whole.split(count(quantity)?).map_err(unexpected)?;
    totals::add(whole.currency(), split.into_iter().take(count(back)?).map(Money::minor))
}

/// Phần `customers` hỏi về đơn. Giữ bằng `Weak`: service giữ `Loyalty`, `customers` giữ phần này, nên giữ bằng `Arc` là một vòng không bao giờ được giải phóng.
pub(crate) struct Bought(pub(crate) Weak<OrderService>);

impl Bought {
    /// Module còn chạy thì service luôn còn: route, job giữ nó.
    fn service(&self) -> Result<Arc<OrderService>, Error> {
        self.0.upgrade().ok_or_else(|| Error::internal("the module `orders` has stopped"))
    }
}

/// Event làm đổi điểm của một đơn.
pub(crate) const EVENTS: [&str; 6] = [
    "orders.order_placed",
    "orders.order_completed",
    "orders.order_cancelled",
    "orders.order_edited",
    "orders.return_changed",
    "orders.payment_changed",
];

/// Kể cho `customers` là một đơn vừa đổi. Nó tự hỏi lại đơn đang ở đâu, nên event tới muộn hay tới hai lần cũng không sao.
pub(crate) struct Told(pub(crate) Arc<OrderService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Told {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        // Event của đơn nêu `id`; event của khoản tiền, lần trả hàng nêu `order_id`.
        let after = &event.payload["after"];
        let id = after["order_id"].as_str().or(after["id"].as_str());
        let id = id.and_then(|raw| Uuid::parse_str(raw).ok());
        let id = id.ok_or_else(|| Error::internal("an event of an order has no id"))?;
        let tenant = &event.tenant;
        let Err(error) = self.0.loyalty.order_changed(tenant, id).await else { return Ok(()) };
        // Core giao một event cho cả module một lượt, tới bước lỗi đầu tiên: điểm hỏng mà báo lỗi ở đây thì thư báo đơn cũng không đi.
        tracing::warn!(order = %id, %error, "the points of an order wait for another attempt");
        let transaction = tenant.db().begin_write().await?;
        let again = TellPoints { order_id: id };
        self.0.jobs.enqueue(&transaction, tenant, &again, EnqueueOptions::default()).await?;
        transaction.commit().await
    }
}

/// Kể lại cho `customers` một đơn mà lần kể theo event đã lỗi; core tự thử lại, thưa dần.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TellPoints {
    order_id: Uuid,
}

impl Job for TellPoints {
    const KIND: &'static str = "orders.tell_points";
}

pub(crate) struct TellAgain(pub(crate) Arc<OrderService>);

#[autoxide_kernel::async_trait]
impl JobHandler for TellAgain {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let TellPoints { order_id } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.loyalty.order_changed(tenant, order_id).await
    }
}

/// Core xếp job này khi module chạy lại sau khi bị tắt, cho khách thuê đã có event trong lúc đó; module tự xếp khi khách thuê vừa nhận dữ liệu của khách thuê khác.
pub(crate) const CATCH_UP: &str = "orders.points_catch_up";

/// Khách thuê vừa nhận dữ liệu của khách thuê khác: hồ sơ có thể đã được gộp ở bên kia trong lúc đơn ở bên này.
#[derive(Debug, Serialize, Deserialize)]
struct CatchUp {}

impl Job for CatchUp {
    const KIND: &'static str = CATCH_UP;
}

pub(crate) struct Moved(pub(crate) Arc<OrderService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Moved {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let transaction = event.tenant.db().begin_write().await?;
        let options = EnqueueOptions::default();
        self.0.jobs.enqueue(&transaction, &event.tenant, &CatchUp {}, options).await?;
        transaction.commit().await
    }
}

pub(crate) struct Missed(pub(crate) Arc<OrderService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Missed {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        match &job.tenant {
            Some(tenant) => {
                self.0.follow_merged(tenant).await?;
                self.0.loyalty.check_orders(tenant).await
            }
            None => Ok(()),
        }
    }
}

#[autoxide_kernel::async_trait]
impl Purchases for Bought {
    async fn purchases(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<Purchase>, Error> {
        if ids.len() > PURCHASES_MAX {
            return Err(Error::internal("too many orders were asked for at once"));
        }
        let read = tenant.db().read_latest();
        let find = read.find::<Order>().filter(Order::ID.is_in(ids.iter().copied()));
        // Cả đơn không còn ghi khách: dữ liệu người mua trên đơn đã xoá theo yêu cầu, nhưng điểm của nó thì vẫn phải về đúng.
        let rows = find.filter(placed()).order_asc(Order::ID).all().await?;
        self.service()?.purchases_of(tenant, rows).await
    }

    async fn ids_after(&self, tenant: &TenantContext, after: Uuid) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Order>().filter(Order::ID.gt(after)).filter(placed());
        let find = find.filter(Order::CUSTOMER_ID.is_not_null()).order_asc(Order::ID);
        let limit = u64::try_from(PURCHASES_MAX).unwrap_or(1);
        let ids = find.limit(limit).select((Order::ID,)).all().await?;
        Ok(ids.into_iter().map(|(id,)| id).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tra_tung_cai_cong_lai_dung_bang_ca_phan() {
        let whole = Money::new(10_000, Currency::VND);
        assert_eq!(pieces(whole, 3, 0).unwrap(), 0);
        assert_eq!(pieces(whole, 3, 1).unwrap(), 3_334);
        assert_eq!(pieces(whole, 3, 2).unwrap(), 6_667);
        assert_eq!(pieces(whole, 3, 3).unwrap(), 10_000);
    }
}
