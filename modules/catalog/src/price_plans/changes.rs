//! Đặt và dừng giá, mỗi lệnh một hay nhiều biến thể: được hết hoặc không gì cả.
//!
//! Lệnh khoá các dòng sản phẩm theo thứ tự ID, như mọi lệnh sửa sản phẩm, nên đổi hàng loạt và sửa tay cùng lúc thì chạy lần lượt: số
//! tiền cộng thêm (`change_minor`) luôn cộng vào giá mới nhất, và `expected_minor` bắt được giá đã đổi từ lúc người gửi đọc.
//!
//! Quyền `catalog.prices.write` kiểm ở nút mà giá ÁP DỤNG, không phải nút của sản phẩm: cửa hàng đặt được giá của mình cho hàng chung, không
//! đặt được giá của cửa hàng khác hay giá niêm yết của hàng chung.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use modules_money::{Money, MoneyError, Ratio, Rounding, RoundingMode};
use uuid::Uuid;

use super::entity::{PriceList, PricePlan, RUNNING, WAITING};
use super::job;
use super::ledger::{Ledger, ListChange};
use super::priority::{Offer, When, for_everyone, regular};
use super::resolve::{Listed, Place, not_over, offers_at};
use crate::categories::fail_if;
use crate::config::Shops;
use crate::entity::{Price, Product, Variant};
use crate::permissions::CATALOG_PRICES_WRITE;
use crate::prices::{self, AMOUNT_MAX, Amount};
use crate::taxes::{Tax, unexpected};
use crate::{price_spans, scope};

/// Số biến thể tối đa mỗi lệnh.
pub(crate) const ITEMS_MAX: usize = 500;
/// Số giá chưa kết thúc tối đa của một biến thể tại một nút cho một bảng giá: mỗi lượt tính giá đọc hết chúng.
const OPEN_MAX: usize = 20;
/// Hẹn xa nhất: chặn gõ nhầm năm.
const YEARS_AHEAD: i64 = 5;

/// Lệnh đặt giá, chưa kiểm.
#[derive(Debug, Clone)]
pub(crate) struct NewPrices {
    /// Nút áp dụng; `None`: nút của từng sản phẩm.
    pub org_id: Option<Uuid>,
    /// `None`: mọi người mua.
    pub price_list_id: Option<Uuid>,
    pub currency: Option<String>,
    /// `None`: như giá lâu dài đang áp dụng ở chỗ đó; chưa có giá nào thì gồm thuế.
    pub tax_included: Option<bool>,
    /// `None`: ngay bây giờ.
    pub starts_at: Option<Timestamp>,
    /// `None`: lâu dài.
    pub ends_at: Option<Timestamp>,
    /// Bước làm tròn của giá đổi theo phần trăm (`change_percent`); `None`: 1 đơn vị nhỏ nhất.
    pub round_to_minor: Option<i64>,
    /// `None`: tới bước gần nhất, giữa hai bước thì lên.
    pub round_mode: Option<RoundingMode>,
    pub items: Vec<NewPrice>,
}

/// Giá của một biến thể: đúng một trong `amount_minor`, `change_minor` và `change_percent`.
#[derive(Debug, Clone)]
pub(crate) struct NewPrice {
    pub variant_id: Uuid,
    pub amount_minor: Option<i64>,
    /// Cộng vào giá lâu dài đang áp dụng ở chỗ đó ([`regular`]).
    pub change_minor: Option<i64>,
    /// Phần trăm cộng vào cùng giá đó: `-10`, `7.5`.
    pub change_percent: Option<String>,
    /// Giá lâu dài người gửi đã đọc.
    pub expected_minor: Option<i64>,
}

/// Kết quả cho một biến thể.
#[derive(Debug, Clone)]
pub(crate) struct Changed {
    pub product_id: Uuid,
    pub variant_id: Uuid,
    pub org_id: Uuid,
    pub before_minor: Option<i64>,
    pub amount_minor: i64,
    /// `None`: giá niêm yết đã đổi ngay.
    pub plan: Option<PricePlan>,
}

/// Một giá sẽ ghi.
struct Target<'a> {
    at: usize,
    product: &'a Product,
    variant_id: Uuid,
    org_id: Uuid,
    before_minor: Option<i64>,
    amount_minor: i64,
    tax_included: bool,
}

/// Phần trăm tăng / giảm, tới hai chữ số lẻ, giữ bằng số nguyên phần vạn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Percent(i64);

