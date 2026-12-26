//! Tiền của đơn: ghi nhận, không giữ. Tiền đi thẳng từ người mua tới cửa hàng (tiền mặt, chuyển khoản), hay qua đối tác có giấy phép mà một module cổng thanh toán
//! nối vào (`api::Payments`). Không cột nào, câu trả lời nào có chỗ cho số thẻ.
//!
//! Mọi thay đổi số tiền xảy ra khi đang khoá dòng đơn, nên hai lệnh cùng lúc không cộng sót hay hoàn quá. Chống ghi hai lần bằng `Payment::dedupe`, duy nhất trong khách:
//! cùng mã giao dịch thì là cùng một lần trả tiền.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Queries as _, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::api::{
    PaymentOutcome, PaymentRequest, PaymentResult, PaymentStart, RefundOutcome, RefundRequest,
};
use crate::balance;
use crate::entity::{Order, Payment, Return, method, payment_kind, payment_state, status};
use crate::errors::{payment_not_found, return_not_found, wrong_status};
use crate::events::{PaymentChanged, PaymentSnapshot};
use crate::history::Action;
use crate::lifecycle::{next, stop_waiting};
use crate::service::{OrderService, Right, Who, lock_order, next_version, save};
use crate::text;
use crate::totals::{self, AMOUNT_MAX};

const REFERENCE_MAX: usize = 100;
const NOTE_MAX: usize = 500;
/// Cách trả tiền nhân viên ghi tay được.
pub(crate) const BY_HAND: &[&str] = &[method::COD, method::BANK_TRANSFER];
/// Khoản hoàn qua cổng chưa rõ kết quả thì hỏi lại sau chừng này.
const ASK_AGAIN: Duration = Duration::from_mins(10);

/// Tiền nhân viên xác nhận đã nhận.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Received {
    pub key: String,
    pub method: String,
    pub amount_minor: i64,
    pub reference: Option<String>,
    pub note: Option<String>,
}

/// Tiền hoàn cho người mua.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GivenBack {
    pub key: String,
    pub amount_minor: i64,
    /// Hoàn tay bằng cách nào; bỏ trống khi hoàn qua cổng của `payment_id`.
    pub method: Option<String>,
    /// Hoàn từ lần trả tiền nào: bắt buộc khi hoàn qua cổng.
    pub payment_id: Option<Uuid>,
    pub return_id: Option<Uuid>,
    pub reference: Option<String>,
    pub note: Option<String>,
}

/// Kết quả một khoản hoàn qua cổng, do người tra ở đối tác.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Settled {
    pub refunded: bool,
    pub reference: Option<String>,
    pub note: Option<String>,
}

fn conflict() -> Error {
    Error::conflict(
        "orders.payment_conflict",
        "This key or transaction number was already used for another amount of money.",
    )
}

fn amount(value: i64, problems: &mut Vec<FieldError>) {
    text::range("amount_minor", value, 1, AMOUNT_MAX, problems);
}

/// Lệnh gọi lại: dòng đã có đúng là thứ đang xin ghi.
fn same(known: Payment, order: Uuid, kind: &str, amount: i64) -> Result<Payment, Error> {
    let same = known.order_id == order && known.kind == kind && known.amount_minor == amount;
    if same { Ok(known) } else { Err(conflict()) }
}

