//! Lần giữ đổi giữa chừng: giao một phần trước ([`InventoryService::commit_part`]), hay đổi thứ đang giữ ([`InventoryService::change_hold`]).

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::{HoldRequest, Quantity, Shortage};
use crate::book::{Book, Cost, Delta, Missing, Who};
use crate::entity::{Request, Reservation, ReservationLine, Warehouse, hold_status, kind};
use crate::goods;
use crate::holds::{add_up, asked, closed, hold_paper, holding_houses, same, set_aside, slot_of};
use crate::keys::{Key, checked};
use crate::leaving::{chosen, promised_before, share, spoken_for};
use crate::movements::reason;
use crate::serials::{picked, unpick};
use crate::service::{InventoryService, share_houses};
use crate::standing::{Locked, incomplete, is_elsewhere, lines_of, refuse_incomplete, standing};

/// Tên lệnh ở sổ khoá (`requests.rs`).
const PART: &str = "hold_part";
/// Cùng mã của lần giữ và dấu `:` vừa cột khoá.
const PART_KEY_MAX: usize = 60;

fn part_key_reused(key: &str) -> Error {
    Error::conflict(
        "inventory.part_key_reused",
        "The key `{key}` was already used for another part of this hold; use a new key.",
    )
    .with_param("key", key)
}

/// Xin nhiều hơn số còn giữ.
fn part_too_large(variant_id: Uuid, left: i64) -> Error {
    Error::conflict(
        "inventory.part_too_large",
        "More of the variant `{variant_id}` leaves than is still held: {left} too many.",
    )
    .with_param("variant_id", variant_id)
    .with_param("left", left)
}

fn already_left(variant_id: Uuid, gone: i64) -> Error {
    Error::conflict(
        "inventory.part_already_left",
        "{gone} of the variant `{variant_id}` already left for this hold, so it cannot hold fewer.",
    )
    .with_param("variant_id", variant_id)
    .with_param("gone", gone)
}

/// Lệnh giao phần này đã làm chưa. Khoá ghi ở MỌI kho của lần giữ: tách khách rồi thì bên nào gọi lại cũng thấy.
async fn known_part(
    transaction: &TenantTx,
    row: &Reservation,
    key: &str,
    asked: &str,
) -> Result<bool, Error> {
    let find = transaction.find::<Request>().filter(Request::COMMAND.eq(PART.to_owned()));
    let find = find.filter(Request::KEY.eq(format!("{}:{key}", row.id)));
    let known = find.all().await?;
    if known.iter().any(|known| known.asked != asked) {
        return Err(part_key_reused(key));
    }
    Ok(!known.is_empty())
}

async fn remember_part(
    transaction: &TenantTx,
    row: &Reservation,
    lines: &[ReservationLine],
    key: &str,
    asked: &str,
) -> Result<(), Error> {
    let houses: BTreeMap<Uuid, Uuid> =
        lines.iter().map(|line| (line.warehouse_id, line.org_id)).collect();
    let requests = houses.into_iter().map(|(warehouse_id, org_id)| Request {
        id: Uuid::now_v7(),
        tenant_id: row.tenant_id,
        org_id,
        warehouse_id,
        command: PART.to_owned(),
        key: format!("{}:{key}", row.id),
        asked: asked.to_owned(),
        document_id: row.id,
        created_at: Timestamp::now(),
    });
    transaction.insert_many(requests).exec().await.map(drop)
}

/// Đổi đơn có thể kéo thêm kho vào lần giữ: khoá của các phần đã giao phải có ở cả kho đó, không thì tách khách rồi, bên không có khoá sẽ trừ lần nữa.
async fn spread_parts(transaction: &TenantTx, row: &Reservation) -> Result<(), Error> {
    let find = transaction.find::<Request>().filter(Request::COMMAND.eq(PART.to_owned()));
    let known = find.filter(Request::DOCUMENT_ID.eq(row.id)).all().await?;
    if known.is_empty() {
        return Ok(());
    }
    let lines = lines_of(transaction, row.id).await?;
    let houses: BTreeMap<Uuid, Uuid> =
        lines.iter().map(|line| (line.warehouse_id, line.org_id)).collect();
    let keys: BTreeMap<&str, &Request> =
        known.iter().map(|known| (known.key.as_str(), known)).collect();
    let mut missing = Vec::new();
    for (key, request) in keys {
        for (warehouse_id, org_id) in &houses {
            if !known.iter().any(|one| one.key == key && one.warehouse_id == *warehouse_id) {
                missing.push(Request {
                    id: Uuid::now_v7(),
                    org_id: *org_id,
                    warehouse_id: *warehouse_id,
                    ..request.clone()
                });
            }
        }
    }
    transaction.insert_many(missing).exec().await.map(drop)
}

/// Giảm số của một dòng đang giữ còn `left`; 0 thì bỏ dòng.
pub(crate) async fn shrink(transaction: &TenantTx, id: Uuid, left: i64) -> Result<(), Error> {
    let own = ReservationLine::ID.eq(id);
    if left == 0 {
        return transaction.delete::<ReservationLine>().filter(own).exec().await.map(drop);
    }
    let update = transaction.update::<ReservationLine>().set(ReservationLine::QUANTITY, left);
    update.filter(own).exec().await.map(drop)
}