impl Percent {
    const LEAST: i64 = -100 * 100;
    const MOST: i64 = 1_000 * 100;

    fn parse(raw: &str) -> Option<Percent> {
        let (sign, digits) = match raw.trim().strip_prefix('-') {
            Some(digits) => (-1, digits),
            None => (1, raw.trim()),
        };
        // `Ratio` đọc đúng từng chữ số, không qua số thực. Nó cũng nhận `8%` và `1/3`: không phải dạng của trường này.
        let plain = digits.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.');
        let value: Ratio = digits.parse().ok().filter(|_| plain)?;
        let whole = (100 % value.denominator()) == 0;
        let hundredths = value.numerator().checked_mul(100)? / value.denominator();
        Some(sign * hundredths)
            .filter(|value| whole && (Self::LEAST..=Self::MOST).contains(value))
            .map(Percent)
    }

    /// Giá `before` sau khi tăng / giảm, làm tròn một lần tới bước của `rounding`.
    fn of(self, before: Money, rounding: Rounding) -> Result<Money, MoneyError> {
        before.times_ratio(Ratio::per_ten_thousand(100 * 100 + self.0)?, rounding)
    }
}

pub(crate) struct PriceService {
    pub(super) outbox: Outbox,
    pub(super) jobs: JobQueue,
    pub(super) shops: Shops,
}

impl PriceService {
    pub(crate) fn new(outbox: Outbox, jobs: JobQueue, shops: Shops) -> Self {
        PriceService { outbox, jobs, shops }
    }

    pub(crate) async fn change(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewPrices,
    ) -> Result<Vec<Changed>, Error> {
        let selling = self.shops.of(tenant).await?.currency;
        let currency = check(&input, selling)?;
        let attempt = || self.change_once(tenant, principal, &input, currency);
        tenant.db().write_with_retry(attempt).await
    }

