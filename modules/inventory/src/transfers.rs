//! Chuyển kho: gửi (trừ ở kho đi) rồi nhận (vào kho đến, một hay nhiều lần) hay huỷ (phần chưa nhận về kho đi). Đang đi đường thì hàng ở phiếu, không ở kho nào.
//! Nhận thiếu, thừa: `settle.rs`.
//!
//! Mỗi dòng phiếu luôn đủ: số đã gửi = đã nhận + đã về kho đi + coi là mất + còn thiếu ([`TransferLine::missing`]). Giá vốn đi cùng hàng.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Executor, Queries as _, TenantKey, TenantLatest, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use uuid::Uuid;

use crate::book::{Book, Cost, Delta, LotFacts, Missing, Paper, QUANTITY_MAX, Slot, Who};
use crate::covered::{Way, refuse_covered};
use crate::entity::{
    Serial, Transfer, TransferLine, Warehouse, kind, serial_state, transfer_status,
};
use crate::errors::{by_a_person, refuse, text, transfer_not_found, warehouse_not_found};
use crate::events::{TransferChanged, TransferSnapshot};
use crate::movements::{
    LotInput, NOTE_MAX, REFERENCE_MAX, check_line_count, check_lot, check_quantity, reason,
};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_READ, INVENTORY_WRITE};
use crate::requests::{Once, TRANSFER};
use crate::serials::{
    arrive, change_state, check_codes, come_back, leave, lock_codes, take_named, travelling,
};
use crate::service::{InventoryService, house_for, next_version, share_houses, unchanged};
use crate::worth::Worth;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransferLineInput {
    pub variant_id: Uuid,
    pub quantity: i64,
    /// Mã lô; không nêu thì lô gần hết hạn nhất đi trước.
    pub lot: Option<String>,
    pub serials: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransferInput {
    pub from_warehouse_id: Uuid,
    pub to_warehouse_id: Uuid,
    pub reference: Option<String>,
    pub note: Option<String>,
    pub lines: Vec<TransferLineInput>,
}

/// Số thật vừa về của một dòng phiếu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReceivedLine {
    pub line_id: Uuid,
    pub received: i64,
    /// Những chiếc vừa về, khi không phải cả dòng.
    pub serials: Vec<String>,
}

/// Một lần nhận hàng.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Receiving {
    pub lines: Vec<ReceivedLine>,
    /// Còn chuyến sau: chỉ dòng nêu ở trên là đã về. Không thì dòng không nêu là về đủ, và phiếu xong.
    pub more_coming: bool,
    /// Nhận cả khi về nhiều hơn số đã gửi.
    pub accept_extra: bool,
}

/// Phiếu nhìn từ phía nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    /// Hàng tới kho mình.
    Incoming,
    /// Hàng rời kho mình.
    Outgoing,
}

fn check(input: TransferInput) -> Result<(TransferInput, Vec<Option<LotInput>>), Error> {
    let mut problems = Vec::new();
    let reference = text("reference", input.reference, REFERENCE_MAX, &mut problems);
    let note = text("note", input.note, NOTE_MAX, &mut problems);
    if input.from_warehouse_id == input.to_warehouse_id {
        problems.push(FieldError::new(
            "to_warehouse_id",
            "same",
            "must be another warehouse than the one the goods leave",
        ));
    }
    check_line_count(input.lines.len(), &mut problems);
    let mut lots = Vec::new();
    let mut serials = Vec::new();
    let mut seen = HashSet::new();
    for (at, line) in input.lines.iter().enumerate() {
        check_quantity(format!("lines.{at}.quantity"), line.quantity, &mut problems);
        let lot = line.lot.clone().map(|code| LotInput { code, ..LotInput::default() });
        lots.push(check_lot(&format!("lines.{at}.lot"), lot, &mut problems));
        let field = format!("lines.{at}.serials");
        let codes = check_codes(&field, &line.serials, line.quantity, &mut problems);
        // Trong một dòng thì `check_codes` đã xét; đây là một chiếc nêu ở hai dòng.
        let own: HashSet<&String> = codes.iter().collect();
        if own.into_iter().any(|code| !seen.insert((line.variant_id, code.clone()))) {
            problems.push(FieldError::new(field, "repeated", "must be named once"));
        }
        serials.push(codes);
    }
    refuse(problems)?;
    let lines = input.lines.into_iter().zip(serials);
    let lines = lines.map(|(line, serials)| TransferLineInput { serials, ..line }).collect();
    Ok((TransferInput { reference, note, lines, ..input }, lots))
}

