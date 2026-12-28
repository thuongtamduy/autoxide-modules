//! Lỗi dùng ở nhiều chỗ của module. Mã nào cũng có bản dịch ở `locales/vi.json` và một mục ở `ERRORS.md`.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::error::{Error, FieldError};
use uuid::Uuid;

pub(crate) fn warehouse_not_found(id: Uuid) -> Error {
    Error::not_found("inventory.warehouse_not_found", "There is no warehouse `{id}`.")
        .with_param("id", id)
}

pub(crate) fn variant_not_found(id: Uuid) -> Error {
    Error::not_found("inventory.variant_not_found", "There is no variant `{id}`.")
        .with_param("id", id)
}

pub(crate) fn hold_not_found() -> Error {
    Error::not_found("inventory.hold_not_found", "There is no such hold.")
}

/// Khoá chỉ trả được khi đơn ở khách khác và không còn giữ gì ở đây.
pub(crate) fn hold_key_in_use(key: &str) -> Error {
    Error::conflict(
        "inventory.hold_key_in_use",
        "The key `{key}` is in use: the unit that sells is still here, or goods are still held.",
    )
    .with_param("key", key)
}

pub(crate) fn transfer_not_found(id: Uuid) -> Error {
    Error::not_found("inventory.transfer_not_found", "There is no transfer `{id}`.")
        .with_param("id", id)
}

pub(crate) fn count_not_found(id: Uuid) -> Error {
    Error::not_found("inventory.count_not_found", "There is no stock count `{id}`.")
        .with_param("id", id)
}

/// Không đủ hàng bán được.
pub(crate) fn not_enough(variant_id: Uuid, requested: i64, available: i64) -> Error {
    Error::conflict(
        "inventory.not_enough_stock",
        "Not enough stock of the variant `{variant_id}`: {requested} asked for, {available} can be sold.",
    )
    .with_param("variant_id", variant_id)
    .with_param("requested", requested)
    .with_param("available", available.max(0))
}

/// Lấy ra nhiều hơn số đang nằm trong kho (hay trong lô).
pub(crate) fn not_on_hand(variant_id: Uuid) -> Error {
    Error::conflict(
        "inventory.not_on_hand",
        "There is less of the variant `{variant_id}` in the warehouse than this takes out.",
    )
    .with_param("variant_id", variant_id)
}

/// Lấy vào hàng đang giữ cho đơn mà không nói rõ.
pub(crate) fn held_for_orders(variant_id: Uuid) -> Error {
    Error::conflict(
        "inventory.held_for_orders",
        "This takes goods of the variant `{variant_id}` that are held for orders. Send `take_held: true` to do it anyway; those orders \
         will then lack goods.",
    )
    .with_param("variant_id", variant_id)
}

/// Hàng ra mà không nói chiếc nào, trong khi những chiếc còn lại đều đã ghi số.
pub(crate) fn serials_required(variant_id: Uuid, missing: i64) -> Error {
    Error::conflict(
        "inventory.serials_required",
        "Name the serial numbers that leave: {missing} more of the variant `{variant_id}` leave than there are without a number.",
    )
    .with_param("variant_id", variant_id)
    .with_param("missing", missing)
}

pub(crate) fn too_large() -> Error {
    Error::conflict(
        "inventory.quantity_too_large",
        "The stock would become larger than this system counts.",
    )
}

pub(crate) fn supplier_not_found(id: Uuid) -> Error {
    Error::not_found("inventory.supplier_not_found", "There is no supplier `{id}`.")
        .with_param("id", id)
}

pub(crate) fn purchase_not_found(id: Uuid) -> Error {
    Error::not_found("inventory.purchase_not_found", "There is no purchase `{id}`.")
        .with_param("id", id)
}

pub(crate) fn serial_not_found(id: Uuid) -> Error {
    Error::not_found("inventory.serial_not_found", "There is no serial number `{id}`.")
        .with_param("id", id)
}

/// Việc sửa tồn hay giá vốn ở chỗ không có bước duyệt: AI agent, và mọi chương trình gọi qua MCP (tài khoản dịch vụ, app cũng vậy), thì không.
pub(crate) fn by_a_person(principal: &Principal) -> Result<(), Error> {
    if principal.via_mcp() || principal.actor_kind() == ActorKind::Agent {
        return Err(needs_person());
    }
    Ok(())
}

/// Lệnh mà AI agent phải chờ người duyệt. Chỉ REST có bước duyệt (lõi bắt agent chờ, duyệt xong thì gửi lại cũng qua REST), nên lệnh tới qua MCP thì không ai duyệt
/// được, dù chương trình đó cầm phiên của người, tài khoản dịch vụ hay app.
pub(crate) fn approvable(principal: &Principal) -> Result<(), Error> {
    if principal.via_mcp() { Err(needs_person()) } else { Ok(()) }
}

fn needs_person() -> Error {
    Error::forbidden(
        "inventory.needs_a_person",
        "Nobody can approve this command here: an agent, and any program over MCP, may not correct stock, costs or serial numbers by itself. Send it to its REST endpoint, where a person approves what an agent asks for.",
    )
}

pub(crate) fn refuse(problems: Vec<FieldError>) -> Result<(), Error> {
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

/// Chữ tự do tuỳ chọn: bỏ khoảng trắng thừa, rỗng là không có; quá dài thì lỗi ở `field`.
pub(crate) fn text(
    field: &str,
    raw: Option<String>,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let text = raw.map(|raw| raw.trim().to_owned()).filter(|text| !text.is_empty())?;
    if text.chars().count() > max || text.contains('\0') {
        problems.push(
            FieldError::new(field, "length", "must be at most {max} characters")
                .with_param("max", max),
        );
    }
    Some(text)
}
