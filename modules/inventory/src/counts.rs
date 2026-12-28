//! Kiểm kê: mở phiếu, ghi số đếm được (nhiều lần, từng phần), rồi chốt. Chốt là ghi chênh lệch vào sổ.
//!
//! Chênh lệch tính so với số sổ LÚC GHI số đếm của dòng đó, rồi cộng vào số hiện tại: hàng bán ra giữa lúc đếm và lúc chốt không bị tính là mất.
//!
//! Nhưng nếu sau lúc đếm lô đã được sửa số bằng cách khác (phiếu kiểm khác, điều chỉnh tay, nhập lại cùng file) thì có thể cùng một chỗ lệch bị trừ
//! hai lần: dòng đó bị từ chối, phải đếm lại.
//!
//! **Không khoá kho trong lúc đếm.** Cửa hàng vẫn bán, vẫn nhập: hai đoạn trên làm cho hàng ra vào giữa chừng không thành chênh lệch. Hàng đã lấy ra khỏi kệ cho đơn
//! mà chưa trừ kho thì vẫn là hàng của kho: người đếm phải đếm nó.
//!
//! **Đếm mù:** người chỉ có quyền đếm không thấy số sổ và chênh lệch tới khi phiếu chốt. Người chốt (`inventory.adjust`) thì thấy, vì họ phải quyết.

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{Col, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use uuid::Uuid;

use crate::book::{Book, Cost, Delta, LotFacts, Missing, Paper, QUANTITY_MAX, Slot, Who};
use crate::entity::{Count, CountLine, Lot, Stock, Warehouse, count_status, kind};
use crate::errors::{approvable, count_not_found, refuse, text, warehouse_not_found};
use crate::events::{CountChanged, CountSnapshot};
use crate::goods::Traits;
use crate::movements::{
    LOT_COLUMNS, LotFields, LotInput, MovementInput, NOTE_MAX, REASONS, REFERENCE_MAX,
    check_line_count, check_lot, incoming, movement, reason,
};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_COUNT, INVENTORY_READ};
use crate::service::{InventoryService, UNIT, next_version, share_houses, unchanged};
use crate::stock::{at_location, location_code};

/// Số dòng nhiều nhất của một phiếu: chốt cả phiếu trong một transaction.
pub(crate) const COUNT_LINES_MAX: i64 = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CountLineInput {
    pub variant_id: Uuid,
    pub lot: Option<LotInput>,
    pub counted: i64,
}

/// Vì sao một dòng lệch, người chốt ghi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CountReason {
    pub line_id: Uuid,
    pub reason: String,
}

/// Mở phiếu kiểm thế nào.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CountInput {
    pub reference: Option<String>,
    pub note: Option<String>,
    pub location: Option<String>,
    pub blind: bool,
}

/// Một lô phải đếm: thứ sổ nói là đang ở khu này.
#[derive(Debug, Clone)]
pub(crate) struct ToCount {
    pub lot: Lot,
    pub location: Option<String>,
    /// Đã có số đếm trong phiếu.
    pub counted: bool,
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

/// Số đếm của một lô.
struct Counted<'a> {
    slot: Slot,
    info: &'a Traits,
    lot: Option<&'a LotInput>,
    counted: i64,
    expected: i64,
    /// `Stock::sequence` lúc `expected` được đọc.
    sequence: i64,
    fields: LotFields<'a>,
}

impl Counted<'_> {
    fn difference(&self) -> i64 {
        self.counted - self.expected
    }
}

pub(crate) fn lot_required(field: &str) -> FieldError {
    FieldError::new(field, "required", "must name the lot: this variant is tracked by lot")
}