    async fn change_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: &NewPrices,
        currency: Currency,
    ) -> Result<Vec<Changed>, Error> {
        let transaction = tenant.db().begin_write().await?;
        if let Some(org) = input.org_id {
            let at = scope::target(org);
            principal.require_write_at(&transaction, &CATALOG_PRICES_WRITE, at).await?;
        }
        let ids: Vec<Uuid> = input.items.iter().map(|item| item.variant_id).collect();
        let products = lock_products_of(&transaction, &ids).await?;
        // Sau khi khoá: biến thể có thể vừa bị xoá trong lúc chờ.
        let variants = products_of(&transaction, &ids).await?;
        let now = Timestamp::now();
        let (start, chain) = (check_times(input, now)?, self.chain(tenant, &transaction, input));
        let chain = chain.await?;
        let products =
            usable(tenant, principal, &transaction, products, chain.as_deref(), input).await?;
        let ledger = Ledger {
            transaction: &transaction,
            tenant,
            outbox: &self.outbox,
            actor: Actor::from(principal),
            now,
        };
        let products = ledger.settle(products).await?;
        let products: HashMap<Uuid, Product> =
            products.into_iter().map(|product| (product.id, product)).collect();

        let of = Price::VARIANT_ID.is_in(ids);
        let find = transaction.find::<Price>().filter(of);
        let rows = find.filter(Price::CURRENCY.eq(currency.code().to_owned())).all().await?;
        let listed: Vec<Listed<'_>> = rows
            .iter()
            .filter_map(|price| {
                let product = products.get(variants.get(&price.variant_id)?)?;
                let tax_category = product.tax_category.as_deref();
                Some(Listed { product_org: product.org_id, tax_category, price })
            })
            .collect();
        let place = chain.map_or(Place::OwnUnits, Place::Unit);
        let list = input.price_list_id;
        let offers = offers_at(&transaction, &place, currency, list, &listed, now).await?;

        let targets = targets(input, &variants, &products, &offers, currency, now)?;
        let batch_id = Uuid::now_v7();
        // Giá niêm yết đổi ngay, hay giá đặt riêng.
        let direct = |target: &Target<'_>| {
            target.org_id == target.product.org_id
                && list.is_none()
                && input.starts_at.is_none()
                && input.ends_at.is_none()
        };
        let (now_listed, planned): (Vec<Target<'_>>, Vec<Target<'_>>) =
            targets.into_iter().partition(direct);
        let mut changed = Vec::new();
        let mut bumped = BTreeSet::new();
        let lists = now_listed.iter().map(|target| ListChange {
            product: target.product,
            variant_id: target.variant_id,
            before: rows.iter().find(|price| price.variant_id == target.variant_id),
            amount: Some(Amount {
                currency,
                amount_minor: target.amount_minor,
                compare_at_minor: None,
                tax_included: target.tax_included,
            }),
        });
        let lists: Vec<ListChange<'_>> = lists.collect();
        if !lists.is_empty() {
            let after = ledger.set_list_prices(currency, &lists, Some(batch_id)).await?;
            for (list, after) in lists.iter().zip(&after) {
                if after.as_ref() != list.before {
                    bumped.insert(list.product.id);
                }
            }
        }
        changed.extend(now_listed.into_iter().map(|one| (one.at, one.into_changed(None))));
        if !bumped.is_empty() {
            // Giá niêm yết thuộc khối sản phẩm: ai đang sửa bản cũ nhận 412.
            let update = transaction.update::<Product>().set(Product::UPDATED_AT, now);
            update.filter(Product::ID.is_in(bumped)).exec().await?;
        }
        if !planned.is_empty() {
            let window = (now, start, input.ends_at);
            let rows = planned.iter().map(|target| PricePlan {
                id: Uuid::now_v7(),
                tenant_id: target.product.tenant_id,
                org_id: target.org_id,
                product_id: target.product.id,
                variant_id: target.variant_id,
                currency: currency.code().to_owned(),
                price_list_id: list,
                temporary: input.ends_at.is_some(),
                amount_minor: target.amount_minor,
                tax_included: target.tax_included,
                starts_at: start,
                ends_at: input.ends_at,
                state: WAITING.to_owned(),
                due_at: Some(start),
                before_minor: None,
                batch_id,
                created_at: now,
            });
            let rows: Vec<PricePlan> = rows.collect();
            ensure_free(&transaction, &planned, input, currency, window).await?;
            transaction.insert_many(rows.clone()).exec().await?;
            ledger.tell_planned(&rows).await?;
            let times = [Some(start).filter(|start| *start > now), input.ends_at];
            job::enqueue(&self.jobs, &transaction, tenant, times.into_iter().flatten()).await?;
            if start <= now {
                // Áp dụng ngay: ghi sổ lúc bắt đầu luôn, không chờ job.
                ledger.settle(products.values().cloned().collect()).await?;
            }
            let find = transaction.find::<PricePlan>().filter(PricePlan::BATCH_ID.eq(batch_id));
            let saved = find.all().await?.into_iter().map(|row| (row.id, row));
            let mut saved: HashMap<Uuid, PricePlan> = saved.collect();
            for (target, row) in planned.into_iter().zip(rows) {
                let plan = saved.remove(&row.id).unwrap_or(row);
                changed.push((target.at, target.into_changed(Some(plan))));
            }
        }
        let ids: Vec<Uuid> = products.keys().copied().collect();
        price_spans::sync(&transaction, tenant, &ids, now).await?;
        transaction.commit().await?;
        changed.sort_by_key(|(at, _)| *at);
        Ok(changed.into_iter().map(|(_, one)| one).collect())
    }

    /// Các nút nhìn thấy được từ nút người gọi nêu.
    async fn chain(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        input: &NewPrices,
    ) -> Result<Option<Vec<Uuid>>, Error> {
        match input.org_id {
            Some(org) => Ok(Some(scope::chain(transaction, tenant, org).await?)),
            None => Ok(None),
        }
    }

    /// Dừng các giá `ids` ngay bây giờ: giá chưa bắt đầu thì bỏ, giá đang áp dụng thì kết thúc.
    pub(crate) async fn stop(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: &[Uuid],
    ) -> Result<Vec<PricePlan>, Error> {
        let mut problems = Vec::new();
        if !(1..=ITEMS_MAX).contains(&ids.len()) {
            problems.push(items_length("ids"));
        }
        if ids.iter().collect::<HashSet<_>>().len() != ids.len() {
            problems.push(FieldError::new("ids", "duplicate", "lists the same id twice"));
        }
        fail_if(problems)?;
        tenant.db().write_with_retry(|| self.stop_once(tenant, principal, ids)).await
    }

    async fn stop_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: &[Uuid],
    ) -> Result<Vec<PricePlan>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let plans = plans_by_id(&transaction, ids).await?;
        let mut units = BTreeMap::new();
        for plan in &plans {
            units.entry(plan.org_id).or_insert(plan.id);
        }
        for (org, plan) in units {
            let hidden = || plan_not_found(plan);
            scope::write(principal, &transaction, &CATALOG_PRICES_WRITE, org, hidden).await?;
        }
        let of: BTreeSet<Uuid> = plans.iter().map(|plan| plan.product_id).collect();
        // Cả sản phẩm trong thùng rác: giá của nó vẫn dừng được.
        let find = transaction.find::<Product>().with_deleted().filter(Product::ID.is_in(of));
        let products = find.order_asc(Product::ID).for_update().all().await?;
        let now = Timestamp::now();
        let ledger = Ledger {
            transaction: &transaction,
            tenant,
            outbox: &self.outbox,
            actor: Actor::from(principal),
            now,
        };
        let products = ledger.settle(products).await?;
        // Đọc lại sau khi khoá và ghi sổ: giá có thể vừa bắt đầu, hết hạn, hay bị người khác dừng.
        let mut plans: HashMap<Uuid, PricePlan> =
            plans_by_id(&transaction, ids).await?.into_iter().map(|plan| (plan.id, plan)).collect();
        let mut stopping = Vec::with_capacity(ids.len());
        for id in ids {
            let plan = plans.remove(id).ok_or_else(|| plan_not_found(*id))?;
            let product = products.iter().find(|product| product.id == plan.product_id);
            // Đã thành giá niêm yết: dừng nó thì không còn giá nào thay.
            let is_list = !plan.temporary
                && plan.price_list_id.is_none()
                && product.is_some_and(|product| product.org_id == plan.org_id);
            match plan.state.as_str() {
                WAITING => {}
                RUNNING if !is_list => {}
                _ => return Err(plan_over(*id)),
            }
            stopping.push(plan);
        }
        let stopped = ledger.stop(stopping).await?;
        let ids: Vec<Uuid> = products.iter().map(|product| product.id).collect();
        price_spans::sync(&transaction, tenant, &ids, now).await?;
        transaction.commit().await?;
        Ok(stopped)
    }

    /// Ghi sổ giá đã tới giờ của tối đa `limit` sản phẩm trong khách, mỗi sản phẩm một transaction. Trả số sản phẩm đã xem. Sản phẩm nào lỗi thì vào
    /// `failed` và lượt sau bỏ qua nó: một sản phẩm hỏng không giữ giá của mọi sản phẩm đứng sau.
    pub(super) async fn settle_due(
        &self,
        tenant: &TenantContext,
        limit: u64,
        failed: &mut BTreeMap<Uuid, Error>,
    ) -> Result<usize, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<PricePlan>().filter(PricePlan::DUE_AT.lte(Some(Timestamp::now())));
        let find = find.filter(!PricePlan::PRODUCT_ID.is_in(failed.keys().copied()));
        let due = find.order_asc(PricePlan::DUE_AT).limit(limit).all().await?;
        let due: BTreeSet<Uuid> = due.into_iter().map(|plan| plan.product_id).collect();
        for id in &due {
            let settled = tenant.db().write_with_retry(|| self.settle_one(tenant, *id)).await;
            if let Err(error) = settled {
                tracing::error!(product_id = %id, %error, "the price changes of a product could not be booked");
                failed.insert(*id, error);
            }
        }
        Ok(due.len())
    }

    /// Lúc phải ghi sổ lần tới, không kể các sản phẩm `failed`.
    pub(super) async fn next_due(
        &self,
        tenant: &TenantContext,
        failed: &BTreeMap<Uuid, Error>,
    ) -> Result<Option<Timestamp>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<PricePlan>().filter(PricePlan::DUE_AT.is_not_null());
        let find = find.filter(!PricePlan::PRODUCT_ID.is_in(failed.keys().copied()));
        Ok(find.order_asc(PricePlan::DUE_AT).limit(1).one().await?.and_then(|plan| plan.due_at))
    }

    async fn settle_one(&self, tenant: &TenantContext, product_id: Uuid) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let find = transaction.find::<Product>().with_deleted().filter(Product::ID.eq(product_id));
        let products = find.for_update().all().await?;
        if products.is_empty() {
            // Không còn sản phẩm: không còn gì để ghi, đừng để job tìm thấy nó mãi.
            let update = transaction.update::<PricePlan>().set(PricePlan::DUE_AT, None);
            update.filter(PricePlan::PRODUCT_ID.eq(product_id)).exec().await?;
        }
        let (outbox, actor, now) = (&self.outbox, Actor::system(), Timestamp::now());
        let ledger = Ledger { transaction: &transaction, tenant, outbox, actor, now };
        ledger.settle(products).await?;
        transaction.commit().await
    }
}

