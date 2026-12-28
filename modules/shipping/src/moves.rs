//! Kiện đi từng chặng, và đơn đi theo nó. Module khác không ghi chung transaction được, nên một bước chạm tới đơn làm ba nhịp:
//!
//! 1. khoá kiện, xét bước đó có được không, ghi Ý ĐỊNH (`doing`) rồi commit: từ đây không lệnh nào khác chen vào kiện;
//! 2. gọi `orders`: hàng rời kho, đã giao, hay quay về. Lệnh nào của nó gọi lại cũng ra cùng kết quả;
//! 3. khoá lại, ghi trạng thái mới, dòng hành trình, event, bỏ ý định.
//!
//! Đứt ở đâu thì job làm tiếp từ nhịp 2 ([`ShippingService::finish`]). Đơn nói không thì tuỳ ai báo ([`Step::strict`]): nhân viên bấm nhầm thì kiện đứng yên và họ thấy lỗi; hãng báo
//! thì đó là chuyện đã xảy ra, kiện vẫn chuyển và mang `problem` để có người xem.

use autoxide_kernel::access::{ActorKind, Principal, ScopedPermission};
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use modules_common::scope;
use orders::api::{BACKDATE, BACKDATE_AFTER, OrderInfo, Parcel as OrderParcel};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::ParcelStatus as Status;
use crate::bookings::may_be_booked;
use crate::entity::{History, Parcel, booking, kind};
use crate::errors::{
    busy, cash_not_allowed, is_refusal, order_not_found, parcel_not_found, wrong_status,
};
use crate::events::{
    ParcelChanged, ParcelCreated, ParcelMoved, ParcelProblem, ParcelSnapshot, parcel_subject,
};
use crate::permissions::{SHIPPING_CASH, SHIPPING_WRITE};
use crate::problems::{self, CARRIER_DISAGREES};
use crate::said::{Said, check_said};
use crate::service::{ShippingService, UNIT, Who, micros, next_version};
use crate::steps::{Verdict, has_left, is_over, judge, status_of};
use crate::updates::claim;

/// Ý định dở quá chừng này thì lệnh đã ghi nó không còn chạy nữa.
pub(crate) const STUCK: Duration = Duration::from_mins(2);
/// Đồng hồ của người gửi có thể nhanh hơn máy chủ.
pub(crate) const AHEAD: Duration = Duration::from_mins(5);
/// Số vòng làm nốt việc dở của lệnh trước rồi mới tới lệnh này.
const ROUNDS: usize = 4;

/// Ai được làm một lệnh trên kiện. Kiểm TRONG transaction, sau khi đã khoá kiện.
#[derive(Clone, Copy)]
pub(crate) enum Right<'a> {
    /// Nhân viên có quyền này ở nút của kiện.
    Staff(&'a Principal, &'a ScopedPermission),
    /// Job, hãng, event: bên gọi đã kiểm.
    System,
}

impl Right<'_> {
    pub(crate) async fn check(self, transaction: &TenantTx, org: Uuid) -> Result<(), Error> {
        match self {
            Right::Staff(principal, permission) => {
                let hidden = parcel_not_found;
                UNIT.require_write_at(principal, transaction, permission, org, hidden).await
            }
            Right::System => Ok(()),
        }
    }
}

/// Một tin "kiện nay ở đây". Lưu dạng JSON trong `Parcel::doing` khi đang làm dở.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Step {
    pub to: String,
    pub at: Timestamp,
    pub reason: Option<String>,
    pub place: Option<String>,
    pub note: Option<String>,
    /// Đã thu của người mua chừng này.
    pub collected_minor: Option<i64>,
    /// Hàng về (hay mất) rồi: còn bán lại được không. Có nó thì đơn đóng theo.
    pub restock: Option<bool>,
    /// Đơn nói không thì kiện không chuyển.
    pub strict: bool,
    /// Tin (`shipping_update`) nói điều này: gắn vào kiện cùng transaction với điều đầu tiên ghi theo nó.
    #[serde(skip)]
    pub told_by: Option<Uuid>,
}

impl Step {
    pub(crate) fn new(to: Status, at: Timestamp) -> Self {
        Step {
            to: to.as_str().to_owned(),
            at: micros(at),
            reason: None,
            place: None,
            note: None,
            collected_minor: None,
            restock: None,
            strict: false,
            told_by: None,
        }
    }

