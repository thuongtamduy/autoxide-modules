//! Giá tại một nút bán, tính theo LÚC HỎI. Website và `api::Catalog::list_prices` cùng gọi [`prices_at`], nên không lệch nhau; job ghi sổ
//! chạy trễ không đổi kết quả.
//!
//! Giá niêm yết là điều kiện: không có nó (hay nó không bán được, `prices::chargeable`) thì không bán, dù có giá riêng.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{AcceptedBy, Cond, Queries, Tenant};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use super::entity::{CANCELLED, PriceList, PricePlan};
use super::priority::{Decision, Offer, When, decide, next_change};
use crate::entity::Price;
use crate::prices;
use crate::taxes::{self, Tax};

/// Số biến thể mỗi câu đọc.
const VARIANTS_PER_QUERY: usize = 5_000;
/// Đọc cả giá sắp bắt đầu trong chừng này, để biết câu trả lời đúng tới lúc nào (`Prices::next_change`). Dài bằng trần cache công khai của
/// core (`AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS`, tối đa một ngày).
const AHEAD: Duration = Duration::from_days(1);

/// Nơi bán.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    /// Một nút: nó, rồi các nút trên, gốc cuối (`scope::chain`).
    Unit(Vec<Uuid>),
    /// Website của cả khách: mỗi sản phẩm bán theo giá của nút nó.
    OwnUnits,
}

impl Place {
    /// Số bậc từ nơi bán lên `org`, với hàng của nút `product_org`. `None`: giá ở `org` không áp dụng ở đây.
    fn distance(&self, org: Uuid, product_org: Uuid) -> Option<usize> {
        match self {
            Place::Unit(chain) => {
                let of = |unit: Uuid| chain.iter().position(|one| *one == unit);
                of(org).filter(|at| of(product_org).is_some_and(|product| *at <= product))
            }
            Place::OwnUnits => (org == product_org).then_some(0),
        }
    }
}

/// Một biến thể cần giá: nút, nhãn thuế của sản phẩm và giá niêm yết của nó.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Listed<'a> {
    pub product_org: Uuid,
    /// Để so giá của bảng giá chưa gồm thuế; chỗ chỉ hỏi giá cho mọi người thì để `None` được.
    pub tax_category: Option<&'a str>,
    pub price: &'a Price,
}

/// Giá của nhiều biến thể tại một nơi.
#[derive(Debug, Clone, Default)]
pub(crate) struct Prices {
    by_variant: HashMap<Uuid, Decision>,
    /// Lúc gần nhất mà một trong các giá này có thể đổi, trong vòng [`AHEAD`].
    pub next_change: Option<Timestamp>,
}

impl Prices {
    pub(crate) fn of(&self, variant_id: Uuid) -> Option<&Decision> {
        self.by_variant.get(&variant_id)
    }

    /// Bỏ giá của biến thể không bán lúc này vì lý do khác giá.
    pub(crate) fn forget(&mut self, variant_id: Uuid) {
        self.by_variant.remove(&variant_id);
    }
}

/// Giá niêm yết như một giá có thể áp dụng.
fn list_offer(price: &Price, product_org: Uuid, distance: usize, tax: Option<Tax>) -> Offer {
    Offer {
        plan_id: None,
        org_id: product_org,
        distance,
        price_list_id: None,
        temporary: false,
        since: price.applies_from,
        until: None,
        amount_minor: price.amount_minor,
        tax_included: price.tax_included,
        with_tax_minor: taxes::with_tax(price.amount_minor, price.tax_included, tax),
        typed_minor: price.compare_at_minor,
        before_minor: None,
    }
}

fn plan_offer(plan: &PricePlan, distance: usize, tax: Option<Tax>) -> Offer {
    Offer {
        plan_id: Some(plan.id),
        org_id: plan.org_id,
        distance,
        price_list_id: plan.price_list_id,
        temporary: plan.temporary,
        since: Some(plan.starts_at),
        until: plan.ends_at,
        amount_minor: plan.amount_minor,
        tax_included: plan.tax_included,
        with_tax_minor: taxes::with_tax(plan.amount_minor, plan.tax_included, tax),
        typed_minor: None,
        before_minor: plan.before_minor,
    }
}

/// Mọi giá có thể áp dụng tại `place` cho một biến thể. `tax`: thuế của hàng vào ngày hỏi, chỉ cần khi có giá của bảng giá.
pub(crate) fn offers(
    place: &Place,
    listed: Listed<'_>,
    plans: &[PricePlan],
    tax: Option<Tax>,
) -> Vec<Offer> {
    let org = listed.product_org;
    let base = place.distance(org, org).map(|at| list_offer(listed.price, org, at, tax));
    let own = plans.iter().filter(|plan| plan.state != CANCELLED);
    let own = own.filter_map(|plan| Some(plan_offer(plan, place.distance(plan.org_id, org)?, tax)));
    base.into_iter().chain(own).collect()
}

/// Giá tại `place` lúc `now` của các biến thể có giá niêm yết `listed` (cùng tiền tệ `currency`). Biến thể không bán được ở đó thì không có
/// trong kết quả. `price_list`: bảng giá người mua được dùng; bảng đang tắt hay không còn thì như không có. Số truy vấn không theo số
/// biến thể.
pub(crate) async fn prices_at<D: Queries + Sync>(
    db: &D,
    place: &Place,
    currency: Currency,
    price_list: Option<Uuid>,
    listed: &[Listed<'_>],
    now: Timestamp,
) -> Result<Prices, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let price_list = match price_list {
        Some(id) => {
            let find = db.find::<PriceList>().filter(PriceList::ID.eq(id));
            find.filter(PriceList::ACTIVE.eq(true)).one().await?.map(|row| row.id)
        }
        None => None,
    };
    let mut found = Prices::default();
    for (variant_id, offers) in offers_at(db, place, currency, price_list, listed, now).await? {
        found.next_change = found.next_change.into_iter().chain(next_change(&offers, now)).min();
        if let Some(decision) = decide(&offers, When::At(now)) {
            found.by_variant.insert(variant_id, decision);
        }
    }
    drop_foreign_compare_at(db, place, currency, listed, now, &mut found).await?;
    Ok(found)
}

