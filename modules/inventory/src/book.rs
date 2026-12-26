//! Sổ kho: chỗ DUY NHẤT ghi được `inventory_stock`, `inventory_lot`, `inventory_entry`. Luôn ghi cả ba cùng lúc, trong transaction của bên gọi.
//!
//! Cách dùng: [`Book::open`] khoá các dòng tồn (theo thứ tự ID) rồi đọc lô; [`Book::apply`] đổi số trong bộ nhớ và soạn dòng sổ;
//! [`Book::close`] ghi hết, tính mức tồn, phát event. Bỏ `Book` mà không `close` thì không gì được ghi.
//!
//! **Vì sao không bán âm được:** mọi lệnh đổi số của một (kho, biến thể) đều phải giữ khoá dòng tồn của nó trước khi đọc lô, nên hai lệnh cùng
//! lúc đi lần lượt, lệnh sau đọc số của lệnh trước. PostgreSQL khoá dòng (`FOR UPDATE`); SQLite cho mỗi lúc một transaction ghi. Lúc ghi còn so
//! số thứ tự sổ với lúc đọc, và database có `CHECK … >= 0`.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::search::word_key;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, TimeZone, Timestamp};
use modules_common::caller;
use modules_money::Money;
use uuid::Uuid;

use crate::entity::{Entry, Lot, Stock, Warehouse, kind, level};
use crate::errors::{held_for_orders, not_on_hand, too_large};
use crate::events::{StockBack, StockChanged, StockLow, StockOut, StockSnapshot};
use crate::movements::reason;

/// Số lượng lớn nhất của một dòng lệnh, và của cả một dòng tồn: tổng của nhiều dòng tồn vẫn xa `i64::MAX` và dưới 2^53 (JSON).
pub(crate) const QUANTITY_MAX: i64 = 1_000_000_000;
pub(crate) const TOTAL_MAX: i64 = 1_000_000_000_000;

/// Hôm nay theo giờ Việt Nam: ngày của hạn dùng. Một hàm cho mọi chỗ, như `catalog` làm với điều kiện bán.
pub(crate) fn today(at: Timestamp) -> Date {
    TimeZone::fixed(7 * 3600).map_or_else(|| at.date_utc(), |zone| at.date_in(&zone))
}

/// Ai làm: ghi lên dòng sổ, chứng từ và event.
#[derive(Debug, Clone)]
pub(crate) struct Who {
    pub actor: Actor,
    pub user_id: Option<Uuid>,
    pub kind: String,
}

impl Who {
    pub(crate) fn new(actor: Actor) -> Self {
        // `caller::kind`: lệnh của một người đi qua MCP ghi là `agent`, như sổ của các module khác.
        let kind = match actor.user_id {
            Some(_) => caller::kind(&caller::doer(&actor)).as_str(),
            None => "system",
        };
        Who { actor, user_id: actor.user_id, kind: kind.to_owned() }
    }

    pub(crate) fn of(principal: &Principal) -> Self {
        Who::new(Actor::from(principal))
    }

    pub(crate) fn system() -> Self {
        Who::new(Actor::system())
    }
}

/// Phần chung của các dòng sổ ghi cùng lúc.
#[derive(Debug, Clone)]
pub(crate) struct Paper {
    pub kind: &'static str,
    pub reason: String,
    pub reference: Option<String>,
    pub source_id: Uuid,
}

/// Một dòng tồn: biến thể nào ở kho nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Slot {
    pub variant_id: Uuid,
    pub warehouse_id: Uuid,
}

/// Lô mà bên gọi nêu. Mã rỗng: hàng không theo lô.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LotFacts {
    pub code: String,
    pub manufactured_on: Option<Date>,
    pub expires_on: Option<Date>,
}

struct Shelf {
    stock: Stock,
    /// Như lúc đọc: để biết có đổi không, và làm điều kiện lúc ghi.
    before: Stock,
    before_available: i64,
    /// Cho đặt trước: của biến thể, không có thì của kho.
    backorder: bool,
    lots: Vec<Lot>,
    fresh: BTreeSet<Uuid>,
    changed: BTreeSet<Uuid>,
}

impl Shelf {
    /// Có sẵn trong các lô còn hạn, trừ mọi thứ đang giữ. Hàng giữ ở lô đã hết hạn vẫn trừ: đơn đó sẽ phải lấy hàng khác.
    fn available(&self, today: Date) -> i64 {
        available(&self.stock, expired(&self.lots, today))
    }
}