    pub(crate) fn status(&self) -> Status {
        Status::parse(&self.to).unwrap_or(Status::Waiting)
    }

    pub(crate) fn settles(&self) -> bool {
        self.restock.is_some() && matches!(self.status(), Status::Returned | Status::Lost)
    }
}

/// Kết cục của một tin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Moved,
    Same,
    Late,
}

/// Kiện `id`, đã khoá.
pub(crate) async fn lock_parcel(transaction: &TenantTx, id: Uuid) -> Result<Parcel, Error> {
    let find = transaction.find::<Parcel>().filter(Parcel::ID.eq(id));
    find.for_update().one().await?.ok_or_else(parcel_not_found)
}

/// Bản sau của `before`: phiên bản mới, mọi thứ khác giữ nguyên.
pub(crate) fn next(before: &Parcel) -> Parcel {
    Parcel { updated_at: next_version(before.updated_at), ..before.clone() }
}

/// Hành trình đã có đúng điều này, đúng lúc này.
async fn told_before(transaction: &TenantTx, parcel: &Parcel, step: &Step) -> Result<bool, Error> {
    let find = transaction.find::<History>().filter(History::PARCEL_ID.eq(parcel.id));
    let find = find.filter(History::STATUS.eq(step.to.clone()));
    Ok(find.filter(History::HAPPENED_AT.eq(step.at)).one().await?.is_some())
}

/// Bỏ ý định.
fn undone(parcel: &mut Parcel) {
    (parcel.doing, parcel.doing_at) = (None, None);
    (parcel.doing_by, parcel.doing_by_kind) = (None, None);
}

/// Ghi mọi cột đổi được của một kiện đang khoá. Một chỗ duy nhất, nên không lệnh nào quên một cột.
pub(crate) async fn save(transaction: &TenantTx, after: &Parcel) -> Result<(), Error> {
    let update = transaction.update::<Parcel>();
    let update = update
        .set(Parcel::CARRIER_NAME, after.carrier_name.clone())
        .set(Parcel::TRACKING_CODE, after.tracking_code.clone())
        .set(Parcel::TRACKING_KEY, after.tracking_key.clone())
        .set(Parcel::BOOKING, after.booking.clone())
        .set(Parcel::BOOKED_IN, after.booked_in)
        .set(Parcel::BOOKED_REF, after.booked_ref.clone())
        .set(Parcel::CODE_GIVEN, after.code_given)
        .set(Parcel::CODE_LOST, after.code_lost)
        .set(Parcel::CODE_AT, after.code_at)
        .set(Parcel::CODE_HOMES, after.code_homes.clone())
        .set(Parcel::BOOKING_AT, after.booking_at)
        .set(Parcel::STATUS, after.status.clone())
        .set(Parcel::STATUS_AT, after.status_at)
        .set(Parcel::REASON, after.reason.clone())
        .set(Parcel::ATTEMPTS, after.attempts)
        .set(Parcel::SETTLED, after.settled)
        .set(Parcel::DOING, after.doing.clone())
        .set(Parcel::DOING_BY, after.doing_by)
        .set(Parcel::DOING_BY_KIND, after.doing_by_kind.clone())
        .set(Parcel::DOING_AT, after.doing_at)
        .set(Parcel::PROBLEM, after.problem.clone())
        .set(Parcel::PROBLEM_AT, after.problem_at)
        .set(Parcel::WEIGHT_GRAMS, after.weight_grams)
        .set(Parcel::LENGTH_MM, after.length_mm)
        .set(Parcel::WIDTH_MM, after.width_mm)
        .set(Parcel::HEIGHT_MM, after.height_mm)
        .set(Parcel::CASH_MINOR, after.cash_minor)
        .set(Parcel::ASKED_MINOR, after.asked_minor)
        .set(Parcel::ASKS, after.asks)
        .set(Parcel::ASKED_AT, after.asked_at)
        .set(Parcel::ADDRESS_AT, after.address_at)
        .set(Parcel::ASKED_ADDRESS_AT, after.asked_address_at)
        .set(Parcel::PROVINCE_CODE, after.province_code.clone())
        .set(Parcel::COMMUNE_CODE, after.commune_code.clone())
        .set(Parcel::EXPECTED_FROM, after.expected_from)
        .set(Parcel::EXPECTED_TO, after.expected_to)
        .set(Parcel::LATE_TOLD, after.late_told)
        .set(Parcel::NOTE, after.note.clone())
        .set(Parcel::CANCEL_NOTE, after.cancel_note.clone())
        .set(Parcel::CLEANED_AT, after.cleaned_at)
        .set(Parcel::PICKED_UP_AT, after.picked_up_at)
        .set(Parcel::DELIVERED_AT, after.delivered_at)
        .set(Parcel::DELIVERY_MINUTES, after.delivery_minutes)
        .set(Parcel::CLOSED_AT, after.closed_at)
        .set(Parcel::UPDATED_AT, after.updated_at);
    update.filter(Parcel::ID.eq(after.id)).exec().await.map(drop)
}

