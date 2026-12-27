//! Tiền của đơn: ghi nhận, không giữ. Tiền đi thẳng từ người mua tới cửa hàng (tiền mặt, chuyển khoản), hay qua đối tác có giấy phép mà một module cổng thanh toán
//! nối vào (`api::Payments`). Không cột nào, câu trả lời nào có chỗ cho số thẻ.
//!
//! Mọi thay đổi số tiền xảy ra khi đang khoá dòng đơn, nên hai lệnh cùng lúc không cộng sót hay hoàn quá. Chống ghi hai lần bằng `Payment::dedupe`, duy nhất trong khách:
//! cùng mã giao dịch thì là cùng một lần trả tiền.

use std::collections::HashSet;

use autoxide_kernel::db::{Queries as _, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::{PaymentOutcome, PaymentRequest, PaymentResult, PaymentStart};
use crate::balance;
use crate::entity::{Order, Payment, method, payment_kind, payment_state, status};
use crate::errors::{cash_not_allowed, payment_not_found, wrong_status};
use crate::events::{PaymentChanged, PaymentSnapshot};
use crate::history::Action;
use crate::lifecycle::{next, stop_waiting};
use crate::service::{OrderService, Right, Who, lock_order, next_version, save};
use crate::text;
use crate::totals::{self, AMOUNT_MAX};

pub(crate) const REFERENCE_MAX: usize = 100;
pub(crate) const NOTE_MAX: usize = 500;
/// Cách trả tiền nhân viên ghi tay được.
pub(crate) const BY_HAND: &[&str] = &[method::COD, method::BANK_TRANSFER];

/// Tiền nhân viên xác nhận đã nhận.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Received {
    pub key: String,
    pub method: String,
    pub amount_minor: i64,
    pub reference: Option<String>,
    pub note: Option<String>,
}

pub(crate) fn conflict() -> Error {
    Error::conflict(
        "orders.payment_conflict",
        "This key or transaction number was already used for another amount of money.",
    )
}

pub(crate) fn amount(value: i64, problems: &mut Vec<FieldError>) {
    text::range("amount_minor", value, 1, AMOUNT_MAX, problems);
}

/// Lệnh gọi lại: dòng đã có đúng là thứ đang xin ghi.
pub(crate) fn same(known: Payment, order: Uuid, kind: &str, amount: i64) -> Result<Payment, Error> {
    let same = known.order_id == order && known.kind == kind && known.amount_minor == amount;
    if same { Ok(known) } else { Err(conflict()) }
}

/// Khoản đã ghi dưới `dedupe`. Hai khách thuê đã gộp có thể có hai khoản như vậy: của đơn `order` thì lấy trước.
pub(crate) async fn by_dedupe(
    transaction: &TenantTx,
    order: Uuid,
    dedupe: &str,
) -> Result<Option<Payment>, Error> {
    let find = transaction.find::<Payment>();
    let find = find.filter(Payment::DEDUPE.eq(Some(dedupe.to_owned())));
    let mut rows = find.order_asc(Payment::ID).all().await?;
    let at = rows.iter().position(|row| row.order_id == order).unwrap_or(0);
    Ok((!rows.is_empty()).then(|| rows.swap_remove(at)))
}

/// Số giao dịch để so: người gõ lúc hoa lúc thường, có khi chép cả khoảng trắng.
fn normal(reference: &str) -> String {
    reference.split_whitespace().collect::<String>().to_uppercase()
}

pub(crate) fn same_reference(one: Option<&str>, other: Option<&str>) -> bool {
    one.map(normal) == other.map(normal)
}

/// Khoản của đơn đang khoá đã ghi với số giao dịch này, dù ghi tay hay cổng báo, dù cách trả ghi là gì: một số là một lần tiền đi.
pub(crate) async fn by_reference(
    transaction: &TenantTx,
    order: Uuid,
    kind: &str,
    reference: &str,
) -> Result<Option<Payment>, Error> {
    let find = transaction.find::<Payment>().filter(Payment::ORDER_ID.eq(order));
    let find = find
        .filter(Payment::KIND.eq(kind.to_owned()))
        .filter(Payment::STATUS.eq(payment_state::SUCCEEDED.to_owned()))
        .filter(Payment::REFERENCE.is_not_null());
    let rows = find.order_asc(Payment::ID).all().await?;
    let (wanted, undone) = (Some(reference), reversed(transaction, order).await?);
    Ok(rows
        .into_iter()
        .find(|row| !undone.contains(&row.id) && same_reference(row.reference.as_deref(), wanted)))
}

