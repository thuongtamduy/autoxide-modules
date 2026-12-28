//! Đơn mua hàng: đặt gì của ai cho kho nào, và nhận hàng về, một hay nhiều lần. Nhận là ghi một phiếu nhập (`Movement`, lý do `purchase`) cùng giá vốn của nó.
//!
//! Thứ tự khoá như mọi lệnh: đơn mua → kho → cây tổ chức → dòng tồn.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Col, Queries as _, TenantKey, TenantLatest, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use modules_common::scope;
use modules_money::{ExchangeRate, Money, Ratio, RoundingMode};
use uuid::Uuid;

use crate::book::{Book, Cost, Delta, Missing, Paper, Slot, Who};
use crate::entity::{Movement, Purchase, PurchaseLine, Supplier, Warehouse, kind, purchase_status};
use crate::errors::{by_a_person, purchase_not_found, refuse, text};
use crate::events::{PurchaseChanged, PurchaseSnapshot};
use crate::goods::Goods;
use crate::movements::{
    LotFields, LotInput, MovementInput, NOTE_MAX, REFERENCE_MAX, check_currency, check_line_count,
    check_lot, check_quantity, incoming, movement, reason,
};
use crate::permissions::{INVENTORY_PURCHASE, INVENTORY_READ, INVENTORY_WRITE};
use crate::requests::{Once, PURCHASE};
use crate::serials::{arrive, check_codes, lock_codes};
use crate::service::{InventoryService, UNIT, house_for, next_version, share_houses, unchanged};
use crate::suppliers::usable_supplier;
use crate::worth::{LINE_COST_MAX, Worth, check_line_cost, within_line, wrong};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PurchaseLineInput {
    pub variant_id: Uuid,
    pub quantity: i64,
    /// Đơn giá theo tiền của đơn, đơn vị nhỏ nhất.
    pub unit_cost_minor: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PurchaseInput {
    pub supplier_id: Option<Uuid>,
    /// `None`: tiền của cửa hàng.
    pub currency: Option<Currency>,
    pub reference: Option<String>,
    pub note: Option<String>,
    pub expected_on: Option<Date>,
    pub lines: Vec<PurchaseLineInput>,
}

/// Hàng về của một dòng đơn, trong một lô. Một dòng đơn về nhiều lô thì nêu nhiều lần.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArrivedLine {
    pub line_id: Uuid,
    pub quantity: i64,
    pub lot: Option<LotInput>,
    pub cost: Option<ArrivedCost>,
    pub serials: Vec<String>,
}