impl Target<'_> {
    fn into_changed(self, plan: Option<PricePlan>) -> Changed {
        Changed {
            product_id: self.product.id,
            variant_id: self.variant_id,
            org_id: self.org_id,
            before_minor: self.before_minor,
            amount_minor: self.amount_minor,
            plan,
        }
    }
}

/// Kiểm những gì không cần database.
fn check(input: &NewPrices, selling: Currency) -> Result<Currency, Error> {
    let mut problems = Vec::new();
    let currency = prices::currency(input.currency.as_deref(), selling, &mut problems);
    for problem in &mut problems {
        // `prices::currency` gọi tên trường theo thân của sản phẩm.
        problem.field = "currency".to_owned();
    }
    // Giá của một bảng giá chỉ người trong nhóm thấy, không phải giá niêm yết: chưa gồm thuế được, và chỉ áp dụng khi gồm thuế rồi vẫn thấp hơn
    // giá mọi người (`priority::decide`).
    let for_all = input.price_list_id.is_none();
    if for_all && input.tax_included.is_some_and(|given| !prices::chargeable(currency, given)) {
        problems.push(FieldError::new(
            "tax_included",
            "required",
            "must be `true`: a price in VND for every buyer includes tax; only that of a price list may leave it out",
        ));
    }
    let by_percent = input.items.iter().any(|item| item.change_percent.is_some());
    for (field, given) in [
        ("round_to_minor", input.round_to_minor.is_some()),
        ("round_mode", input.round_mode.is_some()),
    ] {
        if given && !by_percent {
            problems.push(FieldError::new(field, "not_allowed", "only goes with `change_percent`"));
        }
    }
    if input.round_to_minor.is_some_and(|step| !(1..=AMOUNT_MAX).contains(&step)) {
        problems.push(
            FieldError::new(
                "round_to_minor",
                "range",
                "must be 1 to {amount_max}, in the smallest unit of the currency",
            )
            .with_param("amount_max", AMOUNT_MAX),
        );
    }
    if !(1..=ITEMS_MAX).contains(&input.items.len()) {
        problems.push(items_length("items"));
    }
    let mut seen = HashSet::new();
    for (at, item) in input.items.iter().enumerate() {
        if !seen.insert(item.variant_id) {
            let field = format!("items[{at}].variant_id");
            problems.push(FieldError::new(field, "duplicate", "lists the same id twice"));
        }
        let given = [
            item.amount_minor.is_some(),
            item.change_minor.is_some(),
            item.change_percent.is_some(),
        ];
        if given.into_iter().filter(|given| *given).count() != 1 {
            problems.push(FieldError::new(
                format!("items[{at}].amount_minor"),
                "required",
                "send exactly one of `amount_minor`, `change_minor` and `change_percent`",
            ));
        }
        if item.change_percent.as_deref().is_some_and(|raw| Percent::parse(raw).is_none()) {
            problems.push(FieldError::new(
                format!("items[{at}].change_percent"),
                "invalid",
                "must be a percentage from -100 to 1000 with at most two decimals, such as `-10` or `7.5`",
            ));
        }
        if item.amount_minor.is_some_and(|amount| !(0..=AMOUNT_MAX).contains(&amount)) {
            problems.push(out_of_range(format!("items[{at}].amount_minor")));
        }
    }
    fail_if(problems)?;
    Ok(currency)
}

