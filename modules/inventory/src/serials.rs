//! Số sê-ri của từng chiếc: chiếc nào đang ở kho nào, đi theo đơn nào, từng qua đâu.
//!
//! **Ghi số là tuỳ chỗ, nhưng đã ghi thì phải đúng.** Kho nhập hàng mà chưa quét số thì vẫn bán được. Nhưng số chiếc đã ghi ở một lô không bao giờ hơn số hàng nằm
//! đó: khi hàng ra mà phần chưa ghi số không đủ, lệnh bị từ chối (`inventory.serials_required`) tới khi có người nói chiếc nào đi ([`Book::close`]).
//!
//! Mỗi chiếc có MỘT dòng ở mỗi kho nó từng qua. Trong một khách, một số của một biến thể chỉ nằm trong kho (hay trên đường) ở một chỗ; hai lệnh cùng ghi một số đi
//! lần lượt nhờ khoá theo biến thể, lấy SAU các dòng tồn.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use uuid::Uuid;

use crate::book::{Book, Missing, Paper, Slot, Taken, Who};
use crate::counts::lot_required;
use crate::entity::{
    Reservation, ReservationLine, Serial, SerialMove, Warehouse, hold_status, serial_state,
};
use crate::errors::{approvable, hold_not_found, refuse, serial_not_found, variant_not_found};
use crate::events::SerialsChanged;
use crate::hold_parts::shrink;
use crate::leaving::{Shift, follow_pieces, promised_before, spoken_for};
use crate::movements::{LINES_MAX, LotInput, check_line_count, outgoing};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_READ, INVENTORY_WRITE};
use crate::service::{InventoryService, UNIT, house_for, share_houses};
use crate::standing::{lines_of, standing};

const CODE_MAX: usize = 64;
/// Một lần chọn cho một biến thể. Lần sau THAY lần trước, nên trần này là đơn lớn nhất giao được bằng hàng ghi đủ số.
const PICKED_MAX: i64 = 5_000;

/// Số sê-ri viết hoa, không khoảng trắng thừa: `sn-01` và `SN-01` là một chiếc.
pub(crate) fn serial_code(raw: &str) -> String {
    raw.trim().to_uppercase()
}

/// Các số nêu ở `field`, đã chuẩn hoá; `most`: nhiều nhất bao nhiêu.
pub(crate) fn check_codes(
    field: &str,
    raw: &[String],
    most: i64,
    problems: &mut Vec<FieldError>,
) -> Vec<String> {
    let codes: Vec<String> = raw.iter().map(|raw| serial_code(raw)).collect();
    if i64::try_from(codes.len()).unwrap_or(i64::MAX) > most {
        problems.push(
            FieldError::new(field, "length", "must have at most {max} serial numbers")
                .with_param("max", most),
        );
    }
    let mut seen = HashSet::new();
    for (at, code) in codes.iter().enumerate() {
        let wrong =
            code.is_empty() || code.chars().count() > CODE_MAX || code.contains(char::is_control);
        if wrong {
            problems.push(
                FieldError::new(format!("{field}.{at}"), "length", "must be 1 to {max} characters")
                    .with_param("max", CODE_MAX),
            );
        } else if !seen.insert(code) {
            problems.push(FieldError::new(
                format!("{field}.{at}"),
                "repeated",
                "must be named once",
            ));
        }
    }
    codes
}

fn not_here(code: &str) -> Error {
    Error::conflict(
        "inventory.serial_not_here",
        "The serial number `{code}` cannot leave from here: it is not in this warehouse (or lot), or it was picked for another order.",
    )
    .with_param("code", code)
}

fn already_known(code: &str) -> Error {
    Error::conflict(
        "inventory.serial_in_stock",
        "The serial number `{code}` of this variant is already in stock, or on its way between two warehouses.",
    )
    .with_param("code", code)
}

