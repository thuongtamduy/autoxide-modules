//! Ô CSV: ghi file xuất (chặn công thức bảng tính) và đọc ô của file nhập (gỡ đúng dấu chặn đó, đọc số, đúng / sai,
//! `mã|tên`). Đọc file CSV là việc của core (khung nhập của kernel); đây chỉ là chữ TRONG một ô.

use autoxide_kernel::error::FieldError;

use crate::text;

/// Excel và các bảng tính khác hiểu một ô (hay một đoạn sau `;`, tab, xuống dòng khi dùng dấu phân cách khác) bắt đầu
/// bằng ký tự này là công thức. Cả dạng toàn chiều rộng.
const TRIGGERS: [char; 8] = ['=', '+', '-', '@', '＝', '＋', '－', '＠'];
/// Chỗ một bảng tính có thể coi là đầu ô mới.
const BREAKS: [char; 4] = [';', '\t', '\n', '\r'];

/// Đoạn này chạy như công thức, kể cả khi trước nó có khoảng trắng, ngoặc kép, dấu `'` hay ký tự vô hình.
fn runs(segment: &str) -> bool {
    segment
        .trim_start_matches(|c: char| {
            c.is_whitespace() || matches!(c, '"' | '\'' | '\u{200b}' | '\u{feff}')
        })
        .starts_with(TRIGGERS)
}

/// Ô mở đầu bằng tab hay CR (có thể sau các dấu `'`): bảng tính cũng coi là công thức.
fn leads_with_tab(text: &str) -> bool {
    text.trim_start_matches('\'').starts_with(['\t', '\r'])
}

/// Thêm `'` trước mọi đoạn chạy được. Đảo ngược được bằng [`unguard`]: xuất rồi nhập lại không đổi chữ.
pub(super) fn guard(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    if leads_with_tab(text) {
        out.push('\'');
    }
    for segment in text.split_inclusive(BREAKS) {
        if runs(segment) {
            out.push('\'');
        }
        out.push_str(segment);
    }
    out
}

/// Bỏ đúng các dấu `'` mà [`guard`] thêm vào.
pub(super) fn unguard(text: &str) -> String {
    let text = match text.strip_prefix('\'') {
        Some(rest) if leads_with_tab(rest) => rest,
        _ => text,
    };
    let segments = text.split_inclusive(BREAKS).map(|segment| match segment.strip_prefix('\'') {
        Some(rest) if runs(rest) => rest,
        _ => segment,
    });
    segments.collect()
}

/// Một dòng CSV (RFC 4180, CRLF): mọi ô qua [`guard`] rồi đặt trong ngoặc kép.
pub(super) fn line<S: AsRef<str>>(file: &mut String, cells: &[S]) {
    for (index, cell) in cells.iter().enumerate() {
        if index > 0 {
            file.push(',');
        }
        file.push('"');
        file.push_str(&guard(cell.as_ref()).replace('"', "\"\""));
        file.push('"');
    }
    file.push_str("\r\n");
}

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
    fn chan_cong_thuc_va_go_lai_duoc() {
        for (raw, written) in [
            ("=1+1", "'=1+1"),
            ("+84901", "'+84901"),
            ("-5", "'-5"),
            ("@SUM(A1)", "'@SUM(A1)"),
            ("\tx", "'\tx"),
            ("\t=x", "'\t'=x"),
            ("＝1", "'＝1"),
            ("'=1", "''=1"),
            ("'\tx", "''\tx"),
            ("  \"=1", "'  \"=1"),
            ("a;=1", "a;'=1"),
            ("a\n  +1", "a\n'  +1"),
            ("a=b - c", "a=b - c"),
            ("'nháy đơn", "'nháy đơn"),
            ("", ""),
        ] {
            assert_eq!(guard(raw), written, "{raw:?}");
            assert_eq!(unguard(written), raw, "{written:?}");
        }
        let mut file = String::new();
        line(&mut file, &["=a", "say \"hi\""]);
        assert_eq!(file, "\"'=a\",\"say \"\"hi\"\"\"\r\n");
    }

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
