//! Lỗi dùng ở nhiều file. `code` là khoá dịch: bản tiếng Việt ở `locales/vi.json`, mô tả ở `ERRORS.md`.

use autoxide_kernel::error::Error;

pub(crate) fn program_not_found() -> Error {
    Error::not_found("promotions.program_not_found", "There is no promotion with this id.")
}

pub(crate) fn code_not_found() -> Error {
    Error::not_found("promotions.code_not_found", "There is no discount code with this id.")
}

pub(crate) fn batch_not_found() -> Error {
    Error::not_found("promotions.batch_not_found", "There is no batch of codes with this id.")
}

/// Đang bật thì không sửa: người mua đang thấy nó, và thứ đã khai với cơ quan nhà nước phải khớp.
pub(crate) fn program_running() -> Error {
    Error::conflict(
        "promotions.program_running",
        "This promotion is turned on: pause it before you change it.",
    )
}

pub(crate) fn program_finished() -> Error {
    Error::conflict(
        "promotions.program_finished",
        "This promotion is over and stays as it was. Make a new one.",
    )
}

/// Có quyền xem giá vốn ở nút gốc nhưng không ở mọi nút dưới.
pub(crate) fn costs_of_all_units_needed() -> Error {
    Error::forbidden(
        "promotions.costs_of_all_units_needed",
        "Stating this needs `inventory.costs.read` at the root unit and every unit below it: what a gift cost may come from the warehouse of any unit.",
    )
}

/// Một câu cho mọi lý do: không có mã đó, chưa tới hay hết hạn, đã tắt, hết lượt, không dành cho người này. Nói rõ hơn là cho người lạ dò mã.
pub(crate) fn code_not_usable() -> Error {
    Error::conflict(
        "promotions.code_not_usable",
        "This code cannot be used for this order: it may be mistyped, expired, used up, or not meant for this buyer or these goods.",
    )
}

/// Mã dùng được nhưng không cùng lúc với khoản khác lợi hơn.
pub(crate) fn code_not_combined() -> Error {
    Error::conflict(
        "promotions.code_not_combined",
        "This code cannot be combined with a better discount this order already has. Take it out to go on.",
    )
}

pub(crate) fn too_many_attempts(retry_after: u64) -> Error {
    Error::too_many_requests(
        "promotions.too_many_attempts",
        "Too many codes were tried. Try again in {seconds} seconds.",
    )
    .with_param("seconds", retry_after)
    .with_retry_after(retry_after)
}

/// Giữa lúc xem giá và lúc đặt, khuyến mại hết lượt, hết tiền, hay bị tắt.
pub(crate) fn offer_changed() -> Error {
    Error::conflict(
        "promotions.offer_changed",
        "A promotion of this order ended or was used up a moment ago. Look at the total again.",
    )
}
