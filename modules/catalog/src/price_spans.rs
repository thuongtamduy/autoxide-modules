//! Giá đang hiện ở website, ở dạng database sắp và lọc được: `catalog_price_span`.
//!
//! Giá người mua trả là hàm của các giá đang có và LÚC HỎI (`price_plans/priority.rs`), nên không cột nào giữ được "giá bây giờ". Nhưng mọi
//! giá đã hẹn đều biết trước, nên bảng này ghi sẵn cả tương lai: mỗi dòng là một giá trong một khoảng giờ `[starts_at, ends_at)`, và câu hỏi
//! lấy dòng chứa lúc hỏi. Tới giờ thì thứ tự và bộ lọc tự đúng mà không có lệnh ghi nào, kể cả khi job ghi sổ trễ.
//!
//! - Dòng được tính bằng CHÍNH hàm tính giá của website ([`for_everyone`]) và ghi cùng transaction với thứ làm nó đổi ([`sync`]): giá niêm
//!   yết, giá đặt riêng, bật / tắt biến thể, mở / ngừng bán.
//! - Mỗi sản phẩm có dòng ở nút của nó, và ở mỗi nút dưới đang có giá đặt riêng cho nó. Website của một nút lấy dòng ở nút gần nó nhất
//!   ([`Shown`]).
//! - Mỗi biến thể một dòng. Thêm dòng `whole` cho danh sách không lọc gì: mỗi sản phẩm một dòng, giá thấp nhất, con số "từ …". Riêng combo
//!   thì mỗi biến thể một dòng `whole`: cỡ nào còn bán được tuỳ các món trong nó lúc hỏi (`bundles.rs`), không tính trước được.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{
    AcceptedBy, Col, Cond, Executor, Queries, Record, Tenant, TenantKey, TenantRead, TenantTx,
};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::bundles::{self, BundleItem};
use crate::entity::{Price, Product, Variant};
use crate::price_plans::entity::{PricePlan, RUNNING, WAITING};
use crate::price_plans::priority::{Offer, When, for_everyone};
use crate::price_plans::resolve::{Listed, Place, offers};
use crate::prices::{self, AMOUNT_MAX};
use crate::products::{Kind, Status};
use crate::public::View;

/// Số sản phẩm mỗi lượt đọc và ghi.
const PRODUCTS_PER_QUERY: usize = 100;
/// Tìm lần đổi giá tới trong chừng này: bằng trần cache công khai của core (một ngày).
const AHEAD: Duration = Duration::from_days(1);
/// Trần của mỗi câu tìm lần đổi giá tới.
const NEXT_CHANGE_LIMIT: std::time::Duration = std::time::Duration::from_secs(1);
/// Số nút mỗi câu: SQLite có trần độ sâu của một điều kiện.
const UNITS_PER_QUERY: usize = 100;

/// Một giá người mua trả tại một nút, trong một khoảng giờ.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_price_span", scope = tenant)]
pub(crate) struct PriceSpan {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub product_id: Uuid,
    /// `Uuid::nil()`: của cả sản phẩm.
    pub variant_id: Uuid,
    /// Nút bán.
    pub org_id: Uuid,
    /// `org_id` là nút của sản phẩm: giá ở website của cả khách.
    pub at_home: bool,
    /// Dòng cho danh sách không lọc gì.
    pub whole: bool,
    pub currency: String,
    pub amount_minor: i64,
    pub starts_at: Timestamp,
    /// Tới trước lúc này.
    pub ends_at: Timestamp,
}

/// (biến thể, `whole`, nút, tiền tệ, từ, tới, giá): thứ phân biệt các dòng của một sản phẩm.
pub(crate) type Key = (Uuid, bool, Uuid, String, Timestamp, Timestamp, i64);
/// (từ, tới, giá), nối liền nhau từ [`start`] tới [`end`].
type Timeline = Vec<(Timestamp, Timestamp, i64)>;