/// Tiền hàng ghi trên hoá đơn, theo tiền của đơn mua.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArrivedCost {
    Each(i64),
    /// Cả dòng: 3 cái 100.000 đồng thì đơn giá không tròn, tổng thì đúng.
    Total(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Arrival {
    pub reference: Option<String>,
    pub note: Option<String>,
    /// Một đơn vị tiền của đơn mua đổi ra bao nhiêu tiền của cửa hàng.
    pub exchange_rate: Option<Ratio>,
    /// Chi phí mua về (chở, bốc xếp, thuế nhập khẩu) theo tiền của cửa hàng, chia vào các dòng theo giá trị.
    pub extra_cost_minor: Option<i64>,
    /// Nhận cả khi nhiều hơn số đặt.
    pub accept_more: bool,
    pub lines: Vec<ArrivedLine>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PurchaseFilter {
    pub org_id: Option<Uuid>,
    pub warehouse_id: Option<Uuid>,
    pub supplier_id: Option<Uuid>,
    pub status: Option<String>,
    pub reference: Option<String>,
    /// Hẹn về trước ngày này mà còn chờ.
    pub expected_before: Option<Date>,
}

fn check(input: PurchaseInput) -> Result<PurchaseInput, Error> {
    let mut problems = Vec::new();
    let reference = text("reference", input.reference, REFERENCE_MAX, &mut problems);
    let note = text("note", input.note, NOTE_MAX, &mut problems);
    check_line_count(input.lines.len(), &mut problems);
    let mut seen = HashSet::new();
    for (at, line) in input.lines.iter().enumerate() {
        check_quantity(format!("lines.{at}.quantity"), line.quantity, &mut problems);
        if let Some(minor) = line.unit_cost_minor {
            let field = format!("lines.{at}.unit_cost_minor");
            check_line_cost(&field, minor, line.quantity, &mut problems);
        }
        if !seen.insert(line.variant_id) {
            let field = format!("lines.{at}.variant_id");
            problems.push(FieldError::new(field, "repeated", "must be named once"));
        }
    }
    refuse(problems)?;
    Ok(PurchaseInput { reference, note, ..input })
}

fn check_arrival(input: Arrival) -> Result<Arrival, Error> {
    let mut problems = Vec::new();
    let reference = text("reference", input.reference, REFERENCE_MAX, &mut problems);
    let note = text("note", input.note, NOTE_MAX, &mut problems);
    check_line_count(input.lines.len(), &mut problems);
    check_line_cost("extra_cost_minor", input.extra_cost_minor.unwrap_or(0), 1, &mut problems);
    let mut lines = Vec::new();
    for (at, line) in input.lines.into_iter().enumerate() {
        let field = format!("lines.{at}");
        check_quantity(format!("{field}.quantity"), line.quantity, &mut problems);
        let lot = check_lot(&format!("{field}.lot"), line.lot, &mut problems);
        let cost = match line.cost {
            Some(ArrivedCost::Each(minor)) => Some(("unit_cost_minor", minor, line.quantity)),
            Some(ArrivedCost::Total(minor)) => Some(("total_cost_minor", minor, 1)),
            None => None,
        };
        if let Some((name, minor, times)) = cost {
            check_line_cost(&format!("{field}.{name}"), minor, times, &mut problems);
        }
        let serials = format!("{field}.serials");
        let serials = check_codes(&serials, &line.serials, line.quantity, &mut problems);
        lines.push(ArrivedLine { lot, serials, ..line });
    }
    refuse(problems)?;
    Ok(Arrival { reference, note, lines, ..input })
}

fn currency_of(code: &str) -> Result<Currency, Error> {
    Currency::parse(code).map_err(|_| Error::internal("a purchase in an unknown currency"))
}

fn is_over(row: &Purchase) -> Error {
    Error::conflict("inventory.purchase_closed", "The purchase is over: it is `{status}`.")
        .with_param("status", &row.status)
}

/// Dòng của các đơn `ids`, theo thứ tự người ta viết.
pub(crate) async fn purchase_lines(
    read: &TenantLatest<'_>,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<BTreeMap<Uuid, Vec<PurchaseLine>>, Error> {
    let find = read.find::<PurchaseLine>().filter(PurchaseLine::PURCHASE_ID.is_in(ids));
    let find = find.order_asc(PurchaseLine::PURCHASE_ID).order_asc(PurchaseLine::POSITION);
    let mut lines: BTreeMap<Uuid, Vec<PurchaseLine>> = BTreeMap::new();
    for line in find.all().await? {
        lines.entry(line.purchase_id).or_default().push(line);
    }
    Ok(lines)
}

/// Giá vốn của từng dòng hàng về, bằng tiền của cửa hàng, đã gồm phần chi phí mua về. Giá đã thoả thuận ở đơn thì người nhận hàng có thể không được xem: nó
/// làm số tiền vượt trần thì dòng đó chưa biết giá, và lỗi chỉ nói về con số chính họ gửi.
fn costs(
    row: &Purchase,
    known: &[PurchaseLine],
    input: &Arrival,
    own: Currency,
) -> Result<Vec<Option<Money>>, Error> {
    let one = |problem: FieldError| Error::validation(vec![problem]);
    let currency = currency_of(&row.currency)?;
    let agreed = |line: &ArrivedLine| {
        let known = known.iter().find(|known| known.id == line.line_id);
        known.and_then(|known| known.unit_cost_minor).map(ArrivedCost::Each)
    };
    let given: Vec<Option<ArrivedCost>> =
        input.lines.iter().map(|line| line.cost.or_else(|| agreed(line))).collect();
    let rate =
        match input.exchange_rate {
            Some(_) if currency == own => {
                return Err(one(FieldError::new(
                    "exchange_rate",
                    "not_allowed",
                    "must be left out: the purchase is in the currency of the shop",
                )));
            }
            None if currency != own && given.iter().any(Option::is_some) => {
                return Err(one(FieldError::new(
                    "exchange_rate",
                    "required",
                    "must say what one unit of the purchase currency is worth",
                )));
            }
            Some(rate) => Some(ExchangeRate::new(currency, own, rate).map_err(|_| {
                one(FieldError::new("exchange_rate", "range", "must be more than 0"))
            })?),
            None => None,
        };
    let extra = Money::new(input.extra_cost_minor.unwrap_or(0), own);
    if !extra.is_zero() && given.iter().any(Option::is_none) {
        return Err(one(FieldError::new(
            "extra_cost_minor",
            "needs_costs",
            "can only be shared out when every line has a cost",
        )));
    }
    let mut costs = Vec::new();
    for (line, given) in input.lines.iter().zip(&given) {
        let cost = given.and_then(|cost| {
            let cost = match cost {
                ArrivedCost::Each(minor) => Money::new(minor, currency).times(line.quantity),
                ArrivedCost::Total(minor) => Ok(Money::new(minor, currency)),
            };
            within_line(cost.and_then(|cost| match rate {
                Some(rate) => rate.convert(cost, RoundingMode::HalfUp),
                None => Ok(cost),
            }))
        });
        if cost.is_none() && line.cost.is_some() {
            return Err(one(FieldError::new(
                "exchange_rate",
                "range",
                "must make every line cost at most {max}",
            )
            .with_param("max", LINE_COST_MAX)));
        }
        costs.push(cost);
    }
    if extra.is_zero() {
        return Ok(costs);
    }
    // Một dòng vượt trần thì không biết chia chi phí ra sao: cả lần nhận chờ người khai giá.
    let Some(priced) = costs.iter().copied().collect::<Option<Vec<Money>>>() else {
        return Ok(vec![None; costs.len()]);
    };
    // Chia theo giá trị; hàng cho không hết thì theo số lượng.
    let mut weights: Vec<i64> = priced.iter().map(|cost| cost.minor()).collect();
    if weights.iter().all(|weight| *weight == 0) {
        weights = input.lines.iter().map(|line| line.quantity).collect();
    }
    let shares = extra.allocate(&weights).map_err(wrong)?;
    let full = priced.into_iter().zip(shares);
    full.map(|(cost, share)| cost.plus(share).map(Some).map_err(wrong)).collect()
}

impl InventoryService {
    pub(crate) async fn list_purchases(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &PurchaseFilter,
        page: &PageRequest,
    ) -> Result<Page<Purchase>, Error> {
        let no_owner: Option<Col<Purchase, Uuid>> = None;
        let allowed = principal.scope(&INVENTORY_READ, Purchase::ORG_ID, no_owner)?;
        let read = tenant.db().read();
        let mut find = read.find::<Purchase>().filter(allowed);
        if let Some(id) = filter.org_id {
            find = find.filter(Purchase::ORG_ID.eq(id));
        }
        if let Some(id) = filter.warehouse_id {
            find = find.filter(Purchase::WAREHOUSE_ID.eq(id));
        }
        if let Some(id) = filter.supplier_id {
            find = find.filter(Purchase::SUPPLIER_ID.eq(Some(id)));
        }
        if let Some(status) = &filter.status {
            find = find.filter(Purchase::STATUS.eq(status.clone()));
        }
        if let Some(reference) = &filter.reference {
            find = find.filter(Purchase::REFERENCE.eq(Some(reference.clone())));
        }
        if let Some(day) = filter.expected_before {
            let late = Purchase::EXPECTED_ON.lt(Some(day));
            find = find.filter(late).filter(Purchase::STATUS.eq(purchase_status::OPEN.to_owned()));
        }
        find.page(Purchase::ID, page).await
    }

    pub(crate) async fn get_purchase(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Purchase, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Purchase>().filter(Purchase::ID.eq(id));
        let row = find.one().await?.ok_or_else(|| purchase_not_found(id))?;
        let hidden = || purchase_not_found(id);
        scope::read(principal, &read, &INVENTORY_READ, row.org_id, hidden).await?;
        Ok(row)
    }

    pub(crate) async fn create_purchase(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        warehouse_id: Uuid,
        key: Option<String>,
        input: PurchaseInput,
    ) -> Result<Purchase, Error> {
        let input = check(input)?;
        let once = &Once::new(PURCHASE, key.as_deref(), &input)?;
        let currency = match input.currency {
            Some(currency) => currency,
            None => self.catalog.currency(tenant).await?,
        };
        let org = self.unit_of_house(tenant, principal, &INVENTORY_PURCHASE, warehouse_id).await?;
        let read = tenant.db().read_latest();
        if let Some(id) = once.done(&read, warehouse_id).await? {
            let find = read.find::<Purchase>().filter(Purchase::ID.eq(id));
            return find.one().await?.ok_or_else(|| purchase_not_found(id));
        }
        let goods = self.goods(tenant, input.lines.iter().map(|line| line.variant_id)).await?;
        goods.ensure_seen_at(self.catalog.as_ref(), tenant, principal, org).await?;
        let (input, who) = (&input, &Who::of(principal));
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let permission = &INVENTORY_PURCHASE;
            let house = house_for(&transaction, principal, permission, warehouse_id).await?;
            let now = Timestamp::now();
            let row = Purchase {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: house.org_id,
                warehouse_id: house.id,
                supplier_id: input.supplier_id,
                status: purchase_status::OPEN.to_owned(),
                currency: currency.code().to_owned(),
                reference: input.reference.clone(),
                note: input.note.clone(),
                expected_on: input.expected_on,
                told: false,
                created_by: who.user_id,
                created_by_kind: who.kind.clone(),
                created_at: now,
                closed_at: None,
                closed_by: None,
                updated_at: now,
            };
            if let Some(id) = once.claim(&transaction, &house, row.id).await? {
                let find = transaction.find::<Purchase>().filter(Purchase::ID.eq(id));
                return find.one().await?.ok_or_else(|| purchase_not_found(id));
            }
            if let Some(id) = input.supplier_id {
                usable_supplier(&transaction, tenant, house.org_id, id).await?;
            }
            transaction.insert(row.clone()).exec().await?;
            let lines = input.lines.iter().zip(0..);
            let lines = lines.map(|(line, at)| new_line(&row, line, at));
            transaction.insert_many(lines).exec().await?;
            let change = Change::created(PurchaseSnapshot::of(&row));
            self.purchase_event(&transaction, tenant, who, &row, change).await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Thay nội dung đơn còn mở. Dòng đã có hàng về thì phải còn, và không ít hơn số đã về; đơn đã có hàng về thì không đổi thứ tiền.
    pub(crate) async fn update_purchase(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: PurchaseInput,
        expected: Option<Timestamp>,
    ) -> Result<Purchase, Error> {
        let input = check(input)?;
        let seen = self.purchase_to_change(tenant, principal, id).await?;
        // Dòng đã có mà không đặt thêm thì không xét lại: không thì một món nay không thấy được nữa giữ chân cả đơn.
        let read = tenant.db().read_latest();
        let known = purchase_lines(&read, [id]).await?.remove(&id).unwrap_or_default();
        let as_before = |line: &&PurchaseLineInput| {
            let known = known.iter().find(|known| known.variant_id == line.variant_id);
            known.is_some_and(|known| line.quantity <= known.quantity)
        };
        let asked_for = input.lines.iter().filter(|line| !as_before(line));
        let goods = self.goods(tenant, asked_for.map(|line| line.variant_id)).await?;
        goods.ensure_seen_at(self.catalog.as_ref(), tenant, principal, seen.org_id).await?;
        // Người không xem được giá đọc đơn thấy giá trống: gửi lại chỗ trống đó không phải là muốn xoá giá.
        let sees = !self.units_with_costs(tenant, principal, [seen.org_id]).await?.is_empty();
        let (input, who) = (&input, &Who::of(principal));
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let (before, lines) =
                self.open_purchase(&transaction, principal, id, Doing::Change).await?;
            unchanged(expected, before.updated_at)?;
            if input.supplier_id != before.supplier_id
                && let Some(id) = input.supplier_id
            {
                usable_supplier(&transaction, tenant, before.org_id, id).await?;
            }
            let currency = input.currency.map(|currency| currency.code().to_owned());
            let after = Purchase {
                supplier_id: input.supplier_id,
                currency: currency.unwrap_or_else(|| before.currency.clone()),
                reference: input.reference.clone(),
                note: input.note.clone(),
                expected_on: input.expected_on,
                // Hẹn lại ngày thì trễ hẹn lần nữa sẽ báo lần nữa.
                told: before.told && input.expected_on == before.expected_on,
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            let started = lines.iter().any(|line| line.received > 0);
            if started && after.currency != before.currency {
                return Err(Error::conflict(
                    "inventory.purchase_started",
                    "Goods of this purchase already arrived, so its currency cannot change.",
                ));
            }
            let hidden = !sees && lines.iter().any(|line| line.unit_cost_minor.is_some());
            if hidden && after.currency != before.currency {
                // Con số giữ nguyên mà đổi thứ tiền là đơn giá khác hẳn, và người này không thấy để sửa.
                return Err(Error::validation(vec![FieldError::new(
                    "currency",
                    "hidden_costs",
                    "cannot change: the lines have prices you may not see",
                )]));
            }
            let find = PurchaseLine::PURCHASE_ID.eq(id);
            for known in &lines {
                let kept = input.lines.iter().find(|line| line.variant_id == known.variant_id);
                // Về thừa rồi mà để nguyên số đặt thì được: chỉ không được hạ xuống dưới số đã về.
                if kept.map_or(0, |line| line.quantity) < known.received.min(known.quantity) {
                    return Err(Error::conflict(
                        "inventory.purchase_line_received",
                        "{received} of the variant `{variant_id}` already arrived, so the purchase cannot have fewer.",
                    )
                    .with_param("received", known.received)
                    .with_param("variant_id", known.variant_id));
                }
            }
            transaction.delete::<PurchaseLine>().filter(find).exec().await?;
            let new = input.lines.iter().zip(0..).map(|(line, at)| {
                let known = lines.iter().find(|known| known.variant_id == line.variant_id);
                let new = new_line(&after, line, at);
                match known {
                    // Giữ ID: người đang nhận hàng cầm ID của dòng.
                    Some(known) => PurchaseLine {
                        id: known.id,
                        received: known.received,
                        open: line.quantity > known.received,
                        unit_cost_minor: new
                            .unit_cost_minor
                            .or(known.unit_cost_minor.filter(|_| !sees)),
                        ..new
                    },
                    None => new,
                }
            });
            let new: Vec<PurchaseLine> = new.collect();
            let done = new.iter().all(|line| !line.open);
            transaction.insert_many(new).exec().await?;
            let status = if done { purchase_status::RECEIVED } else { purchase_status::OPEN };
            let after = self.save_purchase(&transaction, tenant, who, &before, after, status);
            let after = after.await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Thôi chờ phần còn lại: chưa về gì thì là huỷ.
    pub(crate) async fn close_purchase(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Purchase, Error> {
        let who = &Who::of(principal);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let (before, lines) =
                self.open_purchase(&transaction, principal, id, Doing::Change).await?;
            unchanged(expected, before.updated_at)?;
            let update = transaction.update::<PurchaseLine>().set(PurchaseLine::OPEN, false);
            update.filter(PurchaseLine::PURCHASE_ID.eq(id)).exec().await?;
            let started = lines.iter().any(|line| line.received > 0);
            let status = if started { purchase_status::CLOSED } else { purchase_status::CANCELLED };
            let after = Purchase { updated_at: next_version(before.updated_at), ..before.clone() };
            let after = self.save_purchase(&transaction, tenant, who, &before, after, status);
            let after = after.await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Hàng về: ghi phiếu nhập và giá vốn. `seen`: phiên bản đã đọc, bắt buộc nêu đúng, nên lệnh gọi lại không nhập hai lần.
    pub(crate) async fn receive_purchase(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: Arrival,
        seen: Timestamp,
    ) -> Result<(Purchase, Movement), Error> {
        let input = check_arrival(input)?;
        // Giá đã thoả thuận nằm ở đơn mua. Nhận quá số đặt hay nêu tiền khác lúc nhận là đổi giá vốn của cả lô: phải là người, như `POST /costs`.
        let own_prices = input.lines.iter().any(|line| line.cost.is_some());
        let money = own_prices || input.extra_cost_minor.is_some() || input.exchange_rate.is_some();
        if money || input.accept_more {
            by_a_person(principal)?;
        }
        let currency = self.catalog.currency(tenant).await?;
        // Dòng của đơn không đổi hàng của nó, và đơn đổi thì phiên bản đổi: đọc trước transaction để hỏi `catalog` là đủ.
        let row = self.purchase_to_receive(tenant, principal, id).await?;
        let read = tenant.db().read_latest();
        let known = purchase_lines(&read, [id]).await?.remove(&id).unwrap_or_default();
        // Chỉ món vừa về: món khác của đơn mà kho không thấy được (còn nháp, hay nút đã dời) thì đợi riêng nó.
        let come = known.iter().filter(|line| input.lines.iter().any(|one| one.line_id == line.id));
        let goods = self.goods(tenant, come.map(|line| line.variant_id)).await?;
        goods.ensure_seen_at(self.catalog.as_ref(), tenant, principal, row.org_id).await?;
        let (input, goods, who) = (&input, &goods, &Who::of(principal));
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let (before, lines) =
                self.open_purchase(&transaction, principal, id, Doing::Receive).await?;
            unchanged(Some(seen), before.updated_at)?;
            let lines = arrived(lines, input)?;
            let houses = share_houses(&transaction, [before.warehouse_id]).await?;
            let house = houses.first().ok_or_else(|| purchase_not_found(id))?;
            let movement = self
                .put_in(&transaction, tenant, who, goods, house, &before, &lines, input, currency)
                .await?;
            for line in &lines {
                let update = transaction
                    .update::<PurchaseLine>()
                    .set(PurchaseLine::RECEIVED, line.received)
                    .set(PurchaseLine::OPEN, line.open);
                update.filter(PurchaseLine::ID.eq(line.id)).exec().await?;
            }
            let done = lines.iter().all(|line| !line.open);
            let status = if done { purchase_status::RECEIVED } else { purchase_status::OPEN };
            let after = Purchase { updated_at: next_version(before.updated_at), ..before.clone() };
            let after = self.save_purchase(&transaction, tenant, who, &before, after, status);
            let after = after.await?;
            transaction.commit().await?;
            Ok((after, movement))
        };
        tenant.db().write_with_retry(work).await
    }

    /// Ghi phiếu nhập của một lần hàng về.
    #[expect(clippy::too_many_arguments)]
    async fn put_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        goods: &Goods,
        house: &Warehouse,
        row: &Purchase,
        lines: &[PurchaseLine],
        input: &Arrival,
        currency: Currency,
    ) -> Result<Movement, Error> {
        let costs = costs(row, lines, input, currency)?;
        let reference = input.reference.clone().or_else(|| row.reference.clone());
        let made = MovementInput {
            note: input.note.clone(),
            ..MovementInput::made(house.id, kind::RECEIPT, reason::PURCHASE, reference)
        };
        let movement = Movement {
            purchase_id: Some(row.id),
            ..movement(tenant, who, house, kind::RECEIPT, &made)
        };
        let paper = Paper {
            kind: kind::RECEIPT,
            reason: made.reason,
            reference: made.reference,
            source_id: movement.id,
        };
        let variant = |line: &ArrivedLine| {
            let known = lines.iter().find(|known| known.id == line.line_id);
            known.map(|known| known.variant_id)
        };
        let variants: BTreeSet<Uuid> = input.lines.iter().filter_map(variant).collect();
        let houses = std::slice::from_ref(house);
        let missing = Missing::Create;
        let mut book =
            Book::open(transaction, tenant, &self.outbox, who, houses, &variants, missing).await?;
        let named = input.lines.iter().filter(|line| !line.serials.is_empty());
        lock_codes(transaction, named.filter_map(variant)).await?;
        for (at, (line, cost)) in input.lines.iter().zip(costs).enumerate() {
            let variant_id = variant(line).ok_or_else(|| Error::internal("an unknown line"))?;
            let slot = Slot { variant_id, warehouse_id: house.id };
            let (lot_field, day) =
                (format!("lines.{at}.lot"), format!("lines.{at}.lot.expires_on"));
            let fields = LotFields { lot: &lot_field, expires_on: &day };
            let lot = line.lot.as_ref();
            if let Some(cost) = cost {
                let field = format!("lines.{at}.unit_cost_minor");
                check_currency(&book, slot, lot, cost, currency, &field)?;
            }
            let lot_id = incoming(&mut book, slot, &goods.stocked(variant_id)?, lot, fields)?;
            let cost = match cost {
                Some(cost) => Cost::Of(Worth::new(line.quantity, cost)?),
                None => Cost::Unknown,
            };
            book.apply(slot, lot_id, Delta::on_hand(line.quantity), &paper, cost)?;
            let (codes, source) = (&line.serials, Some(movement.id));
            arrive(transaction, tenant, &mut book, slot, lot_id, codes, source).await?;
        }
        let count = input.lines.len();
        self.record_movement(transaction, tenant, who, movement.clone(), count).await?;
        book.close().await?;
        Ok(movement)
    }

    /// Kiểm sớm quyền sửa đơn, trước khi hỏi `catalog`.
    async fn purchase_to_change(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Purchase, Error> {
        self.purchase_for(tenant, principal, id, Doing::Change).await
    }

    async fn purchase_to_receive(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Purchase, Error> {
        self.purchase_for(tenant, principal, id, Doing::Receive).await
    }

    async fn purchase_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        doing: Doing,
    ) -> Result<Purchase, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Purchase>().filter(Purchase::ID.eq(id));
        let row = find.one().await?.ok_or_else(|| purchase_not_found(id))?;
        let hidden = || purchase_not_found(id);
        UNIT.require_at(principal, &read, doing.permission(), row.org_id, hidden).await?;
        Ok(row)
    }

    /// Đơn còn mở, đã khoá, kèm dòng của nó.
    async fn open_purchase(
        &self,
        transaction: &TenantTx,
        principal: &Principal,
        id: Uuid,
        doing: Doing,
    ) -> Result<(Purchase, Vec<PurchaseLine>), Error> {
        let find = transaction.find::<Purchase>().filter(Purchase::ID.eq(id));
        let row = find.for_update().one().await?.ok_or_else(|| purchase_not_found(id))?;
        share_houses(transaction, [row.warehouse_id]).await?;
        let hidden = || purchase_not_found(id);
        let permission = doing.permission();
        UNIT.require_write_at(principal, transaction, permission, row.org_id, hidden).await?;
        if row.status != purchase_status::OPEN {
            return Err(is_over(&row));
        }
        let find = transaction.find::<PurchaseLine>().filter(PurchaseLine::PURCHASE_ID.eq(id));
        Ok((row, find.order_asc(PurchaseLine::POSITION).all().await?))
    }

    async fn save_purchase(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: &Purchase,
        after: Purchase,
        status: &str,
    ) -> Result<Purchase, Error> {
        let closed = status != purchase_status::OPEN;
        let after = Purchase {
            status: status.to_owned(),
            closed_at: closed.then(Timestamp::now),
            closed_by: if closed { who.user_id } else { None },
            ..after
        };
        let update = transaction
            .update::<Purchase>()
            .set(Purchase::SUPPLIER_ID, after.supplier_id)
            .set(Purchase::CURRENCY, after.currency.clone())
            .set(Purchase::REFERENCE, after.reference.clone())
            .set(Purchase::NOTE, after.note.clone())
            .set(Purchase::EXPECTED_ON, after.expected_on)
            .set(Purchase::TOLD, after.told)
            .set(Purchase::STATUS, after.status.clone())
            .set(Purchase::CLOSED_AT, after.closed_at)
            .set(Purchase::CLOSED_BY, after.closed_by)
            .set(Purchase::UPDATED_AT, after.updated_at);
        update.filter(Purchase::ID.eq(after.id)).exec().await?;
        let change = Change::updated(PurchaseSnapshot::of(before), PurchaseSnapshot::of(&after));
        self.purchase_event(transaction, tenant, who, &after, change).await?;
        Ok(after)
    }

    async fn purchase_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        row: &Purchase,
        change: Change<PurchaseSnapshot>,
    ) -> Result<(), Error> {
        let subject = Some(format!("inventory.purchase:{}", row.id));
        self.outbox.record(transaction, tenant, who.actor, subject, &PurchaseChanged(change)).await
    }
}

/// Người làm gì với đơn: mua là một quyền, nhận hàng vào kho là quyền của thủ kho.
#[derive(Debug, Clone, Copy)]
enum Doing {
    Change,
    Receive,
}

impl Doing {
    fn permission(self) -> &'static autoxide_kernel::access::ScopedPermission {
        match self {
            Doing::Change => &INVENTORY_PURCHASE,
            Doing::Receive => &INVENTORY_WRITE,
        }
    }
}

fn new_line(row: &Purchase, line: &PurchaseLineInput, position: i32) -> PurchaseLine {
    PurchaseLine {
        id: Uuid::now_v7(),
        tenant_id: row.tenant_id,
        purchase_id: row.id,
        warehouse_id: row.warehouse_id,
        variant_id: line.variant_id,
        position,
        quantity: line.quantity,
        received: 0,
        unit_cost_minor: line.unit_cost_minor,
        open: true,
    }
}

/// Các dòng của đơn sau khi cộng số vừa về.
fn arrived(lines: Vec<PurchaseLine>, input: &Arrival) -> Result<Vec<PurchaseLine>, Error> {
    let mut lines = lines;
    let mut problems = Vec::new();
    for (at, one) in input.lines.iter().enumerate() {
        match lines.iter_mut().find(|line| line.id == one.line_id) {
            Some(line) => line.received = line.received.saturating_add(one.quantity),
            None => problems.push(FieldError::new(
                format!("lines.{at}.line_id"),
                "not_found",
                "must be a line of this purchase",
            )),
        }
    }
    refuse(problems)?;
    for line in &mut lines {
        let named = input.lines.iter().any(|one| one.line_id == line.id);
        if named && line.received > line.quantity && !input.accept_more {
            return Err(Error::conflict(
                "inventory.over_delivered",
                "{extra} more of the variant `{variant_id}` arrived than were ordered. Send `accept_more: true` to take them in.",
            )
            .with_param("extra", line.received - line.quantity)
            .with_param("variant_id", line.variant_id));
        }
        line.open = line.open && line.received < line.quantity;
    }
    Ok(lines)
}

/// Nhà cung cấp của các đơn, theo ID: mã và tên để hiện cạnh đơn.
pub(crate) async fn suppliers_of(
    read: &TenantLatest<'_>,
    rows: &[Purchase],
) -> Result<BTreeMap<Uuid, Supplier>, Error> {
    let ids = rows.iter().filter_map(|row| row.supplier_id);
    let find = read.find::<Supplier>().filter(Supplier::ID.is_in(ids));
    Ok(find.all().await?.into_iter().map(|row| (row.id, row)).collect())
}