/// Dòng tiền của đơn đã bị đảo (`reversals.rs`): còn trong sổ nhưng không tính nữa.
pub(crate) async fn reversed(transaction: &TenantTx, order: Uuid) -> Result<HashSet<Uuid>, Error> {
    let find = transaction.find::<Payment>().filter(Payment::ORDER_ID.eq(order));
    let rows = find.filter(Payment::KIND.eq(payment_kind::REVERSAL.to_owned())).all().await?;
    Ok(rows.into_iter().filter_map(|row| row.payment_id).collect())
}

impl OrderService {
    /// Một dòng tiền mới của `order`.
    pub(crate) fn payment_row(
        order: &Order,
        who: &Who,
        kind: &str,
        method: &str,
        amount: i64,
    ) -> Payment {
        let now = Timestamp::now();
        Payment {
            id: Uuid::now_v7(),
            tenant_id: order.tenant_id,
            order_id: order.id,
            org_id: order.org_id,
            kind: kind.to_owned(),
            method: method.to_owned(),
            status: payment_state::PENDING.to_owned(),
            amount_minor: amount,
            currency: order.currency.clone(),
            reference: None,
            dedupe: None,
            dedupe_space: order.tenant_id.as_uuid(),
            request_key: None,
            payment_id: None,
            return_id: None,
            note: None,
            created_by: who.user_id,
            created_by_kind: who.kind.clone(),
            created_at: now,
            settled_at: None,
            settled_by_hand: false,
            owed_since: None,
            recorded_as: None,
            confirmed: false,
            updated_at: now,
        }
    }

