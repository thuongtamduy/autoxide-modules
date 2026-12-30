//! Máy trạng thái của đơn. Mỗi lệnh: khoá đơn → kiểm quyền → kiểm trạng thái → ghi đơn, dòng lịch sử, event trong cùng transaction → việc với kho sau khi commit.
//!
//! ```text
//! pending → confirmed → preparing → shipped → delivered → completed
//!    └──────────┴───────────┴──→ cancelled ←──┘ (giao không được)
//! ```
//!
//! - Người mua tự huỷ được khi cửa hàng chưa bắt đầu chuẩn bị; cửa hàng huỷ được tới trước khi hàng rời kho. Đang trừ kho thì không ai huỷ được.
//! - Trừ kho phải XONG rồi đơn mới là `shipped`: kho không có hàng thì đơn đứng yên và người bấm thấy lỗi.
//! - Thuế chốt theo ngày người mua nhận hàng ([`OrderService::deliver`]), dù ghi muộn; tổng tiền không đổi.
//! - Lệnh gọi lại khi đơn đã ở đúng trạng thái đích thì không làm gì và trả đơn: bấm hai lần không phải là lỗi.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use modules_common::scope;
use uuid::Uuid;

use crate::balance;
use crate::entity::{Order, Return, delivery_status, method, return_status, status, stock};
use crate::errors::{
    already_delivered, being_shipped, goods_not_held, not_paid, nothing_to_deliver,
    order_not_found, wrong_status,
};
use crate::history::Action;
use crate::permissions::ORDERS_BACKDATE;
use crate::service::{OrderService, Right, Who, lock_order, next_version, save};
use crate::text::{self, NOTE_MAX};
use crate::{jobs, settings};

/// Lý do huỷ người ta chọn được; `expired` và `undelivered` do máy và lệnh giao hỏng ghi.
pub(crate) const BUYER_REASONS: &[&str] =
    &["changed_mind", "wrong_information", "too_slow", "found_better_price", "other"];
pub(crate) const STAFF_REASONS: &[&str] =
    &["buyer_asked", "out_of_stock", "cannot_deliver", "suspicious", "wrong_price", "other"];
const EXPIRED: &str = "expired";
const UNDELIVERED: &str = "undelivered";

/// Ngày giao lùi quá chừng này so với lúc ghi thì cần [`ORDERS_BACKDATE`]: bảy ngày đủ cho người giao ghi bù sau kỳ nghỉ, lùi xa hơn là chọn kỳ thuế.
const LATE: Duration = crate::api::BACKDATE_AFTER;

/// Kiện hàng, đã kiểm.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Carrier {
    pub carrier: Option<String>,
    pub tracking_code: Option<String>,
    /// Hàng rời cửa hàng lúc nào, khi bên báo biết; `None`: lúc bấm.
    pub left_at: Option<Timestamp>,
}

impl Carrier {
    pub(crate) fn checked(carrier: Option<&str>, code: Option<&str>) -> Result<Self, Error> {
        let mut problems = Vec::new();
        let carrier = text::optional("carrier", carrier, 100, &mut problems);
        let tracking_code = text::optional("tracking_code", code, 100, &mut problems);
        text::finish(problems)?;
        Ok(Carrier { carrier, tracking_code, left_at: None })
    }

    pub(crate) fn left_at(mut self, at: Option<Timestamp>) -> Self {
        // Cùng lý do cắt như ở `deliver`: database giữ tới micro giây.
        self.left_at = at.and_then(|at| Timestamp::from_unix_micros(at.as_unix_micros()));
        self
    }
}

/// Đơn đang chờ cửa hàng hay đang làm, hàng chưa rời kho.
fn is_open(order: &Order) -> bool {
    [status::PENDING, status::CONFIRMED, status::PREPARING].contains(&order.status.as_str())
}

/// Phải trả đủ trước khi làm hàng: mọi cách trả trừ tiền mặt khi nhận.
pub(crate) fn is_prepaid(order: &Order) -> bool {
    order.payment_method != method::COD
}

/// Bản sau của `before`: phiên bản mới, mọi thứ khác giữ nguyên.
pub(crate) fn next(before: &Order) -> Order {
    Order { updated_at: next_version(before.updated_at), ..before.clone() }
}

