//! Trả hàng: người mua (hay nhân viên) xin trả → cửa hàng duyệt hay từ chối → hàng về, nhân viên ghi nhận → tiền hoàn ở `payments.rs`.
//!
//! - Giá trị hoàn là đúng phần đã LƯU trong đơn, chia ra từng cái (`totals::share`): không tính lại từ giá hay mức thuế hôm nay, nên trả hết thì cộng lại đúng số đã bán.
//! - Chỉ hàng đã nhận về mới làm cửa hàng nợ tiền hoàn. Hàng còn bán được thì nhập lại đúng lô đã xuất.
//! - Người mua xin được trong hạn của từng lý do: thông tin sai hay hàng không đúng là quyền theo luật, đổi ý chỉ khi cửa hàng công bố là nhận. Nhân viên ghi được bất kỳ lúc nào.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use modules_common::scope;
use uuid::Uuid;

use crate::entity::{
    Order, Part, Return, ReturnLine, delivery_status, line_kind, return_status, status, stock,
};
use crate::errors::{return_not_found, wrong_status};
use crate::events::{ReturnChanged, ReturnSnapshot};
use crate::history::Action;
use crate::lifecycle::next;
use crate::permissions::{ORDERS_READ, ORDERS_RETURNS_MANAGE};
use crate::service::{OrderService, Right, UNIT, Who, lock_order, next_version, save};
use crate::settings::Shop;
use crate::text::{self, NOTE_MAX};
use crate::{balance, law, settings, totals};

const LINES_MAX: usize = 200;
/// Số yêu cầu tối đa của một đơn.
const RETURNS_MAX: i64 = 50;

pub(crate) mod reason {
    pub(crate) const WRONG_INFORMATION: &str = "wrong_information";
    pub(crate) const CHANGED_MIND: &str = "changed_mind";
    pub(crate) const ALL: &[&str] = &[
        WRONG_INFORMATION,
        "not_as_described",
        "damaged",
        "defective",
        "wrong_item",
        CHANGED_MIND,
        "other",
    ];
}

/// Thứ xin trả.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub key: String,
    pub reason: String,
    pub note: Option<String>,
    /// (phần của đơn, số lượng)
    pub lines: Vec<(Uuid, i64)>,
}

