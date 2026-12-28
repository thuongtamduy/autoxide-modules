//! Phiếu chuyển nhận thiếu hay thừa: người của kho ĐI nói phần lệch đi đâu. Phần thiếu tìm thấy ở kho đi thì về lô cũ, còn lại coi là mất; phần thừa thì trừ bù ở kho
//! đi, vì hàng đó rời kho mà sổ chưa ghi.
//!
//! Cùng lệnh này cho phiếu mà kho đến đã sang khách khác (tách khách lúc hàng đang đi): xác nhận hàng đi luôn, không ai ở đây nhận được nữa.

use std::collections::{BTreeSet, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use uuid::Uuid;

use crate::book::{Book, Cost, Delta, Missing, Slot, Who};
use crate::covered::{Way, refuse_covered};
use crate::entity::{
    Serial, Transfer, TransferLine, Warehouse, kind, serial_state, transfer_status,
};
use crate::errors::{approvable, refuse, transfer_not_found};
use crate::movements::reason;
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_READ};
use crate::serials::{change_state, check_codes, come_back, travelling};
use crate::service::{InventoryService, next_version, share_houses, unchanged};
use crate::transfers::{paper, worth_of};

/// Phần thiếu của một dòng tìm thấy ở kho đi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FoundLine {
    pub line_id: Uuid,
    pub quantity: i64,
    pub serials: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Settling {
    /// Không nêu dòng nào: cả phần thiếu là mất.
    pub returned: Vec<FoundLine>,
    /// Trừ phần thừa ở kho đi. `false`: kho đi đã tự sửa sổ (kiểm kê), hay kho đến đếm nhầm và sẽ tự sửa.
    /// `None`: người gọi chưa nói, mà phiếu có phần thừa thì phải nói.
    pub deduct_extra: Option<bool>,
    /// Kho đi đã sửa sổ sau lúc gửi, và lần sửa đó KHÔNG gồm hàng nói ở đây (`covered.rs`).
    pub despite_correction: bool,
}

fn check(input: Settling) -> Result<Settling, Error> {
    let mut problems = Vec::new();
    let mut seen = HashSet::new();
    let mut returned = Vec::new();
    for (at, line) in input.returned.into_iter().enumerate() {
        let field = format!("returned.{at}");
        if !seen.insert(line.line_id) {
            let field = format!("{field}.line_id");
            problems.push(FieldError::new(field, "repeated", "must be named once"));
        }
        let most = line.quantity.max(0);
        let serials = format!("{field}.serials");
        let serials = check_codes(&serials, &line.serials, most, &mut problems);
        returned.push(FoundLine { serials, ..line });
    }
    refuse(problems)?;
    Ok(Settling { returned, ..input })
}

/// Bao nhiêu cái của dòng `line` đã tìm thấy.
fn found<'a>(input: &'a Settling, line: &TransferLine) -> Option<&'a FoundLine> {
    input.returned.iter().find(|one| one.line_id == line.id)
}

fn check_lines(lines: &[TransferLine], input: &Settling) -> Result<(), Error> {
    let mut problems = Vec::new();
    if input.deduct_extra.is_none() && lines.iter().any(|line| line.extra > 0) {
        problems.push(FieldError::new(
            "deduct_extra",
            "required",
            "must be given: more arrived than was sent",
        ));
    }
    for (at, one) in input.returned.iter().enumerate() {
        match lines.iter().find(|line| line.id == one.line_id) {
            None => problems.push(FieldError::new(
                format!("returned.{at}.line_id"),
                "not_found",
                "must be a line of this transfer",
            )),
            Some(line) if !(0..=line.missing()).contains(&one.quantity) => problems.push(
                FieldError::new(
                    format!("returned.{at}.quantity"),
                    "range",
                    "must be between 0 and the {missing} that are missing",
                )
                .with_param("missing", line.missing()),
            ),
            Some(_) => {}
        }
    }
    refuse(problems)
}