fn items_length(field: &'static str) -> FieldError {
    FieldError::new(field, "length", "must have 1 to {items_max} entries")
        .with_param("items_max", ITEMS_MAX)
}

fn out_of_range(field: String) -> FieldError {
    FieldError::new(
        field,
        "range",
        "must be 0 to {amount_max}, in the smallest unit of the currency",
    )
    .with_param("amount_max", AMOUNT_MAX)
}

/// Kiểm khung giờ so với `now` (giờ sau khi khoá). Trả lúc bắt đầu.
fn check_times(input: &NewPrices, now: Timestamp) -> Result<Timestamp, Error> {
    let mut problems = Vec::new();
    let latest = now + Duration::from_days(YEARS_AHEAD * 366);
    if input.starts_at.is_some_and(|start| start <= now) {
        problems.push(FieldError::new(
            "starts_at",
            "past",
            "must be later than now; leave it out to start now",
        ));
    }
    let start = input.starts_at.unwrap_or(now);
    if input.ends_at.is_some_and(|end| end <= start) {
        problems.push(FieldError::new("ends_at", "too_early", "must be later than the start"));
    }
    for (field, at) in [("starts_at", input.starts_at), ("ends_at", input.ends_at)] {
        if at.is_some_and(|at| at > latest) {
            problems.push(
                FieldError::new(field, "range", "must be within {years} years")
                    .with_param("years", YEARS_AHEAD),
            );
        }
    }
    fail_if(problems)?;
    Ok(start)
}

