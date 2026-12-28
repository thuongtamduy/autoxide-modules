//! Ghi giá. MỌI lệnh đổi giá đi qua đây, trong transaction đã khoá dòng sản phẩm (`FOR UPDATE`): hai lệnh đổi giá của cùng sản phẩm
//! chạy lần lượt.
//!
//! [`Ledger::settle`] ghi sổ những giá đã tới giờ bắt đầu / kết thúc mà chưa ghi. Job gọi nó đúng giờ; mọi lệnh đổi giá cũng gọi nó TRƯỚC
//! khi đổi gì, nên sổ luôn đúng thứ tự và giá áp dụng ngay trước một đợt giảm chốt được cả khi job chạy trễ. Chạy lại thì không còn gì
//! để ghi.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Event, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::entity::{
    CANCELLED, DONE, LIST, PriceHistory, PricePlan, RUNNING, STANDING, TEMPORARY, WAITING,
};
use super::events::{PricePlanChanged, PricePlanSnapshot};
use super::priority::{Offer, When, for_everyone};
use super::resolve::{Listed, Place, offers};
use crate::bundles::BundleItem;
use crate::entity::{Price, Product, Variant};
use crate::events::{PriceChanged, VariantPriceSnapshot, product_subject};
use crate::prices::{self, Amount};
use crate::products::{self, Kind, ProductService, Status, price_snapshot};
use crate::products_check::price_row;
use crate::restrictions::Hidden;
use crate::{bundles, price_spans, scope};

/// Transaction đang ghi giá, và ai ghi.
#[derive(Clone, Copy)]
pub(crate) struct Ledger<'a> {
    pub transaction: &'a TenantTx,
    pub tenant: &'a TenantContext,
    pub outbox: &'a Outbox,
    pub actor: Actor,
    /// Đọc SAU khi đã khoá sản phẩm: lệnh ghi sau có giờ sau.
    pub now: Timestamp,
}

/// Một việc phải ghi sổ.
struct Step {
    at: Timestamp,
    start: bool,
    plan: PricePlan,
}

/// Những gì một lượt ghi sổ sẽ ghi, gom lại để ghi theo lô: đổi 500 giá không thành hàng nghìn câu.
#[derive(Default)]
struct Book {
    /// Ai làm việc đang ghi: người đặt giá áp dụng ngay, hay hệ thống khi lịch tới giờ.
    by: Actor,
    /// Tình trạng cuối của các giá đặt riêng đã đổi.
    plans: BTreeMap<Uuid, PricePlan>,
    lines: Vec<PriceHistory>,
    events: Vec<(Actor, Uuid, PricePlanChanged)>,
}

impl Book {
    fn start(&mut self, plan: &PricePlan) {
        // Đặt để áp dụng ngay: event đầu tiên nói luôn là đang áp dụng (`tell_planned` không kể nó).
        let change = if plan.starts_at == plan.created_at {
            Change::created(snapshot(plan, "active"))
        } else {
            Change::updated(snapshot(plan, "scheduled"), snapshot(plan, "active"))
        };
        self.events.push((self.by, plan.product_id, PricePlanChanged(change)));
        self.plans.insert(plan.id, plan.clone());
    }

    /// Giá `plan` thôi áp dụng từ `at`.
    fn end(&mut self, plan: PricePlan, at: Timestamp) -> PricePlan {
        let ended = PricePlan { ends_at: Some(at), state: DONE.to_owned(), due_at: None, ..plan };
        let change = Change::updated(snapshot(&ended, "active"), snapshot(&ended, "ended"));
        self.events.push((self.by, ended.product_id, PricePlanChanged(change)));
        self.plans.insert(ended.id, ended.clone());
        ended
    }

    /// Giá chưa bắt đầu bị bỏ. Nó chưa từng áp dụng nên sổ không có gì.
    fn cancel(&mut self, plan: PricePlan) -> PricePlan {
        let cancelled = PricePlan { state: CANCELLED.to_owned(), due_at: None, ..plan };
        let (before, after) =
            (snapshot(&cancelled, "scheduled"), snapshot(&cancelled, "cancelled"));
        let change = PricePlanChanged(Change::updated(before, after));
        self.events.push((self.by, cancelled.product_id, change));
        self.plans.insert(cancelled.id, cancelled.clone());
        cancelled
    }
}

