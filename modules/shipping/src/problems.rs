//! `problem` của kiện: điều đang vướng, cần người xem. MỘT chỗ quyết định nó còn hay hết, vì nhiều nguồn cùng đặt vào một cột:
//!
//! - đơn đã huỷ mà hàng còn ở ngoài, hay kiện đã đóng mà hãng nói khác: ở lại tới khi hàng về hay có người đóng việc, không lệnh nào khác xoá được;
//! - lệnh vừa rồi bị từ chối (hãng, `orders`, `inventory`): hết khi lệnh đó, hay bước sau nó, làm được;
//! - mã gõ tay hoá ra là của kiện khác, hãng đang cầm địa chỉ cũ, hay đang thu hộ một số khác số đơn còn nợ: tính thẳng từ các cột của kiện, nên không bao giờ quên hay sót.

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
/// Kiện đã đóng ở đây mà hãng nói khác: vẫn lấy (hay sẽ lấy) hàng của kiện đã huỷ, giao kiện đã ghi là về hay mất.
pub(crate) const CARRIER_DISAGREES: &str = "shipping.carrier_disagrees";
/// Hàng đã đi mà hãng nói không có vận đơn nào cho kiện: sẽ không có tin nào của hãng.
pub(crate) const NOT_BOOKED: &str = "shipping.not_booked";
/// Hãng đang thu hộ một số, mà đơn còn nợ một số khác.
pub(crate) const CASH_CHANGED: &str = "shipping.cash_changed";

/// Mã vận đơn của kiện này là của một kiện khác.
pub(crate) const CODE_TAKEN: &str = "shipping.tracking_code_taken";
/// Địa chỉ ở đơn đã sửa sau khi hãng nhận nó.
pub(crate) const ADDRESS_CHANGED: &str = "shipping.address_changed";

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
        Some(CARRIER_DISAGREES) => true,
        _ => false,
    }
}

/// Điều hãng đang cầm mà đơn nay nói khác.
fn stale(parcel: &Parcel) -> Option<&'static str> {
    let states = [booking::TO_BOOK, booking::BOOKED, booking::TO_CANCEL, booking::ELSEWHERE];
    let asked = parcel.asked_minor.filter(|_| states.contains(&parcel.booking.as_str()))?;
    if is_over(parcel) || matches!(status_of(parcel), Status::Returned | Status::Lost) {
        None
    } else if parcel.code_lost {
        Some(CODE_TAKEN)
    } else if parcel.address_at != parcel.asked_address_at {
        Some(ADDRESS_CHANGED)
    } else {
        (asked != parcel.cash_minor).then_some(CASH_CHANGED)
    }
}

/// Lệnh vừa rồi trên `parcel` làm được (`None`) hay vướng mã `code`. Gọi SAU khi đã đổi các cột khác.
pub(crate) fn settle(parcel: &mut Parcel, code: Option<&str>) {
    if stays(parcel) {
        return;
    }
    let code = code.or(stale(parcel));
    write(parcel, code);
}

/// Vận đơn của kiện vừa đổi (người sửa mã, hãng trả lời): chỗ vướng cũ về vận đơn hết, `code` là chỗ vướng mới nếu có. Đơn chưa theo kịp kiện thì vẫn còn vướng, vận đơn không liên quan.
pub(crate) fn settle_booking(parcel: &mut Parcel, code: Option<&str>) {
    let about_order = |code: &str| code.starts_with("orders.") || code.starts_with("inventory.");
    if !parcel.problem.as_deref().is_some_and(about_order) {
        settle(parcel, code);
    }
}

/// Số tiền, địa chỉ hay chủ của mã vừa đổi: xem lại chỗ vướng về chúng, không đụng tới chỗ vướng khác.
pub(crate) fn compare(parcel: &mut Parcel) {
    let derived = match parcel.problem.as_deref() {
        None | Some(ADDRESS_CHANGED | CASH_CHANGED) => true,
        // Ở kiện chưa đặt được thì đó là lời của lần đặt: hãng trả một mã đã trả cho kiện khác.
        Some(CODE_TAKEN) => parcel.booking == booking::BOOKED,
        _ => false,
    };
    if derived {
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

/// Vướng ở vận đơn, không phải ở đơn.
pub(crate) fn is_about_booking(code: &str) -> bool {
    [NOT_BOOKED, CODE_TAKEN, "shipping.booked_elsewhere"].contains(&code)
}

/// Kiện đã tới cuối đường mà vẫn vướng điều không lệnh nào gỡ được: hàng đã giao cho một đơn đã huỷ, hay hãng nói khác về một kiện đã đóng.
fn at_dead_end(parcel: &Parcel) -> bool {
    match parcel.problem.as_deref() {
        Some(ORDER_CANCELLED) => status_of(parcel) == Status::Delivered,
        Some(CARRIER_DISAGREES) => status_of(parcel) == Status::Cancelled || parcel.settled,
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
