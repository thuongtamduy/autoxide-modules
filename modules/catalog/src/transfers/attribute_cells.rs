//! Hai cột giá trị thuộc tính: một đối tượng JSON theo mã, dạng giá trị như REST. Ghi qua `Edit::Attributes`, nên kiểu,
//! lựa chọn, phạm vi nút được kiểm như REST; thuộc tính hay lựa chọn không có thì dòng lỗi, không tự tạo.

use std::collections::BTreeMap;

use autoxide_kernel::error::{Error, FieldError};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::attributes::values::ValueFull;

/// Mã (hay ID) thuộc tính → giá trị.
pub(super) type Values = BTreeMap<String, Value>;

pub(super) fn parse(
    column: &'static str,
    cell: Option<&str>,
    problems: &mut Vec<FieldError>,
) -> Option<Values> {
    let parsed: Option<Map<String, Value>> = serde_json::from_str(cell?).ok();
    // Khoá đi vào câu tra database: chỉ nhận thứ có thể là mã hay ID.
    let plain = |key: &String| !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic());
    let values = parsed.filter(|values| values.keys().all(plain));
    if values.is_none() {
        problems.push(FieldError::new(
            column,
            "format",
            "must be a JSON object from attribute codes to values, such as `{\"material\": \"iron\"}`",
        ));
    }
    values.map(|values| values.into_iter().collect())
}

/// Bỏ các giá trị dòng nêu đúng như đang có, để dòng không đổi gì thì không gọi lệnh ghi.
pub(super) fn changed(given: &Values, current: &[ValueFull], owner: Uuid) -> Values {
    let same = |key: &str, value: &Value| {
        current.iter().any(|one| {
            one.row.owner_id == owner
                && (one.row.code == key || one.row.attribute_id.to_string() == key)
                && one.value == *value
        })
    };
    let changed = given.iter().filter(|(key, value)| !same(key, value));
    changed.map(|(key, value)| (key.clone(), value.clone())).collect()
}

/// Ô ghi ra file: giá trị của `owner` theo mã; hai thuộc tính cùng mã (nút dời chỗ trong cây có thể ra vậy) thì theo ID.
pub(super) fn cell(values: &[ValueFull], owner: Uuid) -> String {
    let own: Vec<&ValueFull> =
        values.iter().filter(|one| one.known && one.row.owner_id == owner).collect();
    let entries = own.iter().map(|one| {
        let shared = own.iter().filter(|other| other.row.code == one.row.code).count() > 1;
        let key = if shared { one.row.attribute_id.to_string() } else { one.row.code.clone() };
        (key, one.value.clone())
    });
    let entries: Map<String, Value> = entries.collect();
    if entries.is_empty() { String::new() } else { Value::Object(entries).to_string() }
}

/// Lỗi của lệnh ghi thuộc tính (trường `values.<mã>`) thành lỗi của `column`, giữ mã lỗi và nêu thuộc tính.
pub(super) fn located(column: &'static str, error: Error) -> Error {
    if error.kind().status() >= 500 || error.fields().is_empty() {
        return error;
    }
    let fields = error.fields().iter().map(|field| {
        let attribute = field.field.strip_prefix("values.").unwrap_or(&field.field);
        FieldError::new(column, field.code.clone(), "{attribute}: {detail}")
            .with_param("attribute", attribute)
            .with_param("detail", &field.message)
    });
    Error::validation(fields.collect())
}