fn day(year: i16) -> Timestamp {
    // Ngày hợp lệ nên không bao giờ rơi về giá trị mặc định.
    Timestamp::from_utc(year, 1, 1, 0, 0, 0).unwrap_or_default()
}

/// Lúc bắt đầu của giá đang áp dụng: không ghi giờ thật, để tính lại lúc khác vẫn ra cùng dòng.
fn start() -> Timestamp {
    day(1970)
}

/// Lúc kết thúc của giá không hẹn kết thúc.
fn end() -> Timestamp {
    day(9999)
}

// ---- tính --------------------------------------------------------------------------------------------------------------

/// Giá mọi người mua trả từ lúc `now` trở đi, chia theo các mốc mà nó đổi.
fn timeline(offers: &[Offer], now: Timestamp) -> Timeline {
    let edges = offers.iter().flat_map(|offer| [offer.since, offer.until]).flatten();
    let edges: BTreeSet<Timestamp> = edges.filter(|edge| *edge > now).collect();
    let moments = std::iter::once((start(), now)).chain(edges.into_iter().map(|edge| (edge, edge)));
    let prices = moments.filter_map(|(from, at)| {
        for_everyone(offers, When::At(at), false).map(|offer| (from, offer.amount_minor))
    });
    joined(prices)
}

/// Nối các mốc `(từ, giá)` thành khoảng; hai mốc liền nhau cùng giá là một khoảng.
fn joined(prices: impl IntoIterator<Item = (Timestamp, i64)>) -> Timeline {
    let mut spans: Timeline = Vec::new();
    for (from, amount) in prices {
        match spans.last_mut() {
            Some((_, _, last)) if *last == amount => {}
            Some(last) => {
                last.1 = from;
                spans.push((from, end(), amount));
            }
            None => spans.push((from, end(), amount)),
        }
    }
    spans
}

/// Giá thấp nhất trong các biến thể, theo thời gian.
fn lowest(variants: &[Timeline]) -> Timeline {
    let moments: BTreeSet<Timestamp> =
        variants.iter().flatten().map(|(from, _, _)| *from).collect();
    let prices = moments.into_iter().filter_map(|at| {
        let now = variants.iter().flatten().filter(|(from, to, _)| *from <= at && at < *to);
        Some((at, now.map(|(_, _, amount)| *amount).min()?))
    });
    joined(prices)
}

/// Mọi dòng phải có của một sản phẩm đang bán ở nút `home`, từ lúc `now`. Dùng ở [`sync`] và ở bước dữ liệu của m0019. `prices`: giá niêm yết của các biến thể đang bật; `plans`: giá đặt riêng chưa
/// ghi sổ xong, cho mọi người mua; `chains`: nút có giá riêng → nó và các nút trên.
pub(crate) fn wanted(
    (home, bundle): (Uuid, bool),
    prices: &[&Price],
    plans: &[&PricePlan],
    chains: &HashMap<Uuid, Vec<Uuid>>,
    now: Timestamp,
) -> BTreeSet<Key> {
    let mut rows = BTreeSet::new();
    let units: BTreeSet<Uuid> = plans.iter().map(|plan| plan.org_id).chain([home]).collect();
    for unit in units {
        let place = match chains.get(&unit) {
            Some(chain) if unit != home => Place::Unit(chain.clone()),
            _ => Place::Unit(vec![home]),
        };
        let mut by_currency: BTreeMap<&str, Vec<Timeline>> = BTreeMap::new();
        for price in prices {
            let own = plans.iter().filter(|plan| {
                plan.variant_id == price.variant_id && plan.currency == price.currency
            });
            let own: Vec<PricePlan> = own.map(|plan| (*plan).clone()).collect();
            // Chỉ giá cho mọi người, nên không cần thuế.
            let listed = Listed { product_org: home, tax_category: None, price };
            let spans = timeline(&offers(&place, listed, &own, None), now);
            for whole in [false, true].into_iter().take(if bundle { 2 } else { 1 }) {
                rows.extend(spans.iter().map(|(from, to, amount)| {
                    let currency = price.currency.clone();
                    (price.variant_id, whole, unit, currency, *from, *to, *amount)
                }));
            }
            by_currency.entry(&price.currency).or_default().push(spans);
        }
        for (currency, variants) in by_currency.into_iter().filter(|_| !bundle) {
            rows.extend(lowest(&variants).into_iter().map(|(from, to, amount)| {
                (Uuid::nil(), true, unit, currency.to_owned(), from, to, amount)
            }));
        }
    }
    rows
}