    pub(crate) async fn payment_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: Option<&Payment>,
        after: &Payment,
    ) -> Result<(), Error> {
        let change = match before {
            Some(before) => {
                Change::updated(PaymentSnapshot::of(before), PaymentSnapshot::of(after))
            }
            None => Change::created(PaymentSnapshot::of(after)),
        };
        let subject = Some(format!("orders.payment:{}", after.id));
        self.outbox.record(transaction, tenant, who.actor, subject, &PaymentChanged(change)).await
    }

    /// Dòng tiền `before` đổi thành `after`.
    pub(crate) async fn change_payment(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: &Payment,
        after: &Payment,
    ) -> Result<(), Error> {
        let update = transaction.update::<Payment>();
        let update = update
            .set(Payment::STATUS, after.status.clone())
            .set(Payment::AMOUNT_MINOR, after.amount_minor)
            .set(Payment::REFERENCE, after.reference.clone())
            .set(Payment::DEDUPE, after.dedupe.clone())
            .set(Payment::NOTE, after.note.clone())
            .set(Payment::SETTLED_AT, after.settled_at)
            .set(Payment::SETTLED_BY_HAND, after.settled_by_hand)
            .set(Payment::RECORDED_AS, after.recorded_as)
            .set(Payment::OWED_SINCE, after.owed_since)
            .set(Payment::CONFIRMED, after.confirmed)
            .set(Payment::UPDATED_AT, after.updated_at);
        update.filter(Payment::ID.eq(after.id)).exec().await?;
        self.payment_event(transaction, tenant, who, Some(before), after).await
    }

    /// Cổng vừa báo đúng lần chuyển mà nhân viên đã ghi tay ở `hand`.
    pub(crate) async fn confirm_entry(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        hand: &Payment,
    ) -> Result<(), Error> {
        if hand.confirmed {
            return Ok(());
        }
        let after =
            Payment { confirmed: true, updated_at: next_version(hand.updated_at), ..hand.clone() };
        self.change_payment(transaction, tenant, who, hand, &after).await
    }

    /// `amount` vừa vào đơn đang khoá: cộng tiền, đủ thì thôi chờ hạn trả tiền.
    async fn money_in(
        &self,
        transaction: &TenantTx,
        who: &Who,
        before: &Order,
        amount: i64,
    ) -> Result<Order, Error> {
        let mut after = next(before);
        after.paid_minor = totals::add(balance::currency(before)?, [before.paid_minor, amount])?;
        balance::refresh(&mut after)?;
        stop_waiting(&mut after)?;
        save(transaction, &after).await?;
        let action = Action::PaymentRecorded;
        self.note(transaction, who, action, &before.status, &after, None).await?;
        Ok(after)
    }

    /// Nhân viên xác nhận tiền mặt hay chuyển khoản đã tới. Đơn đã huỷ vẫn ghi được: tiền tới muộn là có thật, và phải hoàn lại.
    pub(crate) async fn receive_money(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        input: &Received,
    ) -> Result<Payment, Error> {
        let mut problems = Vec::new();
        let key = &text::key("key", &input.key, &mut problems);
        let method = &text::choice("method", &input.method, BY_HAND, &mut problems);
        amount(input.amount_minor, &mut problems);
        let given = input.reference.as_deref();
        let reference = &text::optional("reference", given, REFERENCE_MAX, &mut problems);
        if method == method::BANK_TRANSFER && reference.is_none() {
            problems.push(FieldError::new(
                "reference",
                "required",
                "is required for a bank transfer: the number of the transaction",
            ));
        }
        let note = &text::note("note", input.note.as_deref(), NOTE_MAX, &mut problems);
        text::finish(problems)?;
        let dedupe = &match reference {
            // `#` không có trong tên cổng nào. Băm, vì viết hoa có thể làm chữ dài ra quá cột.
            Some(reference) => format!("#{id}:{}", sha256(&normal(reference))),
            None => format!("{method}:{id}:key:{key}"),
        };
        let request_key = &format!("{id}:{key}");
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            if before.no_cash && *method == method::COD {
                return Err(cash_not_allowed());
            }
            let undone = reversed(&transaction, id).await?;
            let find = transaction.find::<Payment>();
            let find = find.filter(Payment::REQUEST_KEY.eq(Some(request_key.clone())));
            if let Some(known) = find.one().await? {
                let kind = payment_kind::PAYMENT;
                // Cùng khoá thì phải là đúng lệnh đó: đổi số giao dịch hay cách trả là một khoản khác.
                let same_number = same_reference(known.reference.as_deref(), reference.as_deref());
                // Khoản đã đảo thì khoá của nó hết dùng: trả lời "đã ghi" là nói sai.
                if !same_number || known.method != *method || undone.contains(&known.id) {
                    return Err(conflict());
                }
                return Ok((same(known, id, kind, input.amount_minor)?, before));
            }
            if let Some(number) = reference {
                let kind = payment_kind::PAYMENT;
                if let Some(known) = by_reference(&transaction, id, kind, number).await? {
                    return Ok((same(known, id, kind, input.amount_minor)?, before));
                }
            }
            // Trần là số người mua đã đồng ý trả chứ không phải số còn nợ: tiền có thể tới sau khi đơn huỷ, sau khi một phần hàng đã trả về (người giao thu hộ rồi mới chuyển lại),
            // hay đã chuyển đủ trước khi cửa hàng giảm giá.
            // Phần không thuộc về cửa hàng thành tiền phải hoàn.
            let currency = balance::currency(&before)?;
            // Không bao giờ thấp hơn số còn nợ: đã hoàn phần trả dư rồi mới đảo một khoản thu ghi nhầm thì tổng đã thu cao mà đơn vẫn thiếu tiền.
            let due = balance::of(&before)?.due;
            let find = transaction.find::<Payment>().filter(Payment::ORDER_ID.eq(id));
            let rows = find.order_asc(Payment::ID).all().await?;
            let received = || {
                rows.iter().filter(|row| {
                    row.kind == payment_kind::PAYMENT && row.status == payment_state::SUCCEEDED
                })
            };
            let counted = if received().any(|row| undone.contains(&row.id)) {
                // Đang sửa một khoản ghi nhầm: người mua có thể đã trả cả qua cổng, nên chỉ xét phần ghi tay. Bình thường thì tính cả, để một lần chuyển không bị ghi tay lần nữa.
                let by_hand = |row: &&Payment| {
                    BY_HAND.contains(&row.method.as_str()) && !undone.contains(&row.id)
                };
                totals::add(currency, received().filter(by_hand).map(|row| row.amount_minor))?
            } else {
                before.paid_minor
            };
            let most = totals::less(currency, before.agreed_minor, counted)?.max(due);
            if input.amount_minor > most {
                return Err(Error::conflict(
                    "orders.more_than_due",
                    "At most {due} more can be recorded for this order: what the buyer agreed to pay less what was already paid.",
                )
                .with_param("due", most));
            }
            let mut row =
                Self::payment_row(&before, who, payment_kind::PAYMENT, method, input.amount_minor);
            row.status = payment_state::SUCCEEDED.to_owned();
            row.reference.clone_from(reference);
            // Số giao dịch của một dòng đã đảo thì ghi lại được, bằng một dòng mới.
            row.dedupe = Some(match undone.len() {
                0 => dedupe.clone(),
                // Khoá người dùng chọn không có `#`, nên không đụng khoá nào của họ.
                count => format!("{dedupe}#{count}"),
            });
            row.request_key = Some(request_key.clone());
            row.note.clone_from(note);
            row.settled_at = Some(row.created_at);
            transaction.insert(row.clone()).exec().await?;
            let after = self.money_in(&transaction, who, &before, row.amount_minor).await?;
            self.payment_event(&transaction, tenant, who, None, &row).await?;
            transaction.commit().await?;
            Ok((row, after))
        };
        let (row, order) = tenant.db().write_with_retry(work).await?;
        self.settle_later(tenant, who, order).await?;
        Ok(row)
    }

    /// Mở một lần trả tiền qua cổng `gateway` cho số còn nợ. Gọi lại khi lần trước còn chờ, cùng số tiền: cùng một lần trả tiền.
    pub(crate) async fn start_payment(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        gateway: Option<&str>,
        return_url: Option<&str>,
    ) -> Result<(Payment, PaymentStart), Error> {
        let seen = self.placed_order(tenant, id).await?;
        let name = gateway.unwrap_or(&seen.payment_method);
        let unknown = || {
            Error::conflict(
                "orders.gateway_not_offered",
                "This order cannot be paid online that way.",
            )
        };
        let gateways = self.plugs.gateways_for(tenant).await?;
        let plug = gateways.into_iter().find(|one| one.name() == name).ok_or_else(unknown)?;
        if !plug.ready(tenant, OrgId::from_uuid(seen.org_id)).await? {
            return Err(unknown());
        }
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let order = lock_order(&transaction, id).await?;
            right.check(&transaction, &order).await?;
            let due = balance::of(&order)?.due;
            if order.status == status::CANCELLED || due == 0 {
                return Err(wrong_status(&order));
            }
            let find = transaction.find::<Payment>().filter(Payment::ORDER_ID.eq(id));
            let find = find
                .filter(Payment::KIND.eq(payment_kind::PAYMENT.to_owned()))
                .filter(Payment::METHOD.eq(name.to_owned()))
                .filter(Payment::STATUS.eq(payment_state::PENDING.to_owned()))
                .filter(Payment::AMOUNT_MINOR.eq(due));
            if let Some(waiting) = find.one().await? {
                return Ok((order, waiting));
            }
            let row = Self::payment_row(&order, who, payment_kind::PAYMENT, name, due);
            transaction.insert(row.clone()).exec().await?;
            self.payment_event(&transaction, tenant, who, None, &row).await?;
            transaction.commit().await?;
            Ok((order, row))
        };
        let (order, row) = tenant.db().write_with_retry(work).await?;
        let request = PaymentRequest {
            payment_id: row.id,
            order_id: id,
            order_number: order.number.as_deref().unwrap_or_default(),
            org_id: OrgId::from_uuid(order.org_id),
            amount_minor: row.amount_minor,
            currency: balance::currency(&order)?,
            return_url,
            expires_at: order.expires_at,
        };
        let start = plug.start(tenant, request).await?;
        Ok((row, start))
    }

    /// Kết quả cổng thanh toán báo về (`api::Orders::payment_result`).
    pub(crate) async fn payment_result(
        &self,
        tenant: &TenantContext,
        gateway: &str,
        result: PaymentResult<'_>,
    ) -> Result<(), Error> {
        let reference = result.reference.trim();
        if reference.is_empty() || reference.chars().count() > REFERENCE_MAX {
            return Err(Error::internal("a gateway gave a wrong transaction number"));
        }
        let read = tenant.db().read_latest();
        let find = read.find::<Payment>().filter(Payment::ID.eq(result.payment_id));
        let seen = find.one().await?;
        let ours = |row: &Payment| row.method == gateway && row.kind == payment_kind::PAYMENT;
        let seen = seen.filter(ours).ok_or_else(payment_not_found)?;
        let who = &Who::system();
        let dedupe = &format!("{gateway}:{reference}");
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let order = lock_order(&transaction, seen.order_id).await?;
            let find = transaction.find::<Payment>().filter(Payment::ID.eq(result.payment_id));
            let before = find.one().await?.ok_or_else(payment_not_found)?;
            let known = by_dedupe(&transaction, order.id, dedupe).await?;
            let (paid, currency) = match result.outcome {
                PaymentOutcome::Paid { amount_minor, currency } => (amount_minor, currency),
                PaymentOutcome::Failed => {
                    // Đã nhận tiền rồi mới có tin "hỏng" thì tin sau sai thứ tự: tiền đã ghi không tự mất.
                    if before.status == payment_state::PENDING {
                        let after = Payment {
                            status: payment_state::FAILED.to_owned(),
                            settled_at: Some(Timestamp::now()),
                            updated_at: next_version(before.updated_at),
                            ..before.clone()
                        };
                        self.change_payment(&transaction, tenant, who, &before, &after).await?;
                        transaction.commit().await?;
                    }
                    return Ok(None);
                }
            };
            if currency.code() != before.currency || !(1..=AMOUNT_MAX).contains(&paid) {
                return Err(conflict());
            }
            if let Some(known) = known {
                same(known, order.id, payment_kind::PAYMENT, paid)?;
                return Ok(None);
            }
            // Nhân viên thấy tiền về nên đã ghi tay chính lần chuyển này.
            let kind = payment_kind::PAYMENT;
            let entered = by_reference(&transaction, order.id, kind, reference).await?;
            if let Some(entered) = entered.filter(|row| BY_HAND.contains(&row.method.as_str())) {
                let entered = same(entered, order.id, kind, paid)?;
                if before.status == payment_state::PENDING {
                    let after = Payment {
                        status: payment_state::CANCELLED.to_owned(),
                        recorded_as: Some(entered.id),
                        updated_at: next_version(before.updated_at),
                        ..before.clone()
                    };
                    self.change_payment(&transaction, tenant, who, &before, &after).await?;
                }
                // Lần trả qua cổng này có thể đã đóng từ trước (đơn huỷ, cổng báo hỏng): dấu phải nằm ở chính dòng ghi tay.
                self.confirm_entry(&transaction, tenant, who, &entered).await?;
                transaction.commit().await?;
                return Ok(None);
            }
            let now = Timestamp::now();
            let settled = |row: Payment| Payment {
                status: payment_state::SUCCEEDED.to_owned(),
                amount_minor: paid,
                reference: Some(reference.to_owned()),
                dedupe: Some(dedupe.clone()),
                settled_at: Some(now),
                ..row
            };
            if before.status == payment_state::SUCCEEDED {
                // Người mua trả hai lần trong cùng một phiên: tiền thật, ghi thành dòng riêng để hoàn lại được.
                let row = Self::payment_row(&order, who, payment_kind::PAYMENT, gateway, paid);
                let row = settled(row);
                transaction.insert(row.clone()).exec().await?;
                self.payment_event(&transaction, tenant, who, None, &row).await?;
            } else {
                let after = Payment {
                    updated_at: next_version(before.updated_at),
                    ..settled(before.clone())
                };
                self.change_payment(&transaction, tenant, who, &before, &after).await?;
            }
            let after = self.money_in(&transaction, who, &order, paid).await?;
            transaction.commit().await?;
            Ok(Some(after))
        };
        let order = match tenant.db().write_with_retry(work).await {
            Ok(order) => order,
            // Mã giao dịch vừa được ghi cho một đơn khác.
            Err(error) if is_unique_violation(&error) => return Err(conflict()),
            Err(error) => return Err(error),
        };
        if let Some(order) = order {
            self.settle_later(tenant, who, order).await?;
        }
        Ok(())
    }

    /// Đơn vừa huỷ: thôi chờ các lần trả tiền còn dở. Tiền tới sau đó vẫn được ghi ([`payment_result`](Self::payment_result)).
    pub(crate) async fn cancel_waiting_payments(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        order: &Order,
    ) -> Result<(), Error> {
        let find = transaction.find::<Payment>().filter(Payment::ORDER_ID.eq(order.id));
        let find = find
            .filter(Payment::KIND.eq(payment_kind::PAYMENT.to_owned()))
            .filter(Payment::STATUS.eq(payment_state::PENDING.to_owned()));
        for before in find.order_asc(Payment::ID).all().await? {
            let after = Payment {
                status: payment_state::CANCELLED.to_owned(),
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            self.change_payment(transaction, tenant, who, &before, &after).await?;
        }
        Ok(())
    }
}
