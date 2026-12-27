//! Hoàn tiền: ghi tay khoản nhân viên đã trả, hay nhờ cổng trả rồi chờ kết quả. Cùng luật với tiền vào (`payments.rs`): mọi thay đổi số tiền khi đang khoá dòng đơn, một số giao
//! dịch là một lần tiền đi.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::api::{RefundOutcome, RefundRequest};
use crate::balance;
use crate::entity::{Payment, Return, payment_kind, payment_state};
use crate::errors::{payment_not_found, return_not_found};
use crate::history::Action;
use crate::lifecycle::{next, stop_waiting};
use crate::payments::{
    BY_HAND, NOTE_MAX, REFERENCE_MAX, amount, by_dedupe, by_reference, conflict, reversed, same,
    same_reference,
};
use crate::reversals::earliest;
use crate::service::{OrderService, Right, Who, lock_order, next_version, save};
use crate::text;
use crate::totals;

/// Khoản hoàn qua cổng chưa rõ kết quả thì hỏi lại sau chừng này.
const ASK_AGAIN: Duration = Duration::from_mins(10);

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

/// Mọi khoản hoàn của đơn đang khoá.
async fn refunds_of(transaction: &TenantTx, order: Uuid) -> Result<Vec<Payment>, Error> {
    let find = transaction.find::<Payment>().filter(Payment::ORDER_ID.eq(order));
    let find = find.filter(Payment::KIND.eq(payment_kind::REFUND.to_owned()));
    find.order_asc(Payment::ID).all().await
}