/// Giá niêm yết này có bán được cho người mua không. Mã tiền tệ lạ thì không.
pub(crate) fn chargeable(price: &Price) -> bool {
    let currency = Currency::parse(&price.currency);
    currency.is_ok_and(|currency| prices::chargeable(currency, price.tax_included))
}

// ---- ghi ---------------------------------------------------------------------------------------------------------------

/// Đưa các dòng của `products` về đúng những gì database đang có, trong transaction đã khoá chúng. Gọi sau MỌI lệnh đổi giá, trạng thái bán,
/// biến thể. Chỉ ghi phần khác. Số truy vấn không theo số sản phẩm trong một lượt.
pub(crate) async fn sync(
    transaction: &TenantTx,
    tenant: &TenantContext,
    products: &[Uuid],
    now: Timestamp,
) -> Result<(), Error> {
    for chunk in products.chunks(PRODUCTS_PER_QUERY) {
        sync_some(transaction, tenant, chunk, now).await?;
    }
    Ok(())
}

async fn sync_some(
    transaction: &TenantTx,
    tenant: &TenantContext,
    ids: &[Uuid],
    now: Timestamp,
) -> Result<(), Error> {
    let find = transaction.find::<Product>().filter(Product::ID.is_in(ids.to_vec()));
    let sold = find.filter(Product::STATUS.eq(Status::Active.as_str().to_owned())).all().await?;
    let sold_ids: Vec<Uuid> = sold.iter().map(|product| product.id).collect();
    let mut prices: HashMap<Uuid, Vec<Price>> = HashMap::new();
    let mut plans: HashMap<Uuid, Vec<PricePlan>> = HashMap::new();
    if !sold_ids.is_empty() {
        let find = transaction.find::<Variant>().filter(Variant::ACTIVE.eq(true));
        let find = find.filter(Variant::PRODUCT_ID.is_in(sold_ids.clone()));
        let variants = find.select((Variant::ID, Variant::PRODUCT_ID)).all().await?;
        let variants: HashMap<Uuid, Uuid> = variants.into_iter().collect();
        let of = Price::VARIANT_ID.is_in(variants.keys().copied());
        let rows = transaction.find::<Price>().filter(of).all().await?;
        let homes = sold.iter().filter(|one| one.kind == Kind::Bundle.as_str());
        let homes: HashMap<Uuid, Uuid> = homes.map(|one| (one.id, one.org_id)).collect();
        let combos = variants.iter().filter_map(|(id, of)| Some((*id, *homes.get(of)?)));
        // Nút của món không còn là nút của combo hay nút trên nó: không website nào bán được combo.
        let away = bundles::with_part_away(transaction, tenant.id(), &combos.collect()).await?;
        let held = |price: &Price| chargeable(price) && !away.contains(&price.variant_id);
        for price in rows.into_iter().filter(held) {
            if let Some(product) = variants.get(&price.variant_id) {
                prices.entry(*product).or_default().push(price);
            }
        }
        let find = transaction.find::<PricePlan>();
        let find = find.filter(PricePlan::PRODUCT_ID.is_in(sold_ids)).filter(open());
        for plan in find.all().await? {
            plans.entry(plan.product_id).or_default().push(plan);
        }
    }
    let homes: HashMap<Uuid, Uuid> = sold.iter().map(|one| (one.id, one.org_id)).collect();
    let away = plans.values().flatten().map(|plan| (plan.org_id, homes.get(&plan.product_id)));
    let away: BTreeSet<Uuid> =
        away.filter(|(unit, home)| Some(unit) != *home).map(|(unit, _)| unit).collect();
    let chains = chains(transaction, tenant.id(), &away).await?;
    let mut missing: HashMap<Uuid, BTreeSet<Key>> = HashMap::new();
    for product in &sold {
        let of = |id| prices.get(&id).map(Vec::as_slice).unwrap_or_default();
        let prices: Vec<&Price> = of(product.id).iter().collect();
        let plans = plans.get(&product.id).map(Vec::as_slice).unwrap_or_default();
        let plans: Vec<&PricePlan> = plans.iter().collect();
        let of = (product.org_id, product.kind == Kind::Bundle.as_str());
        missing.insert(product.id, wanted(of, &prices, &plans, &chains, now));
    }
    let of = PriceSpan::PRODUCT_ID.is_in(ids.to_vec());
    let mut extra = Vec::new();
    for row in transaction.find::<PriceSpan>().filter(of).all().await? {
        let at_home = homes.get(&row.product_id) == Some(&row.org_id);
        let key = (
            row.variant_id,
            row.whole,
            row.org_id,
            row.currency,
            row.starts_at,
            row.ends_at,
            row.amount_minor,
        );
        let kept = missing.get_mut(&row.product_id).is_some_and(|keys| keys.remove(&key));
        if !kept || row.at_home != at_home {
            extra.push(row.id);
        }
    }
    for chunk in extra.chunks(5_000) {
        let gone = PriceSpan::ID.is_in(chunk.to_vec());
        transaction.delete::<PriceSpan>().filter(gone).exec().await?;
    }
    let mut rows = Vec::new();
    for product in &sold {
        for key in missing.remove(&product.id).unwrap_or_default() {
            let (variant_id, whole, org_id, currency, starts_at, ends_at, amount_minor) = key;
            rows.push(PriceSpan {
                id: Uuid::now_v7(),
                tenant_id: product.tenant_id,
                product_id: product.id,
                variant_id,
                org_id,
                at_home: org_id == product.org_id,
                whole,
                currency,
                amount_minor,
                starts_at,
                ends_at,
            });
        }
    }
    if !rows.is_empty() {
        transaction.insert_many(rows).exec().await?;
    }
    Ok(())
}