/// Sản phẩm của các biến thể `ids` còn sống.
async fn products_of(transaction: &TenantTx, ids: &[Uuid]) -> Result<HashMap<Uuid, Uuid>, Error> {
    let find = transaction.find::<Variant>().filter(Variant::ID.is_in(ids.to_vec()));
    Ok(find.select((Variant::ID, Variant::PRODUCT_ID)).all().await?.into_iter().collect())
}

/// Khoá sản phẩm của các biến thể `ids`, theo thứ tự ID để hai lệnh không chờ vòng nhau.
async fn lock_products_of(transaction: &TenantTx, ids: &[Uuid]) -> Result<Vec<Product>, Error> {
    let of: BTreeSet<Uuid> = products_of(transaction, ids).await?.into_values().collect();
    let find = transaction.find::<Product>().filter(Product::ID.is_in(of));
    find.order_asc(Product::ID).for_update().all().await
}

/// Các sản phẩm người gọi đặt giá được ở nút đã nêu (`chain`), hay ở nút của từng sản phẩm; và bảng giá dùng được ở đó. Sản phẩm người
/// gọi không thấy, hay nút đó không bán, bị bỏ ra: báo như không có.
async fn usable(
    tenant: &TenantContext,
    principal: &Principal,
    transaction: &TenantTx,
    mut products: Vec<Product>,
    chain: Option<&[Uuid]>,
    input: &NewPrices,
) -> Result<Vec<Product>, Error> {
    let mut chains = Vec::new();
    if let Some(chain) = chain {
        products.retain(|product| chain.contains(&product.org_id));
        // Hàng nháp của nút trên mà người gọi không đọc được: như không có, không thì câu trả lời nói ra giá của nó.
        let own = input.org_id.or(chain.first().copied()).unwrap_or_default();
        let rows = products.iter().map(|one| (one.org_id, one.first_active_at.is_some()));
        let unread = scope::unread_drafts(transaction, principal, own, rows).await?;
        products.retain(|one| one.first_active_at.is_some() || !unread.contains(&one.org_id));
        chains.push(chain.to_vec());
    } else {
        let units: BTreeSet<Uuid> = products.iter().map(|product| product.org_id).collect();
        for org in units {
            // Lỗi 404 chỉ là dấu "không thấy sản phẩm ở nút này", không trả ra ngoài.
            let hidden = || plan_not_found(org);
            let allowed =
                scope::write(principal, transaction, &CATALOG_PRICES_WRITE, org, hidden).await;
            match allowed {
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    products.retain(|product| product.org_id != org);
                    continue;
                }
                allowed => allowed?,
            }
            if input.price_list_id.is_some() {
                chains.push(scope::chain(transaction, tenant, org).await?);
            }
        }
    }
    if let Some(id) = input.price_list_id {
        // Khoá chia sẻ: bảng giá không bị xoá giữa chừng.
        let find = transaction.find::<PriceList>().filter(PriceList::ID.eq(id)).for_share();
        let found = find.one().await?;
        let here = found.is_some_and(|list| chains.iter().all(|one| one.contains(&list.org_id)));
        if !here {
            return Err(Error::validation(vec![FieldError::new(
                "price_list_id",
                "not_found",
                "no price list with this id can be used here",
            )]));
        }
    }
    Ok(products)
}

