//! Kiểm kê: mở phiếu, ghi số đếm được (nhiều lần, từng phần), rồi chốt. Chốt là ghi chênh lệch vào sổ.
//!
//! Chênh lệch tính so với số sổ LÚC GHI số đếm của dòng đó, rồi cộng vào số hiện tại: hàng bán ra giữa lúc đếm và lúc chốt không bị tính là mất.

use std::collections::{BTreeSet, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use catalog::api::VariantInfo;
use modules_common::scope;
use uuid::Uuid;

use crate::book::{Book, Delta, LotFacts, Paper, QUANTITY_MAX, Slot, Who};
use crate::entity::{Count, CountLine, Lot, Stock, Warehouse, count_status, kind};
use crate::errors::{count_not_found, held_for_orders, refuse, text};
use crate::events::{CountChanged, CountSnapshot};
use crate::movements::{
    LOT_COLUMNS, LotFields, LotInput, MovementInput, NOTE_MAX, REFERENCE_MAX, check_line_count,
    check_lot, incoming, movement, reason,
};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_READ};
use crate::service::{InventoryService, UNIT, house_for, next_version, unchanged};

/// Số dòng nhiều nhất của một phiếu: chốt cả phiếu trong một transaction.
pub(crate) const COUNT_LINES_MAX: i64 = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CountLineInput {
    pub variant_id: Uuid,
    pub lot: Option<LotInput>,
    pub counted: i64,
}

fn check_lines(lines: Vec<CountLineInput>) -> Result<Vec<CountLineInput>, Error> {
    let mut problems = Vec::new();
    check_line_count(lines.len(), &mut problems);
    let mut seen = HashSet::new();
    let mut checked = Vec::new();
    for (at, line) in lines.into_iter().enumerate() {
        check_counted(&format!("lines.{at}.counted"), line.counted, &mut problems);
        let lot = check_lot(&format!("lines.{at}.lot"), line.lot, &mut problems);
        let code = lot.as_ref().map(|lot| lot.code.clone()).unwrap_or_default();
        if !seen.insert((line.variant_id, code)) {
            problems.push(FieldError::new(
                format!("lines.{at}"),
                "repeated",
                "must name each variant and lot once",
            ));
        }
        checked.push(CountLineInput { lot, ..line });
    }
    refuse(problems)?;
    Ok(checked)
}

pub(crate) fn check_counted(field: &str, counted: i64, problems: &mut Vec<FieldError>) {
    if !(0..=QUANTITY_MAX).contains(&counted) {
        problems.push(
            FieldError::new(field, "range", "must be a whole number between 0 and {max}")
                .with_param("max", QUANTITY_MAX),
        );
    }
}

/// Đưa lô của một dòng về đúng số đếm: cộng `counted - expected` vào số hiện tại. Không đủ để bớt thì báo, không cắt bớt cho vừa.
#[expect(clippy::too_many_arguments)]
fn correct(
    book: &mut Book<'_>,
    slot: Slot,
    info: &VariantInfo,
    lot: Option<&LotInput>,
    difference: i64,
    take_held: bool,
    paper: &Paper,
    fields: LotFields<'_>,
) -> Result<(), Error> {
    if difference == 0 {
        return Ok(());
    }
    let code = lot.map(|lot| lot.code.as_str()).unwrap_or_default();
    let known = book.lot_by_code(slot, code).map(|lot| lot.id);
    if difference > 0 {
        let lot_id = match known {
            // Lô rỗng đã có dòng thì nhận cả khi biến thể nay theo lô: hàng nhập từ trước khi bật.
            Some(lot_id) => {
                book.lot_for(
                    slot,
                    &lot.map(|lot| LotFacts {
                        code: lot.code.clone(),
                        manufactured_on: lot.manufactured_on,
                        expires_on: lot.expires_on,
                    })
                    .unwrap_or_default(),
                )?;
                lot_id
            }
            None => incoming(book, slot, info, lot, fields)?,
        };
        return book.apply(slot, lot_id, Delta::on_hand(difference), paper, None);
    }
    let lot_id = known.ok_or_else(|| crate::errors::not_on_hand(slot.variant_id))?;
    let before = book.available(slot);
    book.apply(slot, lot_id, Delta::on_hand(difference), paper, None)?;
    let after = book.available(slot);
    if !take_held && after < before && after < 0 {
        return Err(held_for_orders(slot.variant_id));
    }
    Ok(())
}

