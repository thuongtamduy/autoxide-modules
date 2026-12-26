//! Ô của file nhập: đọc số, đúng / sai, `mã|tên`. Đọc file CSV, thêm và gỡ dấu chặn công thức là việc của
//! core (khung nhập, khung xuất của kernel); đây chỉ là chữ TRONG một ô.

use autoxide_kernel::error::FieldError;

use crate::text;

/// Excel đổi dãy số dài thành `4.00638E+12` khi lưu; nhận vào là mất mã.
pub(super) fn mangled_by_spreadsheet(value: &str) -> bool {
    let Some((mantissa, exponent)) = value.split_once(['E', 'e']) else { return false };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = mantissa.split(['.', ',']).all(digits);
    mantissa_ok && exponent.strip_prefix('+').is_some_and(digits)
}

/// Số nguyên không dấu phân cách. Số lẻ, `590.000`, `590,000`, `5.9E+05` đều bị từ chối: không đoán, không làm tròn.
pub(super) fn whole(
    column: &'static str,
    value: Option<&str>,
    problems: &mut Vec<FieldError>,
) -> Option<i64> {
    let value = value?;
    let number = value.parse::<i64>().ok();
    if number.is_none() {
        problems.push(
            FieldError::new(
                column,
                "integer",
                "`{value}` is not a whole number: write digits only, without separators, spaces or decimals (for \
                 money, in the smallest unit of the currency, e.g. 590000)",
            )
            .with_param("value", value.chars().take(50).collect::<String>()),
        );
    }
    number
}

pub(super) fn yes_no(
    column: &'static str,
    value: Option<&str>,
    problems: &mut Vec<FieldError>,
) -> Option<bool> {
    match value?.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => {
            problems.push(FieldError::new(column, "boolean", "must be `true` or `false`"));
            None
        }
    }
}

/// Một tuỳ chọn hay giá trị trong ô: `mã|tên`, hay chỉ tên (mã bỏ trống).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Named {
    pub code: Option<String>,
    pub name: Option<String>,
}

impl Named {
    pub(super) fn parse(cell: &str) -> Named {
        let some = |part: &str| Some(part.trim().to_owned()).filter(|part| !part.is_empty());
        match cell.split_once('|') {
            Some((code, name)) if text::is_slug(code.trim()) => {
                Named { code: some(code), name: some(name) }
            }
            _ => Named { code: None, name: some(cell) },
        }
    }

    /// Ô ghi ra file: `mã|tên`, không có tên ở ngôn ngữ này thì `mã|` (nhập lại không đổi tên nào).
    pub(super) fn cell(code: &str, name: Option<&String>) -> String {
        format!("{code}|{}", name.map(String::as_str).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_o() {
        let named = |code: Option<&str>, name: Option<&str>| Named {
            code: code.map(str::to_owned),
            name: name.map(str::to_owned),
        };
        assert_eq!(Named::parse("co|Cỡ lớn"), named(Some("co"), Some("Cỡ lớn")));
        assert_eq!(Named::parse("28|"), named(Some("28"), None));
        assert_eq!(Named::parse("Đỏ"), named(None, Some("Đỏ")));
        assert_eq!(Named::parse("Đỏ|Xanh"), named(None, Some("Đỏ|Xanh")));
        for mangled in ["4.00638E+12", "4,00638e+12", "1E+15"] {
            assert!(mangled_by_spreadsheet(mangled), "{mangled}");
        }
        for fine in ["4006381333931", "AE-1", "1E5", "CG24"] {
            assert!(!mangled_by_spreadsheet(fine), "{fine}");
        }
        let mut problems = Vec::new();
        assert_eq!(whole("price", Some("590000"), &mut problems), Some(590_000));
        for bad in ["10.5", "590,000", "5.9E+05", "590 000"] {
            assert_eq!(whole("price", Some(bad), &mut problems), None);
        }
        assert_eq!(problems.len(), 4);
    }
}