impl OrderService {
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
                let undone = reversed(&transaction, id).await?;
                if !same_way || !same_target || undone.contains(&known.id) {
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
            row.owed_since = before.refund_since;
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
        let undone = reversed(transaction, order).await?;
        let source = rows.iter().find(|row| {
            row.id == payment
                && !undone.contains(&row.id)
                && row.kind == payment_kind::PAYMENT
                && row.status == payment_state::SUCCEEDED
        });
        let source = source.ok_or_else(payment_not_found)?;
        if input.method.is_none() && self.plugs.gateway(&source.method)?.is_none() {
            return Err(Error::conflict(
                "orders.gateway_not_offered",
                "This order cannot be paid online that way.",
            ));
        }
        let currency = Currency::parse(&source.currency).map_err(Error::internal)?;
        // Khoản cổng đã trả lại mà được tính ở một dòng ghi tay không nêu lần trả này thì cũng là đã lấy lại.
        let elsewhere = |row: &Payment| {
            let hand = rows.iter().find(|hand| Some(hand.id) == row.recorded_as);
            hand.is_some_and(|hand| hand.payment_id != Some(payment))
        };
        let back = rows.iter().filter(|row| {
            row.payment_id == Some(payment)
                && row.kind == payment_kind::REFUND
                && (row.status != payment_state::FAILED || elsewhere(row))
                && !undone.contains(&row.id)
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
        let Some(plug) = self.plugs.gateway(&row.method)? else { return Ok(()) };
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
                // Cổng không nêu số thì tiền vẫn đã đi: ghi là không có số, đừng coi số trống là một số.
                let number: String = reference.trim().chars().take(REFERENCE_MAX).collect();
                (true, Some(number).filter(|number| !number.is_empty()))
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
            let by_staff = matches!(right, Right::Staff(..));
            let open = match before.status.as_str() {
                payment_state::PENDING => true,
                // Đối tác nói "từ chối" rồi lại nói "đã hoàn": tiền đã đi thật, nên ghi lại.
                // Người đã nối nó với một dòng ghi tay, giờ biết là không phải: gỡ ra. Dòng ghi tay vẫn tính tới khi có người đảo.
                payment_state::FAILED => done || before.recorded_as.is_some(),
                // Người đã ghi "đã hoàn" thì cổng nói sau cùng: xác nhận, hay nói là không. Cổng đã nói thì không ai gỡ được nữa.
                _ => before.settled_by_hand && !(done && by_staff),
            };
            if !open {
                return Ok(before);
            }
            let refunds = refunds_of(&transaction, order.id).await?;
            let undone = reversed(&transaction, order.id).await?;
            let linked = refunds.iter().find(|row| Some(row.id) == before.recorded_as);
            // Người đã nối nhầm: cổng báo một số KHÁC, nên đây là một lần chuyển khác, tính riêng.
            let other = |hand: &Payment| {
                let number = same_reference(hand.reference.as_deref(), reference.as_deref());
                done && !by_staff && reference.is_some() && !hand.confirmed && !number
            };
            if linked.is_some_and(other) {
                tracing::warn!(refund = %seen.id, "a gateway gave another number than the entry its refund was matched with: it is taken as another transfer");
            }
            if let Some(hand) = linked.filter(|hand| !other(hand))
                && (done || hand.confirmed)
            {
                if done && !by_staff {
                    self.confirm_entry(&transaction, tenant, who, hand).await?;
                    transaction.commit().await?;
                }
                // Cổng đã xác nhận thì người không nói ngược lại được.
                return if !done && by_staff { Err(conflict()) } else { Ok(hand.clone()) };
            }
            // Dòng ghi tay của chính lần chuyển này. Một khoản hoàn là một lần tiền đi, và một dòng ghi tay chỉ thay cho một khoản: nối thẳng bằng `recorded_as`, không đoán lại
            // từ số giao dịch, vì có cổng dùng một số cho nhiều khoản và báo lại tin cũ.
            let mut entered = None;
            if done {
                let twins = refunds.iter().filter(|row| {
                    row.id != before.id
                        && !undone.contains(&row.id)
                        && row.status == payment_state::SUCCEEDED
                        && reference.is_some()
                        && same_reference(row.reference.as_deref(), reference.as_deref())
                });
                let twins: Vec<&Payment> = twins.collect();
                let free = twins.iter().find(|row| {
                    BY_HAND.contains(&row.method.as_str())
                        && !refunds.iter().any(|one| one.recorded_as == Some(row.id))
                });
                entered = match free {
                    Some(hand) => {
                        let kind = payment_kind::REFUND;
                        Some(same((*hand).clone(), order.id, kind, before.amount_minor)?)
                    }
                    // Người gõ một số đã có thì phải xem lại; cổng thì tin.
                    None if by_staff && !twins.is_empty() => return Err(conflict()),
                    None => None,
                };
            }
            // Khoản NÀY có được tính vào số đã hoàn không, trước và sau.
            let (counted, counts) =
                (before.status != payment_state::FAILED, done && entered.is_none());
            let currency = balance::currency(&order)?;
            let amount = before.amount_minor;
            let mut now = next(&order);
            if before.status == payment_state::PENDING {
                now.refunding_minor = totals::less(currency, order.refunding_minor, amount)?;
            }
            if counts && !counted {
                if amount > balance::of(&order)?.refundable {
                    // Trong lúc đó đã hoàn bằng cách khác: người mua nhận hai lần, sổ không ghi được, phải có người xử lý với đối tác.
                    tracing::error!(refund = %seen.id, "a refused refund was paid out after all, on top of another one");
                    return Err(conflict());
                }
                now.refunded_minor = totals::add(currency, [order.refunded_minor, amount])?;
            } else if counted && !counts {
                // Trả lại chỗ đã giữ: số này lại hoàn được bằng cách khác, và hạn phải hoàn chạy từ mốc cũ.
                now.refunded_minor = totals::less(currency, order.refunded_minor, amount)?;
                now.refund_since = earliest(order.refund_since, before.owed_since);
            }
            balance::refresh(&mut now)?;
            stop_waiting(&mut now)?;
            save(&transaction, &now).await?;
            let state = if counts { payment_state::SUCCEEDED } else { payment_state::FAILED };
            let after = Payment {
                status: state.to_owned(),
                settled_by_hand: by_staff,
                recorded_as: entered.as_ref().map(|hand| hand.id),
                // Cổng xác nhận mà không nêu số: giữ số nhân viên đã chốt, để ghi tay lại số đó không thành khoản thứ hai.
                reference: reference.clone().or_else(|| before.reference.clone()).filter(|_| done),
                note: note.clone().or_else(|| before.note.clone()),
                settled_at: Some(Timestamp::now()),
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            self.change_payment(&transaction, tenant, who, &before, &after).await?;
            if !by_staff && let Some(hand) = &entered {
                self.confirm_entry(&transaction, tenant, who, hand).await?;
            }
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