/// Vừa có chữ tự do mới ở kiện `id`: nếu nó đã được dọn một lần thì lượt dọn tới phải dọn lại.
pub(crate) async fn clean_again(transaction: &TenantTx, id: Uuid) -> Result<(), Error> {
    let update = transaction.update::<Parcel>().set(Parcel::CLEANED_AT, None);
    let update = update.filter(Parcel::ID.eq(id)).filter(Parcel::CLEANED_AT.is_not_null());
    update.exec().await.map(drop)
}

impl ShippingService {
    pub(crate) async fn read_parcel(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Parcel, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Parcel>().filter(Parcel::ID.eq(id));
        find.one().await?.ok_or_else(parcel_not_found)
    }

    /// Một dòng hành trình.
    pub(crate) async fn note_step(
        &self,
        transaction: &TenantTx,
        who: &Who,
        parcel: &Parcel,
        step: &Step,
        moved: bool,
    ) -> Result<(), Error> {
        let row = History {
            id: Uuid::now_v7(),
            tenant_id: parcel.tenant_id,
            parcel_id: parcel.id,
            status: step.to.clone(),
            moved,
            reason: step.reason.clone(),
            place: step.place.clone(),
            note: step.note.clone(),
            happened_at: step.at,
            created_at: Timestamp::now(),
            created_by: who.user_id,
            created_by_kind: who.kind.chars().take(16).collect(),
        };
        if row.note.is_some() {
            clean_again(transaction, parcel.id).await?;
        }
        transaction.insert(row).exec().await.map(drop)
    }

    /// Event của kiện: vừa tạo, vừa chuyển, vừa sửa; và thêm một event khi nó vừa vướng điều gì mới.
    pub(crate) async fn parcel_events(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: Option<&Parcel>,
        after: &Parcel,
    ) -> Result<(), Error> {
        let new = ParcelSnapshot::of(after);
        let subject = || parcel_subject(after.id);
        let actor: Actor = who.actor;
        let Some(before) = before else {
            let event = ParcelCreated(Change::created(new));
            return self.outbox.record(transaction, tenant, actor, subject(), &event).await;
        };
        let old = ParcelSnapshot::of(before);
        let change = || Change::updated(old.clone(), new.clone());
        let moved = old.status != new.status
            || old.settled != new.settled
            || old.attempts != new.attempts
            || old.status_at != new.status_at;
        if moved {
            let event = ParcelMoved(change());
            self.outbox.record(transaction, tenant, actor, subject(), &event).await?;
        } else {
            let event = ParcelChanged(change());
            self.outbox.record(transaction, tenant, actor, subject(), &event).await?;
        }
        if new.problem.is_some() && new.problem != old.problem {
            let event = ParcelProblem(change());
            self.outbox.record(transaction, tenant, actor, subject(), &event).await?;
        }
        Ok(())
    }