/// Giá đặt riêng cho mọi người mua, chưa bỏ và chưa ghi sổ xong. Nút có giá như vậy thì có dòng riêng: [`sync`] ghi và [`Shown`] đọc cùng
/// một điều kiện này, nên hai bên không lệch.
fn open() -> Cond<PricePlan> {
    Cond::all()
        .with(PricePlan::PRICE_LIST_ID.is_null())
        .with(PricePlan::STATE.is_in([WAITING.to_owned(), RUNNING.to_owned()]))
}

/// Như `scope::chain` cho nhiều nút: mỗi nút → nó, các nút trên, gốc cuối. Hai truy vấn.
pub(crate) async fn chains<D: Executor>(
    db: &D,
    tenant: TenantId,
    units: &BTreeSet<Uuid>,
) -> Result<HashMap<Uuid, Vec<Uuid>>, Error> {
    if units.is_empty() {
        return Ok(HashMap::new());
    }
    let read = async |units: &BTreeSet<Uuid>| {
        let ids: Vec<OrgId> = units.iter().map(|unit| OrgId::from_uuid(*unit)).collect();
        OrgTree::ancestors_of(db, tenant, &ids).await
    };
    let pairs = read(units).await?;
    let above: BTreeSet<Uuid> = pairs.iter().map(|(_, above)| above.as_uuid()).collect();
    // Càng sâu thì càng nhiều nút trên.
    let mut depth: HashMap<Uuid, usize> = HashMap::new();
    for (unit, _) in read(&above).await? {
        *depth.entry(unit.as_uuid()).or_default() += 1;
    }
    let root = root_of(tenant).as_uuid();
    let chain = |unit: Uuid| {
        let own = pairs.iter().filter(|(one, _)| one.as_uuid() == unit);
        let mut chain: Vec<Uuid> = own.map(|(_, above)| above.as_uuid()).collect();
        chain.sort_by_key(|one| std::cmp::Reverse(depth.get(one).copied().unwrap_or_default()));
        for always in [unit, root] {
            if !chain.contains(&always) {
                chain.push(always);
            }
        }
        (unit, chain)
    };
    Ok(units.iter().map(|unit| chain(*unit)).collect())
}