/// Các dòng của những phiếu `ids`, theo ID.
pub(crate) async fn lines_of(
    read: &TenantLatest<'_>,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, Vec<TransferLine>>, Error> {
    let find = read.find::<TransferLine>().filter(TransferLine::TRANSFER_ID.is_in(ids));
    let mut lines: HashMap<Uuid, Vec<TransferLine>> = HashMap::new();
    for line in find.order_asc(TransferLine::ID).all().await? {
        lines.entry(line.transfer_id).or_default().push(line);
    }
    Ok(lines)
}

impl InventoryService {
    pub(crate) async fn list_transfers(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        direction: Direction,
        status: Option<&str>,
        discrepancy: Option<bool>,
        page: &PageRequest,
    ) -> Result<Page<Transfer>, Error> {
        let no_owner: Option<Col<Transfer, Uuid>> = None;
        let unit = match direction {
            Direction::Incoming => Transfer::TO_ORG_ID,
            Direction::Outgoing => Transfer::ORG_ID,
        };
        let allowed = principal.scope(&INVENTORY_READ, unit, no_owner)?;
        let read = tenant.db().read();
        let mut find = read.find::<Transfer>().filter(allowed);
        if let Some(status) = status {
            find = find.filter(Transfer::STATUS.eq(status.to_owned()));
        }
        if let Some(discrepancy) = discrepancy {
            find = find.filter(Transfer::DISCREPANCY.eq(discrepancy));
        }
        find.page(Transfer::ID, page).await
    }

    /// Phiếu `id`: người đọc được một trong hai kho thì đọc được phiếu.
    pub(crate) async fn get_transfer(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Transfer, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Transfer>().filter(Transfer::ID.eq(id));
        let row = find.one().await?.ok_or_else(|| transfer_not_found(id))?;
        if !scope::allows(principal, &read, &INVENTORY_READ, row.org_id).await? {
            let hidden = || transfer_not_found(id);
            scope::read(principal, &read, &INVENTORY_READ, row.to_org_id, hidden).await?;
        }
        Ok(row)
    }