/// Bán được: có sẵn − đã hết hạn − đang giữ.
pub(crate) fn available(stock: &Stock, expired: i64) -> i64 {
    stock.on_hand - expired - stock.reserved
}

pub(crate) fn is_expired(expires_on: Option<Date>, today: Date) -> bool {
    expires_on.is_some_and(|day| day < today)
}

fn expired(lots: &[Lot], today: Date) -> i64 {
    lots.iter().filter(|lot| is_expired(lot.expires_on, today)).map(|lot| lot.on_hand).sum()
}

/// Mức tồn khi còn bán được `available`.
pub(crate) fn level_of(available: i64, threshold: Option<i64>) -> &'static str {
    if available <= 0 {
        level::OUT
    } else if threshold.is_some_and(|threshold| available <= threshold) {
        level::LOW
    } else {
        level::IN_STOCK
    }
}

/// Dòng tồn nào chưa có thì [`Book::open`] lập (số 0); còn lại thì bỏ qua dòng chưa có.
#[derive(Clone, Copy)]
pub(crate) enum Missing<'s> {
    Create,
    /// Chỉ ở kho cho đặt trước: nó bán được cả thứ chưa từng nhập.
    CreateForBackorder,
    CreateOnly(&'s BTreeSet<Slot>),
    Skip,
}

impl Missing<'_> {
    fn creates(self, house: &Warehouse, variant_id: Uuid) -> bool {
        match self {
            Missing::Create => true,
            Missing::CreateForBackorder => house.allow_backorder,
            Missing::CreateOnly(slots) => {
                slots.contains(&Slot { variant_id, warehouse_id: house.id })
            }
            Missing::Skip => false,
        }
    }
}

pub(crate) struct Book<'a> {
    transaction: &'a TenantTx,
    tenant: &'a TenantContext,
    outbox: &'a Outbox,
    who: &'a Who,
    now: Timestamp,
    today: Date,
    shelves: BTreeMap<Slot, Shelf>,
    entries: Vec<Entry>,
}

impl<'a> Book<'a> {
    /// Khoá dòng tồn của mọi biến thể trong `variants` ở mọi kho trong `warehouses`.
    pub(crate) async fn open(
        transaction: &'a TenantTx,
        tenant: &'a TenantContext,
        outbox: &'a Outbox,
        who: &'a Who,
        warehouses: &[Warehouse],
        variants: &BTreeSet<Uuid>,
        missing: Missing<'_>,
    ) -> Result<Self, Error> {
        let now = Timestamp::now();
        let houses: BTreeMap<Uuid, &Warehouse> =
            warehouses.iter().map(|house| (house.id, house)).collect();
        // Lập TRƯỚC khi khoá dòng nào, theo một thứ tự cố định: hai lệnh cùng lập thì lệnh sau chờ lệnh trước, không chờ vòng tròn.
        let mut rows = Vec::new();
        for house in houses.values() {
            let made = variants.iter().filter(|variant| missing.creates(house, **variant));
            rows.extend(made.map(|variant| empty(tenant, house, *variant, now)));
        }
        let target = [Stock::TENANT_ID.key(), Stock::WAREHOUSE_ID.key(), Stock::VARIANT_ID.key()];
        transaction.insert_many(rows).on_conflict_do_nothing(target).exec().await?;
        let find = transaction.find::<Stock>();
        let find = find
            .filter(Stock::WAREHOUSE_ID.is_in(houses.keys().copied()))
            .filter(Stock::VARIANT_ID.is_in(variants.iter().copied()));
        let stocks = find.order_asc(Stock::ID).for_update().all().await?;
        Self::load(transaction, tenant, outbox, who, &houses, stocks, now).await
    }

    /// Như [`open`](Self::open), cho đúng các dòng tồn `ids`.
    pub(crate) async fn open_rows(
        transaction: &'a TenantTx,
        tenant: &'a TenantContext,
        outbox: &'a Outbox,
        who: &'a Who,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Result<Self, Error> {
        let find = transaction.find::<Stock>().filter(Stock::ID.is_in(ids));
        let stocks = find.order_asc(Stock::ID).for_update().all().await?;
        let houses = stocks.iter().map(|stock| stock.warehouse_id);
        let find = transaction.find::<Warehouse>().filter(Warehouse::ID.is_in(houses));
        let houses = find.all().await?;
        let houses = houses.iter().map(|house| (house.id, house)).collect();
        Self::load(transaction, tenant, outbox, who, &houses, stocks, Timestamp::now()).await
    }