/// Chiếc nào được chọn cho lần giữ `id` ở lô hàng không đi ra.
fn picked_elsewhere(code: &str) -> Error {
    Error::conflict(
        "inventory.serial_in_other_lot",
        "The serial number `{code}` cannot leave with this order now: fewer goods leave than were picked, the lots held for it still have enough, or its lot has none free or cannot be sold. Pick again exactly the pieces that leave now.",
    )
    .with_param("code", code)
}

fn count(serials: usize) -> i64 {
    i64::try_from(serials).unwrap_or(i64::MAX)
}

async fn remember(
    transaction: &TenantTx,
    serials: impl IntoIterator<Item = (TenantKey, Uuid)>,
    state: &str,
    source_id: Option<Uuid>,
) -> Result<(), Error> {
    let now = Timestamp::now();
    let moves = serials.into_iter().map(|(tenant_id, serial_id)| SerialMove {
        id: Uuid::now_v7(),
        tenant_id,
        serial_id,
        state: state.to_owned(),
        source_id,
        created_at: now,
    });
    transaction.insert_many(moves).exec().await.map(drop)
}

/// Khoá việc ghi số của các biến thể sắp nhận số, theo thứ tự ID: lệnh nhiều dòng gọi MỘT lần trước các [`arrive`], để hai lệnh không chờ nhau vòng tròn.
pub(crate) async fn lock_codes(
    transaction: &TenantTx,
    variants: impl IntoIterator<Item = Uuid>,
) -> Result<(), Error> {
    for variant_id in variants.into_iter().collect::<BTreeSet<_>>() {
        transaction.lock_key(&format!("inventory.serial:{variant_id}")).await?;
    }
    Ok(())
}

/// Các chiếc `codes` vào lô `lot_id` (đã khoá dòng tồn trong `book`).
pub(crate) async fn arrive(
    transaction: &TenantTx,
    tenant: &TenantContext,
    book: &mut Book<'_>,
    slot: Slot,
    lot_id: Uuid,
    codes: &[String],
    source_id: Option<Uuid>,
) -> Result<(), Error> {
    if codes.is_empty() {
        return Ok(());
    }
    let mut seen = HashSet::new();
    // Hai dòng của một file có thể nêu cùng một số; lệnh khác thì đã bị từ chối lúc kiểm đầu vào.
    if let Some(twice) = codes.iter().find(|code| !seen.insert(code.as_str())) {
        return Err(already_known(twice));
    }
    lock_codes(transaction, [slot.variant_id]).await?;
    let find = transaction.find::<Serial>().filter(Serial::VARIANT_ID.eq(slot.variant_id));
    let known = find.filter(Serial::CODE.is_in(codes.iter().cloned())).all().await?;
    let here = [serial_state::IN_STOCK, serial_state::IN_TRANSIT];
    if let Some(known) = known.iter().find(|known| here.contains(&known.state.as_str())) {
        return Err(already_known(&known.code));
    }
    let org_id = book.stock(slot).map(|stock| stock.org_id);
    let org_id = org_id.ok_or_else(|| Error::internal("a serial number without its stock"))?;
    let now = Timestamp::now();
    let mut fresh = Vec::new();
    let mut back = Vec::new();
    for code in codes {
        let own = |row: &&Serial| row.code == *code && row.warehouse_id == slot.warehouse_id;
        if let Some(row) = known.iter().find(own) {
            back.push(row.id);
            continue;
        }
        fresh.push(Serial {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id,
            warehouse_id: slot.warehouse_id,
            variant_id: slot.variant_id,
            lot_id,
            code: code.clone(),
            state: serial_state::IN_STOCK.to_owned(),
            hold_id: None,
            transfer_line_id: None,
            created_at: now,
            updated_at: now,
        });
    }
    let update = transaction
        .update::<Serial>()
        .set(Serial::STATE, serial_state::IN_STOCK.to_owned())
        .set(Serial::LOT_ID, lot_id)
        .set(Serial::HOLD_ID, None)
        .set(Serial::TRANSFER_LINE_ID, None)
        .set(Serial::UPDATED_AT, now);
    update.filter(Serial::ID.is_in(back.iter().copied())).exec().await?;
    let key = TenantKey::new(tenant.id());
    let ids: Vec<_> = back.into_iter().chain(fresh.iter().map(|row| row.id)).collect();
    transaction.insert_many(fresh).exec().await?;
    let ids = ids.into_iter().map(|id| (key, id));
    remember(transaction, ids, serial_state::IN_STOCK, source_id).await?;
    book.count_serials(slot, lot_id, count(codes.len()))
}