/// Đưa lô của một dòng về đúng số đếm: cộng `counted - expected` vào số hiện tại. Không đủ để bớt thì báo, không cắt bớt cho vừa.
/// Bên gọi xét hàng của đơn sau khi ghi hết các dòng ([`Book::spares_orders`]): hàng nằm nhầm lô thì tổng không đổi.
fn correct(book: &mut Book<'_>, line: &Counted<'_>, paper: &Paper) -> Result<(), Error> {
    let (slot, info, lot, fields) = (line.slot, line.info, line.lot, line.fields);
    let difference = line.difference();
    let code = lot.map(|lot| lot.code.as_str()).unwrap_or_default();
    // Cả khi dòng khớp: chốt nó là nói "số sổ đúng", mà số sổ nay đã khác.
    if book.lot_by_code(slot, code).is_some_and(|lot| lot.corrected > line.sequence) {
        return Err(Error::conflict(
            "inventory.corrected_since_counted",
            "The stock of the variant `{sku}` (lot `{lot}`) was corrected after it was counted; count it again.",
        )
        .with_param("sku", &info.sku)
        .with_param("lot", code));
    }
    if difference == 0 {
        return Ok(());
    }
    if info.track_lots && code.is_empty() && difference > 0 && line.expected == 0 {
        // Lô rỗng của hàng theo lô chỉ để dùng nốt hàng nhập từ trước khi bật theo lô, không nhận hàng mới.
        return Err(Error::validation(vec![lot_required(fields.lot)]));
    }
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
        // Hàng tìm thấy thêm: đáng giá như hàng cùng lô đang có.
        return book.apply(slot, lot_id, Delta::on_hand(difference), paper, Cost::Alike).map(drop);
    }
    let lot_id = known.ok_or_else(|| crate::errors::not_on_hand(slot.variant_id))?;
    book.apply(slot, lot_id, Delta::on_hand(difference), paper, Cost::Unknown).map(drop)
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
        // Ai xem được một phiếu ([`Self::get_count`]) thì thấy nó trong danh sách.
        let mut allowed = Cond::any();
        for permission in [&INVENTORY_READ, &INVENTORY_COUNT, &INVENTORY_ADJUST] {
            if let Ok(units) = principal.scope(permission, Count::ORG_ID, no_owner) {
                allowed = allowed.with(units);
            }
        }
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
        // Người chỉ có quyền đếm cũng mở được phiếu mình đếm.
        let counts = scope::allows(principal, &read, &INVENTORY_COUNT, row.org_id).await?
            || scope::allows(principal, &read, &INVENTORY_ADJUST, row.org_id).await?;
        // Người chỉ đếm ở nhánh khác nhận 404 như với ID bịa.
        if !counts && !scope::allows(principal, &read, &INVENTORY_READ, row.org_id).await? {
            return Err(count_not_found(id));
        }
        Ok(row)
    }

    /// Người này có được thấy số sổ của phiếu `row` lúc này không.
    pub(crate) async fn sees_ledger(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        row: &Count,
    ) -> Result<bool, Error> {
        Ok(row.status == count_status::POSTED || self.sees_stock(tenant, principal, row).await?)
    }

    /// Số LÚC NÀY của các lô: phiếu đã chốt từ lâu cũng không mở nó ra cho người đang đếm mù phiếu khác.
    pub(crate) async fn sees_stock(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        row: &Count,
    ) -> Result<bool, Error> {
        let read = tenant.db().read_latest();
        if scope::allows(principal, &read, &INVENTORY_ADJUST, row.org_id).await? {
            return Ok(true);
        }
        // Người chỉ đếm thì phiếu nào cũng như phiếu mù: không thì họ tự mở một phiếu thường để xem số.
        Ok(!row.blind && scope::allows(principal, &read, &INVENTORY_READ, row.org_id).await?)
    }

    /// Các lô phải đếm trong phiếu `id`, theo sổ: hàng ở khu của phiếu mà lô còn hàng hay còn giữ. Thứ tìm thấy ngoài danh sách này vẫn ghi được.
    pub(crate) async fn list_count_sheet(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<(Count, Page<ToCount>), Error> {
        let row = self.get_count(tenant, principal, id).await?;
        let read = tenant.db().read_latest();
        let find = read.find::<Lot>().filter(Lot::WAREHOUSE_ID.eq(row.warehouse_id));
        let mut find = find.filter(Lot::PROMISE.eq(false)).filter(Lot::ON_HAND.gt(0));
        if let Some(location) = &row.location {
            let here = read.sub(Stock::ID).filter(Stock::WAREHOUSE_ID.eq(row.warehouse_id));
            find = find.filter(Lot::STOCK_ID.in_sub(here.filter(at_location(location))));
        }
        let page = find.page(Lot::ID, page).await?;
        let find = read.find::<Stock>();
        let stocks = find.filter(Stock::ID.is_in(page.data.iter().map(|lot| lot.stock_id)));
        let places = stocks.select((Stock::ID, Stock::LOCATION)).all().await?;
        let places: HashMap<Uuid, Option<String>> = places.into_iter().collect();
        let find = read.find::<CountLine>().filter(CountLine::COUNT_ID.eq(id));
        let find =
            find.filter(CountLine::VARIANT_ID.is_in(page.data.iter().map(|lot| lot.variant_id)));
        let done = find.select((CountLine::VARIANT_ID, CountLine::LOT_CODE)).all().await?;
        let done: HashSet<(Uuid, String)> = done.into_iter().collect();
        let page = page.map(|lot| ToCount {
            location: places.get(&lot.stock_id).cloned().flatten(),
            counted: done.contains(&(lot.variant_id, lot.code.clone())),
            lot,
        });
        Ok((row, page))
    }

    pub(crate) async fn list_count_lines(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<(Count, Page<CountLine>), Error> {
        let row = self.get_count(tenant, principal, id).await?;
        let read = tenant.db().read_latest();
        let find = read.find::<CountLine>().filter(CountLine::COUNT_ID.eq(id));
        Ok((row, find.page(CountLine::ID, page).await?))
    }

    pub(crate) async fn start_count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        warehouse_id: Uuid,
        input: CountInput,
    ) -> Result<Count, Error> {
        let mut problems = Vec::new();
        let reference = text("reference", input.reference, REFERENCE_MAX, &mut problems);
        let note = text("note", input.note, NOTE_MAX, &mut problems);
        let location = location_code("location", input.location, &mut problems);
        refuse(problems)?;
        let (who, reference, note) = (&Who::of(principal), &reference, &note);
        let (location, blind) = (&location, input.blind);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let find = transaction.find::<Warehouse>().filter(Warehouse::ID.eq(warehouse_id));
            let house = find.for_share().one().await?;
            let house = house.ok_or_else(|| warehouse_not_found(warehouse_id))?;
            let hidden = || warehouse_not_found(warehouse_id);
            may_count(&transaction, principal, house.org_id, hidden).await?;
            let now = Timestamp::now();
            let row = Count {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: house.org_id,
                warehouse_id: house.id,
                status: count_status::OPEN.to_owned(),
                reference: reference.clone(),
                note: note.clone(),
                location: location.clone(),
                blind,
                created_by: who.user_id,
                created_by_kind: who.kind.clone(),
                created_at: now,
                closed_at: None,
                closed_by: None,
                updated_at: now,
            };
            transaction.insert(row.clone()).exec().await?;
            let change = Change::created(CountSnapshot::of(&row));
            self.count_event(&transaction, tenant, who, &row, change).await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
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
        let read = tenant.db().read_latest();
        let row = read.find::<Count>().filter(Count::ID.eq(id)).one().await?;
        let row = row.ok_or_else(|| count_not_found(id))?;
        let hidden = || count_not_found(id);
        if !scope::allows(principal, &read, &INVENTORY_ADJUST, row.org_id).await? {
            UNIT.require_at(principal, &read, &INVENTORY_COUNT, row.org_id, hidden).await?;
        }
        // Dòng đã có trong phiếu mà nay đếm là 0: không cần biết hàng là gì. Đó là cách bỏ một dòng khi hàng của nó không còn ở khách này sau lượt tách.
        let zeros = lines.iter().filter(|line| line.counted == 0).map(|line| line.variant_id);
        let find = read.find::<CountLine>().filter(CountLine::COUNT_ID.eq(id));
        let find = find.filter(CountLine::VARIANT_ID.is_in(zeros));
        let dropped: HashSet<Uuid> = find
            .select((CountLine::VARIANT_ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        let needed =
            lines.iter().filter(|line| line.counted > 0 || !dropped.contains(&line.variant_id));
        let variants = needed.map(|line| line.variant_id);
        let goods = self.goods_here(tenant, row.warehouse_id, variants).await?;
        goods.ensure_seen_at(self.catalog.as_ref(), tenant, principal, row.org_id).await?;
        let (lines, goods) = (&lines, &goods);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before =
                self.open_count(&transaction, principal, &INVENTORY_COUNT, id, expected).await?;
            let find =
                transaction.find::<Stock>().filter(Stock::WAREHOUSE_ID.eq(before.warehouse_id));
            let find =
                find.filter(Stock::VARIANT_ID.is_in(lines.iter().map(|line| line.variant_id)));
            // Khoá như mọi lệnh đọc số để rồi dựa vào nó: số sổ ghi ở đây phải là số của một lúc.
            let stocks = find.order_asc(Stock::ID).for_update().all().await?;
            let find = transaction.find::<Lot>();
            let find = find.filter(Lot::STOCK_ID.is_in(stocks.iter().map(|stock| stock.id)));
            let lots = find.all().await?;
            let mut rows = Vec::new();
            let mut problems = Vec::new();
            for (at, line) in lines.iter().enumerate() {
                let track_lots =
                    goods.is_there(line.variant_id) && goods.stocked(line.variant_id)?.track_lots;
                let lot = line.lot.clone().unwrap_or_default();
                let known = lots.iter().find(|known| {
                    !known.promise && known.variant_id == line.variant_id && known.code == lot.code
                });
                let on_hand = known.map_or(0, |lot| lot.on_hand);
                if track_lots && lot.code.is_empty() && on_hand == 0 {
                    problems.push(lot_required(&format!("lines.{at}.lot")));
                }
                let stock = stocks.iter().find(|stock| stock.variant_id == line.variant_id);
                rows.push(CountLine {
                    id: Uuid::now_v7(),
                    tenant_id: before.tenant_id,
                    count_id: id,
                    variant_id: line.variant_id,
                    lot_code: lot.code,
                    manufactured_on: lot.manufactured_on,
                    expires_on: lot.expires_on,
                    counted: line.counted,
                    expected: on_hand,
                    sequence: stock.map_or(0, |stock| stock.sequence),
                    reason: None,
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
                CountLine::SEQUENCE.updated(),
                CountLine::REASON.updated(),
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
        };
        tenant.db().write_with_retry(work).await
    }

    /// Chốt: ghi chênh lệch của mọi dòng vào sổ.
    pub(crate) async fn post_count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        take_held: bool,
        reasons: Vec<CountReason>,
        expected: Option<Timestamp>,
    ) -> Result<Count, Error> {
        // Đọc dòng trước để hỏi `catalog` ngoài transaction; phiên bản đọc lại trong transaction bảo đảm chúng chưa đổi.
        let read = tenant.db().read_latest();
        let seen = read.find::<Count>().filter(Count::ID.eq(id)).one().await?;
        let seen = seen.ok_or_else(|| count_not_found(id))?;
        let hidden = || count_not_found(id);
        UNIT.require_at(principal, &read, &INVENTORY_ADJUST, seen.org_id, hidden).await?;
        approvable(principal)?;
        let find = read.find::<CountLine>().filter(CountLine::COUNT_ID.eq(id));
        let lines = find.order_asc(CountLine::ID).all().await?;
        if seen.status == count_status::OPEN && lines.is_empty() {
            return Err(Error::conflict(
                "inventory.count_empty",
                "Nothing was counted yet, so there is nothing to post.",
            ));
        }
        check_reasons(&lines, &reasons)?;
        let lines: Vec<CountLine> = lines
            .into_iter()
            .map(|line| {
                let why = reasons.iter().find(|one| one.line_id == line.id);
                CountLine { reason: why.map(|one| one.reason.clone()), ..line }
            })
            .collect();
        let wrong = lines.iter().filter(|line| line.counted != line.expected);
        let variants = wrong.map(|line| line.variant_id);
        let goods = self.goods_here(tenant, seen.warehouse_id, variants).await?;
        let who = Who::of(principal);
        let (seen, lines, goods, who) = (&seen, &lines, &goods, &who);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before =
                self.open_count(&transaction, principal, &INVENTORY_ADJUST, id, expected).await?;
            unchanged(Some(seen.updated_at), before.updated_at)?;
            let find = transaction.find::<Warehouse>();
            let house = find.filter(Warehouse::ID.eq(before.warehouse_id)).for_share().one();
            let house = house.await?.ok_or_else(|| count_not_found(id))?;
            let variants: BTreeSet<Uuid> = lines.iter().map(|line| line.variant_id).collect();
            let houses = std::slice::from_ref(&house);
            let mut book = Book::open(
                &transaction,
                tenant,
                &self.outbox,
                who,
                houses,
                &variants,
                Missing::Create,
            )
            .await?;
            for (at, line) in lines.iter().enumerate() {
                let why = line.reason.clone();
                let paper = Paper {
                    kind: kind::COUNT,
                    reason: why.unwrap_or_else(|| reason::STOCK_COUNT.to_owned()),
                    reference: before.reference.clone(),
                    source_id: id,
                };
                if line.reason.is_some() {
                    let update = transaction.update::<CountLine>();
                    let update = update.set(CountLine::REASON, line.reason.clone());
                    update.filter(CountLine::ID.eq(line.id)).exec().await?;
                }
                let slot = Slot { variant_id: line.variant_id, warehouse_id: house.id };
                let lot = (!line.lot_code.is_empty()).then(|| LotInput {
                    code: line.lot_code.clone(),
                    manufactured_on: line.manufactured_on,
                    expires_on: line.expires_on,
                });
                // Dòng khớp sổ thì không cần biết hàng là gì: `catalog` có thể không còn nó.
                let info = &if goods.is_there(line.variant_id) || line.counted != line.expected {
                    goods.stocked(line.variant_id)?
                } else {
                    Traits::unknown(line.variant_id)
                };
                let (lot_field, day) =
                    (format!("lines.{at}.lot"), format!("lines.{at}.lot.expires_on"));
                let fields = LotFields { lot: &lot_field, expires_on: &day };
                let line = Counted {
                    slot,
                    info,
                    lot: lot.as_ref(),
                    counted: line.counted,
                    expected: line.expected,
                    sequence: line.sequence,
                    fields,
                };
                correct(&mut book, &line, &paper)?;
            }
            if !take_held {
                book.spares_orders()?;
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
        let who = &Who::of(principal);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before =
                self.open_count(&transaction, principal, &INVENTORY_ADJUST, id, expected).await?;
            let row = self
                .close_count(&transaction, tenant, who, before, count_status::CANCELLED)
                .await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Một dòng của file kiểm kê: đếm và ghi vào `book` (đã khoá dòng tồn của nó); bên gọi đóng `book`. `seen`: số sổ mà người đếm nhìn thấy, và số thứ tự sổ lúc đó; không nêu thì lấy số hiện tại.
    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn count_one(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        book: &mut Book<'_>,
        house: &Warehouse,
        info: &Traits,
        line: CountLineInput,
        seen: Option<(i64, i64)>,
        reference: Option<String>,
    ) -> Result<(), Error> {
        let slot = Slot { variant_id: line.variant_id, warehouse_id: house.id };
        let code = line.lot.as_ref().map(|lot| lot.code.as_str()).unwrap_or_default();
        let latest = book.stock(slot).map_or(0, |stock| stock.sequence);
        let now = (book.lot_by_code(slot, code).map_or(0, |lot| lot.on_hand), latest);
        let (expected, sequence) = seen.unwrap_or(now);
        if sequence > latest {
            // Số này là chốt chặn trừ hai lần: gõ bừa số lớn thì không được qua.
            return Err(Error::validation(vec![FieldError::new(
                "sequence",
                "range",
                "must be as in the exported file",
            )]));
        }
        let input = MovementInput::made(house.id, kind::COUNT, reason::STOCK_COUNT, reference);
        let movement = movement(tenant, who, house, kind::COUNT, &input);
        let paper = Paper {
            kind: kind::COUNT,
            reason: input.reason,
            reference: input.reference,
            source_id: movement.id,
        };
        let line = Counted {
            slot,
            info,
            lot: line.lot.as_ref(),
            counted: line.counted,
            expected,
            sequence,
            fields: LOT_COLUMNS,
        };
        correct(book, &line, &paper)?;
        if line.difference() != 0 {
            self.record_movement(transaction, tenant, who, movement, 1).await?;
        }
        Ok(())
    }

    /// Phiếu còn mở, đã khoá, để sửa. Quyền điều chỉnh làm được mọi việc của quyền đếm.
    async fn open_count(
        &self,
        transaction: &TenantTx,
        principal: &Principal,
        permission: &'static ScopedPermission,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Count, Error> {
        let find = transaction.find::<Count>().filter(Count::ID.eq(id));
        let row = find.for_update().one().await?.ok_or_else(|| count_not_found(id))?;
        share_houses(transaction, [row.warehouse_id]).await?;
        let hidden = || count_not_found(id);
        if *permission == INVENTORY_COUNT {
            may_count(transaction, principal, row.org_id, hidden).await?;
        } else {
            UNIT.require_write_at(principal, transaction, permission, row.org_id, hidden).await?;
        }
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

/// Đếm được ở nút `org`: quyền đếm, hay quyền điều chỉnh (rộng hơn).
async fn may_count(
    transaction: &TenantTx,
    principal: &Principal,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    let adjusts = scope::allows(principal, transaction, &INVENTORY_ADJUST, org).await?;
    let permission = if adjusts { &INVENTORY_ADJUST } else { &INVENTORY_COUNT };
    UNIT.require_write_at(principal, transaction, permission, org, hidden).await
}

fn check_reasons(lines: &[CountLine], reasons: &[CountReason]) -> Result<(), Error> {
    let mut problems = Vec::new();
    for (at, one) in reasons.iter().enumerate() {
        if !lines.iter().any(|line| line.id == one.line_id) {
            problems.push(FieldError::new(
                format!("reasons.{at}.line_id"),
                "not_found",
                "must be a line of this stock count",
            ));
        }
        if !REASONS.contains(&one.reason.as_str()) {
            problems.push(
                FieldError::new(
                    format!("reasons.{at}.reason"),
                    "choice",
                    "must be one of: {reasons}",
                )
                .with_param("reasons", REASONS.join(", ")),
            );
        }
    }
    refuse(problems)
}
