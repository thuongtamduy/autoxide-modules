//! SKU và mã vạch của biến thể: dạng hợp lệ, SKU tự sinh.

use autoxide_kernel::error::FieldError;
use uuid::Uuid;

const SKU_MAX: usize = 64;
const BARCODE_MAX: usize = 64;

/// SKU đã bỏ khoảng trắng hai đầu; bỏ trống thì tự sinh.
pub(crate) fn sku(given: Option<&str>, id: Uuid, problems: &mut Vec<FieldError>) -> String {
    let Some(given) = given.map(str::trim).filter(|sku| !sku.is_empty()) else {
        return made(id);
    };
    let known =
        |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b'+' | b'#');
    if given.len() > SKU_MAX || !given.bytes().all(known) {
        problems.push(
            FieldError::new(
                "variants.sku",
                "format",
                "must be at most {sku_max} letters a-z, digits or `-`, `_`, `.`, `/`, `+`, `#`, without spaces",
            )
            .with_param("sku_max", SKU_MAX),
        );
    }
    given.to_owned()
}

/// Dạng để so: SKU không phân biệt hoa thường.
pub(crate) fn sku_key(sku: &str) -> String {
    sku.trim().to_ascii_uppercase()
}

/// `SP-` và 10 ký tự lấy từ phần ngẫu nhiên của ID biến thể (50 bit, không có I, L, O, U dễ đọc nhầm).
fn made(id: Uuid) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let random = id.as_u128();
    let letters = (0..10).map(|at| char::from(ALPHABET[((random >> (at * 5)) & 31) as usize]));
    format!("SP-{}", letters.collect::<String>())
}

/// Mã vạch đã bỏ khoảng trắng hai đầu; trống là không có. Toàn số dài 8, 12, 13, 14 là GTIN nên số kiểm tra phải đúng.
pub(crate) fn barcode(given: Option<&str>, problems: &mut Vec<FieldError>) -> Option<String> {
    let given = given.map(str::trim).filter(|barcode| !barcode.is_empty())?;
    if given.len() > BARCODE_MAX || !given.bytes().all(|b| b.is_ascii_graphic()) {
        problems.push(
            FieldError::new(
                "variants.barcode",
                "format",
                "must be at most {barcode_max} letters, digits or signs, without spaces",
            )
            .with_param("barcode_max", BARCODE_MAX),
        );
    } else if !gtin_fits(given) {
        problems.push(FieldError::new(
            "variants.barcode",
            "check_digit",
            "has a wrong check digit: read the barcode again",
        ));
    }
    Some(given.to_owned())
}

/// Mã vạch này là một GTIN (số kiểm tra đã đúng từ lúc ghi).
pub(crate) fn is_gtin(code: &str) -> bool {
    matches!(code.len(), 8 | 12 | 13 | 14) && code.bytes().all(|b| b.is_ascii_digit())
}

fn gtin_fits(code: &str) -> bool {
    if !is_gtin(code) {
        return true;
    }
    // Từ phải sang: số kiểm tra hệ số 1, rồi 3, 1, 3…; tổng chia hết cho 10.
    let sum: u32 = code
        .bytes()
        .rev()
        .enumerate()
        .map(|(at, digit)| u32::from(digit - b'0') * if at % 2 == 0 { 1 } else { 3 })
        .sum();
    sum.is_multiple_of(10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ma_vach_gtin() {
        let problems = |code: &str| {
            let mut problems = Vec::new();
            barcode(Some(code), &mut problems);
            problems.len()
        };
        for good in ["4006381333931", "96385074", "036000291452", "ABC-1", "12345", " "] {
            assert_eq!(problems(good), 0, "{good}");
        }
        for bad in ["4006381333932", "a b", "é"] {
            assert_eq!(problems(bad), 1, "{bad}");
        }
    }

    #[test]
    fn sku_tu_sinh_va_kiem() {
        let mut problems = Vec::new();
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        let made = sku(Some("  "), a, &mut problems);
        assert_eq!(made.len(), 13);
        assert_ne!(made, sku(None, b, &mut problems));
        assert_eq!(sku(Some(" cg26 "), a, &mut problems), "cg26");
        assert_eq!(sku_key("cg26"), "CG26");
        assert!(problems.is_empty());
        sku(Some("có dấu"), a, &mut problems);
        assert_eq!(problems.len(), 1);
    }
}