/// Hàng đã về, theo nhân viên đếm.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Arrived {
    /// (dòng của yêu cầu, số thật sự về, còn bán được). Dòng không nêu: về đủ, còn bán được.
    pub lines: Vec<(Uuid, i64, bool)>,
    /// Hoàn cả phí giao.
    pub refund_shipping: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReturnFilter {
    pub order_id: Option<Uuid>,
    pub org_id: Option<Uuid>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReturnView {
    pub row: Return,
    pub lines: Vec<ReturnLine>,
}

/// Hạn người mua tự xin trả vì `reason`; `None`: lý do này không nhận.
pub(crate) fn deadline(order: &Order, shop: &Shop, reason: &str) -> Option<Timestamp> {
    // Ghi muộn thì tới lúc ghi người mua mới xin trả được: hạn tính từ lúc đó, không để việc ghi muộn ăn mất hạn của họ.
    let delivered = order.delivery_recorded_at?;
    let days = |from: Timestamp, days: i32| from + Duration::from_days(days.into());
    // Lời hứa lúc đặt, hay cài đặt hôm nay nếu rộng hơn.
    let promised = order.return_days.max(shop.return_days);
    let policy = days(delivered, promised);
    if reason == reason::CHANGED_MIND {
        return (promised > 0).then_some(policy);
    }
    let made = order.confirmed_at.unwrap_or(delivered);
    // Hàng sai, hỏng: luật buộc nhận lại mà không nêu hạn, nên tính từ lúc NHẬN hàng với cùng số ngày. Thông tin sai: luật tính từ lúc giao kết.
    let from = if reason == reason::WRONG_INFORMATION { made } else { delivered };
    Some(days(from, law::termination_days(made)).max(policy))
}

fn too_late() -> Error {
    Error::conflict(
        "orders.return_too_late",
        "This order can no longer be returned for this reason. Please contact the shop.",
    )
}

async fn lines_of(transaction: &TenantTx, id: Uuid) -> Result<Vec<ReturnLine>, Error> {
    let find = transaction.find::<ReturnLine>().filter(ReturnLine::RETURN_ID.eq(id));
    find.order_asc(ReturnLine::ID).all().await
}

/// Yêu cầu `id` của đơn `order`, đã khoá.
async fn locked(transaction: &TenantTx, order: Uuid, id: Uuid) -> Result<Return, Error> {
    let find = transaction.find::<Return>().filter(Return::ID.eq(id));
    let row = find.filter(Return::ORDER_ID.eq(order)).for_update().one().await?;
    row.ok_or_else(return_not_found)
}

impl OrderService {
    async fn return_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: Option<&Return>,
        after: &Return,
    ) -> Result<(), Error> {
        let change = match before {
            Some(before) => Change::updated(ReturnSnapshot::of(before), ReturnSnapshot::of(after)),
            None => Change::created(ReturnSnapshot::of(after)),
        };
        let subject = Some(format!("orders.return:{}", after.id));
        self.outbox.record(transaction, tenant, who.actor, subject, &ReturnChanged(change)).await
    }

    pub(crate) async fn ask_return(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        wanted: &Wanted,
    ) -> Result<ReturnView, Error> {
        let by_buyer = matches!(right, Right::Account(_) | Right::Secret(_));
        let mut problems = Vec::new();
        let key = &text::key("key", &wanted.key, &mut problems);
        let reason = &text::choice("reason", &wanted.reason, reason::ALL, &mut problems);
        let note = &text::note("note", wanted.note.as_deref(), NOTE_MAX, &mut problems);
        if wanted.lines.is_empty() || wanted.lines.len() > LINES_MAX {
            let problem = FieldError::new("lines", "length", "must have 1 to {max} lines");
            problems.push(problem.with_param("max", LINES_MAX));
        }
        for (at, (part, quantity)) in wanted.lines.iter().enumerate() {
            let field = format!("lines.{at}.quantity");
            text::range(&field, *quantity, 1, totals::PART_QUANTITY_MAX, &mut problems);
            if wanted.lines.iter().take(at).any(|(earlier, _)| earlier == part) {
                problems.push(FieldError::new(
                    format!("lines.{at}.part_id"),
                    "repeated",
                    "must be named once",
                ));
            }
        }
        text::finish(problems)?;
        let mut sorted = wanted.lines.clone();
        sorted.sort_unstable();
        let asked = &crate::buy::asked(&(by_buyer, reason, sorted))?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let order = lock_order(&transaction, id).await?;
            right.check(&transaction, &order).await?;
            let find = transaction.find::<Return>().filter(Return::ORDER_ID.eq(id));
            let earlier = find.order_asc(Return::ID).all().await?;
            if let Some(known) = earlier.iter().find(|one| one.key == *key) {
                let lines = lines_of(&transaction, known.id).await?;
                // So với thứ đã XIN: số lượng ở các dòng có thể đã đổi theo hàng thật sự về.
                if known.asked != *asked {
                    return Err(Error::conflict(
                        "orders.return_key_reused",
                        "This `key` already asked for another return. Use a new key.",
                    ));
                }
                return Ok(ReturnView { row: known.clone(), lines });
            }
            if ![status::DELIVERED, status::COMPLETED].contains(&order.status.as_str()) {
                return Err(wrong_status(&order));
            }
            if by_buyer {
                let shop = settings::shop(&transaction, tenant, order.org_id).await?;
                let until = deadline(&order, &shop, reason).ok_or_else(too_late)?;
                if Timestamp::now() > until {
                    return Err(too_late());
                }
            }
            if i64::try_from(earlier.len()).unwrap_or(i64::MAX) >= RETURNS_MAX {
                return Err(Error::conflict(
                    "orders.too_many_returns",
                    "One order has at most {max} returns.",
                )
                .with_param("max", RETURNS_MAX));
            }
            let find = transaction.find::<Part>().filter(Part::ORDER_ID.eq(id));
            let parts = find.all().await?;
            // Đang chờ ở yêu cầu khác thì cũng coi như đã xin rồi.
            let open: Vec<Uuid> = earlier
                .iter()
                .filter(|one| {
                    [return_status::REQUESTED, return_status::APPROVED]
                        .contains(&one.status.as_str())
                })
                .map(|one| one.id)
                .collect();
            let find = transaction.find::<ReturnLine>().filter(ReturnLine::RETURN_ID.is_in(open));
            let waiting = find.all().await?;
            let currency = balance::currency(&order)?;
            let return_id = Uuid::now_v7();
            let (mut lines, mut problems) = (Vec::new(), Vec::new());
            for (at, (part_id, quantity)) in wanted.lines.iter().enumerate() {
                let part = parts
                    .iter()
                    .find(|part| part.id == *part_id && part.kind != line_kind::SHIPPING);
                let Some(part) = part else {
                    let field = format!("lines.{at}.part_id");
                    problems.push(FieldError::new(
                        field,
                        "not_found",
                        "is not something this order delivered",
                    ));
                    continue;
                };
                let asked: i64 = waiting
                    .iter()
                    .filter(|line| line.part_id == part.id)
                    .map(|line| line.quantity)
                    .sum();
                let left = part.quantity - part.returned_quantity - asked;
                if *quantity > left {
                    let field = format!("lines.{at}.quantity");
                    let problem = FieldError::new(
                        field,
                        "range",
                        "must be at most {max}: the rest came back or is being returned",
                    );
                    problems.push(problem.with_param("max", left.max(0)));
                    continue;
                }
                let stored = (part.net_minor, part.tax_minor);
                let from = part.returned_quantity + asked;
                let sum = totals::share(currency, stored, part.quantity, from, *quantity)?;
                lines.push(ReturnLine {
                    id: Uuid::now_v7(),
                    tenant_id: order.tenant_id,
                    return_id,
                    part_id: part.id,
                    quantity: *quantity,
                    restock: part.kind == line_kind::PHYSICAL,
                    net_minor: sum.net_minor,
                    tax_minor: sum.tax_minor,
                    total_minor: sum.total_minor,
                });
            }
            text::finish(problems)?;
            let now = Timestamp::now();
            let row = Return {
                id: return_id,
                tenant_id: order.tenant_id,
                order_id: id,
                org_id: order.org_id,
                status: return_status::REQUESTED.to_owned(),
                reason: reason.clone(),
                note: note.clone(),
                answer: None,
                by_buyer,
                key: key.clone(),
                asked: asked.clone(),
                stock: stock::NONE.to_owned(),
                stock_at: now,
                total_minor: totals::add(currency, lines.iter().map(|line| line.total_minor))?,
                tax_minor: totals::add(currency, lines.iter().map(|line| line.tax_minor))?,
                created_by: who.user_id,
                created_by_kind: who.kind.clone(),
                created_at: now,
                received_at: None,
                updated_at: now,
            };
            transaction.insert(row.clone()).exec().await?;
            transaction.insert_many(lines.clone()).exec().await?;
            let action = Action::ReturnRequested;
            self.note(&transaction, who, action, &order.status, &order, None).await?;
            self.return_event(&transaction, tenant, who, None, &row).await?;
            transaction.commit().await?;
            Ok(ReturnView { row, lines })
        };
        tenant.db().write_with_retry(work).await
    }

    /// Duyệt, từ chối (nhân viên), hay rút lại (người mua). Đã ở đúng trạng thái đó rồi thì không làm gì.
    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn answer_return(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        order_id: Uuid,
        id: Uuid,
        to: &'static str,
        answer: Option<&str>,
    ) -> Result<ReturnView, Error> {
        let mut problems = Vec::new();
        let answer = &text::note("answer", answer, NOTE_MAX, &mut problems);
        if to == return_status::REJECTED && answer.is_none() && problems.is_empty() {
            problems.push(FieldError::new(
                "answer",
                "required",
                "is required: the buyer has to know why",
            ));
        }
        text::finish(problems)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let order = lock_order(&transaction, order_id).await?;
            right.check(&transaction, &order).await?;
            let before = locked(&transaction, order_id, id).await?;
            let lines = lines_of(&transaction, id).await?;
            if before.status == to {
                return Ok(ReturnView { row: before, lines });
            }
            // Duyệt nhầm thì từ chối lại được, tới khi hàng về.
            let from = match to {
                return_status::APPROVED => vec![return_status::REQUESTED],
                _ => vec![return_status::REQUESTED, return_status::APPROVED],
            };
            if !from.contains(&before.status.as_str()) {
                return Err(closed(&before));
            }
            let after = Return {
                status: to.to_owned(),
                answer: answer.clone().or_else(|| before.answer.clone()),
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            let update = transaction.update::<Return>();
            let update = update
                .set(Return::STATUS, after.status.clone())
                .set(Return::ANSWER, after.answer.clone())
                .set(Return::UPDATED_AT, after.updated_at);
            update.filter(Return::ID.eq(id)).exec().await?;
            let action = Action::ReturnAnswered;
            self.note(&transaction, who, action, &order.status, &order, Some(to.to_owned()))
                .await?;
            self.return_event(&transaction, tenant, who, Some(&before), &after).await?;
            transaction.commit().await?;
            Ok(ReturnView { row: after, lines })
        };
        tenant.db().write_with_retry(work).await
    }

    /// Hàng đã về: chốt giá trị phải hoàn, ghi vào đơn, rồi nhập lại kho phần còn bán được.
    pub(crate) async fn receive_return(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        order_id: Uuid,
        id: Uuid,
        arrived: &Arrived,
    ) -> Result<ReturnView, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let order = lock_order(&transaction, order_id).await?;
            right.check(&transaction, &order).await?;
            let before = locked(&transaction, order_id, id).await?;
            let mut lines = lines_of(&transaction, id).await?;
            if before.status == return_status::RECEIVED {
                return Ok(ReturnView { row: before, lines });
            }
            // Hàng đã ở trước mặt nhân viên thì nhận luôn được, không bắt bấm duyệt trước.
            let open = [return_status::REQUESTED, return_status::APPROVED];
            if !open.contains(&before.status.as_str()) {
                return Err(closed(&before));
            }
            count_arrived(&mut lines, arrived)?;
            let find = transaction.find::<Part>().filter(Part::ORDER_ID.eq(order_id));
            let mut parts = find.order_asc(Part::POSITION).all().await?;
            if arrived.refund_shipping {
                let fee = parts
                    .iter()
                    .find(|part| part.kind == line_kind::SHIPPING && part.returned_quantity == 0);
                if let Some(fee) = fee {
                    lines.push(ReturnLine {
                        id: Uuid::now_v7(),
                        tenant_id: order.tenant_id,
                        return_id: id,
                        part_id: fee.id,
                        quantity: 1,
                        restock: false,
                        net_minor: 0,
                        tax_minor: 0,
                        total_minor: 0,
                    });
                }
            }
            let currency = balance::currency(&order)?;
            for line in &mut lines {
                let part = parts.iter_mut().find(|part| part.id == line.part_id);
                let part = part.ok_or_else(|| Error::internal("a returned part vanished"))?;
                let stored = (part.net_minor, part.tax_minor);
                let from = part.returned_quantity;
                let sum = totals::share(currency, stored, part.quantity, from, line.quantity)?;
                (line.net_minor, line.tax_minor) = (sum.net_minor, sum.tax_minor);
                line.total_minor = sum.total_minor;
                part.returned_quantity += line.quantity;
                let update = transaction.update::<Part>();
                let update = update.set(Part::RETURNED_QUANTITY, part.returned_quantity);
                update.filter(Part::ID.eq(part.id)).exec().await?;
            }
            transaction.delete::<ReturnLine>().filter(ReturnLine::RETURN_ID.eq(id)).exec().await?;
            transaction.insert_many(lines.clone()).exec().await?;

            let goods_back = lines.iter().any(|line| line.restock);
            let after = Return {
                status: return_status::RECEIVED.to_owned(),
                received_at: Some(Timestamp::now()),
                stock: if goods_back { stock::TO_TAKE_BACK } else { stock::NONE }.to_owned(),
                stock_at: next_version(before.stock_at),
                total_minor: totals::add(currency, lines.iter().map(|line| line.total_minor))?,
                tax_minor: totals::add(currency, lines.iter().map(|line| line.tax_minor))?,
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            let update = transaction.update::<Return>();
            let update = update
                .set(Return::STATUS, after.status.clone())
                .set(Return::RECEIVED_AT, after.received_at)
                .set(Return::STOCK, after.stock.clone())
                .set(Return::STOCK_AT, after.stock_at)
                .set(Return::TOTAL_MINOR, after.total_minor)
                .set(Return::TAX_MINOR, after.tax_minor)
                .set(Return::UPDATED_AT, after.updated_at);
            update.filter(Return::ID.eq(id)).exec().await?;

            let mut changed = next(&order);
            changed.returned_minor =
                totals::add(currency, [order.returned_minor, after.total_minor])?;
            let goods = parts.iter().filter(|part| part.kind != line_kind::SHIPPING);
            let all = goods.clone().all(|part| part.returned_quantity == part.quantity);
            let whole =
                if all { delivery_status::RETURNED } else { delivery_status::PARTLY_RETURNED };
            changed.delivery_status = whole.to_owned();
            balance::refresh(&mut changed)?;
            save(&transaction, &changed).await?;
            let action = Action::ReturnReceived;
            self.note(&transaction, who, action, &order.status, &changed, None).await?;
            self.return_event(&transaction, tenant, who, Some(&before), &after).await?;
            transaction.commit().await?;
            Ok(ReturnView { row: after, lines })
        };
        let view = tenant.db().write_with_retry(work).await?;
        if view.row.stock == stock::TO_TAKE_BACK
            && let Err(error) = self.restock(tenant, who, id).await
        {
            tracing::warn!(code = error.code(), "returned goods go back to stock later");
        }
        Ok(view)
    }

    /// Đơn mà yêu cầu trả hàng `id` thuộc về, cho lệnh của nhân viên: đơn phải khoá trước yêu cầu. Quyền kiểm ở đây để ngoài phạm vi thì trả lời như không có, và kiểm
    /// lại trong lệnh.
    pub(crate) async fn order_of_return(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Uuid, Error> {
        let read = tenant.db().read_latest();
        let row = read.find::<Return>().filter(Return::ID.eq(id)).one().await?;
        let row = row.ok_or_else(return_not_found)?;
        let hidden = return_not_found;
        UNIT.require_at(principal, &read, &ORDERS_RETURNS_MANAGE, row.org_id, hidden).await?;
        Ok(row.order_id)
    }

    pub(crate) async fn list_returns(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &ReturnFilter,
        page: &PageRequest,
    ) -> Result<Page<ReturnView>, Error> {
        let no_owner: Option<autoxide_kernel::db::Col<Return, Uuid>> = None;
        let read = tenant.db().read_latest();
        let mut find = read.find::<Return>();
        find = find.filter(principal.scope(&ORDERS_READ, Return::ORG_ID, no_owner)?);
        if let Some(order) = filter.order_id {
            find = find.filter(Return::ORDER_ID.eq(order));
        }
        if let Some(org) = filter.org_id {
            find = find.filter(Return::ORG_ID.eq(org));
        }
        if let Some(status) = &filter.status {
            find = find.filter(Return::STATUS.eq(status.clone()));
        }
        let page = find.page(Return::ID, page).await?;
        let ids = page.data.iter().map(|row| row.id);
        let find = read.find::<ReturnLine>().filter(ReturnLine::RETURN_ID.is_in(ids));
        let lines = find.order_asc(ReturnLine::ID).all().await?;
        let fields = ["note", "answer"];
        let read_ids: Vec<Uuid> = page.data.iter().map(|row| row.id).collect();
        self.reads.record(tenant, principal, "orders", "orders.return", &read_ids, &fields).await?;
        Ok(page.map(|row| {
            let own = lines.iter().filter(|line| line.return_id == row.id).cloned().collect();
            ReturnView { row, lines: own }
        }))
    }

    /// Các lần trả hàng của những đơn `orders`, không kiểm quyền.
    pub(crate) async fn returns_of(
        &self,
        tenant: &TenantContext,
        order: Uuid,
    ) -> Result<Vec<ReturnView>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Return>().filter(Return::ORDER_ID.eq(order));
        let rows = find.order_asc(Return::ID).all().await?;
        let ids = rows.iter().map(|row| row.id);
        let find = read.find::<ReturnLine>().filter(ReturnLine::RETURN_ID.is_in(ids));
        let lines = find.order_asc(ReturnLine::ID).all().await?;
        let views = rows.into_iter().map(|row| {
            let own = lines.iter().filter(|line| line.return_id == row.id).cloned().collect();
            ReturnView { row, lines: own }
        });
        Ok(views.collect())
    }

    /// Yêu cầu trả hàng `id` cho nhân viên.
    pub(crate) async fn return_to_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ReturnView, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Return>().filter(Return::ID.eq(id));
        let row = find.one().await?.ok_or_else(return_not_found)?;
        scope::read(principal, &read, &ORDERS_READ, row.org_id, return_not_found).await?;
        let find = read.find::<ReturnLine>().filter(ReturnLine::RETURN_ID.eq(id));
        let lines = find.order_asc(ReturnLine::ID).all().await?;
        let fields = ["note", "answer"];
        self.reads.record(tenant, principal, "orders", "orders.return", &[id], &fields).await?;
        Ok(ReturnView { row, lines })
    }
}