/// Giá phải ghi cho từng dòng gửi lên; dòng nào sai thì báo hết một lần.
fn targets<'a>(
    input: &NewPrices,
    variants: &HashMap<Uuid, Uuid>,
    products: &'a HashMap<Uuid, Product>,
    offers: &HashMap<Uuid, Vec<Offer>>,
    currency: Currency,
    now: Timestamp,
) -> Result<Vec<Target<'a>>, Error> {
    let (mut problems, mut moved, mut targets) = (Vec::new(), Vec::new(), Vec::new());
    let mode = input.round_mode.unwrap_or(RoundingMode::HalfUp);
    let rounding =
        Rounding::to_step(mode, input.round_to_minor.unwrap_or(1)).map_err(unexpected)?;
    for (at, item) in input.items.iter().enumerate() {
        let variant_id = item.variant_id;
        let product = variants.get(&variant_id).and_then(|id| products.get(id));
        let Some(product) = product else {
            let field = format!("items[{at}].variant_id");
            problems.push(FieldError::new(
                field,
                "not_found",
                "no variant with this id is sold here",
            ));
            continue;
        };
        let org_id = input.org_id.unwrap_or(product.org_id);
        let here = offers.get(&variant_id).map(Vec::as_slice).unwrap_or_default();
        let current = regular(here, input.price_list_id, now);
        let before_minor = current.map(|offer| offer.amount_minor);
        let first_price = org_id == product.org_id
            && input.price_list_id.is_none()
            && input.starts_at.is_none()
            && input.ends_at.is_none()
            && item.amount_minor.is_some();
        if current.is_none() && !first_price {
            problems.push(
                FieldError::new(
                    format!("items[{at}].variant_id"),
                    "no_list_price",
                    "has no list price in {currency} a buyer can pay: set it first",
                )
                .with_param("currency", currency.code()),
            );
            continue;
        }
        if item.expected_minor.is_some_and(|expected| Some(expected) != before_minor) {
            moved.push(
                FieldError::new(
                    format!("items[{at}].expected_minor"),
                    "changed",
                    "the price is now {amount_minor}",
                )
                .with_param("amount_minor", before_minor.unwrap_or_default()),
            );
        }
        let before = Money::new(before_minor.unwrap_or_default(), currency);
        let percent = item.change_percent.as_deref().and_then(Percent::parse);
        // Tràn số thì cũng là quá trần.
        let (field, amount) = match (item.amount_minor, percent) {
            (Some(amount), _) => ("amount_minor", Ok(Money::new(amount, currency))),
            (None, Some(percent)) => ("change_percent", percent.of(before, rounding)),
            (None, None) => {
                let change = Money::new(item.change_minor.unwrap_or_default(), currency);
                ("change_minor", before.plus(change))
            }
        };
        let amount = amount.ok().map(Money::minor);
        let Some(amount_minor) = amount.filter(|amount| (0..=AMOUNT_MAX).contains(amount)) else {
            problems.push(out_of_range(format!("items[{at}].{field}")));
            continue;
        };
        // Bước lớn hơn giá thì làm tròn thành cho không. Muốn giá 0 thì gửi `amount_minor` 0 hay giảm 100%.
        let free = percent.is_some_and(|percent| percent.0 == Percent::LEAST);
        if percent.is_some() && amount_minor == 0 && !before.is_zero() && !free {
            problems.push(FieldError::new(
                format!("items[{at}].change_percent"),
                "rounds_to_zero",
                "the price would round to 0: use a smaller `round_to_minor`, or send `amount_minor`",
            ));
            continue;
        }
        let included = |offer: Option<&Offer>| offer.map(|offer| offer.tax_included);
        let tax_included = input.tax_included.or(included(current)).unwrap_or(true);
        // Cộng tiền, phần trăm vào giá chưa thuế mà ghi thành gồm thuế là đổi giá sai.
        let changed_from = item.amount_minor.is_none().then(|| included(current)).flatten();
        // Giá của bảng khác cách gồm thuế với giá mọi người thì phải biết thuế của hàng mới so được; không thì nó không bao giờ áp dụng.
        let everyone = included(for_everyone(here, When::At(now), true));
        let compared_with = input.price_list_id.and(everyone);
        let taxed = Tax::on(currency, product.tax_category.as_deref(), now).is_some();
        if compared_with.is_some_and(|one| one != tax_included) && !taxed && has_tax_table(currency)
        {
            problems.push(FieldError::new(
                format!("items[{at}].variant_id"),
                "no_tax_rate",
                "its product needs a tax category with a rate (`tax_category`) to have a price without tax",
            ));
            continue;
        }
        let compared_with = compared_with.filter(|_| !taxed);
        if [changed_from, compared_with].into_iter().flatten().any(|one| one != tax_included) {
            problems.push(FieldError::new(
                format!("items[{at}].variant_id"),
                "tax_mismatch",
                "its price here does not agree with `tax_included`: leave it out, or send the amount",
            ));
            continue;
        }
        targets.push(Target {
            at,
            product,
            variant_id,
            org_id,
            before_minor,
            amount_minor,
            tax_included,
        });
    }
    fail_if(problems)?;
    if moved.is_empty() {
        return Ok(targets);
    }
    let error = Error::conflict(
        "catalog.price_moved",
        "Some prices changed since you read them; `errors` lists the prices now. Nothing was changed.",
    );
    Err(moved.into_iter().fold(error, Error::with_field))
}