    async fn load(
        transaction: &'a TenantTx,
        tenant: &'a TenantContext,
        outbox: &'a Outbox,
        who: &'a Who,
        houses: &BTreeMap<Uuid, &Warehouse>,
        stocks: Vec<Stock>,
        now: Timestamp,
    ) -> Result<Self, Error> {
        // Sau khi đã có khoá: câu đọc mới thấy lô mà lệnh trước vừa ghi.
        let find = transaction.find::<Lot>();
        let find = find.filter(Lot::STOCK_ID.is_in(stocks.iter().map(|stock| stock.id)));
        let mut lots: BTreeMap<Uuid, Vec<Lot>> = BTreeMap::new();
        for lot in find.order_asc(Lot::ID).all().await? {
            lots.entry(lot.stock_id).or_default().push(lot);
        }
        let shelves = stocks.into_iter().map(|stock| {
            let house = houses.get(&stock.warehouse_id);
            let mut shelf = Shelf {
                before_available: 0,
                backorder: stock
                    .allow_backorder
                    .unwrap_or_else(|| house.is_some_and(|house| house.allow_backorder)),
                lots: lots.remove(&stock.id).unwrap_or_default(),
                before: stock.clone(),
                fresh: BTreeSet::new(),
                changed: BTreeSet::new(),
                stock,
            };
            shelf.before_available = shelf.available(today(now));
            let slot =
                Slot { variant_id: shelf.stock.variant_id, warehouse_id: shelf.stock.warehouse_id };
            (slot, shelf)
        });
        Ok(Book {
            shelves: shelves.collect(),
            transaction,
            tenant,
            outbox,
            who,
            now,
            today: today(now),
            entries: Vec::new(),
        })
    }

    /// Số bán được; dòng tồn không có thì 0.
    pub(crate) fn available(&self, slot: Slot) -> i64 {
        self.shelves.get(&slot).map_or(0, |shelf| shelf.available(self.today))
    }

    pub(crate) fn takes_backorders(&self, slot: Slot) -> bool {
        self.shelves.get(&slot).is_some_and(|shelf| shelf.backorder)
    }

    pub(crate) fn stock(&self, slot: Slot) -> Option<&Stock> {
        self.shelves.get(&slot).map(|shelf| &shelf.stock)
    }

    pub(crate) fn lot(&self, slot: Slot, lot_id: Uuid) -> Option<&Lot> {
        self.shelves.get(&slot)?.lots.iter().find(|lot| lot.id == lot_id)
    }

    /// Lô mang mã `code`, nếu đã có. Chỗ của hàng đặt trước không phải là lô.
    pub(crate) fn lot_by_code(&self, slot: Slot, code: &str) -> Option<&Lot> {
        self.shelves.get(&slot)?.lots.iter().find(|lot| !lot.promise && lot.code == code)
    }

    fn shelf(&mut self, slot: Slot) -> Result<&mut Shelf, Error> {
        self.shelves
            .get_mut(&slot)
            .ok_or_else(|| Error::internal("a stock row was changed before it was locked"))
    }

    /// Lô `facts` của dòng tồn; chưa có thì lập. Một mã lô chỉ có một ngày sản xuất và một hạn dùng.
    pub(crate) fn lot_for(&mut self, slot: Slot, facts: &LotFacts) -> Result<Uuid, Error> {
        if let Some(lot) = self.lot_by_code(slot, &facts.code) {
            let differs = |known: Option<Date>, said: Option<Date>| said.is_some() && said != known;
            if differs(lot.manufactured_on, facts.manufactured_on)
                || differs(lot.expires_on, facts.expires_on)
            {
                return Err(Error::conflict(
                    "inventory.lot_mismatch",
                    "The lot `{code}` is already recorded in this warehouse with other dates.",
                )
                .with_param("code", &facts.code));
            }
            return Ok(lot.id);
        }
        self.new_lot(slot, facts, false)
    }

    /// Chỗ ghi hàng đặt trước của dòng tồn.
    pub(crate) fn promise(&mut self, slot: Slot) -> Result<Uuid, Error> {
        let known = self.shelf(slot)?.lots.iter().find(|lot| lot.promise).map(|lot| lot.id);
        known.map_or_else(|| self.new_lot(slot, &LotFacts::default(), true), Ok)
    }