/// Những chiếc đang nằm trong kho rời đi. `to`: trạng thái mới, dòng phiếu chuyển nó đi theo.
pub(crate) async fn leave(
    transaction: &TenantTx,
    book: &mut Book<'_>,
    serials: &[Serial],
    to: &str,
    transfer_line_id: Option<Uuid>,
    source_id: Option<Uuid>,
) -> Result<(), Error> {
    if serials.is_empty() {
        return Ok(());
    }
    change_state(transaction, serials, to, transfer_line_id, source_id).await?;
    for serial in serials {
        let slot = Slot { variant_id: serial.variant_id, warehouse_id: serial.warehouse_id };
        book.count_serials(slot, serial.lot_id, -1)?;
    }
    Ok(())
}

/// Đổi trạng thái của những chiếc KHÔNG nằm trong kho (hay vừa rời đi).
pub(crate) async fn change_state(
    transaction: &TenantTx,
    serials: &[Serial],
    to: &str,
    transfer_line_id: Option<Uuid>,
    source_id: Option<Uuid>,
) -> Result<(), Error> {
    let mut update = transaction
        .update::<Serial>()
        .set(Serial::STATE, to.to_owned())
        .set(Serial::TRANSFER_LINE_ID, transfer_line_id)
        .set(Serial::UPDATED_AT, Timestamp::now());
    if to != serial_state::SOLD {
        update = update.set(Serial::HOLD_ID, None);
    }
    update.filter(Serial::ID.is_in(serials.iter().map(|serial| serial.id))).exec().await?;
    let ids = serials.iter().map(|serial| (serial.tenant_id, serial.id));
    remember(transaction, ids, to, source_id).await
}

/// Những chiếc đang đi theo các dòng phiếu chuyển `lines`.
pub(crate) async fn travelling(
    transaction: &TenantTx,
    lines: impl IntoIterator<Item = Uuid>,
) -> Result<Vec<Serial>, Error> {
    let find = transaction.find::<Serial>();
    let find = find.filter(Serial::TRANSFER_LINE_ID.is_in(lines.into_iter().map(Some)));
    let find = find.filter(Serial::STATE.eq(serial_state::IN_TRANSIT.to_owned()));
    find.order_asc(Serial::ID).all().await
}

/// Những chiếc đang trên đường quay về đúng lô chúng đã rời. Không ai khác ghi được số của chúng trong lúc đó ([`arrive`]), nên không phải xét trùng.
pub(crate) async fn come_back(
    transaction: &TenantTx,
    book: &mut Book<'_>,
    serials: &[Serial],
    source_id: Uuid,
) -> Result<(), Error> {
    if serials.is_empty() {
        return Ok(());
    }
    change_state(transaction, serials, serial_state::IN_STOCK, None, Some(source_id)).await?;
    for serial in serials {
        let slot = Slot { variant_id: serial.variant_id, warehouse_id: serial.warehouse_id };
        book.count_serials(slot, serial.lot_id, 1)?;
    }
    Ok(())
}