impl InventoryService {
    pub(crate) async fn list_counts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        warehouse_id: Option<Uuid>,
        status: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<Count>, Error> {
        let no_owner: Option<Col<Count, Uuid>> = None;
        let allowed = principal.scope(&INVENTORY_READ, Count::ORG_ID, no_owner)?;
        let read = tenant.db().read();
        let mut find = read.find::<Count>().filter(allowed);
        if let Some(id) = warehouse_id {
            find = find.filter(Count::WAREHOUSE_ID.eq(id));
        }
        if let Some(status) = status {
            find = find.filter(Count::STATUS.eq(status.to_owned()));
        }
        find.page(Count::ID, page).await
    }

    pub(crate) async fn get_count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Count, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Count>().filter(Count::ID.eq(id));
        let row = find.one().await?.ok_or_else(|| count_not_found(id))?;
        let hidden = || count_not_found(id);
        scope::read(principal, &read, &INVENTORY_READ, row.org_id, hidden).await?;
        Ok(row)
    }

    pub(crate) async fn list_count_lines(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<CountLine>, Error> {
        self.get_count(tenant, principal, id).await?;
        let read = tenant.db().read_latest();
        let find = read.find::<CountLine>().filter(CountLine::COUNT_ID.eq(id));
        find.page(CountLine::ID, page).await
    }

    pub(crate) async fn start_count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        warehouse_id: Uuid,
        reference: Option<String>,
        note: Option<String>,
    ) -> Result<Count, Error> {
        let mut problems = Vec::new();
        let reference = text("reference", reference, REFERENCE_MAX, &mut problems);
        let note = text("note", note, NOTE_MAX, &mut problems);
        refuse(problems)?;
        let who = Who::of(principal);
        let transaction = tenant.db().begin_write().await?;
        let house = house_for(&transaction, principal, &INVENTORY_ADJUST, warehouse_id).await?;
        let now = Timestamp::now();
        let row = Count {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: house.org_id,
            warehouse_id: house.id,
            status: count_status::OPEN.to_owned(),
            reference,
            note,
            created_by: who.user_id,
            created_by_kind: who.kind.clone(),
            created_at: now,
            closed_at: None,
            closed_by: None,
            updated_at: now,
        };
        transaction.insert(row.clone()).exec().await?;
        let change = Change::created(CountSnapshot::of(&row));
        self.count_event(&transaction, tenant, &who, &row, change).await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Ghi số đếm của vài dòng; dòng đã có thì thay. Số sổ lúc này của lô được nhớ cùng.
    pub(crate) async fn set_count_lines(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        lines: Vec<CountLineInput>,
        expected: Option<Timestamp>,
    ) -> Result<Count, Error> {
        let lines = check_lines(lines)?;
        let goods = self.goods(tenant, lines.iter().map(|line| line.variant_id)).await?;
        let read = tenant.db().read_latest();
        let row = read.find::<Count>().filter(Count::ID.eq(id)).one().await?;
        let row = row.ok_or_else(|| count_not_found(id))?;
        let hidden = || count_not_found(id);
        UNIT.require_at(principal, &read, &INVENTORY_ADJUST, row.org_id, hidden).await?;
        goods.ensure_seen_at(self.catalog.as_ref(), tenant, principal, row.org_id).await?;
        let transaction = tenant.db().begin_write().await?;
        let before = self.open_count(&transaction, principal, id, expected).await?;
        let find = transaction.find::<Stock>().filter(Stock::WAREHOUSE_ID.eq(before.warehouse_id));
        let find = find.filter(Stock::VARIANT_ID.is_in(lines.iter().map(|line| line.variant_id)));
        // Khoá như mọi lệnh đọc số để rồi dựa vào nó: số sổ ghi ở đây phải là số của một lúc.
        let stocks = find.order_asc(Stock::ID).for_update().all().await?;
        let find = transaction.find::<Lot>();
        let find = find.filter(Lot::STOCK_ID.is_in(stocks.iter().map(|stock| stock.id)));
        let lots = find.all().await?;
        let mut rows = Vec::new();
        let mut problems = Vec::new();
        for (at, line) in lines.into_iter().enumerate() {
            let info = goods.stocked(line.variant_id)?;
            let lot = line.lot.unwrap_or_default();
            let known = lots
                .iter()
                .find(|known| known.variant_id == line.variant_id && known.code == lot.code);
            if info.track_lots && known.is_none() && lot.code.is_empty() {
                problems.push(FieldError::new(
                    format!("lines.{at}.lot"),
                    "required",
                    "must name the lot: this variant is tracked by lot",
                ));
            }
            rows.push(CountLine {
                id: Uuid::now_v7(),
                tenant_id: before.tenant_id,
                count_id: id,
                variant_id: line.variant_id,
                lot_code: lot.code,
                manufactured_on: lot.manufactured_on,
                expires_on: lot.expires_on,
                counted: line.counted,
                expected: known.map_or(0, |lot| lot.on_hand),
            });
        }
        refuse(problems)?;
        let target = [
            CountLine::TENANT_ID.key(),
            CountLine::COUNT_ID.key(),
            CountLine::VARIANT_ID.key(),
            CountLine::LOT_CODE.key(),
        ];
        let update = [
            CountLine::MANUFACTURED_ON.updated(),
            CountLine::EXPIRES_ON.updated(),
            CountLine::COUNTED.updated(),
            CountLine::EXPECTED.updated(),
        ];
        transaction.insert_many(rows).on_conflict_update(target, update).exec().await?;
        let total = transaction.find::<CountLine>().filter(CountLine::COUNT_ID.eq(id));
        if total.count().await? > COUNT_LINES_MAX {
            return Err(Error::conflict(
                "inventory.count_full",
                "One stock count holds at most {max} lines; post it and start another.",
            )
            .with_param("max", COUNT_LINES_MAX));
        }
        let after = Count { updated_at: next_version(before.updated_at), ..before };
        let update = transaction.update::<Count>().set(Count::UPDATED_AT, after.updated_at);
        update.filter(Count::ID.eq(id)).exec().await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Chốt: ghi chênh lệch của mọi dòng vào sổ.
    pub(crate) async fn post_count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        take_held: bool,
        expected: Option<Timestamp>,
    ) -> Result<Count, Error> {
        // Đọc dòng trước để hỏi `catalog` ngoài transaction; phiên bản đọc lại trong transaction bảo đảm chúng chưa đổi.
        let seen = self.get_count(tenant, principal, id).await?;
        let read = tenant.db().read_latest();
        let find = read.find::<CountLine>().filter(CountLine::COUNT_ID.eq(id));
        let lines = find.order_asc(CountLine::ID).all().await?;
        if seen.status == count_status::OPEN && lines.is_empty() {
            return Err(Error::conflict(
                "inventory.count_empty",
                "Nothing was counted yet, so there is nothing to post.",
            ));
        }
        let goods = self.goods(tenant, lines.iter().map(|line| line.variant_id)).await?;
        let who = Who::of(principal);
        let (seen, lines, goods, who) = (&seen, &lines, &goods, &who);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = self.open_count(&transaction, principal, id, expected).await?;
            unchanged(Some(seen.updated_at), before.updated_at)?;
            let find = transaction.find::<Warehouse>();
            let house = find.filter(Warehouse::ID.eq(before.warehouse_id)).for_share().one();
            let house = house.await?.ok_or_else(|| count_not_found(id))?;
            let variants: BTreeSet<Uuid> = lines.iter().map(|line| line.variant_id).collect();
            let houses = std::slice::from_ref(&house);
            let mut book =
                Book::open(&transaction, tenant, &self.outbox, who, houses, &variants, |_| true)
                    .await?;
            let paper = Paper {
                kind: kind::COUNT,
                reason: reason::STOCK_COUNT.to_owned(),
                reference: before.reference.clone(),
                source_id: id,
            };
            for (at, line) in lines.iter().enumerate() {
                let slot = Slot { variant_id: line.variant_id, warehouse_id: house.id };
                let lot = (!line.lot_code.is_empty()).then(|| LotInput {
                    code: line.lot_code.clone(),
                    manufactured_on: line.manufactured_on,
                    expires_on: line.expires_on,
                });
                let info = goods.stocked(line.variant_id)?;
                let difference = line.counted - line.expected;
                let (lot_field, day) =
                    (format!("lines.{at}.lot"), format!("lines.{at}.lot.expires_on"));
                let fields = LotFields { lot: &lot_field, expires_on: &day };
                correct(
                    &mut book,
                    slot,
                    info,
                    lot.as_ref(),
                    difference,
                    take_held,
                    &paper,
                    fields,
                )?;
            }
            let row =
                self.close_count(&transaction, tenant, who, before, count_status::POSTED).await?;
            book.close().await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }

    pub(crate) async fn cancel_count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Count, Error> {
        let who = Who::of(principal);
        let transaction = tenant.db().begin_write().await?;
        let before = self.open_count(&transaction, principal, id, expected).await?;
        let row =
            self.close_count(&transaction, tenant, &who, before, count_status::CANCELLED).await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Một dòng của file kiểm kê: đếm và chốt ngay. `expected`: số sổ mà người đếm nhìn thấy; không nêu thì lấy số hiện tại.
    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn count_one(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        house: &Warehouse,
        info: &VariantInfo,
        line: CountLineInput,
        expected: Option<i64>,
        reference: Option<String>,
    ) -> Result<(), Error> {
        let who = Who::of(principal);
        let variants = BTreeSet::from([line.variant_id]);
        let houses = std::slice::from_ref(house);
        let mut book =
            Book::open(transaction, tenant, &self.outbox, &who, houses, &variants, |_| true)
                .await?;
        let slot = Slot { variant_id: line.variant_id, warehouse_id: house.id };
        let code = line.lot.as_ref().map(|lot| lot.code.as_str()).unwrap_or_default();
        let now = book.lot_by_code(slot, code).map_or(0, |lot| lot.on_hand);
        let input = MovementInput {
            warehouse_id: house.id,
            kind: kind::COUNT.to_owned(),
            reason: reason::STOCK_COUNT.to_owned(),
            reference,
            note: None,
            take_held: false,
            lines: Vec::new(),
        };
        let movement = movement(tenant, &who, house, kind::COUNT, &input);
        let paper = Paper {
            kind: kind::COUNT,
            reason: input.reason,
            reference: input.reference,
            source_id: movement.id,
        };
        let difference = line.counted - expected.unwrap_or(now);
        if difference != 0 {
            transaction.insert(movement).exec().await?;
        }
        correct(&mut book, slot, info, line.lot.as_ref(), difference, false, &paper, LOT_COLUMNS)?;
        book.close().await
    }

    /// Phiếu còn mở, đã khoá, để sửa.
    async fn open_count(
        &self,
        transaction: &TenantTx,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Count, Error> {
        let find = transaction.find::<Count>().filter(Count::ID.eq(id));
        let row = find.for_update().one().await?.ok_or_else(|| count_not_found(id))?;
        let hidden = || count_not_found(id);
        UNIT.require_write_at(principal, transaction, &INVENTORY_ADJUST, row.org_id, hidden)
            .await?;
        unchanged(expected, row.updated_at)?;
        if row.status != count_status::OPEN {
            return Err(Error::conflict(
                "inventory.count_closed",
                "The stock count is over: it is `{status}`.",
            )
            .with_param("status", &row.status));
        }
        Ok(row)
    }

    async fn close_count(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: Count,
        status: &str,
    ) -> Result<Count, Error> {
        let after = Count {
            status: status.to_owned(),
            closed_at: Some(Timestamp::now()),
            closed_by: who.user_id,
            updated_at: next_version(before.updated_at),
            ..before.clone()
        };
        let update = transaction
            .update::<Count>()
            .set(Count::STATUS, after.status.clone())
            .set(Count::CLOSED_AT, after.closed_at)
            .set(Count::CLOSED_BY, after.closed_by)
            .set(Count::UPDATED_AT, after.updated_at);
        update.filter(Count::ID.eq(after.id)).exec().await?;
        let change = Change::updated(CountSnapshot::of(&before), CountSnapshot::of(&after));
        self.count_event(transaction, tenant, who, &after, change).await?;
        Ok(after)
    }

    async fn count_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        row: &Count,
        change: Change<CountSnapshot>,
    ) -> Result<(), Error> {
        let subject = Some(format!("inventory.count:{}", row.id));
        self.outbox.record(transaction, tenant, who.actor, subject, &CountChanged(change)).await
    }
}