/// Ghi ý định với kho.
pub(crate) fn intend(order: &mut Order, what: &str) {
    order.stock = what.to_owned();
    order.stock_at = next_version(order.stock_at);
}

/// Nhả hàng khi đơn đóng. Cả đơn đang thiếu: lần giữ cũ của nó có thể còn sống, vì lệnh nhả từng hỏng.
fn release(order: &mut Order) {
    if order.stock != stock::NONE {
        intend(order, stock::TO_RELEASE);
    }
}

impl OrderService {
    /// Cửa hàng nhận đơn: hợp đồng được giao kết từ lúc này.
    pub(crate) async fn confirm(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
    ) -> Result<Order, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            match before.status.as_str() {
                status::PENDING => {}
                status::CONFIRMED => return Ok(before),
                _ => return Err(wrong_status(&before)),
            }
            if before.stock == stock::SHORT {
                return Err(goods_not_held());
            }
            let mut after = next(&before);
            after.status = status::CONFIRMED.to_owned();
            after.confirmed_at = Some(Timestamp::now());
            // Đơn chờ tiền vẫn chờ tới hạn trả tiền; đơn khác thì hết phải chờ ai.
            if !(is_prepaid(&before) && balance::of(&before)?.due > 0)
                && before.expires_at.is_some()
            {
                after.expires_at = None;
                if before.stock != stock::NONE {
                    intend(&mut after, keep_or_hold(&before));
                }
            }
            save(&transaction, &after).await?;
            let action = Action::Confirmed;
            self.moved(&transaction, tenant, who, action, Some(&before), &after, None).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let order = tenant.db().write_with_retry(work).await?;
        self.settle_later(tenant, who, order).await
    }

    pub(crate) async fn prepare(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
    ) -> Result<Order, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            match before.status.as_str() {
                status::CONFIRMED => {}
                status::PREPARING => return Ok(before),
                _ => return Err(wrong_status(&before)),
            }
            if is_prepaid(&before) && balance::of(&before)?.due > 0 {
                return Err(not_paid());
            }
            let mut after = next(&before);
            after.status = status::PREPARING.to_owned();
            save(&transaction, &after).await?;
            let action = Action::Preparing;
            self.moved(&transaction, tenant, who, action, Some(&before), &after, None).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Giao cho vận chuyển: trừ kho rồi mới đổi trạng thái. Nhận cả đơn vừa xác nhận: cửa hàng nhỏ không qua bước chuẩn bị.
    pub(crate) async fn ship(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        parcel: &Carrier,
    ) -> Result<Order, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            match before.status.as_str() {
                status::CONFIRMED | status::PREPARING => {}
                status::SHIPPED => return Ok(before),
                _ => return Err(wrong_status(&before)),
            }
            // Đơn tự đến lấy mà gửi qua bên giao hàng là bán từ xa: phí giao, địa chỉ, cách trả tiền của nó chưa hề được xét cho việc đó.
            if before.pickup && (parcel.carrier.is_some() || parcel.tracking_code.is_some()) {
                return Err(nothing_to_deliver());
            }
            if is_prepaid(&before) && balance::of(&before)?.due > 0 {
                return Err(not_paid());
            }
            if before.stock == stock::TO_COMMIT {
                // Lệnh khác đang trừ kho, hay lần trước đứt giữa chừng: làm tiếp, không ghi đè kiện hàng của nó.
                return Ok(before);
            }
            let mut after = next(&before);
            after.carrier.clone_from(&parcel.carrier);
            after.tracking_code.clone_from(&parcel.tracking_code);
            // Ghi từ bây giờ, để job làm nốt sau khi máy chủ dừng vẫn biết. Không trước lúc đặt, không ở tương lai.
            let earliest = before.placed_at.unwrap_or(before.created_at);
            after.left_at = parcel.left_at.map(|at| at.min(Timestamp::now()).max(earliest));
            if before.stock != stock::NONE {
                intend(&mut after, stock::TO_COMMIT);
            }
            save(&transaction, &after).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let order = tenant.db().write_with_retry(work).await?;
        if order.status == status::SHIPPED {
            return Ok(order);
        }
        self.finish_shipping(tenant, who, id).await
    }

    /// Nửa sau của [`ship`](Self::ship), cũng là việc của job đối soát: trừ kho, rồi đơn thành `shipped`. Kho từ chối thì đơn về như trước.
    pub(crate) async fn finish_shipping(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
    ) -> Result<Order, Error> {
        let seen = self.placed_order(tenant, id).await?;
        let taken =
            if seen.stock == stock::NONE { Ok(seen) } else { self.take_out(tenant, who, id).await };
        let took = taken.as_ref().ok().filter(|one| one.stock == stock::TO_COMMIT);
        let took = took.map(|one| one.hold_attempt);
        if let Err(error) = taken {
            let back = match error.code() {
                // Hàng còn đang giữ cho đơn, chỉ là chưa về hay vừa bị mất. Lần giữ có thể vừa lập với hạn ngắn: job đối soát nới hạn cho nó.
                "inventory.goods_not_here" => stock::TO_KEEP,
                // Hàng có số sê-ri mà người lấy hàng chưa chọn (hay chọn chưa khớp) chiếc nào đi: chọn xong bấm giao lại, trong lúc đó vẫn sửa, huỷ đơn được.
                "inventory.serials_required" | "inventory.serial_in_other_lot" => stock::TO_KEEP,
                "orders.not_enough_stock" | "orders.goods_not_held" => stock::SHORT,
                // Lỗi tạm: giữ ý định, bấm lại hay job làm tiếp.
                _ => return Err(error),
            };
            if let Some(now) = self.read_order(tenant, id).await?
                && now.stock == stock::TO_COMMIT
            {
                if back == stock::SHORT {
                    self.mark_short(tenant, who, &now).await?;
                } else {
                    self.stock_moved(tenant, &now, back, now.hold_attempt).await?;
                }
            }
            return Err(error);
        }
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            if before.status == status::SHIPPED {
                return Ok(before);
            }
            let ready = [status::CONFIRMED, status::PREPARING].contains(&before.status.as_str());
            // Lệnh bấm cùng lúc thấy hàng chưa về nên đã lùi ý định, nhưng lệnh này đã trừ kho xong.
            let same = took == Some(before.hold_attempt);
            let ours = same
                && [stock::TO_KEEP, stock::HELD, stock::SHORT].contains(&before.stock.as_str());
            if ready && before.stock == stock::TO_COMMIT && !same {
                // Đơn đã sang lần giữ khác trong lúc lệnh này trừ kho: lần đó chưa trừ.
                return Err(being_shipped());
            }
            if !ready || !(ours || [stock::NONE, stock::TO_COMMIT].contains(&before.stock.as_str()))
            {
                return Err(wrong_status(&before));
            }
            let mut after = next(&before);
            after.status = status::SHIPPED.to_owned();
            after.delivery_status = delivery_status::IN_TRANSIT.to_owned();
            after.shipped_at = before.left_at.or(Some(Timestamp::now()));
            after.expires_at = None;
            if ours || before.stock == stock::TO_COMMIT {
                // Lúc người ta bấm giao, không phải lúc job làm nốt sau khi máy chủ dừng giữa chừng: ngày giao thật không được trước mốc này.
                after.shipped_at = before.left_at.or(Some(before.stock_at.min(Timestamp::now())));
                intend(&mut after, stock::COMMITTED);
            }
            save(&transaction, &after).await?;
            let action = Action::Shipped;
            self.moved(&transaction, tenant, who, action, Some(&before), &after, None).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Người mua đã nhận hàng lúc `received` (`None`: bây giờ): quyền sở hữu chuyển giao, thuế phát sinh, nên thuế chốt theo mức của NGÀY ĐÓ ở Việt Nam. Dòng lịch sử giữ ai ghi và
    /// ghi lúc nào. Bên gọi là module khác thì nó tự kiểm quyền lùi ngày (`api::BACKDATE`).
    pub(crate) async fn deliver(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        received: Option<Timestamp>,
    ) -> Result<Order, Error> {
        // Hàng chưa có nhãn thuế lúc đặt thì hỏi lại, trước transaction.
        let labels = self.missing_tax_labels(tenant, id).await?;
        let labels = &labels;
        // Database giữ tới micro giây: cắt trước, để báo lại cùng thời điểm vẫn là cùng thời điểm.
        let received = received.and_then(|at| Timestamp::from_unix_micros(at.as_unix_micros()));
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            match before.status.as_str() {
                status::SHIPPED => {}
                status::DELIVERED | status::COMPLETED => {
                    // Thuế đã chốt theo ngày đã ghi: nêu ngày khác thì phải nói là không đổi được, không im lặng bỏ qua.
                    return match (received, before.delivered_at) {
                        (Some(asked), Some(known)) if asked != known => {
                            Err(already_delivered(known))
                        }
                        _ => Ok(before),
                    };
                }
                _ => return Err(wrong_status(&before)),
            }
            // Đồng hồ máy này có thể chậm hơn máy đã ghi lúc hàng rời cửa hàng.
            let now = Timestamp::now().max(before.shipped_at.unwrap_or(Timestamp::MIN));
            let received = received.unwrap_or(now);
            check_received(&before, received, now)?;
            if received < now - LATE
                && let Right::Staff(principal, _) = right
            {
                // Quyền ghi đã giao vừa kiểm xong, nên thiếu quyền này là 403: họ biết có đơn.
                let at = scope::target(before.org_id);
                principal.require_write_at(&transaction, &ORDERS_BACKDATE, at).await?;
            }
            let mut after = next(&before);
            after.status = status::DELIVERED.to_owned();
            after.delivery_status = delivery_status::DELIVERED.to_owned();
            after.delivered_at = Some(received);
            after.delivery_recorded_at = Some(now);
            let shop = settings::shop(&transaction, tenant, before.org_id).await?;
            self.settle_tax(&transaction, &mut after, shop.tax_method, received, labels).await?;
            save(&transaction, &after).await?;
            let action = Action::Delivered;
            self.moved(&transaction, tenant, who, action, Some(&before), &after, None).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Đóng đơn đã giao, đã trả đủ, không còn yêu cầu trả hàng nào chờ.
    pub(crate) async fn complete(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
    ) -> Result<Order, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            match before.status.as_str() {
                status::DELIVERED => {}
                status::COMPLETED => return Ok(before),
                _ => return Err(wrong_status(&before)),
            }
            if balance::of(&before)?.due > 0 {
                return Err(not_paid());
            }
            if balance::of(&before)?.refundable > 0 || before.refunding_minor > 0 {
                return Err(Error::conflict(
                    "orders.refund_due",
                    "The buyer still has to get money of this order back: refund it first.",
                ));
            }
            if open_returns(&transaction, id).await? {
                return Err(Error::conflict(
                    "orders.return_open",
                    "A return of this order is still waiting: answer or receive it first.",
                ));
            }
            let mut after = next(&before);
            after.status = status::COMPLETED.to_owned();
            after.completed_at = Some(Timestamp::now());
            save(&transaction, &after).await?;
            let action = Action::Completed;
            self.moved(&transaction, tenant, who, action, Some(&before), &after, None).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Huỷ. `by_buyer`: chỉ khi cửa hàng chưa bắt đầu chuẩn bị.
    pub(crate) async fn cancel(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        reason: &str,
        note: Option<&str>,
    ) -> Result<Order, Error> {
        let by_buyer = matches!(right, Right::Account(_) | Right::Secret(_));
        let mut problems = Vec::new();
        let known = if by_buyer { BUYER_REASONS } else { STAFF_REASONS };
        let reason = &text::choice("reason", reason, known, &mut problems);
        let note = &text::note("note", note, NOTE_MAX, &mut problems);
        text::finish(problems)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            if before.status == status::CANCELLED {
                return Ok(before);
            }
            if !(is_open(&before) && (!by_buyer || buyer_may_cancel(&before))) {
                return Err(wrong_status(&before));
            }
            if before.stock == stock::TO_COMMIT {
                return Err(being_shipped());
            }
            let draft = next(&before);
            let after =
                self.close(&transaction, tenant, who, &before, draft, reason, note.clone()).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let order = tenant.db().write_with_retry(work).await?;
        self.settle_later(tenant, who, order).await
    }

    /// Đơn `before` thành đã huỷ, trong transaction đang khoá nó. `after`: bản sau, chưa mang trạng thái mới.
    #[expect(clippy::too_many_arguments)]
    async fn close(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: &Order,
        mut after: Order,
        reason: &str,
        note: Option<String>,
    ) -> Result<Order, Error> {
        after.status = status::CANCELLED.to_owned();
        after.cancel_reason = Some(reason.to_owned());
        after.cancelled_at = Some(Timestamp::now());
        after.expires_at = None;
        if before.status != status::SHIPPED {
            release(&mut after);
        }
        balance::refresh(&mut after)?;
        save(transaction, &after).await?;
        self.cancel_waiting_payments(transaction, tenant, who, &after).await?;
        let action = Action::Cancelled;
        self.moved(transaction, tenant, who, action, Some(before), &after, note).await?;
        Ok(after)
    }

    /// Hàng quay về mà người mua chưa nhận: đơn huỷ, chưa có thuế nào phát sinh. `restock`: còn bán được, nhập về kho.
    pub(crate) async fn undeliver(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        restock: bool,
        note: Option<&str>,
    ) -> Result<Order, Error> {
        let mut problems = Vec::new();
        let note = &text::note("note", note, NOTE_MAX, &mut problems);
        text::finish(problems)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            let again = before.status == status::CANCELLED
                && before.cancel_reason.as_deref() == Some(UNDELIVERED);
            if again {
                return Ok(before);
            }
            if before.status != status::SHIPPED {
                return Err(wrong_status(&before));
            }
            let mut draft = next(&before);
            draft.delivery_status = delivery_status::UNDELIVERED.to_owned();
            if restock && before.stock == stock::COMMITTED {
                intend(&mut draft, stock::TO_TAKE_BACK);
            }
            let note = note.clone();
            let after =
                self.close(&transaction, tenant, who, &before, draft, UNDELIVERED, note).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let order = tenant.db().write_with_retry(work).await?;
        self.settle_later(tenant, who, order).await
    }

    /// Đơn quá hạn mà vẫn chưa được trả tiền, hay chưa ai trả lời: huỷ. Vừa trả tiền, vừa xác nhận, vừa gia hạn thì bỏ qua: xét lại sau khi đã khoá.
    pub(crate) async fn expire(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let who = &Who::system();
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let Ok(before) = lock_order(&transaction, id).await else { return Ok(None) };
            let due = before.expires_at.is_some_and(|at| at <= Timestamp::now());
            if !due || !is_open(&before) || before.stock == stock::TO_COMMIT {
                return Ok(None);
            }
            let mut draft = next(&before);
            // Chốt cuối: đã trả đủ thì không bao giờ tự huỷ, dù hạn còn sót lại vì lý do gì.
            if stop_waiting(&mut draft)? {
                save(&transaction, &draft).await?;
                transaction.commit().await?;
                return Ok(Some(draft));
            }
            let after =
                self.close(&transaction, tenant, who, &before, draft, EXPIRED, None).await?;
            transaction.commit().await?;
            Ok(Some(after))
        };
        if let Some(order) = tenant.db().write_with_retry(work).await? {
            self.settle_later(tenant, who, order).await?;
        }
        Ok(())
    }

    /// Dời hạn trả tiền (hay hạn trả lời) của một đơn đang chờ.
    pub(crate) async fn extend(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        until: Timestamp,
    ) -> Result<Order, Error> {
        let now = Timestamp::now();
        let last = now + Duration::from_days(90);
        if until <= now || until > last {
            let problem = FieldError::new(
                "until",
                "range",
                "must be in the future, at most 90 days from now",
            );
            return Err(Error::validation(vec![problem]));
        }
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            if before.expires_at.is_none() || !is_open(&before) {
                return Err(wrong_status(&before));
            }
            if before.stock == stock::TO_COMMIT {
                return Err(being_shipped());
            }
            let mut after = next(&before);
            after.expires_at = Some(until);
            if ![stock::NONE, stock::SHORT].contains(&before.stock.as_str()) {
                intend(&mut after, keep_or_hold(&before));
            }
            save(&transaction, &after).await?;
            jobs::plan_expiry(&self.jobs, &transaction, tenant, after.expires_at).await?;
            let action = Action::Edited;
            self.moved(&transaction, tenant, who, action, Some(&before), &after, None).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let order = tenant.db().write_with_retry(work).await?;
        self.settle_later(tenant, who, order).await
    }

    /// Giữ lại hàng cho đơn đang thiếu, bằng khoá mới.
    pub(crate) async fn hold_again(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
    ) -> Result<Order, Error> {
        let seen = self.placed_order(tenant, id).await?;
        let out = self.went_out(tenant, &seen).await?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            if !is_open(&before) || before.stock != stock::SHORT {
                return Err(wrong_status(&before));
            }
            let mut after = next(&before);
            if out && before.hold_attempt == seen.hold_attempt {
                // Máy chủ dừng giữa lệnh giao, sau khi kho đã xuất hàng của đơn: làm nốt việc giao, không giữ thêm.
                intend(&mut after, stock::TO_COMMIT);
            } else {
                after.hold_attempt += 1;
                intend(&mut after, stock::TO_HOLD);
            }
            save(&transaction, &after).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await?;
        self.settle_stock(tenant, who, id).await?;
        self.placed_order(tenant, id).await
    }

    /// Làm việc với kho của đơn vừa ghi. Đơn đã đổi rồi nên lỗi ở đây không phải lỗi của lệnh: job đối soát làm tiếp.
    pub(crate) async fn settle_later(
        &self,
        tenant: &TenantContext,
        who: &Who,
        order: Order,
    ) -> Result<Order, Error> {
        if !order.stock.starts_with("to_") {
            return Ok(order);
        }
        if let Err(error) = self.settle_stock(tenant, who, order.id).await {
            tracing::warn!(code = error.code(), "the stock of an order is settled later");
        }
        self.read_order(tenant, order.id).await?.ok_or_else(order_not_found)
    }
}