impl InventoryService {
    /// Trừ kho MỘT PHẦN của lần giữ; phần còn lại vẫn giữ. Gọi lại cùng `part_key` thì không trừ thêm. Các chiếc đã chọn (`pick_serials`) của những món đi lần này đi cùng.
    pub(crate) async fn commit_part(
        &self,
        tenant: &TenantContext,
        who: &Who,
        key: &Key,
        part_key: &str,
        lines: &[Quantity],
    ) -> Result<Reservation, Error> {
        let part_key = &checked(part_key, PART_KEY_MAX)?;
        let wanted = &add_up(lines)?;
        let asked = &sha256(&format!("{wanted:?}"));
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let Locked { row, stored, lines } = self.locked_hold(&transaction, key).await?;
            if known_part(&transaction, &row, part_key, asked).await? {
                return Ok(row);
            }
            if row.status != hold_status::HELD {
                return Err(closed(&row));
            }
            refuse_incomplete(&row, &lines)?;
            remember_part(&transaction, &row, &lines, part_key, asked).await?;
            let held: Vec<_> =
                lines.into_iter().filter(|line| line.status == hold_status::HELD).collect();
            let stocks = held.iter().filter(|line| wanted.contains_key(&line.variant_id));
            let stocks: Vec<Uuid> = stocks.map(|line| line.stock_id).collect();
            let mut book = Book::open_rows(&transaction, tenant, &self.outbox, who, stocks).await?;
            let picked = chosen(&picked(&transaction, row.id).await?);
            let mut gone = Vec::new();
            for (variant_id, quantity) in wanted {
                let own = held.iter().filter(|line| line.variant_id == *variant_id).cloned();
                let own: Vec<ReservationLine> = own.collect();
                let others = spoken_for(&transaction, row.id, &own).await?;
                let earlier = promised_before(&transaction, &book, &own).await?;
                let (parts, left) = share(&book, &own, &others, &earlier, &picked, *quantity);
                if left > 0 {
                    return Err(part_too_large(*variant_id, left));
                }
                for (line, part) in own.into_iter().zip(parts).filter(|(_, part)| *part > 0) {
                    if part == line.quantity {
                        gone.push(line);
                        continue;
                    }
                    shrink(&transaction, line.id, line.quantity - part).await?;
                    // Phần đi mang số thứ tự của dòng gốc: tới lượt nó trong hàng đợi đặt trước không đổi.
                    gone.push(ReservationLine { id: Uuid::now_v7(), quantity: part, ..line });
                }
            }
            self.send_out(&transaction, &mut book, &row, &gone).await?;
            let lines = lines_of(&transaction, row.id).await?;
            let row = standing(row, &lines);
            let row = self.settle(&transaction, tenant, who, &stored, row).await?;
            book.close().await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Đổi thứ lần giữ đang giữ thành đúng `request.lines` (kể cả phần đã đi). Hàng bớt thì nhả, hàng thêm thì giữ thêm, trong MỘT transaction: thiếu một món
    /// thì không gì đổi. Gọi lại với cùng các dòng thì không đổi gì nữa.
    pub(crate) async fn change_hold(
        &self,
        tenant: &TenantContext,
        who: &Who,
        key: &Key,
        request: HoldRequest<'_>,
    ) -> Result<Result<Reservation, Vec<Shortage>>, Error> {
        let lines = add_up(request.lines)?;
        let asked = &asked(request.org_id.as_uuid(), request.warehouse_id, &lines)?;
        // Như `hold_goods`: gọi lại lệnh vừa xong thì ra câu trả lời cũ, dù lần giữ đã xong hay hàng vừa bị xoá khỏi `catalog`.
        let read = tenant.db().read_latest();
        let known = read.find::<Reservation>().filter(key.filter()).one().await?;
        if known.is_some_and(|known| known.asked == *asked) {
            // Đọc lần giữ và các dòng của nó cùng lúc, đã khoá: lệnh đổi khác chen vào giữa thì hai thứ lệch nhau.
            let again = move || async move {
                let transaction = tenant.db().begin_write().await?;
                let Locked { row, .. } = self.locked_hold(&transaction, key).await?;
                if row.asked != *asked {
                    return Ok(None);
                }
                same(&transaction, row, asked).await.map(Some)
            };
            if let Some(row) = tenant.db().write_with_retry(again).await? {
                return Ok(Ok(row));
            }
        }
        let needs = &goods::needs(self.catalog.as_ref(), tenant, &lines).await?.stocked;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let Locked { row, stored, lines } = self.locked_hold(&transaction, key).await?;
            if row.asked == *asked {
                // Lệnh y hệt vừa xong trước.
                return same(&transaction, row, asked).await.map(Ok);
            }
            if row.status != hold_status::HELD {
                return Err(closed(&row));
            }
            refuse_incomplete(&row, &lines)?;
            if is_elsewhere(&row, &lines) {
                // Một phần ở khách khác: không biết ở đó còn giữ gì, nên không tính được phải thêm bớt bao nhiêu.
                return Err(incomplete(&row));
            }
            let mut now: BTreeMap<Uuid, (i64, i64)> = BTreeMap::new();
            for line in &lines {
                let own = now.entry(line.variant_id).or_default();
                own.0 += line.quantity;
                own.1 += if line.status == hold_status::HELD { 0 } else { line.quantity };
            }
            let mut more: BTreeMap<Uuid, i64> = BTreeMap::new();
            let mut less: BTreeMap<Uuid, i64> = BTreeMap::new();
            let variants: BTreeSet<Uuid> = now.keys().chain(needs.keys()).copied().collect();
            for variant_id in variants {
                let wanted = needs.get(&variant_id).copied().unwrap_or(0);
                let (total, gone) = now.get(&variant_id).copied().unwrap_or_default();
                if wanted < gone {
                    return Err(already_left(variant_id, gone));
                }
                match wanted - total {
                    0 => {}
                    change if change > 0 => drop(more.insert(variant_id, change)),
                    change => drop(less.insert(variant_id, -change)),
                }
            }
            // Chỉ bớt thì không cần kho nào bán được: kho đang giữ có thể đã tắt, hay thôi phục vụ nơi bán này.
            let known = |id: Uuid| lines.iter().any(|line| line.warehouse_id == id);
            let houses = if more.is_empty() && request.warehouse_id.is_none_or(known) {
                Vec::new()
            } else {
                holding_houses(&transaction, tenant, row.org_id, request.warehouse_id).await?
            };
            // Khoá một lần mọi dòng tồn sẽ đụng tới, kể cả ở kho nay không còn phục vụ nơi bán này: ở đó chỉ nhả.
            let own = lines.iter().map(|line| line.warehouse_id);
            let own = share_houses(&transaction, own.collect::<BTreeSet<_>>()).await?;
            let mut all: BTreeMap<Uuid, Warehouse> = BTreeMap::new();
            all.extend(houses.iter().chain(&own).map(|house| (house.id, house.clone())));
            let all: Vec<Warehouse> = all.into_values().collect();
            let variants = more.keys().chain(less.keys()).copied().collect();
            let missing = Missing::CreateForBackorder;
            let mut book =
                Book::open(&transaction, tenant, &self.outbox, who, &all, &variants, missing)
                    .await?;
            let serials = picked(&transaction, row.id).await?;
            let paper = hold_paper(kind::RELEASE, reason::ORDER, &row);
            for (variant_id, quantity) in &less {
                let own = lines.iter().filter(|line| line.variant_id == *variant_id);
                let own = own.filter(|line| line.status == hold_status::HELD).cloned();
                let own: Vec<ReservationLine> = own.collect();
                // Giữ lại phần đang có hàng; nhả phần chưa có hay đã mất hàng trước.
                let stay = own.iter().map(|line| line.quantity).sum::<i64>() - quantity;
                let others = spoken_for(&transaction, row.id, &own).await?;
                let earlier = promised_before(&transaction, &book, &own).await?;
                let (kept, _) = share(&book, &own, &others, &earlier, &chosen(&serials), stay);
                for (line, kept) in
                    own.iter().zip(kept).filter(|(line, kept)| line.quantity > *kept)
                {
                    let change = Delta::reserved(kept - line.quantity);
                    book.apply(slot_of(line), line.lot_id, change, &paper, Cost::Unknown)?;
                    shrink(&transaction, line.id, kept).await?;
                }
            }
            // Bớt hàng thì chiếc nào thôi đi là việc của người lấy hàng: chọn lại từ đầu.
            let serials = serials.iter().filter(|serial| less.contains_key(&serial.variant_id));
            unpick(&transaction, serials.map(|serial| serial.id)).await?;
            if !more.is_empty() {
                // Mọi thứ từ một kho: tính cả phần còn giữ và phần đã đi, nên chỉ kho đó được thêm.
                let own = lines_of(&transaction, row.id).await?;
                let whole =
                    |house: &Warehouse| own.iter().all(|line| line.warehouse_id == house.id);
                let houses: Vec<Warehouse> =
                    houses.into_iter().filter(|house| request.split || whole(house)).collect();
                match set_aside(&mut book, &row, &houses, &more, request.split)? {
                    Ok(lines) => transaction.insert_many(lines).exec().await.map(drop)?,
                    Err(short) => {
                        transaction.rollback().await?;
                        return Ok(Err(short));
                    }
                }
            }
            spread_parts(&transaction, &row).await?;
            let update = transaction
                .update::<Reservation>()
                .set(Reservation::ASKED, asked.clone())
                .set(Reservation::QUANTITY, needs.values().sum::<i64>());
            update.filter(Reservation::ID.eq(row.id)).exec().await?;
            let lines = lines_of(&transaction, row.id).await?;
            let quantity = needs.values().sum();
            let row = standing(Reservation { asked: asked.clone(), quantity, ..row }, &lines);
            let row = self.settle(&transaction, tenant, who, &stored, row).await?;
            book.close().await?;
            transaction.commit().await?;
            Ok(Ok(row))
        };
        tenant.db().write_with_retry(work).await
    }
}