/// Một giá niêm yết phải đặt (`amount`) hay bỏ (`None`).
pub(crate) struct ListChange<'a> {
    pub product: &'a Product,
    pub variant_id: Uuid,
    pub before: Option<&'a Price>,
    pub amount: Option<Amount>,
}

impl Ledger<'_> {
    /// Ghi sổ mọi giá đã tới giờ của `products` (đã khoá). Trả chính chúng, phiên bản mới nếu giá niêm yết đổi theo lịch.
    pub(crate) async fn settle(&self, mut products: Vec<Product>) -> Result<Vec<Product>, Error> {
        let ids: Vec<Uuid> = products.iter().map(|product| product.id).collect();
        let find = self.transaction.find::<PricePlan>().filter(PricePlan::PRODUCT_ID.is_in(ids));
        let due = find.filter(PricePlan::DUE_AT.lte(Some(self.now))).all().await?;
        if due.is_empty() {
            return Ok(products);
        }
        let mut steps = Vec::new();
        for plan in due {
            if plan.state == WAITING {
                steps.push(Step { at: plan.starts_at, start: true, plan: plan.clone() });
            }
            if let Some(at) = plan.ends_at.filter(|at| *at <= self.now) {
                steps.push(Step { at, start: false, plan });
            }
        }
        // Cùng lúc thì kết thúc trước, bắt đầu sau.
        steps.sort_by_key(|step| (step.at, step.start, step.plan.id));
        // Tới giờ là việc của lịch, không phải của người đang tình cờ sửa sản phẩm.
        let ledger = Ledger { actor: Actor::system(), ..*self };
        let mut past = Past::load(&ledger, &products, &steps).await?;
        let mut book = Book::default();
        let mut bumped: BTreeMap<Uuid, Timestamp> = BTreeMap::new();
        for Step { at, start, plan } in steps {
            let Some(product) = products.iter().find(|one| one.id == plan.product_id) else {
                continue;
            };
            // Giá đặt để áp dụng ngay được ghi sổ trong chính lệnh đặt nó: người đặt là người đang gọi.
            let at_once = start && plan.starts_at == plan.created_at;
            book.by = if at_once { self.actor } else { ledger.actor };
            if !start {
                // Giá có thể vừa bắt đầu trong chính lượt này: giữ giá gạch đã chốt.
                let plan = book.plans.get(&plan.id).cloned().unwrap_or(plan);
                book.lines.push(ledger.line(&plan, TEMPORARY, None, at));
                book.end(plan, at);
            } else if plan.temporary {
                let plan = PricePlan {
                    before_minor: past.charged_before(product, &plan),
                    state: RUNNING.to_owned(),
                    due_at: plan.ends_at,
                    ..plan
                };
                book.lines.push(ledger.line(&plan, TEMPORARY, Some(plan.amount_minor), at));
                book.start(&plan);
            } else if ledger.start_standing(product, plan, &mut past, &mut book).await? {
                bumped.insert(product.id, at);
            }
        }
        ledger.write(book).await?;
        for (id, at) in bumped {
            // Giá niêm yết là một phần của khối sản phẩm: nó đổi thì phiên bản đổi, tính từ lúc giá đổi (nhập file dựa vào đó mà biết sản
            // phẩm đã khác từ trước khi nhập). Cả sản phẩm trong thùng rác.
            let Some(product) = products.iter_mut().find(|one| one.id == id) else { continue };
            let version = if at > product.updated_at { at } else { self.now };
            let update = self.transaction.update::<Product>().with_deleted();
            let update = update.set(Product::UPDATED_AT, version).filter(Product::ID.eq(id));
            if let Some(row) = update.returning().await?.into_iter().next() {
                *product = row;
            }
        }
        let ids: Vec<Uuid> = products.iter().map(|product| product.id).collect();
        price_spans::sync(self.transaction, self.tenant, &ids, self.now).await?;
        Ok(products)
    }

    /// Giá lâu dài bắt đầu: nó thay giá lâu dài trước đó cùng chỗ. Ở nút của sản phẩm, cho mọi người, thì nó thành giá niêm yết; giá
    /// người mua trả không đổi vì việc này (`priority.rs` đã tính nó từ `starts_at`). Trả `true` khi giá niêm yết đổi.
    async fn start_standing(
        &self,
        product: &Product,
        plan: PricePlan,
        past: &mut Past,
        book: &mut Book,
    ) -> Result<bool, Error> {
        let at = plan.starts_at;
        let is_list = plan.org_id == product.org_id && plan.price_list_id.is_none();
        let key = (plan.variant_id, plan.currency.clone());
        let listed = past.listed.get(&key).cloned();
        // Giá niêm yết đã bị bỏ, hay (không thể xảy ra khi mọi lệnh ghi sổ trước) đã đặt lại sau mốc này: giá hẹn không áp dụng, và không
        // bao giờ được đè lên giá mới hơn.
        let overtaken = |price: &Price| price.applies_from.is_some_and(|from| from > at);
        if is_list && listed.as_ref().is_none_or(overtaken) {
            book.cancel(plan);
            return Ok(false);
        }
        let same = |one: &PricePlan| {
            (one.variant_id, one.org_id, one.price_list_id, &one.currency)
                == (plan.variant_id, plan.org_id, plan.price_list_id, &plan.currency)
        };
        // `extract_if` lấy các giá bị thay ra khỏi danh sách đang áp dụng.
        for replaced in past.standing.extract_if(.., |one| same(one)) {
            book.end(replaced, at);
        }
        let plan = PricePlan { state: RUNNING.to_owned(), due_at: None, ..plan };
        let kind = if is_list { LIST } else { STANDING };
        book.lines.push(self.line(&plan, kind, Some(plan.amount_minor), at));
        book.start(&plan);
        past.standing.push(plan.clone());
        let Some(before) = listed.filter(|_| is_list) else { return Ok(false) };
        let after = Price {
            amount_minor: plan.amount_minor,
            compare_at_minor: None,
            tax_included: plan.tax_included,
            applies_from: Some(at),
            ..before.clone()
        };
        self.update_price(&after).await?;
        self.tell_list_price(product, Some(&before), Some(&after)).await?;
        past.listed.insert(key, after);
        Ok(true)
    }

    async fn update_price(&self, price: &Price) -> Result<(), Error> {
        self.transaction
            .update::<Price>()
            .set(Price::AMOUNT_MINOR, price.amount_minor)
            .set(Price::COMPARE_AT_MINOR, price.compare_at_minor)
            .set(Price::TAX_INCLUDED, price.tax_included)
            .set(Price::APPLIES_FROM, price.applies_from)
            .filter(Price::ID.eq(price.id))
            .exec()
            .await?;
        Ok(())
    }

    /// Ghi hết một lượt. Các giá có cùng tình trạng cuối chung một câu.
    async fn write(&self, book: Book) -> Result<(), Error> {
        type Final = (String, Option<Timestamp>, Option<Timestamp>, Option<i64>);
        let mut same: BTreeMap<Final, Vec<Uuid>> = BTreeMap::new();
        for plan in book.plans.into_values() {
            let row = (plan.state, plan.ends_at, plan.due_at, plan.before_minor);
            same.entry(row).or_default().push(plan.id);
        }
        for ((state, ends_at, due_at, before_minor), ids) in same {
            self.transaction
                .update::<PricePlan>()
                .set(PricePlan::STATE, state)
                .set(PricePlan::ENDS_AT, ends_at)
                .set(PricePlan::DUE_AT, due_at)
                .set(PricePlan::BEFORE_MINOR, before_minor)
                .filter(PricePlan::ID.is_in(ids))
                .exec()
                .await?;
        }
        self.append(book.lines).await?;
        for (actor, product_id, event) in &book.events {
            Ledger { actor: *actor, ..*self }.record(*product_id, event).await?;
        }
        Ok(())
    }

    /// Dừng các giá `plans` ngay bây giờ: giá chờ thì bỏ, giá đang áp dụng thì kết thúc. Gọi [`settle`](Self::settle) trước.
    pub(crate) async fn stop(&self, plans: Vec<PricePlan>) -> Result<Vec<PricePlan>, Error> {
        let mut book = Book { by: self.actor, ..Book::default() };
        let mut stopped = Vec::with_capacity(plans.len());
        for plan in plans {
            if plan.state == WAITING {
                stopped.push(book.cancel(plan));
                continue;
            }
            let kind = if plan.temporary { TEMPORARY } else { STANDING };
            book.lines.push(self.line(&plan, kind, None, self.now));
            stopped.push(book.end(plan, self.now));
        }
        self.write(book).await?;
        Ok(stopped)
    }

    /// Đặt hay bỏ giá niêm yết bằng tiền tệ `currency`. Áp dụng ngay, thắng giá hẹn giờ đã bắt đầu trước đó. Gọi
    /// [`settle`](Self::settle) trước. Trả giá sau khi đổi, đúng thứ tự; bằng giá cũ là không đổi gì.
    pub(crate) async fn set_list_prices(
        &self,
        currency: Currency,
        changes: &[ListChange<'_>],
        batch_id: Option<Uuid>,
    ) -> Result<Vec<Option<Price>>, Error> {
        let running = self.running(changes.iter().map(|change| change.variant_id)).await?;
        let mut book = Book { by: self.actor, ..Book::default() };
        let mut set = Vec::with_capacity(changes.len());
        for ListChange { product, variant_id, before, amount } in changes {
            let after = amount.map(|amount| Price {
                // Cùng dòng khi đổi giá.
                id: before.map_or_else(Uuid::now_v7, |price| price.id),
                applies_from: Some(self.now),
                ..price_row(product.tenant_id, *variant_id, amount)
            });
            if before.map(price_snapshot) == after.as_ref().map(price_snapshot) {
                set.push(before.cloned());
                continue;
            }
            match (before, &after) {
                (Some(_), Some(price)) => self.update_price(price).await?,
                (None, Some(price)) => {
                    self.transaction.insert(price.clone()).exec().await?;
                }
                (Some(price), None) => {
                    let gone = Price::ID.eq(price.id);
                    self.transaction.delete::<Price>().filter(gone).exec().await?;
                }
                (None, None) => {}
            }
            for plan in running.iter().filter(|plan| plan.variant_id == *variant_id) {
                if plan.org_id == product.org_id
                    && plan.price_list_id.is_none()
                    && plan.currency == currency.code()
                {
                    book.end(plan.clone(), self.now);
                }
            }
            if let Some(price) = after.as_ref().or(*before) {
                book.lines.push(PriceHistory {
                    amount_minor: after.as_ref().map(|price| price.amount_minor),
                    effective_at: self.now,
                    batch_id,
                    ..list_line(product, price, self.now)
                });
            }
            self.tell_list_price(product, *before, after.as_ref()).await?;
            set.push(after);
        }
        self.write(book).await?;
        Ok(set)
    }

    /// Các giá lâu dài đang áp dụng của những biến thể này, mọi nơi.
    async fn running(
        &self,
        variants: impl IntoIterator<Item = Uuid>,
    ) -> Result<Vec<PricePlan>, Error> {
        let of = PricePlan::VARIANT_ID.is_in(variants);
        let find = self.transaction.find::<PricePlan>().filter(of);
        let find = find.filter(PricePlan::TEMPORARY.eq(false));
        find.filter(PricePlan::STATE.eq(RUNNING.to_owned())).all().await
    }

    /// Dòng sổ đầu tiên cho giá niêm yết của biến thể vừa tạo (event `catalog.variant_created` đã kể chúng).
    pub(crate) async fn open(&self, product: &Product, prices: &[Price]) -> Result<(), Error> {
        self.append(prices.iter().map(|price| list_line(product, price, self.now)).collect()).await
    }

    /// Nơi DUY NHẤT ghi vào sổ lịch sử; sổ chỉ thêm.
    async fn append(&self, lines: Vec<PriceHistory>) -> Result<(), Error> {
        if !lines.is_empty() {
            self.transaction.insert_many(lines).exec().await?;
        }
        Ok(())
    }

    fn line(
        &self,
        plan: &PricePlan,
        kind: &str,
        amount_minor: Option<i64>,
        effective_at: Timestamp,
    ) -> PriceHistory {
        PriceHistory {
            id: Uuid::now_v7(),
            tenant_id: plan.tenant_id,
            org_id: plan.org_id,
            product_id: plan.product_id,
            variant_id: plan.variant_id,
            currency: plan.currency.clone(),
            price_list_id: plan.price_list_id,
            kind: kind.to_owned(),
            amount_minor,
            tax_included: plan.tax_included,
            effective_at,
            plan_id: Some(plan.id),
            batch_id: Some(plan.batch_id),
            recorded_at: self.now,
        }
    }

    /// Kể các giá vừa hẹn. Giá áp dụng ngay thì [`settle`](Self::settle) kể.
    pub(crate) async fn tell_planned(&self, plans: &[PricePlan]) -> Result<(), Error> {
        for plan in plans.iter().filter(|plan| plan.starts_at > self.now) {
            let change = Change::created(snapshot(plan, "scheduled"));
            self.record(plan.product_id, &PricePlanChanged(change)).await?;
        }
        Ok(())
    }

    async fn tell_list_price(
        &self,
        product: &Product,
        before: Option<&Price>,
        after: Option<&Price>,
    ) -> Result<(), Error> {
        let tell = |price: &Price| VariantPriceSnapshot {
            org_id: product.org_id,
            product_id: product.id,
            variant_id: price.variant_id,
            price: price_snapshot(price),
        };
        let change = match (before.map(tell), after.map(tell)) {
            (Some(before), Some(after)) => Change::updated(before, after),
            (None, Some(after)) => Change::created(after),
            (Some(before), None) => Change::deleted(before),
            (None, None) => return Ok(()),
        };
        self.record(product.id, &PriceChanged(change)).await
    }

    async fn record<E: Event>(&self, product_id: Uuid, event: &E) -> Result<(), Error> {
        let subject = product_subject(product_id);
        self.outbox.record(self.transaction, self.tenant, self.actor, subject, event).await
    }
}