    fn new_lot(&mut self, slot: Slot, facts: &LotFacts, promise: bool) -> Result<Uuid, Error> {
        let (tenant_id, now) = (TenantKey::new(self.tenant.id()), self.now);
        let shelf = self.shelf(slot)?;
        let lot = Lot {
            id: Uuid::now_v7(),
            tenant_id,
            org_id: shelf.stock.org_id,
            stock_id: shelf.stock.id,
            warehouse_id: slot.warehouse_id,
            variant_id: slot.variant_id,
            search_text: word_key(&facts.code),
            code: facts.code.clone(),
            manufactured_on: facts.manufactured_on,
            expires_on: facts.expires_on,
            on_hand: 0,
            reserved: 0,
            promise,
            corrected: 0,
            told: 0,
            created_at: now,
        };
        let id = lot.id;
        shelf.fresh.insert(id);
        shelf.lots.push(lot);
        Ok(id)
    }

    /// Chọn lô cho `quantity`, hạn gần nhất trước, chỉ lô còn hạn và phần chưa giữ. Trả các phần chọn được và số còn thiếu.
    pub(crate) fn pick(&self, slot: Slot, quantity: i64) -> (Vec<(Uuid, i64)>, i64) {
        self.pick_from(slot, quantity, |lot| lot.on_hand - lot.reserved)
    }

    /// Hàng còn nợ các đơn đã giữ THẬT mà lô của họ nay hết hạn hay bị mất: họ sẽ lấy từ những lô còn lại. [`pick`](Self::pick) không thấy khoản này, vì nó
    /// xét từng lô.
    pub(crate) fn owed(&self, slot: Slot) -> i64 {
        let Some(shelf) = self.shelves.get(&slot) else { return 0 };
        let firm = shelf.lots.iter().filter(|lot| !lot.promise);
        let owed = firm.map(|lot| {
            let usable = if is_expired(lot.expires_on, self.today) { 0 } else { lot.on_hand };
            (lot.reserved - usable).max(0)
        });
        owed.sum()
    }

    /// Như [`pick`](Self::pick) nhưng lấy cả phần đang giữ cho đơn (hàng hỏng, mất).
    pub(crate) fn pick_all(&self, slot: Slot, quantity: i64) -> (Vec<(Uuid, i64)>, i64) {
        self.pick_from(slot, quantity, |lot| lot.on_hand)
    }

    fn pick_from(
        &self,
        slot: Slot,
        quantity: i64,
        free: impl Fn(&Lot) -> i64,
    ) -> (Vec<(Uuid, i64)>, i64) {
        let Some(shelf) = self.shelves.get(&slot) else { return (Vec::new(), quantity) };
        let mut lots: Vec<&Lot> =
            shelf.lots.iter().filter(|lot| !is_expired(lot.expires_on, self.today)).collect();
        // Lô không ghi hạn đi sau cùng.
        lots.sort_by_key(|lot| (lot.expires_on.is_none(), lot.expires_on, lot.id));
        let mut left = quantity;
        let mut picked = Vec::new();
        for lot in lots {
            let part = free(lot).min(left);
            if part > 0 {
                picked.push((lot.id, part));
                left -= part;
            }
        }
        (picked, left)
    }