/// Xoá dòng của các sản phẩm `ids` (bị xoá hẳn).
pub(crate) async fn erase(transaction: &TenantTx, ids: &[Uuid]) -> Result<(), Error> {
    let of = PriceSpan::PRODUCT_ID.is_in(ids.to_vec());
    transaction.delete::<PriceSpan>().filter(of).exec().await?;
    Ok(())
}

// ---- đọc ---------------------------------------------------------------------------------------------------------------

/// Khoảng giá, gồm cả hai đầu, ở tiền tệ bán.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct PriceRange {
    pub min_minor: Option<i64>,
    pub max_minor: Option<i64>,
}

impl PriceRange {
    /// Kiểm hai đầu người gọi gửi; `fields`: tên trường để báo lỗi.
    pub(crate) fn check(
        min_minor: Option<i64>,
        max_minor: Option<i64>,
        fields: [&'static str; 2],
    ) -> Result<PriceRange, Error> {
        let mut problems = Vec::new();
        for (field, given) in fields.into_iter().zip([min_minor, max_minor]) {
            if given.is_some_and(|given| !(0..=AMOUNT_MAX).contains(&given)) {
                problems.push(
                    FieldError::new(
                        field,
                        "range",
                        "must be 0 to {amount_max}, in the smallest unit of the currency",
                    )
                    .with_param("amount_max", AMOUNT_MAX),
                );
            }
        }
        if problems.is_empty() && min_minor.zip(max_minor).is_some_and(|(min, max)| min > max) {
            problems.push(FieldError::new(
                fields[1],
                "too_low",
                "must not be lower than the lowest price asked for",
            ));
        }
        if problems.is_empty() {
            Ok(PriceRange { min_minor, max_minor })
        } else {
            Err(Error::validation(problems))
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.min_minor.is_none() && self.max_minor.is_none()
    }

    pub(crate) fn contains(&self) -> Cond<PriceSpan> {
        let mut within = Cond::all();
        if let Some(min) = self.min_minor {
            within = within.with(PriceSpan::AMOUNT_MINOR.gte(min));
        }
        if let Some(max) = self.max_minor {
            within = within.with(PriceSpan::AMOUNT_MINOR.lte(max));
        }
        within
    }
}

/// Giá đang hiện ở website của `view` lúc `at`. Một request dùng MỘT giờ cho thứ tự, bộ lọc và con số.
#[derive(Clone, Copy)]
pub(crate) struct Shown<'a> {
    pub read: &'a TenantRead<'a>,
    pub view: &'a View,
    pub at: Timestamp,
}

impl Shown<'_> {
    /// Biến thể của dòng còn mua được. Dòng chỉ có ở biến thể đang bật có giá bán được ([`sync`]), nên chỉ còn phải xét combo thiếu món.
    pub(crate) fn sold(&self) -> Cond<PriceSpan> {
        whole_part(self.read, self.view)
    }

    /// Như [`sold`](Self::sold), cho dòng của biến thể (`whole = false`).
    pub(crate) fn variant_sold(&self) -> Cond<PriceSpan> {
        !broken(self.read, self.view)
    }

    /// Điều kiện chọn dòng, tách theo nút bán: mỗi phần đi đúng một đoạn của index sắp theo giá. Không sản phẩm nào có dòng ở hai phần.
    pub(crate) fn by_unit(&self) -> Vec<Cond<PriceSpan>> {
        self.places(PriceSpan::AT_HOME.eq(true))
    }