fn list_line(product: &Product, price: &Price, now: Timestamp) -> PriceHistory {
    PriceHistory {
        id: Uuid::now_v7(),
        tenant_id: price.tenant_id,
        org_id: product.org_id,
        product_id: product.id,
        variant_id: price.variant_id,
        currency: price.currency.clone(),
        price_list_id: None,
        kind: LIST.to_owned(),
        amount_minor: Some(price.amount_minor),
        tax_included: price.tax_included,
        effective_at: now,
        plan_id: None,
        batch_id: None,
        recorded_at: now,
    }
}

fn snapshot(plan: &PricePlan, state: &str) -> PricePlanSnapshot {
    PricePlanSnapshot {
        id: plan.id,
        org_id: plan.org_id,
        product_id: plan.product_id,
        variant_id: plan.variant_id,
        price_list_id: plan.price_list_id,
        currency: plan.currency.clone(),
        amount_minor: plan.amount_minor,
        tax_included: plan.tax_included,
        temporary: plan.temporary,
        starts_at: plan.starts_at,
        ends_at: plan.ends_at,
        state: state.to_owned(),
    }
}

/// Những gì cần để biết giá áp dụng ngay trước một lúc đã qua. Giá niêm yết đọc được còn là giá lúc đó: lệnh nào đổi nó cũng ghi sổ
/// trước đã.
#[derive(Default)]
struct Past {
    /// Giá niêm yết lúc bắt đầu lượt ghi sổ.
    prices: Vec<Price>,
    /// Giá niêm yết (biến thể, tiền tệ) sau các việc đã ghi trong lượt.
    listed: HashMap<(Uuid, String), Price>,
    /// Giá lâu dài đang áp dụng sau các việc đã ghi trong lượt.
    standing: Vec<PricePlan>,
    /// Biến thể đang bật.
    active: HashSet<Uuid>,
    /// (nút, biến thể) mà ở đó không ai mua được dù đang mở bán: combo thiếu món, hàng bị ẩn vì lý do pháp lý.
    closed: HashSet<(Uuid, Uuid)>,
    plans: HashMap<Uuid, Vec<PricePlan>>,
    /// Nút → nó và các nút trên.
    chains: HashMap<Uuid, Vec<Uuid>>,
}