/// Khoản đã ghi dưới `dedupe`. Hai khách thuê đã gộp có thể có hai khoản như vậy: của đơn `order` thì lấy trước.
async fn by_dedupe(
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

fn same_reference(one: Option<&str>, other: Option<&str>) -> bool {
    one.map(normal) == other.map(normal)
}

/// Khoản của đơn đang khoá đã ghi với số giao dịch này, dù ghi tay hay cổng báo, dù cách trả ghi là gì: một số là một lần tiền đi.
async fn by_reference(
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
    let wanted = Some(reference);
    Ok(rows.into_iter().find(|row| same_reference(row.reference.as_deref(), wanted)))
}

impl OrderService {
    /// Một dòng tiền mới của `order`.
    fn payment_row(order: &Order, who: &Who, kind: &str, method: &str, amount: i64) -> Payment {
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
            updated_at: now,
        }
    }

    async fn payment_event(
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
    async fn change_payment(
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
            .set(Payment::UPDATED_AT, after.updated_at);
        update.filter(Payment::ID.eq(after.id)).exec().await?;
        self.payment_event(transaction, tenant, who, Some(before), after).await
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
            let find = transaction.find::<Payment>();
            let find = find.filter(Payment::REQUEST_KEY.eq(Some(request_key.clone())));
            if let Some(known) = find.one().await? {
                let kind = payment_kind::PAYMENT;
                // Cùng khoá thì phải là đúng lệnh đó: đổi số giao dịch hay cách trả là một khoản khác.
                let same_number = same_reference(known.reference.as_deref(), reference.as_deref());
                if !same_number || known.method != *method {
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
            let most = totals::less(currency, before.agreed_minor, before.paid_minor)?.max(0);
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
            row.dedupe = Some(dedupe.clone());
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
        let plug = self.plugs.gateway(name).ok_or_else(unknown)?;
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
                same(entered, order.id, kind, paid)?;
                if before.status == payment_state::PENDING {
                    let after = Payment {
                        status: payment_state::CANCELLED.to_owned(),
                        updated_at: next_version(before.updated_at),
                        ..before.clone()
                    };
                    self.change_payment(&transaction, tenant, who, &before, &after).await?;
                    transaction.commit().await?;
                }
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

    /// Hoàn tiền. Hoàn tay: nhân viên đã trả rồi mới ghi. Qua cổng: ghi trước (giữ chỗ số tiền, nên không hoàn quá được), rồi mới gọi cổng.
    pub(crate) async fn refund(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        input: &GivenBack,
    ) -> Result<Payment, Error> {
        let mut problems = Vec::new();
        let key = &text::key("key", &input.key, &mut problems);
        amount(input.amount_minor, &mut problems);
        let by_hand = input.method.as_deref();
        let by_hand = &by_hand.map(|raw| text::choice("method", raw, BY_HAND, &mut problems));
        if by_hand.is_none() && input.payment_id.is_none() {
            problems.push(FieldError::new(
                "method",
                "required",
                "or `payment_id` is required: how the money goes back",
            ));
        }
        let given = input.reference.as_deref();
        let reference = &text::optional("reference", given, REFERENCE_MAX, &mut problems);
        let note = &text::note("note", input.note.as_deref(), NOTE_MAX, &mut problems);
        text::finish(problems)?;
        let dedupe = &format!("refund:{id}:{key}");
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            if let Some(known) = by_dedupe(&transaction, id, dedupe).await? {
                // Cùng khoá thì phải là đúng lệnh đó, không chỉ đúng số tiền.
                let same_way = match by_hand {
                    Some(method) => {
                        let number =
                            same_reference(known.reference.as_deref(), reference.as_deref());
                        known.method == *method && number
                    }
                    None => !BY_HAND.contains(&known.method.as_str()),
                };
                let same_target =
                    known.payment_id == input.payment_id && known.return_id == input.return_id;
                if !same_way || !same_target {
                    return Err(conflict());
                }
                return same(known, id, payment_kind::REFUND, input.amount_minor);
            }
            if let (Some(_), Some(number)) = (by_hand, reference) {
                let kind = payment_kind::REFUND;
                if let Some(known) = by_reference(&transaction, id, kind, number).await? {
                    return same(known, id, kind, input.amount_minor);
                }
            }
            let source = match input.payment_id {
                Some(payment) => Some(self.source_of(&transaction, id, payment, input).await?),
                None => None,
            };
            if let Some(back) = input.return_id {
                let find = transaction.find::<Return>().filter(Return::ID.eq(back));
                let own = find.filter(Return::ORDER_ID.eq(id));
                own.one().await?.ok_or_else(return_not_found)?;
            }
            let most = balance::of(&before)?.refundable;
            if input.amount_minor > most {
                return Err(Error::conflict(
                    "orders.more_than_refundable",
                    "At most {refundable} of this order can be given back now. Cancel it or receive the returned goods first.",
                )
                .with_param("refundable", most));
            }
            let online = by_hand.is_none();
            let method = match (by_hand, &source) {
                (Some(method), _) => method.as_str(),
                (None, Some(source)) => source.method.as_str(),
                (None, None) => return Err(payment_not_found()),
            };
            let kind = payment_kind::REFUND;
            let mut row = Self::payment_row(&before, who, kind, method, input.amount_minor);
            row.dedupe = Some(dedupe.clone());
            row.payment_id = input.payment_id;
            row.return_id = input.return_id;
            row.note.clone_from(note);
            if !online {
                row.status = payment_state::SUCCEEDED.to_owned();
                row.reference.clone_from(reference);
                row.settled_at = Some(row.created_at);
            }
            transaction.insert(row.clone()).exec().await?;
            let mut after = next(&before);
            let currency = balance::currency(&before)?;
            after.refunded_minor =
                totals::add(currency, [before.refunded_minor, row.amount_minor])?;
            if online {
                after.refunding_minor =
                    totals::add(currency, [before.refunding_minor, row.amount_minor])?;
            }
            balance::refresh(&mut after)?;
            save(&transaction, &after).await?;
            let action = Action::RefundRecorded;
            self.note(&transaction, who, action, &before.status, &after, None).await?;
            self.payment_event(&transaction, tenant, who, None, &row).await?;
            transaction.commit().await?;
            Ok(row)
        };
        let row = tenant.db().write_with_retry(work).await?;
        if row.status == payment_state::PENDING {
            self.send_refund(tenant, &row).await?;
            let read = tenant.db().read_latest();
            let find = read.find::<Payment>().filter(Payment::ID.eq(row.id));
            return find.one().await?.ok_or_else(payment_not_found);
        }
        Ok(row)
    }

    /// Lần trả tiền mà khoản hoàn lấy lại: của đúng đơn này, đã nhận tiền, và còn đủ. Hoàn qua cổng thì nó phải là lần trả qua cổng.
    async fn source_of(
        &self,
        transaction: &TenantTx,
        order: Uuid,
        payment: Uuid,
        input: &GivenBack,
    ) -> Result<Payment, Error> {
        let find = transaction.find::<Payment>().filter(Payment::ORDER_ID.eq(order));
        let rows = find.order_asc(Payment::ID).all().await?;
        let source = rows.iter().find(|row| {
            row.id == payment
                && row.kind == payment_kind::PAYMENT
                && row.status == payment_state::SUCCEEDED
        });
        let source = source.ok_or_else(payment_not_found)?;
        if input.method.is_none() && self.plugs.gateway(&source.method).is_none() {
            return Err(Error::conflict(
                "orders.gateway_not_offered",
                "This order cannot be paid online that way.",
            ));
        }
        let currency = Currency::parse(&source.currency).map_err(Error::internal)?;
        let back = rows.iter().filter(|row| {
            row.payment_id == Some(payment)
                && row.kind == payment_kind::REFUND
                && row.status != payment_state::FAILED
        });
        let back = totals::add(currency, back.map(|row| row.amount_minor))?;
        let left = totals::less(currency, source.amount_minor, back)?;
        if input.amount_minor > left {
            return Err(Error::conflict(
                "orders.more_than_refundable",
                "At most {refundable} of this order can be given back now. Cancel it or receive the returned goods first.",
            )
            .with_param("refundable", left));
        }
        Ok(source.clone())
    }

    /// Nhờ cổng hoàn khoản `row` đang chờ. Không rõ kết quả thì để đó, job hỏi lại bằng đúng ID này.
    pub(crate) async fn send_refund(
        &self,
        tenant: &TenantContext,
        row: &Payment,
    ) -> Result<(), Error> {
        let Some(plug) = self.plugs.gateway(&row.method) else { return Ok(()) };
        let read = tenant.db().read_latest();
        let source = match row.payment_id {
            Some(id) => read.find::<Payment>().filter(Payment::ID.eq(id)).one().await?,
            None => None,
        };
        let source = source.ok_or_else(payment_not_found)?;
        let order = self.placed_order(tenant, row.order_id).await?;
        // Job đọc cả loạt rồi hỏi từng khoản: trong lúc chờ các khoản trước, nhân viên có thể đã ghi là khoản này hỏng và hoàn cách khác.
        let now = tenant.db().read_latest();
        let now = now.find::<Payment>().filter(Payment::ID.eq(row.id)).one().await?;
        if now.is_none_or(|now| now.status != payment_state::PENDING) {
            return Ok(());
        }
        let request = RefundRequest {
            refund_id: row.id,
            order_id: order.id,
            order_number: order.number.as_deref().unwrap_or_default(),
            org_id: OrgId::from_uuid(order.org_id),
            payment_id: source.id,
            payment_reference: source.reference.as_deref().unwrap_or_default(),
            amount_minor: row.amount_minor,
            currency: balance::currency(&order)?,
        };
        match plug.refund(tenant, request).await {
            Ok(outcome) => self.refund_result(tenant, &row.method, row.id, outcome).await,
            Err(error) => {
                tracing::warn!(code = error.code(), "a refund is asked for again later");
                Ok(())
            }
        }
    }

    pub(crate) async fn refund_result(
        &self,
        tenant: &TenantContext,
        gateway: &str,
        id: Uuid,
        outcome: RefundOutcome,
    ) -> Result<(), Error> {
        let (done, reference) = match outcome {
            RefundOutcome::Waiting => return Ok(()),
            RefundOutcome::Refused => (false, None),
            RefundOutcome::Refunded { reference } => {
                (true, Some(reference.chars().take(REFERENCE_MAX).collect::<String>()))
            }
        };
        let read = tenant.db().read_latest();
        let seen = read.find::<Payment>().filter(Payment::ID.eq(id)).one().await?;
        let ours = |row: &Payment| row.method == gateway && row.kind == payment_kind::REFUND;
        let seen = seen.filter(ours).ok_or_else(payment_not_found)?;
        let who = &Who::system();
        self.close_refund(tenant, who, Right::System, &seen, done, reference, None).await.map(drop)
    }

    /// Nhân viên đã tra ở đối tác nên biết kết quả của khoản hoàn `refund` còn chờ: cổng đã gỡ, hay không bao giờ trả lời nữa.
    pub(crate) async fn settle_refund(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        refund: Uuid,
        input: &Settled,
    ) -> Result<Payment, Error> {
        let mut problems = Vec::new();
        let given = input.reference.as_deref();
        let reference = text::optional("reference", given, REFERENCE_MAX, &mut problems);
        if input.refunded && reference.is_none() {
            problems.push(FieldError::new("reference", "required", "is required"));
        }
        let note = text::note("note", input.note.as_deref(), NOTE_MAX, &mut problems);
        text::finish(problems)?;
        // Kiểm quyền trên đơn trước, để người ngoài phạm vi không biết khoản này có hay không.
        let transaction = tenant.db().begin_write().await?;
        let order = lock_order(&transaction, id).await?;
        right.check(&transaction, &order).await?;
        drop(transaction);
        let read = tenant.db().read_latest();
        let find = read.find::<Payment>().filter(Payment::ID.eq(refund));
        let seen = find.filter(Payment::ORDER_ID.eq(id)).one().await?.filter(|row| {
            row.kind == payment_kind::REFUND && !BY_HAND.contains(&row.method.as_str())
        });
        let seen = seen.ok_or_else(payment_not_found)?;
        let done = input.refunded;
        let row = self.close_refund(tenant, who, right, &seen, done, reference, note).await?;
        let wanted = if done { payment_state::SUCCEEDED } else { payment_state::FAILED };
        let same = !done || same_reference(row.reference.as_deref(), input.reference.as_deref());
        if row.status == wanted && same { Ok(row) } else { Err(conflict()) }
    }

    /// Khoản hoàn qua cổng đã có kết quả. Trả dòng như nó đang lưu: đã có kết quả từ trước thì không đổi, trừ khi đối tác từ chối rồi lại trả, hay "đã hoàn" là do nhân viên ghi.
    /// Nhân viên đã ghi tay chính lần chuyển đó thì trả dòng ghi tay.
    #[expect(clippy::too_many_arguments)]
    async fn close_refund(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        seen: &Payment,
        done: bool,
        reference: Option<String>,
        note: Option<String>,
    ) -> Result<Payment, Error> {
        let (reference, note) = (&reference, &note);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let order = lock_order(&transaction, seen.order_id).await?;
            right.check(&transaction, &order).await?;
            let find = transaction.find::<Payment>().filter(Payment::ID.eq(seen.id));
            let before = find.one().await?.ok_or_else(payment_not_found)?;
            // Đối tác nói "từ chối" rồi lại nói "đã hoàn": tiền đã đi thật, nên ghi lại.
            let after_all = done && before.status == payment_state::FAILED;
            // Nhân viên ghi "đã hoàn" mà đối tác nói không: người mua chưa nhận gì.
            let not_after_all =
                !done && before.status == payment_state::SUCCEEDED && before.settled_by_hand;
            if before.status != payment_state::PENDING && !after_all && !not_after_all {
                return Ok(before);
            }
            let by_staff = matches!(right, Right::Staff(..));
            let mut entered = None;
            if done && let Some(number) = reference {
                let kind = payment_kind::REFUND;
                let known = by_reference(&transaction, order.id, kind, number).await?;
                let known = known.map(|row| (BY_HAND.contains(&row.method.as_str()), row));
                match known {
                    Some((true, row)) => {
                        entered = Some(same(row, order.id, kind, before.amount_minor)?);
                    }
                    // Có cổng dùng một số cho nhiều khoản hoàn, nên chỉ người gõ mới bị hỏi lại.
                    Some((false, _)) if by_staff => return Err(conflict()),
                    _ => {}
                }
            }
            // Từ đây `sent`: khoản NÀY đã trả tiền. Đã có dòng ghi tay cho chính lần chuyển đó thì khoản này không tính lần nữa.
            let sent = done && entered.is_none();
            if after_all && let Some(entered) = entered {
                return Ok(entered);
            }
            let currency = balance::currency(&order)?;
            let amount = before.amount_minor;
            let mut now = next(&order);
            if after_all {
                if amount > balance::of(&order)?.refundable {
                    // Trong lúc đó đã hoàn bằng cách khác: người mua nhận hai lần, sổ không ghi được, phải có người xử lý với đối tác.
                    tracing::error!(refund = %seen.id, "a refused refund was paid out after all, on top of another one");
                    return Err(conflict());
                }
                now.refunded_minor = totals::add(currency, [order.refunded_minor, amount])?;
            } else {
                if !not_after_all {
                    now.refunding_minor = totals::less(currency, order.refunding_minor, amount)?;
                }
                if !sent {
                    // Trả lại chỗ đã giữ: số này lại hoàn được bằng cách khác.
                    now.refunded_minor = totals::less(currency, order.refunded_minor, amount)?;
                }
            }
            balance::refresh(&mut now)?;
            save(&transaction, &now).await?;
            let state = if sent { payment_state::SUCCEEDED } else { payment_state::FAILED };
            let after = Payment {
                status: state.to_owned(),
                settled_by_hand: by_staff,
                reference: reference.clone(),
                note: note.clone().or_else(|| before.note.clone()),
                settled_at: Some(Timestamp::now()),
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            self.change_payment(&transaction, tenant, who, &before, &after).await?;
            if who.user_id.is_some() {
                let action = Action::RefundRecorded;
                self.note(&transaction, who, action, &order.status, &now, None).await?;
            }
            transaction.commit().await?;
            Ok(entered.unwrap_or(after))
        };
        tenant.db().write_with_retry(work).await
    }

    /// Hỏi lại cổng về các khoản hoàn chưa rõ kết quả.
    pub(crate) async fn ask_about_refunds(&self, tenant: &TenantContext) -> Result<(), Error> {
        let mut after = Uuid::nil();
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<Payment>();
            let find = find
                .filter(Payment::STATUS.eq(payment_state::PENDING.to_owned()))
                .filter(Payment::KIND.eq(payment_kind::REFUND.to_owned()))
                .filter(Payment::UPDATED_AT.lte(Timestamp::now() - ASK_AGAIN))
                .filter(Payment::ID.gt(after));
            let rows = find.order_asc(Payment::ID).limit(200).all().await?;
            let Some(last) = rows.last() else { return Ok(()) };
            after = last.id;
            for row in rows {
                // Một khoản hỏng không chặn các khoản sau.
                if let Err(error) = self.send_refund(tenant, &row).await {
                    tracing::warn!(code = error.code(), refund = %row.id, "a refund is asked for again later");
                }
            }
        }
    }
}