    /// Nhân viên ghi kiện đang ở đâu.
    pub(crate) async fn record_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        said: &Said,
    ) -> Result<Parcel, Error> {
        let now = Timestamp::now();
        let step = check_said(said, now)?;
        self.may_say(tenant, principal, id, &step, now).await?;
        let right = Right::Staff(principal, &SHIPPING_WRITE);
        let (parcel, _) = self.advance(tenant, &Who::staff(principal), right, id, &step).await?;
        Ok(parcel)
    }

    /// Hai điều cần quyền riêng: nêu một ngày xa trong quá khứ (nó quyết mức thuế), và nói đã thu bao nhiêu tiền.
    pub(crate) async fn may_say(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        step: &Step,
        now: Timestamp,
    ) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Parcel>().filter(Parcel::ID.eq(id));
        let parcel = find.one().await?.ok_or_else(parcel_not_found)?;
        let hidden = parcel_not_found;
        UNIT.require_at(principal, &read, &SHIPPING_WRITE, parcel.org_id, hidden).await?;
        let at = scope::target(parcel.org_id);
        if step.at < now - BACKDATE_AFTER {
            principal.require_at(&read, &BACKDATE, at).await?;
        }
        if step.collected_minor.is_some() {
            principal.require_at(&read, &SHIPPING_CASH, at).await?;
            if step.collected_minor > Some(0)
                && !self.order_of(tenant, parcel.order_id).await?.cash_allowed
            {
                return Err(cash_not_allowed());
            }
            // Tiền do agent ghi thì phải có người duyệt, và chỉ lệnh ghi tiền có bước duyệt đó.
            if principal.actor_kind() == ActorKind::Agent {
                return Err(Error::forbidden(
                    "shipping.cash_needs_person",
                    "An AI agent records the delivery without `collected_minor`, then the cash of the collection, which a person approves.",
                ));
            }
        }
        Ok(())
    }

    /// Kiện `id` đi bước `step`.
    pub(crate) async fn advance(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        step: &Step,
    ) -> Result<(Parcel, Outcome), Error> {
        for _ in 0..ROUNDS {
            match self.begin(tenant, who, right, id, step).await? {
                Begun::Done(parcel, outcome) => {
                    self.post_cash_of(tenant, &parcel).await;
                    return Ok((*parcel, outcome));
                }
                Begun::Refused(parcel) => {
                    self.post_cash_of(tenant, &parcel).await;
                    return Err(wrong_status(&parcel));
                }
                Begun::Claimed => {
                    let parcel = self.finish(tenant, id).await?;
                    return Ok((parcel, Outcome::Moved));
                }
                // Lệnh trước chết giữa chừng: làm nốt nó, rồi xét lại lệnh này trên trạng thái mới. Nó bị đơn từ chối cũng là xong.
                Begun::Left => match self.finish(tenant, id).await {
                    Err(error) if !is_refusal(&error) => return Err(error),
                    _ => {}
                },
            }
        }
        Err(busy())
    }

    /// Nhịp 1.
    async fn begin(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        step: &Step,
    ) -> Result<Begun, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, id).await?;
            right.check(&transaction, before.org_id).await?;
            if let Some(since) = before.doing_at {
                let stuck = since <= Timestamp::now() - STUCK;
                return if stuck { Ok(Begun::Left) } else { Err(busy()) };
            }
            if let Some(update) = step.told_by {
                claim(&transaction, update, &before).await?;
            }
            let to = step.status();
            let settles = step.settles() && !before.settled;
            match judge(&before, to, step.at, step.settles()) {
                Verdict::No if step.strict => return Err(wrong_status(&before)),
                Verdict::No => {
                    self.told_after_end(&transaction, tenant, who, &before, step).await?;
                    transaction.commit().await?;
                    return Ok(Begun::Refused(Box::new(before)));
                }
                Verdict::Late => {
                    // Hai máy chủ cùng làm một tin: bên sau thấy nó đã ở hành trình.
                    if !told_before(&transaction, &before, step).await? {
                        self.note_step(&transaction, who, &before, step, false).await?;
                    }
                    if let Some(collected) = step.collected_minor {
                        let at = step.at;
                        self.report_cash(&transaction, tenant, who, &before, collected, at).await?;
                    }
                    transaction.commit().await?;
                    return Ok(Begun::Done(Box::new(before), Outcome::Late));
                }
                Verdict::Same if !settles => {
                    let scans = matches!(to, Status::InTransit | Status::Returning);
                    if scans && !step.strict {
                        self.scanned(&transaction, tenant, who, &before, step).await?;
                    }
                    // Tin nhắc lại, nhưng lần này có thể kèm số tiền đã thu.
                    if let Some(collected) = step.collected_minor {
                        let at = step.at;
                        self.report_cash(&transaction, tenant, who, &before, collected, at).await?;
                    }
                    if scans || step.collected_minor.is_some() {
                        transaction.commit().await?;
                    }
                    return Ok(Begun::Done(Box::new(before), Outcome::Same));
                }
                Verdict::Same | Verdict::Move => {}
            }
            let with_order = has_left(to)
                && (before.picked_up_at.is_none()
                    || to == Status::Delivered
                    || settles
                    || before.problem.is_some());
            if with_order {
                let mut after = next(&before);
                after.doing = Some(serde_json::to_string(step).map_err(Error::internal)?);
                after.doing_by = who.user_id;
                after.doing_by_kind = Some(who.kind.clone());
                after.doing_at = Some(after.updated_at);
                save(&transaction, &after).await?;
                transaction.commit().await?;
                return Ok(Begun::Claimed);
            }
            let after = self.apply(&transaction, tenant, who, &before, step, None).await?;
            transaction.commit().await?;
            Ok(Begun::Done(Box::new(after), Outcome::Moved))
        };
        tenant.db().write_with_retry(work).await
    }

    /// Hãng quét kiện ở một kho nữa: trạng thái vẫn thế, nhưng là một chặng của hành trình, và tin nào cũ hơn nó thì là tin tới muộn.
    async fn scanned(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: &Parcel,
        step: &Step,
    ) -> Result<(), Error> {
        if told_before(transaction, before, step).await? {
            return Ok(());
        }
        let newer = step.at > before.status_at;
        if newer {
            let after = Parcel { status_at: step.at, ..next(before) };
            save(transaction, &after).await?;
            self.parcel_events(transaction, tenant, who, Some(before), &after).await?;
        }
        self.note_step(transaction, who, before, step, newer).await
    }

    /// Hãng báo một điều sau khi kiện đã đóng. Kiện không đi nữa, nhưng tiền đã thu là tiền thật, và hãng nói khác điều đã ghi (lấy hàng của kiện đã huỷ, giao kiện đã ghi là về) thì có người phải lo.
    async fn told_after_end(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: &Parcel,
        step: &Step,
    ) -> Result<(), Error> {
        let (from, to) = (status_of(before), step.status());
        let other = match from {
            Status::Cancelled => has_left(to),
            // `returning` là chặng trước của `returned`, chỉ tới muộn.
            Status::Returned => !matches!(to, Status::Returned | Status::Returning),
            Status::Lost => to != Status::Lost,
            _ => false,
        };
        if other {
            let mut after = next(before);
            problems::hold(&mut after, CARRIER_DISAGREES);
            save(transaction, &after).await?;
            self.note_step(transaction, who, &after, step, false).await?;
            self.parcel_events(transaction, tenant, who, Some(before), &after).await?;
        }
        if let Some(collected) = step.collected_minor {
            self.report_cash(transaction, tenant, who, before, collected, step.at).await?;
        }
        Ok(())
    }

    /// Nhịp 2 và 3 của bước đang dở của kiện; không có gì dở thì trả kiện như nó đang là. Cũng là việc của job.
    pub(crate) async fn finish(&self, tenant: &TenantContext, id: Uuid) -> Result<Parcel, Error> {
        let seen = self.read_parcel(tenant, id).await?;
        let Some(raw) = &seen.doing else { return Ok(seen) };
        let step: Step = serde_json::from_str(raw).map_err(Error::internal)?;
        let kind = seen.doing_by_kind.clone().unwrap_or_default();
        let who = &Who::recorded(seen.doing_by, &kind);
        let told = self.tell_order(tenant, who, &seen, &step).await;
        let mut step = step;
        let refused = match told {
            Ok(at) => {
                // Đơn và kiện nói cùng một lúc giao.
                step.at = at;
                None
            }
            Err(error) if is_refusal(&error) => Some(error),
            // Không biết kết quả: ý định ở lại, bấm lại hay job làm tiếp.
            Err(error) => return Err(error),
        };
        let problem = refused.as_ref().map(|error| error.code().to_owned());
        let stays = step.strict && refused.is_some();
        let (step, problem) = (&step, &problem);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, id).await?;
            // Lệnh khác vừa làm nốt đúng bước này.
            if before.doing_at != seen.doing_at {
                return Ok(before);
            }
            if stays {
                let mut after = next(&before);
                undone(&mut after);
                save(&transaction, &after).await?;
                transaction.commit().await?;
                return Ok(after);
            }
            let problem = problem.clone();
            let after = self.apply(&transaction, tenant, who, &before, step, problem).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let seen = tenant.db().write_with_retry(work).await?;
        if let Some(error) = refused.filter(|_| stays) {
            return Err(renamed(error));
        }
        self.post_cash_of(tenant, &seen).await;
        Ok(seen)
    }

    /// Nhịp 2: đưa đơn tới chỗ của kiện. Mỗi lệnh của `orders` chỉ gọi khi đơn chưa ở đó, và gọi lại không làm gì thêm. Trả lúc của bước như đơn đã ghi: hãng báo
    /// lệch thì đơn thắng.
    pub(crate) async fn tell_order(
        &self,
        tenant: &TenantContext,
        who: &Who,
        parcel: &Parcel,
        step: &Step,
    ) -> Result<Timestamp, Error> {
        let order = self.order_of(tenant, parcel.order_id).await?;
        let to = step.status();
        if order.status == "cancelled" {
            // Hàng đã về thì hết việc: đơn đã đóng theo nó, hay đã huỷ trước khi trừ kho. Hàng còn ở ngoài thì vẫn ghi được nó đang ở đâu, trừ "đã giao".
            let outside = parcel.picked_up_at.is_some() && to != Status::Delivered;
            return if step.settles() || outside { Ok(step.at) } else { Err(order_cancelled()) };
        }
        let mut happened = step.at;
        if to == Status::Delivered && !step.strict {
            // Nhân viên đã ghi ở đơn là giao rồi: thuế chốt theo lúc đó.
            if let Some(known) = order.delivered_at {
                return Ok(known);
            }
        }
        let mut left = order.shipped_at;
        if matches!(order.status.as_str(), "pending" | "confirmed" | "preparing") {
            if step.strict && step.at < order.placed_at {
                return Err(Error::validation(vec![FieldError::new(
                    "at",
                    "before_order",
                    "must not be before the order was placed",
                )]));
            }
            let at = parcel.picked_up_at.unwrap_or(step.at);
            let name = parcel.carrier_name.as_deref();
            let goods = OrderParcel::new(name, parcel.tracking_code.as_deref()).left_at(at);
            self.orders.shipped(tenant, who.actor, parcel.order_id, goods).await?;
            left = Some(at.max(order.placed_at));
        }
        if to == Status::Delivered {
            // Hãng báo lệch vài phút với lúc hàng đi thì lấy lúc hàng đi; người gõ thì để đơn nói là sai.
            if !step.strict {
                happened = step.at.max(left.unwrap_or(step.at));
            }
            self.orders.delivered(tenant, who.actor, parcel.order_id, Some(happened)).await?;
        }
        if let Some(restock) = step.restock.filter(|_| step.settles()) {
            self.orders.undelivered(tenant, who.actor, parcel.order_id, restock).await?;
        }
        Ok(happened)
    }

    pub(crate) async fn order_of(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<OrderInfo, Error> {
        self.orders.orders(tenant, &[id]).await?.pop().ok_or_else(order_not_found)
    }

    /// Nhịp 3: kiện `before` chuyển theo `step`, trong transaction đang khoá nó.
    pub(crate) async fn apply(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: &Parcel,
        step: &Step,
        problem: Option<String>,
    ) -> Result<Parcel, Error> {
        let to = step.status();
        let mut after = next(before);
        undone(&mut after);
        after.status = step.to.clone();
        after.status_at = step.at;
        after.reason = step.reason.clone();
        if to == Status::Failed {
            after.attempts = before.attempts.saturating_add(1);
        }
        if has_left(to) && before.picked_up_at.is_none() {
            after.picked_up_at = Some(step.at);
        }
        if to == Status::Delivered {
            delivered_at(&mut after, step.at);
        } else if before.delivered_at.is_some() {
            // Đã giao cho một đơn đã huỷ, nay hàng về: lần giao đó không còn được tính.
            (after.delivered_at, after.delivery_minutes) = (None, None);
        }
        after.settled = before.settled || step.settles();
        if has_left(to) {
            booked_on_the_way(&mut after);
        }
        after.closed_at = is_over(&after).then_some(after.updated_at);
        problems::settle(&mut after, problem.as_deref());
        save(transaction, &after).await?;
        self.note_step(transaction, who, &after, step, true).await?;
        self.parcel_events(transaction, tenant, who, Some(before), &after).await?;
        if let Some(collected) = step.collected_minor {
            self.report_cash(transaction, tenant, who, &after, collected, step.at).await?;
        }
        if after.settled || to == Status::Cancelled {
            self.void_cash(transaction, tenant, who, &after).await?;
        }
        Ok(after)
    }

    /// Đơn chưa theo kịp kiện (`problem`): thử lại. Được thì hết vướng, không thì mang mã mới.
    pub(crate) async fn retry(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
    ) -> Result<Parcel, Error> {
        let seen = self.read_parcel(tenant, id).await?;
        let transaction = tenant.db().begin_write().await?;
        let before = lock_parcel(&transaction, id).await?;
        right.check(&transaction, before.org_id).await?;
        transaction.rollback().await?;
        if seen.doing.is_some() {
            return self.finish(tenant, id).await;
        }
        // Lượt đầu ngày không gỡ thay người điều nói về vận đơn ("hãng không có", "đặt bằng tài khoản khác"): đơn theo kịp hay không chẳng liên quan. Người bấm hay bước sau thì hết.
        let about_booking = seen.problem.as_deref().is_some_and(problems::is_about_booking);
        let told = matches!(right, Right::System) && about_booking;
        if seen.problem.is_none() || !has_left(status_of(&seen)) || seen.settled || told {
            return Ok(seen);
        }
        let step = Step::new(status_of(&seen), seen.delivered_at.unwrap_or(seen.status_at));
        let (told, at) = match self.tell_order(tenant, who, &seen, &step).await {
            Ok(at) => (None, Some(at)),
            Err(error) if is_refusal(&error) => (Some(error), None),
            Err(error) => return Err(error),
        };
        let code = &told.as_ref().map(|error| error.code().to_owned());
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, id).await?;
            if before.updated_at != seen.updated_at {
                return Ok(before);
            }
            let mut after = next(&before);
            if let Some(at) = at.filter(|_| after.delivered_at.is_some()) {
                delivered_at(&mut after, at);
            }
            problems::settle(&mut after, code.as_deref());
            save(&transaction, &after).await?;
            self.parcel_events(&transaction, tenant, who, Some(&before), &after).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let parcel = tenant.db().write_with_retry(work).await?;
        match told {
            Some(error) => Err(renamed(error)),
            None => Ok(parcel),
        }
    }
}

