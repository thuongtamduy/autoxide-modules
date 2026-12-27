//! Lỗi dùng ở nhiều chỗ của module. Mã nào cũng có bản dịch ở `locales/vi.json` và một mục ở `ERRORS.md`.

use autoxide_kernel::error::{Error, ErrorKind};
use modules_money::MoneyError;

use crate::entity::Parcel;

pub(crate) fn service_not_found() -> Error {
    Error::not_found("shipping.service_not_found", "There is no such way to deliver.")
}

pub(crate) fn zone_not_found() -> Error {
    Error::not_found("shipping.zone_not_found", "There is no such delivery zone.")
}

pub(crate) fn tariff_not_found() -> Error {
    Error::not_found("shipping.tariff_not_found", "There is no such fee table.")
}

/// Cũng là câu trả lời cho kiện ngoài phạm vi.
pub(crate) fn parcel_not_found() -> Error {
    Error::not_found("shipping.parcel_not_found", "There is no such parcel.")
}

pub(crate) fn cash_not_found() -> Error {
    Error::not_found("shipping.cash_not_found", "There is no such cash collection.")
}

pub(crate) fn order_not_found() -> Error {
    Error::not_found("shipping.order_not_found", "There is no such order.")
}

pub(crate) fn unit_not_found() -> Error {
    Error::not_found("shipping.unit_not_found", "There is no such unit.")
}

pub(crate) fn site_not_found() -> Error {
    Error::not_found("shipping.site_not_found", "There is no such website.")
}

/// Việc này không làm được khi kiện đang ở trạng thái đó.
pub(crate) fn wrong_status(parcel: &Parcel) -> Error {
    Error::conflict("shipping.wrong_status", "This cannot be done while the parcel is `{status}`.")
        .with_param("status", &parcel.status)
}

/// Một lệnh khác đang ghi bước của chính kiện này vào đơn.
pub(crate) fn busy() -> Error {
    Error::conflict(
        "shipping.parcel_busy",
        "Another step of this parcel is being recorded right now. Look at the parcel again in a moment.",
    )
}

/// Vận đơn đặt bằng tài khoản của khách thuê khác (trước khi tách hay gộp).
pub(crate) fn booked_elsewhere() -> Error {
    Error::conflict(
        "shipping.booked_elsewhere",
        "This parcel was booked with the carrier account the shop had before it was split off or merged. Settle it with the carrier yourself, then record the result here.",
    )
}

pub(crate) fn carrier_unknown() -> Error {
    Error::conflict("shipping.carrier_not_available", "This carrier is not available for the shop.")
}

pub(crate) fn carrier_silent() -> Error {
    Error::unavailable(
        "shipping.carrier_unavailable",
        "The carrier did not answer. Nothing is lost: it is asked again by itself.",
    )
}

/// Cách đọc lỗi của module khác: bên kia NÓI KHÔNG (sửa gì đó rồi mới làm lại được), hay chỉ chưa biết kết quả (gọi lại cùng lệnh).
pub(crate) fn is_refusal(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Validation
            | ErrorKind::Conflict
            | ErrorKind::NotFound
            | ErrorKind::Forbidden
            | ErrorKind::BadRequest
    ) && !matches!(error.code(), "orders.being_shipped" | "tenant_read_only")
}

/// Luật cấm nhận tiền mặt cho hàng trong đơn (rượu, bia bán trên mạng); `orders` là bên biết.
pub(crate) fn cash_not_allowed() -> Error {
    Error::conflict(
        "shipping.cash_not_allowed",
        "This order has goods that may not be paid in cash, such as alcohol sold online: no cash can be collected for it.",
    )
}

/// Phép tính tiền hỏng: số quá lớn. Không bao giờ do người mua gõ gì.
pub(crate) fn money(error: MoneyError) -> Error {
    Error::internal(format!("a delivery fee cannot be worked out: {}", error.code()))
}