/// Bỏ giá gạch mà nơi bán này chưa từng thu. Giá trước một đợt giảm chốt ở nút đặt đợt đó; nơi bán bên dưới mà lúc đợt bắt đầu đang có giá
/// riêng (nay đã dừng) thì người mua ở đây khi ấy trả giá khác.
async fn drop_foreign_compare_at<D: Queries + Sync>(
    db: &D,
    place: &Place,
    currency: Currency,
    listed: &[Listed<'_>],
    now: Timestamp,
    found: &mut Prices,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let Place::Unit(chain) = place else { return Ok(()) };
    let from_above = |decision: &Decision| {
        let offer = &decision.offer;
        let struck = offer.temporary && offer.price_list_id.is_none();
        let struck = struck && offer.distance > 0 && decision.compare_at_minor.is_some();
        offer.since.filter(|_| struck)
    };
    let sales = found.by_variant.iter();
    let sales: HashMap<Uuid, Timestamp> =
        sales.filter_map(|(id, decision)| Some((*id, from_above(decision)?))).collect();
    let Some(earliest) = sales.values().min().copied() else { return Ok(()) };
    let variants: Vec<Uuid> = sales.keys().copied().collect();
    for chunk in variants.chunks(VARIANTS_PER_QUERY) {
        let find = db
            .find::<PricePlan>()
            .filter(PricePlan::VARIANT_ID.is_in(chunk.iter().copied()))
            .filter(PricePlan::CURRENCY.eq(currency.code().to_owned()))
            .filter(PricePlan::ORG_ID.is_in(chain.iter().copied()))
            .filter(PricePlan::PRICE_LIST_ID.is_null())
            .filter(PricePlan::STATE.ne(CANCELLED.to_owned()))
            .filter(PricePlan::ENDS_AT.gte(Some(earliest)))
            .filter(PricePlan::ENDS_AT.lte(Some(now)));
        for plan in find.all().await? {
            let (Some(since), Some(ends_at)) = (sales.get(&plan.variant_id), plan.ends_at) else {
                continue;
            };
            let product = listed.iter().find(|one| one.price.variant_id == plan.variant_id);
            let distance = product.and_then(|one| place.distance(plan.org_id, one.product_org));
            if plan.starts_at < *since
                && ends_at >= *since
                && let Some(decision) = found.by_variant.get_mut(&plan.variant_id)
                && distance.is_some_and(|distance| distance < decision.offer.distance)
            {
                decision.compare_at_minor = None;
            }
        }
    }
    Ok(())
}

/// Mọi giá có thể áp dụng tại `place`, chưa kết thúc lúc `now`, theo biến thể. Chỉ biến thể có giá niêm yết bán được.
pub(crate) async fn offers_at<D: Queries + Sync>(
    db: &D,
    place: &Place,
    currency: Currency,
    price_list: Option<Uuid>,
    listed: &[Listed<'_>],
    now: Timestamp,
) -> Result<HashMap<Uuid, Vec<Offer>>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let sold: Vec<&Listed<'_>> = listed
        .iter()
        .filter(|one| one.price.currency == currency.code())
        .filter(|one| prices::chargeable(currency, one.price.tax_included))
        .collect();
    let units: BTreeSet<Uuid> = match place {
        Place::Unit(chain) => chain.iter().copied().collect(),
        Place::OwnUnits => sold.iter().map(|one| one.product_org).collect(),
    };
    let mut plans: HashMap<Uuid, Vec<PricePlan>> = HashMap::new();
    for chunk in sold.chunks(VARIANTS_PER_QUERY) {
        let for_whom = match price_list {
            Some(id) => Cond::any()
                .with(PricePlan::PRICE_LIST_ID.is_null())
                .with(PricePlan::PRICE_LIST_ID.eq(Some(id))),
            None => PricePlan::PRICE_LIST_ID.is_null(),
        };
        let find = db
            .find::<PricePlan>()
            .filter(PricePlan::VARIANT_ID.is_in(chunk.iter().map(|one| one.price.variant_id)))
            .filter(PricePlan::CURRENCY.eq(currency.code().to_owned()))
            .filter(PricePlan::ORG_ID.is_in(units.iter().copied()))
            .filter(for_whom)
            .filter(PricePlan::STATE.ne(CANCELLED.to_owned()))
            .filter(PricePlan::STARTS_AT.lte(now + AHEAD))
            .filter(not_over(now));
        for plan in find.all().await? {
            plans.entry(plan.variant_id).or_default().push(plan);
        }
    }
    let found = sold.into_iter().map(|one| {
        let own = plans.get(&one.price.variant_id).map(Vec::as_slice).unwrap_or_default();
        let tax = Tax::on(currency, one.tax_category, now);
        (one.price.variant_id, offers(place, *one, own, tax))
    });
    // Không có giá nào ở nơi này (hàng của nhánh khác): không bán.
    Ok(found.filter(|(_, offers)| !offers.is_empty()).collect())
}

/// Giá chưa kết thúc lúc `at`.
pub(crate) fn not_over(at: Timestamp) -> Cond<PricePlan> {
    Cond::any().with(PricePlan::ENDS_AT.is_null()).with(PricePlan::ENDS_AT.gt(Some(at)))
}