impl Past {
    async fn load(
        ledger: &Ledger<'_>,
        products: &[Product],
        steps: &[Step],
    ) -> Result<Past, Error> {
        let starting: Vec<&PricePlan> =
            steps.iter().filter(|step| step.start).map(|step| &step.plan).collect();
        let Some(earliest) = starting.iter().map(|plan| plan.starts_at).min() else {
            return Ok(Past::default());
        };
        let transaction = ledger.transaction;
        let variants: BTreeSet<Uuid> = starting.iter().map(|plan| plan.variant_id).collect();
        let of = Price::VARIANT_ID.is_in(variants.iter().copied());
        let prices = transaction.find::<Price>().filter(of).all().await?;
        let of = Variant::ID.is_in(variants.iter().copied());
        let find = transaction.find::<Variant>().filter(of).filter(Variant::ACTIVE.eq(true));
        let active = find.select((Variant::ID,)).all().await?.into_iter().map(|(id,)| id);
        let listed = prices.iter().cloned();
        let listed = listed.map(|price| ((price.variant_id, price.currency.clone()), price));
        let mut past = Past {
            listed: listed.collect(),
            standing: ledger.running(variants.iter().copied()).await?,
            prices,
            active: active.collect(),
            ..Past::default()
        };
        // Chỉ giá tạm thời cho mọi người mới cần giá trước nó.
        let sales = starting.iter().filter(|plan| plan.temporary && plan.price_list_id.is_none());
        let units: BTreeSet<Uuid> = sales.map(|plan| plan.org_id).collect();
        if units.is_empty() {
            return Ok(past);
        }
        for unit in units {
            let chain = scope::chain(transaction, ledger.tenant, unit).await?;
            // Hàng hết bị ẩn trước khi sổ kịp ghi thì lúc giá bắt đầu nó vẫn chưa mua được.
            let hidden = Hidden::since(transaction, ledger.tenant.id(), &chain, earliest).await?;
            let here = starting.iter().filter(|plan| plan.org_id == unit);
            let mut bundles = HashMap::new();
            for plan in here {
                let Some(product) = products.iter().find(|one| one.id == plan.product_id) else {
                    continue;
                };
                if hidden.ordered(product.id) {
                    past.closed.insert((unit, plan.variant_id));
                } else if product.kind == Kind::Bundle.as_str() {
                    bundles.insert(plan.variant_id, product.org_id);
                }
            }
            if !bundles.is_empty() {
                let tenant = ledger.tenant.id();
                let broken = bundles::broken(transaction, tenant, &bundles, &hidden).await?;
                past.closed.extend(broken.into_iter().map(|variant| (unit, variant)));
            }
            past.chains.insert(unit, chain);
        }
        let above: BTreeSet<Uuid> = past.chains.values().flatten().copied().collect();
        let rows = transaction
            .find::<PricePlan>()
            .filter(PricePlan::VARIANT_ID.is_in(variants))
            .filter(PricePlan::PRICE_LIST_ID.is_null())
            .filter(PricePlan::ORG_ID.is_in(above))
            .filter(PricePlan::STATE.ne(CANCELLED.to_owned()))
            .filter(PricePlan::STARTS_AT.lt(ledger.now))
            .filter(
                Cond::any()
                    .with(PricePlan::ENDS_AT.is_null())
                    .with(PricePlan::ENDS_AT.gte(Some(earliest))),
            )
            .all()
            .await?;
        for row in rows {
            past.plans.entry(row.variant_id).or_default().push(row);
        }
        Ok(past)
    }