    /// Gửi hàng đi: trừ ở kho đi ngay.
    pub(crate) async fn send_transfer(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: Option<String>,
        input: TransferInput,
    ) -> Result<Transfer, Error> {
        let (input, lots) = check(input)?;
        let once = &Once::new(TRANSFER, key.as_deref(), &input)?;
        let from_org = self
            .unit_of_house(tenant, principal, &INVENTORY_WRITE, input.from_warehouse_id)
            .await?;
        let read = tenant.db().read_latest();
        if let Some(id) = once.done(&read, input.from_warehouse_id).await? {
            let find = read.find::<Transfer>().filter(Transfer::ID.eq(id));
            return find.one().await?.ok_or_else(|| transfer_not_found(id));
        }
        let to = input.to_warehouse_id;
        let find = read.find::<Warehouse>().filter(Warehouse::ID.eq(to));
        let house = find.one().await?.ok_or_else(|| warehouse_not_found(to))?;
        destination(&read, tenant, principal, from_org, &house).await?;
        // Kho đến phải thấy được hàng, dù kho đi đang có nó: không thì hàng tới nơi mà không ai ở đó bán được. Hai kho cùng nút, hay kho đến cũng đang có sổ của nó thì
        // không thêm chỗ kẹt nào.
        let variants: BTreeSet<Uuid> = input.lines.iter().map(|line| line.variant_id).collect();
        let near = if house.org_id == from_org { input.from_warehouse_id } else { house.id };
        let there = self.lots_here(tenant, near, &variants).await?;
        let goods = self.goods_here(tenant, input.from_warehouse_id, variants).await?;
        let goods = goods.bound_for(&there);
        goods.ensure_seen_at(self.catalog.as_ref(), tenant, principal, house.org_id).await?;
        let who = Who::of(principal);
        let (input, lots, who) = (&input, &lots, &who);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            share_houses(&transaction, [input.from_warehouse_id, input.to_warehouse_id]).await?;
            let from =
                house_for(&transaction, principal, &INVENTORY_WRITE, input.from_warehouse_id)
                    .await?;
            let to = input.to_warehouse_id;
            let find = transaction.find::<Warehouse>().filter(Warehouse::ID.eq(to));
            let to = find.for_share().one().await?.ok_or_else(|| warehouse_not_found(to))?;
            destination(&transaction, tenant, principal, from.org_id, &to).await?;
            let now = Timestamp::now();
            let row = Transfer {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: from.org_id,
                from_warehouse_id: from.id,
                to_warehouse_id: to.id,
                to_org_id: to.org_id,
                status: transfer_status::IN_TRANSIT.to_owned(),
                reference: input.reference.clone(),
                note: input.note.clone(),
                created_by: who.user_id,
                created_by_kind: who.kind.clone(),
                sent_at: now,
                closed_at: None,
                closed_by: None,
                discrepancy: false,
                settled_at: None,
                settled_by: None,
                updated_at: now,
            };
            if let Some(id) = once.claim(&transaction, &from, row.id).await? {
                let find = transaction.find::<Transfer>().filter(Transfer::ID.eq(id));
                return find.one().await?.ok_or_else(|| transfer_not_found(id));
            }
            let variants = input.lines.iter().map(|line| line.variant_id).collect();
            let houses = std::slice::from_ref(&from);
            let mut book = Book::open(
                &transaction,
                tenant,
                &self.outbox,
                who,
                houses,
                &variants,
                Missing::Skip,
            )
            .await?;
            let paper = paper(kind::TRANSFER_OUT, reason::TRANSFER, &row);
            let mut gone: BTreeMap<(Uuid, Uuid), (i64, Worth)> = BTreeMap::new();
            let mut named: Vec<Serial> = Vec::new();
            for (line, lot) in input.lines.iter().zip(lots) {
                let slot = Slot { variant_id: line.variant_id, warehouse_id: from.id };
                let (quantity, codes) = (line.quantity, &line.serials);
                let lot = lot.as_ref();
                let (taken, serials) =
                    take_named(&transaction, &mut book, slot, lot, quantity, codes, false, &paper)
                        .await?;
                for part in taken {
                    let own = gone.entry((line.variant_id, part.lot_id));
                    let own = own.or_insert((0, Worth::UNKNOWN));
                    // Cùng một lô thì luôn cùng thứ tiền.
                    let worth = own.1.plus(part.worth);
                    let worth = worth.ok_or_else(|| Error::internal("a lot in two currencies"))?;
                    *own = (own.0 + part.quantity, worth);
                }
                named.extend(serials);
            }
            book.spares_orders()?;
            let mut lines = Vec::new();
            for ((variant_id, lot_id), (quantity, worth)) in gone {
                let slot = Slot { variant_id, warehouse_id: from.id };
                let lot = book.lot(slot, lot_id);
                let lot = lot.ok_or_else(|| Error::internal("a lot that was sent vanished"))?;
                lines.push(TransferLine {
                    id: Uuid::now_v7(),
                    tenant_id: row.tenant_id,
                    transfer_id: row.id,
                    to_warehouse_id: to.id,
                    variant_id,
                    lot_id,
                    lot_code: lot.code.clone(),
                    manufactured_on: lot.manufactured_on,
                    expires_on: lot.expires_on,
                    quantity,
                    received: None,
                    extra: 0,
                    returned: 0,
                    lost: 0,
                    sent_costed: worth.costed(),
                    sent_cost_minor: worth.minor(),
                    sent_cost_currency: worth.code(),
                    costed: worth.costed(),
                    cost_minor: worth.minor(),
                    cost_currency: worth.code(),
                    open: true,
                });
            }
            for line in &lines {
                let own = named.iter().filter(|serial| serial.lot_id == line.lot_id);
                let own: Vec<Serial> = own.cloned().collect();
                let (away, source) = (serial_state::IN_TRANSIT, Some(row.id));
                leave(&transaction, &mut book, &own, away, Some(line.id), source).await?;
            }
            transaction.insert(row.clone()).exec().await?;
            transaction.insert_many(lines).exec().await?;
            let change = Change::created(TransferSnapshot::of(&row));
            self.transfer_event(&transaction, tenant, who, &row, change).await?;
            book.close().await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Nhận hàng vào kho đến, cả phiếu hay một chuyến của nó. Dòng nhận thiếu khi phiếu đã xong thì phần thiếu nằm ở phiếu, chờ người của kho đi nói nó đi đâu (`settle.rs`).
    pub(crate) async fn receive_transfer(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: Receiving,
        expected: Option<Timestamp>,
    ) -> Result<Transfer, Error> {
        // Hàng thừa là hàng không có chứng từ: agent mà nhận được thì tự tạo tồn được.
        if input.accept_extra {
            by_a_person(principal)?;
        }
        let who = Who::of(principal);
        let input = check_receiving(input)?;
        let (input, who) = (&input, &who);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let (row, lines) = self.transfer_to_close(&transaction, principal, id, true).await?;
            unchanged(expected, row.updated_at)?;
            let counted = counted(&lines, input)?;
            let find = transaction.find::<Warehouse>();
            let house = find.filter(Warehouse::ID.eq(row.to_warehouse_id)).for_share().one();
            let house = house.await?.ok_or_else(|| warehouse_not_found(row.to_warehouse_id))?;
            let here = |line: &&TransferLine| counted.get(&line.id).is_some_and(|n| *n > 0);
            let variants: BTreeSet<Uuid> =
                lines.iter().filter(here).map(|line| line.variant_id).collect();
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
            let away = travelling(&transaction, lines.iter().map(|line| line.id)).await?;
            lock_codes(&transaction, away.iter().map(|serial| serial.variant_id)).await?;
            let paper = paper(kind::TRANSFER_IN, reason::TRANSFER, &row);
            let mut after = Vec::new();
            for (at, line) in lines.into_iter().enumerate() {
                let count = counted.get(&line.id).copied().unwrap_or(0);
                let left = line.missing();
                let (sent, extra) = (count.min(left), (count - left).max(0));
                let (worth, rest) = worth_of(&line)?.take(left, sent)?;
                if count > 0 {
                    let slot = Slot { variant_id: line.variant_id, warehouse_id: house.id };
                    let facts = LotFacts {
                        code: line.lot_code.clone(),
                        manufactured_on: line.manufactured_on,
                        expires_on: line.expires_on,
                    };
                    let lot_id = book.lot_again(slot, facts)?;
                    // Hàng thừa là hàng cùng lô mà kho đi đếm sót: đáng giá như phần đã ghi.
                    let at_start = Worth::read(
                        line.sent_costed,
                        line.sent_cost_minor,
                        line.sent_cost_currency.as_deref(),
                    )?;
                    let more = at_start.alike(line.quantity, extra)?;
                    let all = worth.plus(more).unwrap_or(worth);
                    book.apply(slot, lot_id, Delta::on_hand(count), &paper, Cost::Of(all))?;
                    let named = input.lines.iter().find(|one| one.line_id == line.id);
                    let named = named.map(|one| one.serials.as_slice()).unwrap_or_default();
                    let own = away.iter().filter(|one| one.transfer_line_id == Some(line.id));
                    let own = own.cloned().collect();
                    let own = arrived(at, own, named, left, sent)?;
                    let source = Some(row.id);
                    change_state(&transaction, &own, serial_state::MOVED, Some(line.id), source)
                        .await?;
                    let codes: Vec<String> = own.into_iter().map(|one| one.code).collect();
                    arrive(&transaction, tenant, &mut book, slot, lot_id, &codes, source).await?;
                }
                after.push(TransferLine {
                    received: Some(line.received.unwrap_or(0) + sent),
                    extra: line.extra + extra,
                    costed: rest.costed(),
                    cost_minor: rest.minor(),
                    cost_currency: rest.code(),
                    ..line
                });
            }
            let done = !input.more_coming || after.iter().all(|line| line.missing() == 0);
            let row = self.save_transfer(&transaction, tenant, who, row, after, done).await?;
            book.close().await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Huỷ phiếu đang đi đường: mọi thứ CHƯA nhận về đúng lô ở kho đi. Đã nhận một phần thì đây là nói phần còn lại đi đâu, như giải quyết chênh lệch; `despite_correction`
    /// (như ở [`Settling`](crate::settle::Settling)) cũng vậy. Hai việc đó cần `inventory.adjust` ở kho đi, và phải là người: lệnh này không có bước duyệt.
    pub(crate) async fn cancel_transfer(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        despite_correction: bool,
        expected: Option<Timestamp>,
    ) -> Result<Transfer, Error> {
        if despite_correction {
            by_a_person(principal)?;
        }
        let who = Who::of(principal);
        let who = &who;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let (row, lines) = self.transfer_to_close(&transaction, principal, id, false).await?;
            // Bấm nhận một chuyến không có cái nào thì vẫn là chưa nhận gì.
            let nothing = |line: &TransferLine| line.received.unwrap_or(0) == 0 && line.extra == 0;
            let untouched = lines.iter().all(nothing);
            if despite_correction || !untouched {
                by_a_person(principal)?;
                let at = scope::target(row.org_id);
                principal.require_write_at(&transaction, &INVENTORY_ADJUST, at).await?;
            }
            unchanged(expected, row.updated_at)?;
            let find = transaction.find::<Warehouse>();
            let house = find.filter(Warehouse::ID.eq(row.from_warehouse_id)).for_share().one();
            let house = house.await?.ok_or_else(|| warehouse_not_found(row.from_warehouse_id))?;
            let variants: BTreeSet<Uuid> = lines.iter().map(|line| line.variant_id).collect();
            let houses = std::slice::from_ref(&house);
            let mut book = Book::open(
                &transaction,
                tenant,
                &self.outbox,
                who,
                houses,
                &variants,
                Missing::Skip,
            )
            .await?;
            let paper = paper(kind::TRANSFER_IN, reason::TRANSFER_CANCELLED, &row);
            let mut after = Vec::new();
            for line in lines {
                let back = line.missing();
                if back > 0 {
                    let slot = Slot { variant_id: line.variant_id, warehouse_id: house.id };
                    if !despite_correction {
                        refuse_covered(&transaction, &book, slot, &line, Way::Back).await?;
                    }
                    let cost = Cost::Of(worth_of(&line)?);
                    book.apply(slot, line.lot_id, Delta::on_hand(back), &paper, cost)?;
                }
                after.push(TransferLine {
                    returned: line.returned + back,
                    costed: 0,
                    cost_minor: 0,
                    cost_currency: None,
                    ..line
                });
            }
            let serials = travelling(&transaction, after.iter().map(|line| line.id)).await?;
            come_back(&transaction, &mut book, &serials, row.id).await?;
            let row = if untouched {
                self.save_lines(&transaction, &after, false).await?;
                let status = transfer_status::CANCELLED;
                self.close_transfer(&transaction, tenant, who, row, status, false).await?
            } else {
                // Đã nhận một phần: phiếu xong với đúng phần đó.
                self.save_transfer(&transaction, tenant, who, row, after, true).await?
            };
            book.close().await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Ghi các dòng sau một lần nhận; `done`: phiếu xong. Thiếu hay thừa thì phiếu mang dấu chờ giải quyết.
    async fn save_transfer(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        row: Transfer,
        lines: Vec<TransferLine>,
        done: bool,
    ) -> Result<Transfer, Error> {
        self.save_lines(transaction, &lines, !done).await?;
        let status = if done { transfer_status::RECEIVED } else { transfer_status::IN_TRANSIT };
        let odd = done && lines.iter().any(|line| line.missing() > 0 || line.extra > 0);
        self.close_transfer(transaction, tenant, who, row, status, odd).await
    }

    /// Ghi số của các dòng; `open`: phiếu còn trên đường.
    pub(crate) async fn save_lines(
        &self,
        transaction: &TenantTx,
        lines: &[TransferLine],
        open: bool,
    ) -> Result<(), Error> {
        for line in lines {
            let update = transaction
                .update::<TransferLine>()
                .set(TransferLine::RECEIVED, line.received)
                .set(TransferLine::EXTRA, line.extra)
                .set(TransferLine::RETURNED, line.returned)
                .set(TransferLine::LOST, line.lost)
                .set(TransferLine::COSTED, line.costed)
                .set(TransferLine::COST_MINOR, line.cost_minor)
                .set(TransferLine::COST_CURRENCY, line.cost_currency.clone())
                .set(TransferLine::OPEN, open && line.missing() > 0);
            update.filter(TransferLine::ID.eq(line.id)).exec().await?;
        }
        Ok(())
    }

    /// Phiếu đang đi đường, đã khoá, kèm dòng của nó. Nhận cần quyền ở kho đến, huỷ cần quyền ở kho đi; người đọc được một trong hai kho thì
    /// thấy phiếu có thật.
    async fn transfer_to_close(
        &self,
        transaction: &TenantTx,
        principal: &Principal,
        id: Uuid,
        receiving: bool,
    ) -> Result<(Transfer, Vec<TransferLine>), Error> {
        let find = transaction.find::<Transfer>().filter(Transfer::ID.eq(id));
        let row = find.for_update().one().await?.ok_or_else(|| transfer_not_found(id))?;
        share_houses(transaction, [row.from_warehouse_id, row.to_warehouse_id]).await?;
        let unit = if receiving { row.to_org_id } else { row.org_id };
        let target = scope::target(unit);
        if let Err(error) = principal.require_write_at(transaction, &INVENTORY_WRITE, target).await
        {
            let seen = scope::allows(principal, transaction, &INVENTORY_READ, row.org_id).await?
                || scope::allows(principal, transaction, &INVENTORY_READ, row.to_org_id).await?;
            let hide = scope::is_scope_error(&error) && !seen;
            return Err(if hide { transfer_not_found(id) } else { error });
        }
        if row.status != transfer_status::IN_TRANSIT {
            return Err(Error::conflict(
                "inventory.transfer_closed",
                "The transfer is over: it is `{status}`.",
            )
            .with_param("status", &row.status));
        }
        let find = transaction.find::<TransferLine>().filter(TransferLine::TRANSFER_ID.eq(id));
        Ok((row, find.order_asc(TransferLine::ID).all().await?))
    }

    /// Ghi trạng thái sau một lệnh; còn `in_transit` thì phiếu chưa xong, chỉ đổi phiên bản.
    async fn close_transfer(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: Transfer,
        status: &str,
        discrepancy: bool,
    ) -> Result<Transfer, Error> {
        let done = status != transfer_status::IN_TRANSIT;
        let after = Transfer {
            status: status.to_owned(),
            closed_at: done.then(Timestamp::now),
            closed_by: if done { who.user_id } else { None },
            discrepancy,
            updated_at: next_version(before.updated_at),
            ..before.clone()
        };
        self.write_transfer(transaction, tenant, who, &before, after).await
    }

    pub(crate) async fn write_transfer(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: &Transfer,
        after: Transfer,
    ) -> Result<Transfer, Error> {
        let update = transaction
            .update::<Transfer>()
            .set(Transfer::STATUS, after.status.clone())
            .set(Transfer::CLOSED_AT, after.closed_at)
            .set(Transfer::CLOSED_BY, after.closed_by)
            .set(Transfer::DISCREPANCY, after.discrepancy)
            .set(Transfer::SETTLED_AT, after.settled_at)
            .set(Transfer::SETTLED_BY, after.settled_by)
            .set(Transfer::UPDATED_AT, after.updated_at);
        update.filter(Transfer::ID.eq(after.id)).exec().await?;
        let change = Change::updated(TransferSnapshot::of(before), TransferSnapshot::of(&after));
        self.transfer_event(transaction, tenant, who, &after, change).await?;
        Ok(after)
    }

    async fn transfer_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        row: &Transfer,
        change: Change<TransferSnapshot>,
    ) -> Result<(), Error> {
        let subject = Some(format!("inventory.transfer:{}", row.id));
        self.outbox.record(transaction, tenant, who.actor, subject, &TransferChanged(change)).await
    }
}

/// Kho đến phải đang bật, và người gửi đọc được nó hay nó ở nút trên của kho đi (`list_transfer_destinations`). Còn lại như không có.
async fn destination<D: Executor>(
    db: &D,
    tenant: &TenantContext,
    principal: &Principal,
    from_org: Uuid,
    house: &Warehouse,
) -> Result<(), Error> {
    let above = scope::chain(db, tenant, from_org).await?;
    if !above.contains(&house.org_id)
        && !scope::allows(principal, db, &INVENTORY_READ, house.org_id).await?
    {
        return Err(warehouse_not_found(house.id));
    }
    if !house.active {
        return Err(Error::conflict(
            "inventory.warehouse_off",
            "The warehouse `{code}` is turned off, so nothing can be sent to it.",
        )
        .with_param("code", &house.code));
    }
    Ok(())
}

fn check_receiving(input: Receiving) -> Result<Receiving, Error> {
    let mut problems = Vec::new();
    let mut lines = Vec::new();
    for (at, line) in input.lines.into_iter().enumerate() {
        let field = format!("lines.{at}.serials");
        let serials = check_codes(&field, &line.serials, line.received.max(0), &mut problems);
        lines.push(ReceivedLine { serials, ..line });
    }
    refuse(problems)?;
    Ok(Receiving { lines, ..input })
}

/// Bao nhiêu cái của mỗi dòng vừa về.
fn counted(lines: &[TransferLine], input: &Receiving) -> Result<HashMap<Uuid, i64>, Error> {
    let mut problems = Vec::new();
    let rest = |line: &TransferLine| if input.more_coming { 0 } else { line.missing() };
    let mut counted: HashMap<Uuid, i64> = lines.iter().map(|line| (line.id, rest(line))).collect();
    let mut seen = HashSet::new();
    for (at, one) in input.lines.iter().enumerate() {
        let field = format!("lines.{at}");
        let Some(line) = lines.iter().find(|line| line.id == one.line_id) else {
            problems.push(FieldError::new(
                format!("{field}.line_id"),
                "not_found",
                "must be a line of this transfer",
            ));
            continue;
        };
        let most = if input.accept_extra { QUANTITY_MAX } else { line.missing() };
        if !(0..=most).contains(&one.received) {
            problems.push(
                FieldError::new(
                    format!("{field}.received"),
                    "range",
                    "must be between 0 and the {sent} still on their way; send `accept_extra: true` when more arrived than was sent",
                )
                .with_param("sent", line.missing()),
            );
        } else if !seen.insert(one.line_id) {
            problems.push(FieldError::new(
                format!("{field}.line_id"),
                "repeated",
                "must be named once",
            ));
        } else {
            counted.insert(one.line_id, one.received);
        }
    }
    refuse(problems)?;
    Ok(counted)
}

/// Những chiếc vừa về trong `own` (còn trên đường của dòng thứ `at`): đúng các chiếc `named`. Không nêu mà cả dòng về đủ thì là mọi chiếc.
fn arrived(
    at: usize,
    own: Vec<Serial>,
    named: &[String],
    left: i64,
    sent: i64,
) -> Result<Vec<Serial>, Error> {
    let size = |some: &[Serial]| i64::try_from(some.len()).unwrap_or(i64::MAX);
    let field = format!("lines.{at}.serials");
    if named.is_empty() && sent == left {
        return Ok(own);
    }
    let all = size(&own);
    let found: Vec<Serial> = own.into_iter().filter(|one| named.contains(&one.code)).collect();
    if found.len() != named.len() || size(&found) > sent {
        return Err(Error::validation(vec![FieldError::new(
            field,
            "not_found",
            "must be serial numbers sent with this line, at most as many as arrived",
        )]));
    }
    // Phần còn trên đường phải đủ chỗ cho mọi chiếc chưa nêu: không thì có chiếc đã về mà không ai nói là chiếc nào.
    if all - size(&found) > left - sent {
        return Err(Error::validation(vec![FieldError::new(
            field,
            "required",
            "must name the serial numbers that arrived",
        )]));
    }
    Ok(found)
}

/// Giá vốn của phần chưa nhận.
pub(crate) fn worth_of(line: &TransferLine) -> Result<Worth, Error> {
    Worth::read(line.costed, line.cost_minor, line.cost_currency.as_deref())
}

pub(crate) fn paper(kind: &'static str, reason: &str, row: &Transfer) -> Paper {
    Paper { kind, reason: reason.to_owned(), reference: row.reference.clone(), source_id: row.id }
}
