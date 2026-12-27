//! `problem` của kiện: điều đang vướng, cần người xem. MỘT chỗ quyết định nó còn hay hết, vì nhiều nguồn cùng đặt vào một cột:
//!
//! - đơn đã huỷ mà hàng còn ở ngoài, hay kiện đã huỷ mà hãng còn giữ hàng: ở lại tới khi hàng về hay có người đóng việc, không lệnh nào khác xoá được;
//! - lệnh vừa rồi bị từ chối (hãng, `orders`, `inventory`): hết khi lệnh đó, hay bước sau nó, làm được;
//! - hãng đang thu hộ một số khác số đơn còn nợ: tính thẳng từ hai cột tiền của kiện, nên không bao giờ quên hay sót.

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::ParcelStatus as Status;
use crate::entity::{Parcel, booking};
use crate::errors::wrong_status;
use crate::moves::{Right, Step, lock_parcel, next, save};
use crate::permissions::SHIPPING_WRITE;
use crate::service::{ShippingService, Who};
use crate::steps::{is_over, status_of};
use crate::text::{self, NOTE_MAX};

/// Đơn đã huỷ mà hàng còn ở ngoài.
pub(crate) const ORDER_CANCELLED: &str = "shipping.order_cancelled";
/// Kiện đã huỷ ở đây mà hãng vẫn lấy, hay vẫn sẽ tới lấy hàng.
pub(crate) const STILL_AT_CARRIER: &str = "shipping.still_at_carrier";
/// Hãng đang thu hộ một số, mà đơn còn nợ một số khác.
pub(crate) const CASH_CHANGED: &str = "shipping.cash_changed";

fn write(parcel: &mut Parcel, code: Option<&str>) {
    if parcel.problem.as_deref() != code {
        parcel.problem = code.map(str::to_owned);
        parcel.problem_at = code.map(|_| parcel.updated_at);
    }
}

/// Điều đang vướng phải ở lại, dù lệnh vừa rồi làm được.
fn stays(parcel: &Parcel) -> bool {
    match parcel.problem.as_deref() {
        Some(ORDER_CANCELLED) => !parcel.settled && status_of(parcel) != Status::Cancelled,
        Some(STILL_AT_CARRIER) => true,
        _ => false,
    }
}

fn other_cash(parcel: &Parcel) -> bool {
    let asked = parcel.asked_minor.is_some_and(|asked| asked != parcel.cash_minor);
    let states = [booking::TO_BOOK, booking::BOOKED, booking::TO_CANCEL, booking::ELSEWHERE];
    asked && states.contains(&parcel.booking.as_str()) && !is_over(parcel)
}

/// Lệnh vừa rồi trên `parcel` làm được (`None`) hay vướng mã `code`. Gọi SAU khi đã đổi các cột khác.
pub(crate) fn settle(parcel: &mut Parcel, code: Option<&str>) {
    if stays(parcel) {
        return;
    }
    let cash = other_cash(parcel).then_some(CASH_CHANGED);
    write(parcel, code.or(cash));
}

/// Số tiền vừa đổi: xem lại chỗ vướng về tiền, không đụng tới chỗ vướng khác.
pub(crate) fn weigh_cash(parcel: &mut Parcel) {
    if parcel.problem.is_none() || parcel.problem.as_deref() == Some(CASH_CHANGED) {
        settle(parcel, None);
    }
}

/// Một chỗ vướng ở lại tới khi có người hay hàng về giải quyết.
pub(crate) fn hold(parcel: &mut Parcel, code: &str) {
    write(parcel, Some(code));
}

/// Hết vướng thật: có người đóng việc, hay đơn đã tới cùng chỗ với kiện.
pub(crate) fn clear(parcel: &mut Parcel) {
    write(parcel, None);
}

/// Kiện đã tới cuối đường mà vẫn vướng điều không lệnh nào gỡ được: hàng đã giao cho một đơn đã huỷ, hay hãng lấy hàng của một kiện đã huỷ.
fn at_dead_end(parcel: &Parcel) -> bool {
    match parcel.problem.as_deref() {
        Some(ORDER_CANCELLED) => status_of(parcel) == Status::Delivered,
        Some(STILL_AT_CARRIER) => status_of(parcel) == Status::Cancelled,
        _ => false,
    }
}

impl ShippingService {
    /// Người đã lo xong ở ngoài (để người mua giữ hàng, lấy hàng về, sửa kho): thôi nhắc. Không đổi trạng thái, kho hay tiền nào.
    pub(crate) async fn close_parcel(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        note: &str,
    ) -> Result<Parcel, Error> {
        let mut problems = Vec::new();
        let note = &text::line("note", note, NOTE_MAX, &mut problems);
        text::finish(problems)?;
        let who = &Who::staff(principal);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, id).await?;
            let right = Right::Staff(principal, &SHIPPING_WRITE);
            right.check(&transaction, before.org_id).await?;
            if before.problem.is_none() && is_over(&before) {
                return Ok(before);
            }
            if !at_dead_end(&before) {
                return Err(wrong_status(&before));
            }
            let mut after = next(&before);
            clear(&mut after);
            save(&transaction, &after).await?;
            let mut step = Step::new(status_of(&before), Timestamp::now());
            step.note = Some(note.clone());
            self.note_step(&transaction, who, &after, &step, false).await?;
            self.parcel_events(&transaction, tenant, who, Some(&before), &after).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }
}