impl InventoryService {
    pub(crate) async fn settle_transfer(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: Settling,
        expected: Option<Timestamp>,
    ) -> Result<Transfer, Error> {
        approvable(principal)?;
        let (input, who) = (&check(input)?, &Who::of(principal));
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let find = transaction.find::<Transfer>().filter(Transfer::ID.eq(id));
            let row = find.for_update().one().await?.ok_or_else(|| transfer_not_found(id))?;
            let both = [row.from_warehouse_id, row.to_warehouse_id];
            let houses = share_houses(&transaction, both).await?;
            let at = scope::target(row.org_id);
            if let Err(error) =
                principal.require_write_at(&transaction, &INVENTORY_ADJUST, at).await
            {
                let read = &INVENTORY_READ;
                let seen = scope::allows(principal, &transaction, read, row.org_id).await?
                    || scope::allows(principal, &transaction, read, row.to_org_id).await?;
                let hide = scope::is_scope_error(&error) && !seen;
                return Err(if hide { transfer_not_found(id) } else { error });
            }
            unchanged(expected, row.updated_at)?;
            let gone = !houses.iter().any(|house| house.id == row.to_warehouse_id);
            let handing_over = row.status == transfer_status::IN_TRANSIT && gone;
            if !row.discrepancy && !handing_over {
                return Err(Error::conflict(
                    "inventory.nothing_to_settle",
                    "Nothing of this transfer waits to be settled: it is `{status}`. While the goods can still be received or taken back, do that.",
                )
                .with_param("status", &row.status));
            }
            let from: Vec<&Warehouse> =
                houses.iter().filter(|house| house.id == row.from_warehouse_id).collect();
            let house = from.first().ok_or_else(|| transfer_not_found(id))?;
            let find = transaction.find::<TransferLine>().filter(TransferLine::TRANSFER_ID.eq(id));
            let lines = find.order_asc(TransferLine::ID).all().await?;
            check_lines(&lines, input)?;
            let touched = lines.iter().filter(|line| {
                found(input, line).is_some_and(|one| one.quantity > 0) || line.extra > 0
            });
            let variants: BTreeSet<Uuid> = touched.map(|line| line.variant_id).collect();
            let mut book = Book::open(
                &transaction,
                tenant,
                &self.outbox,
                who,
                std::slice::from_ref(*house),
                &variants,
                Missing::Skip,
            )
            .await?;
            let away = travelling(&transaction, lines.iter().map(|line| line.id)).await?;
            let mut after = Vec::new();
            for line in lines {
                let slot = Slot { variant_id: line.variant_id, warehouse_id: house.id };
                let missing = line.missing();
                let one = found(input, &line);
                let back = one.map_or(0, |one| one.quantity);
                let (worth, rest) = worth_of(&line)?.take(missing, back)?;
                if back > 0 {
                    if !input.despite_correction {
                        refuse_covered(&transaction, &book, slot, &line, Way::Back).await?;
                    }
                    let paper = paper(kind::TRANSFER_IN, reason::TRANSFER_FOUND, &row);
                    let cost = Cost::Of(worth);
                    book.apply(slot, line.lot_id, Delta::on_hand(back), &paper, cost)?;
                }
                if line.extra > 0 && input.deduct_extra == Some(true) {
                    if !input.despite_correction {
                        refuse_covered(&transaction, &book, slot, &line, Way::Out).await?;
                    }
                    let paper = paper(kind::TRANSFER_OUT, reason::TRANSFER_EXTRA, &row);
                    book.take(slot, Some(line.lot_id), line.extra, false, &paper)?;
                }
                let own = away.iter().filter(|serial| serial.transfer_line_id == Some(line.id));
                let named = one.map(|one| one.serials.as_slice()).unwrap_or_default();
                let all = back == missing;
                let (home, lost): (Vec<Serial>, Vec<Serial>) =
                    own.cloned().partition(|serial| all || named.contains(&serial.code));
                if let Some(code) =
                    named.iter().find(|code| !home.iter().any(|serial| serial.code == **code))
                {
                    return Err(Error::validation(vec![
                        FieldError::new(
                            "returned",
                            "serial_not_found",
                            "`{code}` was not sent with that line",
                        )
                        .with_param("code", code),
                    ]));
                }
                if i64::try_from(lost.len()).unwrap_or(i64::MAX) > missing - back {
                    return Err(Error::validation(vec![FieldError::new(
                        "returned",
                        "serials_required",
                        "must name the serial numbers that were found",
                    )]));
                }
                come_back(&transaction, &mut book, &home, row.id).await?;
                let state = if handing_over { serial_state::MOVED } else { serial_state::GONE };
                change_state(&transaction, &lost, state, Some(line.id), Some(row.id)).await?;
                after.push(TransferLine {
                    returned: line.returned + back,
                    lost: line.lost + missing - back,
                    // Giá vốn của phần mất ở lại phiếu: kế toán cần biết mất bao nhiêu tiền.
                    costed: rest.costed(),
                    cost_minor: rest.minor(),
                    cost_currency: rest.code(),
                    ..line
                });
            }
            book.spares_orders()?;
            self.save_lines(&transaction, &after, false).await?;
            let now = Timestamp::now();
            let settled = Transfer {
                discrepancy: false,
                settled_at: Some(now),
                settled_by: who.user_id,
                updated_at: next_version(row.updated_at),
                ..row.clone()
            };
            let settled = if handing_over {
                Transfer {
                    status: transfer_status::HANDED_OVER.to_owned(),
                    closed_at: Some(now),
                    closed_by: who.user_id,
                    ..settled
                }
            } else {
                settled
            };
            let settled = self.write_transfer(&transaction, tenant, who, &row, settled).await?;
            book.close().await?;
            transaction.commit().await?;
            Ok(settled)
        };
        tenant.db().write_with_retry(work).await
    }
}