/// Lấy hàng ra, có nêu số của vài chiếc: những chiếc đó đi trước, từ đúng lô của chúng, phần còn lại theo hạn gần nhất. Trả hàng đã lấy và các chiếc đã nêu;
/// bên gọi ghi chúng đi đâu ([`leave`]).
#[expect(clippy::too_many_arguments)]
pub(crate) async fn take_named(
    transaction: &TenantTx,
    book: &mut Book<'_>,
    slot: Slot,
    lot: Option<&LotInput>,
    quantity: i64,
    codes: &[String],
    take_held: bool,
    paper: &Paper,
) -> Result<(Vec<Taken>, Vec<Serial>), Error> {
    let lot_id = outgoing(book, slot, lot)?;
    let find = transaction.find::<Serial>().filter(Serial::WAREHOUSE_ID.eq(slot.warehouse_id));
    let find = find.filter(Serial::VARIANT_ID.eq(slot.variant_id));
    let found = match codes {
        [] => Vec::new(),
        codes => find.filter(Serial::CODE.is_in(codes.iter().cloned())).all().await?,
    };
    let mut by_lot: BTreeMap<Uuid, i64> = BTreeMap::new();
    for code in codes {
        let serial = found.iter().find(|serial| serial.code == *code);
        let serial = serial
            .filter(|serial| serial.state == serial_state::IN_STOCK && serial.hold_id.is_none())
            .filter(|serial| lot_id.is_none_or(|lot_id| lot_id == serial.lot_id))
            .ok_or_else(|| not_here(code))?;
        *by_lot.entry(serial.lot_id).or_default() += 1;
    }
    let mut taken = Vec::new();
    for (lot_id, part) in by_lot {
        taken.extend(book.take(slot, Some(lot_id), part, take_held, paper)?);
    }
    let rest = quantity - count(codes.len());
    if rest > 0 {
        taken.extend(book.take(slot, lot_id, rest, take_held, paper)?);
    }
    Ok((taken, found))
}

/// Các chiếc đang để dành cho lần giữ `hold_id`.
pub(crate) async fn picked(transaction: &TenantTx, hold_id: Uuid) -> Result<Vec<Serial>, Error> {
    let find = transaction.find::<Serial>().filter(Serial::HOLD_ID.eq(Some(hold_id)));
    let find = find.filter(Serial::STATE.eq(serial_state::IN_STOCK.to_owned()));
    find.order_asc(Serial::ID).all().await
}

/// Thôi để dành.
pub(crate) async fn unpick(
    transaction: &TenantTx,
    serials: impl IntoIterator<Item = Uuid>,
) -> Result<(), Error> {
    let update = transaction.update::<Serial>().set(Serial::HOLD_ID, None);
    let update = update.set(Serial::UPDATED_AT, Timestamp::now());
    update.filter(Serial::ID.is_in(serials)).exec().await.map(drop)
}

/// Ghi các phần giữ đã dời lô vào dòng của lần giữ.
async fn shift(transaction: &TenantTx, shifts: Vec<Shift>) -> Result<(), Error> {
    let mut left: BTreeMap<Uuid, i64> = BTreeMap::new();
    for Shift { line, lot_id, quantity } in shifts {
        let left = left.entry(line.id).or_insert(line.quantity);
        *left -= quantity;
        shrink(transaction, line.id, *left).await?;
        // Số thứ tự của dòng gốc: đơn này vẫn tới trước như cũ.
        let moved = ReservationLine { id: Uuid::now_v7(), lot_id, quantity, ..line };
        transaction.insert(moved).exec().await?;
    }
    Ok(())
}

/// Hàng của lần giữ `hold_id` vừa đi: các chiếc `serials` đã chọn cho nó đi cùng. `gone`: bao nhiêu cái đã đi ở mỗi lô.
pub(crate) async fn go_with_hold(
    transaction: &TenantTx,
    book: &mut Book<'_>,
    hold_id: Uuid,
    serials: &[Serial],
    gone: &BTreeMap<Uuid, i64>,
) -> Result<(), Error> {
    let mut left = gone.clone();
    for serial in serials {
        match left.get_mut(&serial.lot_id) {
            Some(left) if *left > 0 => *left -= 1,
            _ => return Err(picked_elsewhere(&serial.code)),
        }
    }
    leave(transaction, book, serials, serial_state::SOLD, None, Some(hold_id)).await
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SerialFilter {
    pub org_id: Option<Uuid>,
    pub warehouse_id: Option<Uuid>,
    pub variant_id: Option<Uuid>,
    pub state: Option<String>,
    pub code: Option<String>,
    pub hold_id: Option<Uuid>,
}

/// Các chiếc của một biến thể nêu trong một lệnh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NamedPieces {
    pub variant_id: Uuid,
    pub codes: Vec<String>,
}

