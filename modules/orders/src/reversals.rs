//! Đảo một dòng tiền nhân viên ghi tay nhầm: thêm một dòng `reversal`, dòng cũ giữ nguyên và không tính nữa. Sau đó ghi lại đúng bằng một dòng mới, kể cả cùng số giao dịch.
//!
//! Không đảo dòng của cổng thanh toán: kết quả của nó do đối tác nói (`refunds.rs`), không do người.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::entity::{Order, Payment, method, payment_kind, payment_state, status, stock};
use crate::errors::{being_shipped, not_reversible, payment_not_found};
use crate::history::Action;
use crate::lifecycle::{intend, is_prepaid, keep_or_hold, next, stop_waiting};
use crate::payments::{BY_HAND, NOTE_MAX, reversed};
use crate::service::{OrderService, Right, Who, lock_order, next_version, save};
use crate::settings::Shop;
use crate::{balance, jobs, settings, text, totals};

/// Cửa hàng nợ tiền từ lúc nào khi có hai mốc: mốc cũ hơn, vì hạn phải hoàn không được lùi.
pub(crate) fn earliest(one: Option<Timestamp>, other: Option<Timestamp>) -> Option<Timestamp> {
    one.into_iter().chain(other).min()
}

/// Đơn vừa thành chưa trả đủ, hàng chưa ai động tới: chờ tiền (hay chờ cửa hàng trả lời) lại từ đầu, như một đơn mới. Không thì nó giữ hàng mãi mà không ai trả tiền.
fn wait_again(order: &mut Order, shop: &Shop) -> Result<(), Error> {
    let hours = match order.status.as_str() {
        status::PENDING if order.payment_method == method::COD => shop.answer_hours,
        status::PENDING | status::CONFIRMED if is_prepaid(order) => shop.payment_hours,
        _ => return Ok(()),
    };
    // Đơn 0 đồng chưa ai nhận cũng có hạn, như lúc mới đặt.
    let answered = order.paid_minor > 0 || order.status != status::PENDING;
    if order.expires_at.is_some() || (answered && balance::of(order)?.due == 0) {
        return Ok(());
    }
    order.expires_at = Some(Timestamp::now() + Duration::from_hours(hours.into()));
    if ![stock::NONE, stock::SHORT].contains(&order.stock.as_str()) {
        let what = keep_or_hold(order);
        intend(order, what);
    }
    Ok(())
}

impl OrderService {
    /// Đảo dòng `payment` của đơn. Đảo lại lần nữa thì trả dòng đảo đã có.
    pub(crate) async fn reverse_payment(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        payment: Uuid,
        note: &str,
    ) -> Result<Payment, Error> {
        let mut problems = Vec::new();
        let note = &text::note("note", Some(note), NOTE_MAX, &mut problems);
        if note.is_none() && problems.is_empty() {
            problems.push(FieldError::new("note", "required", "is required"));
        }
        text::finish(problems)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            let find = transaction.find::<Payment>().filter(Payment::ORDER_ID.eq(id));
            let rows = find.order_asc(Payment::ID).all().await?;
            let wrong = rows.iter().find(|row| row.id == payment).ok_or_else(payment_not_found)?;
            let known = rows
                .iter()
                .find(|row| row.kind == payment_kind::REVERSAL && row.payment_id == Some(payment));
            if let Some(known) = known {
                return Ok((known.clone(), before));
            }
            let by_hand = BY_HAND.contains(&wrong.method.as_str());
            if wrong.kind == payment_kind::REVERSAL
                || !by_hand
                || wrong.status != payment_state::SUCCEEDED
                || wrong.confirmed
            {
                return Err(not_reversible());
            }
            let currency = balance::currency(&before)?;
            let mut after = next(&before);
            let linked = rows.iter().find(|row| row.recorded_as == Some(payment));
            if let Some(refund) = linked.filter(|row| row.kind == payment_kind::REFUND) {
                // Người ta đã nói cổng cũng đã hoàn chính số này: lời đó còn nguyên, nên tính lại ở khoản của cổng. Không phải vậy thì chốt lại khoản đó là không hoàn.
                let counted = Payment {
                    status: payment_state::SUCCEEDED.to_owned(),
                    recorded_as: None,
                    owed_since: earliest(refund.owed_since, wrong.owed_since),
                    updated_at: next_version(refund.updated_at),
                    ..refund.clone()
                };
                self.change_payment(&transaction, tenant, who, refund, &counted).await?;
            } else if wrong.kind == payment_kind::REFUND {
                after.refunded_minor =
                    totals::less(currency, before.refunded_minor, wrong.amount_minor)?;
                // Người mua chưa nhận khoản này, nên hạn phải hoàn chạy từ lúc bắt đầu nợ.
                after.refund_since = earliest(before.refund_since, wrong.owed_since);
                // Tiền này còn ở cửa hàng, nên đơn có thể lại đủ tiền.
                stop_waiting(&mut after)?;
            } else {
                if before.stock == stock::TO_COMMIT {
                    return Err(being_shipped());
                }
                let undone = reversed(&transaction, id).await?;
                let given_back = rows.iter().any(|row| {
                    row.kind == payment_kind::REFUND
                        && row.payment_id == Some(payment)
                        && row.status != payment_state::FAILED
                        && !undone.contains(&row.id)
                });
                let left = totals::less(currency, before.paid_minor, wrong.amount_minor)?;
                if given_back || left < before.refunded_minor {
                    return Err(Error::conflict(
                        "orders.payment_given_back",
                        "This money was already given back, at least in part. Reverse that refund first, if it was a mistake too.",
                    ));
                }
                after.paid_minor = left;
                let shop = settings::shop(&transaction, tenant, before.org_id).await?;
                wait_again(&mut after, &shop)?;
            }
            balance::refresh(&mut after)?;
            save(&transaction, &after).await?;
            if after.expires_at != before.expires_at {
                jobs::plan_expiry(&self.jobs, &transaction, tenant, after.expires_at).await?;
            }
            let kind = payment_kind::REVERSAL;
            let mut row = Self::payment_row(&before, who, kind, &wrong.method, wrong.amount_minor);
            row.status = payment_state::SUCCEEDED.to_owned();
            row.payment_id = Some(payment);
            row.return_id = wrong.return_id;
            row.dedupe = Some(format!("reversal:{payment}"));
            row.note.clone_from(note);
            row.settled_at = Some(row.created_at);
            transaction.insert(row.clone()).exec().await?;
            let action = Action::PaymentReversed;
            self.note(&transaction, who, action, &before.status, &after, note.clone()).await?;
            self.payment_event(&transaction, tenant, who, None, &row).await?;
            transaction.commit().await?;
            Ok((row, after))
        };
        let (row, order) = tenant.db().write_with_retry(work).await?;
        self.settle_later(tenant, who, order).await?;
        Ok(row)
    }
}
