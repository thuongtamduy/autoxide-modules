//! Giá so sánh (giá gạch): CHỖ DUY NHẤT quyết nó ở đâu ra. Đổi [`TYPED`] thành `true` là người bán lại gõ được cho giá niêm yết.
//!
//! Luật Thương mại 36/2005/QH11 Điều 97, 100 và Luật Quảng cáo Điều 8 khoản 9 (căn cứ ở `docs/DECISIONS.md`): giá gạch phải là giá đã áp
//! dụng thật ngay trước đợt giảm. Nên nó lấy từ sổ, không nhận số gõ tay.

use autoxide_kernel::error::FieldError;

/// Người bán gõ được giá gạch cho giá niêm yết.
pub(crate) const TYPED: bool = false;

/// Kiểm giá gạch gửi lên cùng giá niêm yết `amount_minor`.
pub(crate) fn check(typed: bool, given: Option<i64>, amount_minor: i64) -> Option<FieldError> {
    let given = given?;
    if !typed {
        return Some(FieldError::new(
            "price.compare_at_minor",
            "not_allowed",
            "cannot be typed: the crossed-out price is the one really charged just before a temporary price",
        ));
    }
    (given <= amount_minor).then(|| {
        FieldError::new(
            "price.compare_at_minor",
            "too_low",
            "must be higher than `amount_minor`: leave it out when there is no reduction",
        )
    })
}

/// Giá gạch cạnh giá `amount_minor`: `typed_minor` là số đã gõ, `charged_minor` là giá áp dụng thật ngay trước đó. Không cao hơn thì
/// không có gì để gạch.
pub(crate) fn shown(
    typed: bool,
    typed_minor: Option<i64>,
    charged_minor: Option<i64>,
    amount_minor: i64,
) -> Option<i64> {
    let from_seller = typed_minor.filter(|_| typed);
    charged_minor.or(from_seller).filter(|compare_at| *compare_at > amount_minor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hai_cach() {
        let code = |typed: bool, given: Option<i64>| check(typed, given, 100).map(|one| one.code);
        assert_eq!(code(false, Some(200)).as_deref(), Some("not_allowed"));
        assert_eq!(code(false, None), None);
        assert_eq!(code(true, Some(100)).as_deref(), Some("too_low"));
        assert_eq!(code(true, Some(101)), None);
        assert_eq!(shown(false, Some(200), None, 100), None, "số gõ tay không hiện");
        assert_eq!(shown(true, Some(200), None, 100), Some(200));
        assert_eq!(shown(true, Some(200), Some(150), 100), Some(150), "giá thật thắng số gõ");
        assert_eq!(shown(false, None, Some(100), 100), None, "không giảm thì không gạch");
    }
}