fn closed(row: &Return) -> Error {
    Error::conflict("orders.return_closed", "This cannot be done while the return is `{status}`.")
        .with_param("status", &row.status)
}

/// Áp số thật sự về vào các dòng đã xin. Về ít hơn thì được, nhiều hơn thì phải có yêu cầu khác; không về cái nào thì bỏ dòng đó.
fn count_arrived(lines: &mut Vec<ReturnLine>, arrived: &Arrived) -> Result<(), Error> {
    let mut problems = Vec::new();
    for (at, (id, quantity, restock)) in arrived.lines.iter().enumerate() {
        let Some(line) = lines.iter_mut().find(|line| line.id == *id) else {
            let field = format!("lines.{at}.id");
            problems.push(FieldError::new(field, "not_found", "is not a line of this return"));
            continue;
        };
        text::range(&format!("lines.{at}.quantity"), *quantity, 0, line.quantity, &mut problems);
        line.quantity = *quantity;
        // Dịch vụ không có gì để nhập kho.
        line.restock = line.restock && *restock;
    }
    lines.retain(|line| line.quantity > 0);
    if lines.is_empty() && problems.is_empty() {
        problems.push(FieldError::new(
            "lines",
            "empty",
            "must have something that came back: reject the return instead",
        ));
    }
    text::finish(problems)
}