    /// Đổi một lô và soạn dòng sổ của nó.
    pub(crate) fn apply(
        &mut self,
        slot: Slot,
        lot_id: Uuid,
        change: Delta,
        paper: &Paper,
        unit_cost: Option<Money>,
    ) -> Result<(), Error> {
        let (tenant_id, now) = (TenantKey::new(self.tenant.id()), self.now);
        let (created_by, created_by_kind) = (self.who.user_id, self.who.kind.clone());
        // Lấy thẳng từ `shelves`, không qua `shelf()`: hàm đó mượn cả `self`, và dòng sổ còn phải thêm vào `self.entries` ở dưới.
        let shelf = self.shelves.get_mut(&slot);
        let shelf = shelf.ok_or_else(|| Error::internal("a stock row was not locked"))?;
        let missing = || Error::internal("a lot was changed that is not of its stock row");
        let lot = shelf.lots.iter_mut().find(|lot| lot.id == lot_id).ok_or_else(missing)?;
        let on_hand = lot.on_hand.checked_add(change.on_hand).ok_or_else(too_large)?;
        let reserved = lot.reserved.checked_add(change.reserved).ok_or_else(too_large)?;
        let total = shelf.stock.on_hand.checked_add(change.on_hand).ok_or_else(too_large)?;
        let held = shelf.stock.reserved.checked_add(change.reserved).ok_or_else(too_large)?;
        if lot.promise && change.on_hand != 0 {
            return Err(Error::internal("goods were put where only promises are kept"));
        }
        if on_hand < 0 || total < 0 {
            return Err(not_on_hand(slot.variant_id));
        }
        if reserved < 0 || held < 0 {
            return Err(Error::internal("more was let go than was held"));
        }
        if total > TOTAL_MAX || held > TOTAL_MAX {
            return Err(too_large());
        }
        (lot.on_hand, lot.reserved) = (on_hand, reserved);
        (shelf.stock.on_hand, shelf.stock.reserved) = (total, held);
        shelf.stock.sequence += 1;
        if matches!(paper.kind, kind::COUNT | kind::ADJUSTMENT)
            || reason::CORRECTIONS.contains(&paper.reason.as_str())
        {
            lot.corrected = shelf.stock.sequence;
        }
        shelf.changed.insert(lot_id);
        self.entries.push(Entry {
            id: Uuid::now_v7(),
            tenant_id,
            org_id: shelf.stock.org_id,
            stock_id: shelf.stock.id,
            warehouse_id: slot.warehouse_id,
            variant_id: slot.variant_id,
            lot_id,
            sequence: shelf.stock.sequence,
            kind: paper.kind.to_owned(),
            on_hand_delta: change.on_hand,
            reserved_delta: change.reserved,
            on_hand_after: total,
            reserved_after: held,
            reason: paper.reason.clone(),
            reference: paper.reference.clone(),
            source_id: paper.source_id,
            unit_cost_minor: unit_cost.map(Money::minor),
            unit_cost_currency: unit_cost.map(|cost| cost.currency().code().to_owned()),
            created_by,
            created_by_kind,
            created_at: now,
        });
        Ok(())
    }

    /// Lấy `quantity` ra khỏi kho, ở lô `lot_id` hay theo hạn gần nhất. `take_held`: được lấy vào hàng đang giữ cho đơn. Trả đúng các lô đã lấy.
    /// Lô nêu tên thì lấy cả khi đụng hàng của đơn: bên gọi xét lại bằng [`spares_orders`](Self::spares_orders) sau khi ghi hết các dòng.
    pub(crate) fn take(
        &mut self,
        slot: Slot,
        lot_id: Option<Uuid>,
        quantity: i64,
        take_held: bool,
        paper: &Paper,
    ) -> Result<Vec<(Uuid, i64)>, Error> {
        let (parts, left) = match lot_id {
            Some(lot_id) => (vec![(lot_id, quantity)], 0),
            None => {
                let (parts, left) = self.pick(slot, quantity);
                if left > 0 && take_held { self.pick_all(slot, quantity) } else { (parts, left) }
            }
        };
        if left > 0 {
            // Đủ hàng nằm đó nhưng đã hứa cho đơn: nói đúng lý do.
            let (_, short) = self.pick_all(slot, quantity);
            return Err(if short > 0 {
                not_on_hand(slot.variant_id)
            } else {
                held_for_orders(slot.variant_id)
            });
        }
        for (lot_id, part) in &parts {
            self.apply(slot, *lot_id, Delta::on_hand(-part), paper, None)?;
        }
        Ok(parts)
    }

    /// Những gì đã ghi từ lúc mở có chừa đủ hàng đang giữ cho đơn không. Xét MỘT lần cho cả phiếu, nên chuyển số từ lô này sang lô kia thì qua, dù
    /// viết theo thứ tự nào. Bỏ một lô đã hết hạn không làm giảm số bán được, nên không chạm vào hàng của đơn nào.
    pub(crate) fn spares_orders(&self) -> Result<(), Error> {
        self.spares_orders_but(&BTreeSet::new())
    }

    /// Như [`spares_orders`](Self::spares_orders), trừ các dòng tồn `taken`: người ghi đã nói rõ hàng ở đó mất thật.
    pub(crate) fn spares_orders_but(&self, taken: &BTreeSet<Slot>) -> Result<(), Error> {
        for (slot, shelf) in self.shelves.iter().filter(|(slot, _)| !taken.contains(slot)) {
            let after = shelf.available(self.today);
            if after < 0 && after < shelf.before_available {
                return Err(held_for_orders(slot.variant_id));
            }
        }
        Ok(())
    }

