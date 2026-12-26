//! Khoá của một lần giữ hàng. Duy nhất theo (khách, bên giữ, chỗ đặt khoá): hai bên độc lập chọn trùng khoá thì là hai lần giữ, và không bên nào
//! dò ra được khoá của bên kia.
//!
//! - Module khác giữ qua `api::Inventory`: bên giữ là tên module, một chỗ đặt khoá cho cả khách ([`Uuid::nil`]).
//! - REST, MCP: bên giữ là [`REST`], mỗi nút bán một chỗ. Chỗ đó ghi riêng (`Reservation::space`), không dùng `org_id` của lần giữ.

use autoxide_kernel::db::Cond;
use autoxide_kernel::error::{Error, FieldError};
use uuid::Uuid;

use crate::api::HoldKey;
use crate::entity::Reservation;

/// Bên giữ của những lần giữ lập qua REST, MCP. Module không được xưng tên này.
pub(crate) const REST: &str = "api";

/// Cả `<bên giữ>:<khoá>`: vừa cột số chứng từ của dòng sổ.
const WHOLE_MAX: usize = 100;
const OWNER_MAX: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Key {
    pub owner: String,
    pub space: Uuid,
    pub key: String,
    /// Lần giữ đã đọc được từ trước: tìm lại theo ID, vì khoá có thể vừa được trả ([`freed`]).
    id: Option<Uuid>,
}

fn allowed(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':')
}

/// Khoá người gọi đặt, đúng dạng và không dài hơn `max`.
pub(crate) fn checked(raw: &str, max: usize) -> Result<String, Error> {
    if raw.is_empty() || raw.len() > max || !raw.chars().all(allowed) {
        return Err(Error::validation(vec![
            FieldError::new(
                "key",
                "format",
                "must be 1 to {max} letters, digits, `-`, `_`, `.` and `:`",
            )
            .with_param("max", max),
        ]));
    }
    Ok(raw.to_owned())
}

/// Khoá của một lần hoàn: riêng của lần giữ nó thuộc về.
pub(crate) fn return_key(raw: &str) -> Result<String, Error> {
    checked(raw, WHOLE_MAX)
}

impl Key {
    pub(crate) fn of_module(key: HoldKey<'_>) -> Result<Key, Error> {
        let named = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        let module = key.module;
        if module.is_empty()
            || module.len() > OWNER_MAX
            || !module.chars().all(named)
            || module == REST
        {
            // Lỗi của module gọi, không phải của người dùng.
            return Err(Error::internal(format!("`{module}` is not the name of a module")));
        }
        let max = WHOLE_MAX - module.len() - 1;
        Ok(Key {
            owner: module.to_owned(),
            space: Uuid::nil(),
            key: checked(key.id, max)?,
            id: None,
        })
    }

    /// Khoá mà người của nút `org` đặt.
    pub(crate) fn of_unit(org: Uuid, raw: &str) -> Result<Key, Error> {
        let key = checked(raw.trim(), WHOLE_MAX - REST.len() - 1)?;
        Ok(Key { owner: REST.to_owned(), space: org, key, id: None })
    }

    pub(crate) fn of(row: &Reservation) -> Key {
        Key { owner: row.owner.clone(), space: row.space, key: row.key.clone(), id: Some(row.id) }
    }

    pub(crate) fn filter(&self) -> Cond<Reservation> {
        if let Some(id) = self.id {
            return Cond::all().with(Reservation::ID.eq(id));
        }
        Cond::all()
            .with(Reservation::KEY.eq(self.key.clone()))
            .with(Reservation::OWNER.eq(self.owner.clone()))
            .with(Reservation::SPACE.eq(self.space))
    }
}

/// Khoá thay cho khoá đã trả của lần giữ `id`: `~` không có trong khoá hợp lệ nên không ai đặt được, và đơn không tìm ra lần giữ này nữa.
pub(crate) fn freed(id: Uuid) -> String {
    format!("~{id}")
}

/// Số chứng từ của lần giữ trên dòng sổ.
pub(crate) fn reference(row: &Reservation) -> String {
    format!("{}:{}", row.owner, row.key)
}