    fn list_price(&self, variant_id: Uuid, currency: &str) -> Option<&Price> {
        let mut of_variant = self.prices.iter().filter(|price| price.variant_id == variant_id);
        of_variant.find(|price| price.currency == currency)
    }

    /// Giá người mua thật sự trả tại nút của `plan` ngay trước khi nó bắt đầu. `None`: lúc đó hàng chưa bán (nháp, ngừng bán, biến thể
    /// tắt, combo thiếu món, bị ẩn vì lý do pháp lý, giá không bán được), hay giá khác cách gồm thuế.
    fn charged_before(&self, product: &Product, plan: &PricePlan) -> Option<i64> {
        let on_sale = product.status == Status::Active.as_str()
            && product.first_active_at.is_some_and(|first| first < plan.starts_at)
            && self.active.contains(&plan.variant_id)
            && !self.closed.contains(&(plan.org_id, plan.variant_id));
        let place = Place::Unit(self.chains.get(&plan.org_id)?.clone());
        let price = self.list_price(plan.variant_id, &plan.currency)?;
        let currency = Currency::parse(&price.currency).ok()?;
        if !on_sale || !prices::chargeable(currency, price.tax_included) {
            return None;
        }
        let mut plans = self.plans.get(&plan.variant_id).cloned().unwrap_or_default();
        plans.retain(|one| one.currency == plan.currency);
        let listed = Listed { product_org: product.org_id, tax_category: None, price };
        let offers = offers(&place, listed, &plans, None);
        let when = When::Before(plan.starts_at);
        // Cao hơn giá lâu dài lúc đó thì không gạch: nâng giá "tạm thời" một phút rồi "giảm" không phải là giảm. Cũng không lấy giá lâu dài
        // thay vào: nó có thể bị giá tạm che nên chưa ai trả.
        let (paid, lasting) =
            (for_everyone(&offers, when, false)?, for_everyone(&offers, when, true)?);
        let same = |offer: &Offer| offer.tax_included == plan.tax_included;
        let honest = same(paid) && same(lasting) && paid.amount_minor <= lasting.amount_minor;
        honest.then_some(paid.amount_minor)
    }
}