/// Chỗ đặt giá còn trống: không đợt tạm thời nào chồng giờ, không giá lâu dài nào bắt đầu đúng lúc đó, chưa quá nhiều giá đang chờ.
async fn ensure_free(
    transaction: &TenantTx,
    planned: &[Target<'_>],
    input: &NewPrices,
    currency: Currency,
    (now, start, end): (Timestamp, Timestamp, Option<Timestamp>),
) -> Result<(), Error> {
    let units: BTreeSet<Uuid> = planned.iter().map(|target| target.org_id).collect();
    let find = transaction
        .find::<PricePlan>()
        .filter(PricePlan::VARIANT_ID.is_in(planned.iter().map(|target| target.variant_id)))
        .filter(PricePlan::CURRENCY.eq(currency.code().to_owned()))
        .filter(PricePlan::ORG_ID.is_in(units))
        .filter(PricePlan::STATE.is_in([WAITING.to_owned(), RUNNING.to_owned()]))
        .filter(not_over(now))
        .filter(match input.price_list_id {
            Some(id) => PricePlan::PRICE_LIST_ID.eq(Some(id)),
            None => PricePlan::PRICE_LIST_ID.is_null(),
        });
    let mut open: HashMap<(Uuid, Uuid), Vec<PricePlan>> = HashMap::new();
    for plan in find.all().await? {
        open.entry((plan.variant_id, plan.org_id)).or_default().push(plan);
    }
    let (mut overlaps, mut full) = (Vec::new(), Vec::new());
    for target in planned {
        let Some(open) = open.get(&(target.variant_id, target.org_id)) else { continue };
        let taken = open.iter().find(|plan| match end {
            Some(end) => {
                plan.temporary && plan.starts_at < end && plan.ends_at.is_none_or(|at| at > start)
            }
            None => !plan.temporary && plan.state == WAITING && plan.starts_at == start,
        });
        let field = format!("items[{}].variant_id", target.at);
        if let Some(plan) = taken {
            overlaps.push(
                FieldError::new(
                    field,
                    "overlap",
                    "the price plan {plan_id} covers part of this time",
                )
                .with_param("plan_id", plan.id),
            );
        } else if open.len() >= OPEN_MAX {
            full.push(
                FieldError::new(field, "too_many", "has {open_max} price plans here already")
                    .with_param("open_max", OPEN_MAX),
            );
        }
    }
    if !overlaps.is_empty() {
        let error = Error::conflict(
            "catalog.price_plan_overlap",
            "Another price is planned for the same time and place; `errors` lists them. Stop it first.",
        );
        return Err(overlaps.into_iter().fold(error, Error::with_field));
    }
    if !full.is_empty() {
        let error = Error::conflict(
            "catalog.price_plans_full",
            "Too many prices are planned for the same variant and place; `errors` lists them.",
        );
        return Err(full.into_iter().fold(error, Error::with_field));
    }
    Ok(())
}

/// Các giá `ids`; thiếu một là lỗi 404.
async fn plans_by_id(transaction: &TenantTx, ids: &[Uuid]) -> Result<Vec<PricePlan>, Error> {
    let find = transaction.find::<PricePlan>().filter(PricePlan::ID.is_in(ids.to_vec()));
    let plans = find.all().await?;
    match ids.iter().find(|id| !plans.iter().any(|plan| plan.id == **id)) {
        Some(missing) => Err(plan_not_found(*missing)),
        None => Ok(plans),
    }
}

/// Tiền tệ này có bảng thuế (`taxes.rs`), nên thiếu mức thuế là do nhãn của hàng.
fn has_tax_table(currency: Currency) -> bool {
    !prices::untaxed_allowed(currency)
}

fn plan_not_found(id: Uuid) -> Error {
    Error::not_found("catalog.price_plan_not_found", "There is no price plan `{id}`.")
        .with_param("id", id)
}

fn plan_over(id: Uuid) -> Error {
    Error::conflict(
        "catalog.price_plan_over",
        "The price plan `{id}` cannot be stopped: it has ended, was cancelled, or has become the list price (then set the \
         list price instead).",
    )
    .with_param("id", id)
}