    /// Ghi mọi thay đổi, tính lại mức tồn của MỌI dòng đã mở (lô có thể vừa hết hạn), phát event.
    pub(crate) async fn close(mut self) -> Result<(), Error> {
        let transaction = self.transaction;
        let mut fresh = Vec::new();
        for shelf in self.shelves.values_mut() {
            let left = shelf.available(self.today);
            let level = level_of(left, shelf.stock.low_threshold);
            if level != shelf.stock.level {
                shelf.stock.level = level.to_owned();
                shelf.stock.level_at = self.now;
            }
            if shelf.stock == shelf.before && shelf.fresh.is_empty() {
                continue;
            }
            // Khoá dòng đã giữ cho không ai chen vào; điều kiện này để một lỗi trong code cũng không ghi đè được.
            let known = Stock::ID.eq(shelf.stock.id);
            let update = transaction
                .update::<Stock>()
                .set(Stock::ON_HAND, shelf.stock.on_hand)
                .set(Stock::RESERVED, shelf.stock.reserved)
                .set(Stock::SEQUENCE, shelf.stock.sequence)
                .set(Stock::LEVEL, shelf.stock.level.clone())
                .set(Stock::LEVEL_AT, shelf.stock.level_at)
                .set(Stock::UPDATED_AT, self.now);
            let update = update.filter(known).filter(Stock::SEQUENCE.eq(shelf.before.sequence));
            if update.exec().await? != 1 {
                return Err(Error::internal("a stock row changed while it was locked"));
            }
            for lot in shelf
                .lots
                .iter()
                .filter(|lot| shelf.changed.contains(&lot.id) && !shelf.fresh.contains(&lot.id))
            {
                transaction
                    .update::<Lot>()
                    .set(Lot::ON_HAND, lot.on_hand)
                    .set(Lot::RESERVED, lot.reserved)
                    .set(Lot::CORRECTED, lot.corrected)
                    .filter(Lot::ID.eq(lot.id))
                    .exec()
                    .await?;
            }
            fresh.extend(shelf.lots.iter().filter(|lot| shelf.fresh.contains(&lot.id)).cloned());
        }
        transaction.insert_many(fresh).exec().await?;
        transaction.insert_many(std::mem::take(&mut self.entries)).exec().await?;
        for shelf in self.shelves.values() {
            self.tell(shelf).await?;
        }
        Ok(())
    }

    async fn tell(&self, shelf: &Shelf) -> Result<(), Error> {
        let (before, after) = (&shelf.before, &shelf.stock);
        let snapshot = || StockSnapshot::of(after, shelf.available(self.today));
        let subject = Some(format!("inventory.stock:{}", after.id));
        let (tenant, actor) = (self.tenant, self.who.actor);
        let (outbox, transaction) = (self.outbox, self.transaction);
        if before.sequence != after.sequence {
            let event = StockChanged(snapshot());
            outbox.record(transaction, tenant, actor, subject.clone(), &event).await?;
        }
        if before.level == after.level {
            return Ok(());
        }
        match (before.level.as_str(), after.level.as_str()) {
            (_, level::OUT) => {
                outbox.record(transaction, tenant, actor, subject, &StockOut(snapshot())).await
            }
            (level::OUT, _) => {
                outbox.record(transaction, tenant, actor, subject, &StockBack(snapshot())).await
            }
            (_, level::LOW) => {
                outbox.record(transaction, tenant, actor, subject, &StockLow(snapshot())).await
            }
            _ => Ok(()),
        }
    }
}

/// Thay đổi của một lô.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Delta {
    pub on_hand: i64,
    pub reserved: i64,
}

impl Delta {
    pub(crate) fn on_hand(on_hand: i64) -> Self {
        Delta { on_hand, reserved: 0 }
    }

    pub(crate) fn reserved(reserved: i64) -> Self {
        Delta { on_hand: 0, reserved }
    }
}

fn empty(tenant: &TenantContext, house: &Warehouse, variant_id: Uuid, now: Timestamp) -> Stock {
    Stock {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: house.org_id,
        warehouse_id: house.id,
        variant_id,
        on_hand: 0,
        reserved: 0,
        sequence: 0,
        level: level::OUT.to_owned(),
        level_at: now,
        low_threshold: None,
        allow_backorder: None,
        settings_at: now,
        updated_at: now,
    }
}