impl InventoryService {
    pub(crate) async fn list_serials(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &SerialFilter,
        page: &PageRequest,
    ) -> Result<Page<Serial>, Error> {
        let no_owner: Option<Col<Serial, Uuid>> = None;
        let allowed = principal.scope(&INVENTORY_READ, Serial::ORG_ID, no_owner)?;
        let read = tenant.db().read_latest();
        let mut find = read.find::<Serial>().filter(allowed);
        if let Some(id) = filter.org_id {
            find = find.filter(Serial::ORG_ID.eq(id));
        }
        if let Some(id) = filter.warehouse_id {
            find = find.filter(Serial::WAREHOUSE_ID.eq(id));
        }
        if let Some(id) = filter.variant_id {
            find = find.filter(Serial::VARIANT_ID.eq(id));
        }
        if let Some(state) = &filter.state {
            find = find.filter(Serial::STATE.eq(state.clone()));
        }
        if let Some(code) = &filter.code {
            find = find.filter(Serial::CODE.eq(serial_code(code)));
        }
        if let Some(id) = filter.hold_id {
            find = find.filter(Serial::HOLD_ID.eq(Some(id)));
        }
        find.page(Serial::ID, page).await
    }

    /// Chiếc `id` đã qua những đâu, ở kho của dòng này.
    pub(crate) async fn list_serial_moves(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<SerialMove>, Error> {
        let read = tenant.db().read_latest();
        let row = read.find::<Serial>().filter(Serial::ID.eq(id)).one().await?;
        let row = row.ok_or_else(|| serial_not_found(id))?;
        let hidden = || serial_not_found(id);
        scope::read(principal, &read, &INVENTORY_READ, row.org_id, hidden).await?;
        let find = read.find::<SerialMove>().filter(SerialMove::SERIAL_ID.eq(id));
        find.page(SerialMove::ID, page).await
    }

    /// Ghi số cho hàng ĐANG nằm trong kho. Trả bao nhiêu chiếc của lô đó còn chưa có số.
    pub(crate) async fn register_serials(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        warehouse_id: Uuid,
        variant_id: Uuid,
        lot: Option<LotInput>,
        codes: &[String],
    ) -> Result<i64, Error> {
        let (codes, lot) = checked(codes, lot)?;
        let (codes, lot) = (&codes, &lot);
        let who = &Who::of(principal);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let house = house_for(&transaction, principal, &INVENTORY_WRITE, warehouse_id).await?;
            let slot = Slot { variant_id, warehouse_id };
            let lot = lot.as_ref();
            let left = self.register(&transaction, tenant, who, &house, slot, lot, codes).await?;
            transaction.commit().await?;
            Ok(left)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Phần ghi của [`register_serials`](Self::register_serials), cho cả file nhập. `codes`, `lot` đã kiểm.
    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn register(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        house: &Warehouse,
        slot: Slot,
        lot: Option<&LotInput>,
        codes: &[String],
    ) -> Result<i64, Error> {
        let variant_id = slot.variant_id;
        let variants = BTreeSet::from([variant_id]);
        let houses = std::slice::from_ref(house);
        let missing = Missing::Skip;
        let mut book =
            Book::open(transaction, tenant, &self.outbox, who, houses, &variants, missing).await?;
        let named = outgoing(&book, slot, lot)?;
        let empty = || book.lot_by_code(slot, "").map(|lot| lot.id);
        let lot_id = named.or_else(empty).ok_or_else(|| match book.has_lots(slot) {
            true => Error::validation(vec![lot_required("lot")]),
            false => variant_not_found(variant_id),
        })?;
        arrive(transaction, tenant, &mut book, slot, lot_id, codes, None).await?;
        let left = book.lot(slot, lot_id).map_or(0, |lot| lot.on_hand - lot.serials);
        if left < 0 {
            return Err(Error::conflict(
                "inventory.more_serials_than_goods",
                "More serial numbers than goods: {extra} too many for what is in this warehouse (or lot).",
            )
            .with_param("extra", -left));
        }
        self.serials_event(transaction, tenant, who, house, variant_id, "registered", codes)
            .await?;
        book.close().await?;
        Ok(left)
    }

    /// Gỡ số ghi nhầm: hàng vẫn ở đó, chỉ là chưa có số.
    pub(crate) async fn remove_serials(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        warehouse_id: Uuid,
        variant_id: Uuid,
        codes: &[String],
    ) -> Result<i64, Error> {
        approvable(principal)?;
        let (codes, _) = checked(codes, None)?;
        let codes = &codes;
        let who = &Who::of(principal);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let house = house_for(&transaction, principal, &INVENTORY_ADJUST, warehouse_id).await?;
            let mut book = Book::open(
                &transaction,
                tenant,
                &self.outbox,
                who,
                std::slice::from_ref(&house),
                &BTreeSet::from([variant_id]),
                Missing::Skip,
            )
            .await?;
            let find = transaction.find::<Serial>().filter(Serial::WAREHOUSE_ID.eq(warehouse_id));
            let find = find.filter(Serial::VARIANT_ID.eq(variant_id));
            let find = find.filter(Serial::STATE.eq(serial_state::IN_STOCK.to_owned()));
            let rows = find.filter(Serial::CODE.is_in(codes.iter().cloned())).all().await?;
            if let Some(code) = codes
                .iter()
                .find(|code| !rows.iter().any(|row| row.code == **code && row.hold_id.is_none()))
            {
                return Err(not_here(code));
            }
            leave(&transaction, &mut book, &rows, serial_state::GONE, None, None).await?;
            self.serials_event(&transaction, tenant, who, &house, variant_id, "removed", codes)
                .await?;
            book.close().await?;
            transaction.commit().await?;
            Ok(count(codes.len()))
        };
        tenant.db().write_with_retry(work).await
    }

    /// Chọn những chiếc ở kho `warehouse_id` sẽ đi theo lần giữ `id`; thay mọi lựa chọn trước đó của nó ở kho này. Được cả với lần giữ của `orders`: chiếc nào đi là
    /// việc của người lấy hàng, đơn không đổi gì.
    pub(crate) async fn pick_serials(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        warehouse_id: Uuid,
        pieces: Vec<NamedPieces>,
    ) -> Result<i64, Error> {
        let mut problems = Vec::new();
        let mut wanted: BTreeMap<Uuid, Vec<String>> = BTreeMap::new();
        // Rỗng là bỏ chọn hết.
        if !pieces.is_empty() {
            check_line_count(pieces.len(), &mut problems);
            refuse(std::mem::take(&mut problems))?;
        }
        for (at, piece) in pieces.iter().enumerate() {
            let field = format!("lines.{at}.serials");
            let codes = check_codes(&field, &piece.codes, PICKED_MAX, &mut problems);
            if wanted.insert(piece.variant_id, codes).is_some() {
                let field = format!("lines.{at}.variant_id");
                problems.push(FieldError::new(field, "repeated", "must be named once"));
            }
        }
        refuse(problems)?;
        let (wanted, who) = (&wanted, &Who::of(principal));
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let find = transaction.find::<Reservation>().filter(Reservation::ID.eq(id));
            let row = find.for_update().one().await?.ok_or_else(hold_not_found)?;
            let houses = share_houses(&transaction, [warehouse_id]).await?;
            let lines = lines_of(&transaction, id).await?;
            let row = standing(row, &lines);
            let held = lines.iter().filter(|line| line.warehouse_id == warehouse_id);
            let held: Vec<_> =
                held.filter(|line| line.status == hold_status::HELD).cloned().collect();
            let house = houses.into_iter().next().ok_or_else(hold_not_found)?;
            // Lần giữ không có gì ở kho này thì như không có: người của kho đọc được nó là nhờ hàng của nó ở đây.
            if !lines.iter().any(|line| line.warehouse_id == warehouse_id) {
                return Err(hold_not_found());
            }
            // Nút đang khoá vẫn giao được hàng đã giữ, nên vẫn chọn chiếc cho nó được.
            let org = house.org_id;
            UNIT.require_at(principal, &transaction, &INVENTORY_WRITE, org, hold_not_found).await?;
            if held.is_empty() {
                return Err(Error::conflict(
                    "inventory.hold_closed",
                    "The hold `{key}` is over: it is `{status}`.",
                )
                .with_param("key", &row.key)
                .with_param("status", &row.status));
            }
            let stocks = held.iter().map(|line| line.stock_id);
            let mut book = Book::open_rows(&transaction, tenant, &self.outbox, who, stocks).await?;
            let before = picked(&transaction, id).await?;
            let own = before.iter().filter(|serial| serial.warehouse_id == warehouse_id);
            unpick(&transaction, own.map(|serial| serial.id)).await?;
            for (variant_id, codes) in wanted {
                let find = transaction.find::<Serial>();
                let find = find.filter(Serial::WAREHOUSE_ID.eq(warehouse_id));
                let find = find.filter(Serial::VARIANT_ID.eq(*variant_id));
                let found = find.filter(Serial::CODE.is_in(codes.iter().cloned())).all().await?;
                let slot = Slot { variant_id: *variant_id, warehouse_id };
                let mut pieces: BTreeMap<Uuid, i64> = BTreeMap::new();
                let mut ids = Vec::new();
                for code in codes {
                    let serial = found.iter().find(|serial| serial.code == *code);
                    let free = |serial: &&Serial| {
                        serial.state == serial_state::IN_STOCK
                            && serial.hold_id.is_none_or(|hold| hold == id)
                    };
                    let serial = serial.filter(free).ok_or_else(|| not_here(code))?;
                    *pieces.entry(serial.lot_id).or_default() += 1;
                    ids.push(serial.id);
                }
                let own = held.iter().filter(|line| line.variant_id == *variant_id).cloned();
                let own: Vec<_> = own.collect();
                let others = spoken_for(&transaction, id, &own).await?;
                let earlier = promised_before(&transaction, &book, &own).await?;
                let shifts =
                    follow_pieces(&mut book, &row, slot, &own, &others, &earlier, &pieces)?;
                let shifts = shifts.map_err(|lot_id| {
                    let named = found.iter().find(|serial| serial.lot_id == lot_id);
                    picked_elsewhere(named.map_or("", |serial| &serial.code))
                })?;
                shift(&transaction, shifts).await?;
                let update = transaction.update::<Serial>().set(Serial::HOLD_ID, Some(id));
                let update = update.set(Serial::UPDATED_AT, Timestamp::now());
                update.filter(Serial::ID.is_in(ids)).exec().await?;
                self.serials_event(&transaction, tenant, who, &house, *variant_id, "picked", codes)
                    .await?;
            }
            book.close().await?;
            transaction.commit().await?;
            Ok(wanted.values().map(|codes| count(codes.len())).sum())
        };
        tenant.db().write_with_retry(work).await
    }

    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn serials_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        house: &crate::entity::Warehouse,
        variant_id: Uuid,
        what: &str,
        codes: &[String],
    ) -> Result<(), Error> {
        let event = SerialsChanged {
            org_id: house.org_id,
            warehouse_id: house.id,
            variant_id,
            what: what.to_owned(),
            pieces: count(codes.len()),
        };
        let subject = Some(format!("inventory.warehouse:{}", house.id));
        self.outbox.record(transaction, tenant, who.actor, subject, &event).await
    }
}

fn checked(
    codes: &[String],
    lot: Option<LotInput>,
) -> Result<(Vec<String>, Option<LotInput>), Error> {
    let mut problems = Vec::new();
    if codes.is_empty() {
        problems.push(FieldError::new("serials", "required", "must name at least one"));
    }
    let codes = check_codes("serials", codes, count(LINES_MAX), &mut problems);
    let lot = crate::movements::check_lot("lot", lot, &mut problems);
    refuse(problems)?;
    Ok((codes, lot))
}