/// Hàng của đơn đang giữ thì đổi hạn; còn đang chờ giữ thì vẫn phải giữ.
pub(crate) fn keep_or_hold(order: &Order) -> &'static str {
    if order.stock == stock::TO_HOLD { stock::TO_HOLD } else { stock::TO_KEEP }
}

/// Đơn chưa rời kho mà tiền đã nhận đủ cho số phải trả thì thôi chờ hạn nào: bỏ hạn, và kho giữ hàng không hạn. Gọi ở MỌI chỗ đổi tiền của đơn: tiền vào, giảm giá. Đơn 0 đồng
/// mà cửa hàng chưa nhận thì vẫn chờ họ trả lời.
pub(crate) fn stop_waiting(order: &mut Order) -> Result<bool, Error> {
    let answered = order.paid_minor > 0 || order.status != status::PENDING;
    let paid = answered && balance::of(order)?.due == 0;
    if !paid || !is_open(order) || order.expires_at.is_none() {
        return Ok(false);
    }
    order.expires_at = None;
    if ![stock::NONE, stock::SHORT, stock::TO_COMMIT].contains(&order.stock.as_str()) {
        let what = keep_or_hold(order);
        intend(order, what);
    }
    Ok(true)
}

pub(crate) fn buyer_may_cancel(order: &Order) -> bool {
    [status::PENDING, status::CONFIRMED].contains(&order.status.as_str())
        && order.stock != stock::TO_COMMIT
}

/// Người mua không nhận hàng trong tương lai, cũng không trước khi hàng rời cửa hàng.
fn check_received(order: &Order, received: Timestamp, now: Timestamp) -> Result<(), Error> {
    let left = order.shipped_at.or(order.placed_at);
    let problem = if received > now {
        FieldError::new("delivered_at", "future", "must not be in the future")
    } else if left.is_some_and(|left| received < left) {
        FieldError::new(
            "delivered_at",
            "before_shipping",
            "must not be before the goods left the shop",
        )
    } else {
        return Ok(());
    };
    Err(Error::validation(vec![problem]))
}

/// Có yêu cầu trả hàng nào chưa xong không.
async fn open_returns(transaction: &TenantTx, order: Uuid) -> Result<bool, Error> {
    let find = transaction.find::<Return>().filter(Return::ORDER_ID.eq(order));
    let open = [return_status::REQUESTED, return_status::APPROVED].map(str::to_owned);
    find.filter(Return::STATUS.is_in(open)).exists().await
}