    /// `home`: "ở nút của sản phẩm", cho website cả khách.
    fn places(&self, home: Cond<PriceSpan>) -> Vec<Cond<PriceSpan>> {
        let now = || {
            Cond::all()
                .with(PriceSpan::CURRENCY.eq(self.view.currency.code().to_owned()))
                .with(PriceSpan::STARTS_AT.lte(self.at))
                .with(PriceSpan::ENDS_AT.gt(self.at))
        };
        let Some(units) = &self.view.units else {
            return vec![now().with(home)];
        };
        let parts = units.iter().enumerate().map(|(index, unit)| {
            let here = now().with(PriceSpan::ORG_ID.eq(*unit));
            let nearer = units.get(..index).unwrap_or_default();
            if nearer.is_empty() {
                return here;
            }
            // Nút gần hơn có giá riêng cho sản phẩm thì giá ở đó mới là giá người mua trả.
            let plans = self.read.sub(PricePlan::ID).filter(open());
            let plans = plans.filter(PricePlan::ORG_ID.is_in(nearer.iter().copied()));
            here.with(!PriceSpan::PRODUCT_ID.exists_in(plans, PricePlan::PRODUCT_ID))
        });
        parts.collect()
    }

    /// Như [`by_unit`](Self::by_unit), trong một điều kiện, cho câu dò theo sản phẩm hay biến thể đã biết.
    pub(crate) fn anywhere(&self) -> Cond<PriceSpan> {
        self.places(at_home()).into_iter().fold(Cond::any(), Cond::with)
    }

    /// Biến thể có giá đang hiện nằm trong `range`. Chưa kiểm biến thể có bán được không (`View::sellable`).
    pub(crate) fn between(&self, range: &PriceRange) -> Cond<Variant> {
        if range.is_open() {
            return Cond::all();
        }
        let spans = self.read.sub(PriceSpan::ID).filter(PriceSpan::WHOLE.eq(false));
        let spans = spans.filter(self.anywhere()).filter(range.contains());
        Variant::ID.exists_in(spans, PriceSpan::VARIANT_ID)
    }

    /// Lúc gần nhất, trong vòng một ngày, mà một giá ở website này đổi: danh sách sắp hay lọc theo giá không được cache quá lúc này, vì sản phẩm ở
    /// trang khác có thể nhảy vào. Đọc các giá đã hẹn, chỉ của nút mà website bán theo giá ở đó: giờ đổi giá của chi nhánh khác không lộ qua hạn
    /// cache. Bảng này không có index theo giờ, vì SQLite sẽ chọn nhầm nó cho mọi câu ở trên.
    pub(crate) async fn next_change(&self) -> Result<Option<Timestamp>, Error> {
        // Việc ghi sổ tới của một giá là lúc nó bắt đầu hay kết thúc.
        let next = Cond::all()
            .with(PricePlan::DUE_AT.gt(Some(self.at)))
            .with(PricePlan::DUE_AT.lte(Some(self.at + AHEAD)));
        // Job trễ: giá đã bắt đầu mà sổ chưa ghi thì lúc kết thúc chưa thành việc tới.
        let late = Cond::all()
            .with(PricePlan::DUE_AT.lte(Some(self.at)))
            .with(PricePlan::ENDS_AT.gt(Some(self.at)));
        let next = self.soonest(next, PricePlan::DUE_AT).await?;
        Ok(next.into_iter().chain(self.soonest(late, PricePlan::ENDS_AT).await?).min())
    }