impl ProductService {
    /// Ghi sổ giá đã tới giờ của `product`, đã khoá, trong transaction của bên gọi.
    pub(crate) async fn settled(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        product: Product,
    ) -> Result<Product, Error> {
        let (outbox, actor, now) = (&self.outbox, Actor::system(), Timestamp::now());
        let ledger = Ledger { transaction, tenant, outbox, actor, now };
        let id = product.id;
        let settled = ledger.settle(vec![product]).await?;
        settled.into_iter().next().ok_or_else(|| products::not_found(id))
    }

    /// Ghi sổ giá đã tới giờ của sản phẩm `id` và của các combo chứa nó, nếu có, mỗi sản phẩm một transaction. Gọi TRƯỚC khi sửa: sổ xét
    /// "lúc giá bắt đầu hàng có mua được không" theo tình trạng đang lưu, mà lệnh sửa có thể vừa làm combo đủ món trở lại.
    pub(crate) async fn book_due_prices(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let own = read.sub(Variant::ID).filter(Variant::PRODUCT_ID.eq(id));
        let holding = read.sub(BundleItem::PRODUCT_ID);
        let holding = holding.filter(BundleItem::COMPONENT_ID.in_sub(own));
        let either = Cond::any()
            .with(PricePlan::PRODUCT_ID.eq(id))
            .with(PricePlan::PRODUCT_ID.in_sub(holding));
        let due = read.find::<PricePlan>().filter(PricePlan::DUE_AT.lte(Some(Timestamp::now())));
        let due = due.filter(either).select((PricePlan::PRODUCT_ID,)).all().await?;
        for id in due.into_iter().map(|(id,)| id).collect::<BTreeSet<Uuid>>() {
            let attempt = || async move {
                let transaction = tenant.db().begin_write().await?;
                let find = transaction.find::<Product>().filter(Product::ID.eq(id)).for_update();
                if let Some(product) = find.one().await? {
                    self.settled(&transaction, tenant, product).await?;
                }
                transaction.commit().await
            };
            tenant.db().write_with_retry(attempt).await?;
        }
        Ok(())
    }
}