/// Kiện tới tay người mua lúc `at`.
pub(crate) fn delivered_at(parcel: &mut Parcel, at: Timestamp) {
    parcel.delivered_at = Some(at);
    parcel.status_at = at;
    let left = parcel.picked_up_at.unwrap_or(at);
    let minutes = (at.as_unix_seconds() - left.as_unix_seconds()).max(0) / 60;
    parcel.delivery_minutes = (parcel.kind != kind::PICKUP).then_some(minutes);
}

/// Hàng đã đi mà việc với hãng còn dở. Đang nhờ huỷ: lần huỷ đó coi như không được, vận đơn vẫn sống. Đang nhờ đặt: hãng có thể đã nhận mà câu trả lời mất, nên tìm tiếp để biết mã, kể cả khi đã giao (tiền và tin của hãng
/// tìm kiện bằng mã); chưa hề hỏi thì thôi.
fn booked_on_the_way(after: &mut Parcel) {
    let asking = may_be_booked(after);
    let state = match after.booking.as_str() {
        booking::TO_CANCEL if after.tracking_code.is_some() => booking::BOOKED,
        booking::TO_CANCEL | booking::TO_BOOK | booking::REFUSED if asking => booking::TO_BOOK,
        booking::TO_CANCEL | booking::TO_BOOK => booking::NONE,
        _ => return,
    };
    after.booking = state.to_owned();
    after.cancel_note = None;
}

enum Begun {
    Done(Box<Parcel>, Outcome),
    /// Hãng báo điều kiện không đi được nữa; phần còn ghi được thì đã ghi.
    Refused(Box<Parcel>),
    /// Đã ghi ý định: gọi [`ShippingService::finish`].
    Claimed,
    /// Ý định của một lệnh đã chết.
    Left,
}

fn order_cancelled() -> Error {
    Error::conflict(
        "shipping.order_cancelled",
        "The order of this parcel was cancelled. Bring the goods back and record `returned`.",
    )
}

/// `orders` nêu trường của nó (`delivered_at`); người gọi ở đây gõ `at`.
fn renamed(mut error: Error) -> Error {
    if error.kind() == ErrorKind::Validation {
        let fields = error.fields().iter().cloned().map(|mut field| {
            if field.field == "delivered_at" {
                field.field = "at".to_owned();
            }
            field
        });
        error = Error::validation(fields.collect());
    }
    error
}