    /// `at` nhỏ nhất trong các giá đặt riêng đạt `within` mà website này bán theo.
    async fn soonest(
        &self,
        within: Cond<PricePlan>,
        at: Col<PricePlan, Option<Timestamp>>,
    ) -> Result<Option<Timestamp>, Error> {
        let plans = || {
            let currency = PricePlan::CURRENCY.eq(self.view.currency.code().to_owned());
            let find = self.read.find::<PricePlan>().filter(open()).filter(currency);
            find.filter(within.clone()).within(NEXT_CHANGE_LIMIT)
        };
        let mut parts = Vec::new();
        if let Some(units) = &self.view.units {
            parts.push(PricePlan::ORG_ID.is_in(units.clone()));
        } else {
            // Website cả khách bán theo giá ở nút của từng sản phẩm. Câu con không so được hai cột, nên hỏi theo từng nút có giá sắp đổi.
            let units = plans().select((PricePlan::ORG_ID,)).group_by(PricePlan::ORG_ID);
            for units in units.all().await?.chunks(UNITS_PER_QUERY) {
                parts.push(units.iter().fold(Cond::any(), |any, (unit,)| {
                    let own = self.read.sub(Product::ID).filter(Product::ORG_ID.eq(*unit));
                    let own = PricePlan::PRODUCT_ID.exists_in(own, Product::ID);
                    any.with(Cond::all().with(PricePlan::ORG_ID.eq(*unit)).with(own))
                }));
            }
        }
        let mut soonest = None;
        for part in parts {
            let first = plans().filter(part).order_asc(at).limit(1).select((at,)).all().await?;
            soonest = first.into_iter().filter_map(|(at,)| at).chain(soonest).min();
        }
        Ok(soonest)
    }
}

/// "Ở nút của sản phẩm", cho câu dò theo sản phẩm hay biến thể. Viết `<> false` để không dùng được index sắp theo giá: SQLite chọn index theo số cột
/// so bằng nên sẽ quét cả đoạn index đó cho TỪNG sản phẩm (đo 30.000 sản phẩm: 190 ms so với 15 ms).
fn at_home() -> Cond<PriceSpan> {
    PriceSpan::AT_HOME.ne(false)
}

/// Dòng của biến thể combo đang thiếu món.
fn broken<D: Queries>(read: &D, view: &View) -> Cond<PriceSpan>
where
    Tenant: AcceptedBy<D::Access>,
{
    let parts = bundles::broken_parts(read, view.units.as_deref(), &view.hidden);
    PriceSpan::VARIANT_ID.exists_in(parts, BundleItem::VARIANT_ID)
}

/// Dòng `whole` còn mua được. Dạng HOẶC chỉ cho dòng `whole`: PostgreSQL chưa `ANALYZE` khỏi dò combo cho từng hàng thường. Ở dòng của biến thể thì dạng
/// này làm PostgreSQL ước chi phí quá cao rồi đọc hết thay vì đi theo thứ tự (đo 30.000 sản phẩm: 580 ms so với 25 ms).
fn whole_part<D: Queries>(read: &D, view: &View) -> Cond<PriceSpan>
where
    Tenant: AcceptedBy<D::Access>,
{
    Cond::any().with(PriceSpan::VARIANT_ID.eq(Uuid::nil())).with(!broken(read, view))
}

/// Sản phẩm ở cột `product` của bảng `R` có biến thể mua được ở website của `view`: cùng nghĩa với "có biến thể `View::sellable`", đọc một bảng
/// thay vì ba. PostgreSQL vừa nạp dữ liệu mà chưa `ANALYZE` thì nối ba bảng ấy theo kế hoạch rất chậm.
pub(crate) fn on_offer<D: Queries, R: Record>(
    read: &D,
    view: &View,
    product: Col<R, Uuid>,
) -> Cond<R>
where
    Tenant: AcceptedBy<D::Access>,
{
    // Ở nút của sản phẩm lúc nào cũng có giá, nên không phải hỏi giờ.
    let spans = read.sub(PriceSpan::ID).filter(PriceSpan::WHOLE.eq(true));
    let spans = spans.filter(at_home());
    let spans = spans.filter(PriceSpan::CURRENCY.eq(view.currency.code().to_owned()));
    product.exists_in(spans.filter(whole_part(read, view)), PriceSpan::PRODUCT_ID)
}

#[cfg(test)]
pub(crate) mod tests;
