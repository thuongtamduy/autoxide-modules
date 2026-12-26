use autoxide_kernel::time::Timestamp;

use super::*;

fn on(category: &str, day: &str) -> Result<String, MoneyError> {
    let day = day.parse().unwrap();
    RuleBook::vietnam().unwrap().treatment_on(category, day).map(|one| one.to_string())
}

#[test]
fn muc_thue_viet_nam_theo_ngay() {
    assert_eq!(on("vat.standard_reducible", "2025-07-01").unwrap(), "8%");
    assert_eq!(on("vat.standard_reducible", "2026-12-31").unwrap(), "8%");
    assert_eq!(on("vat.standard_reducible", "2027-01-01").unwrap(), "10%");
    for day in ["2025-07-01", "2026-12-31", "2027-01-01"] {
        assert_eq!(on("vat.standard", day).unwrap(), "10%");
        assert_eq!(on("vat.reduced", day).unwrap(), "5%");
        assert_eq!(on("vat.zero", day).unwrap(), "0%");
        assert_eq!(on("vat.not_subject", day).unwrap(), "not_subject");
    }
    assert_eq!(on("vat.not_declared", "2026-01-01").unwrap(), "not_declared");
    // Không đoán: nhãn lạ, hay ngày trước khi có luật trong bảng, là lỗi.
    for (category, day) in
        [("vat.standard", "2025-06-30"), ("vat.other", "2026-12-26"), ("", "2026-12-26")]
    {
        assert_eq!(on(category, day).unwrap_err().code(), "money.no_rule");
    }
}

#[test]
fn ngay_tinh_thue_la_ngay_o_viet_nam() {
    let book = RuleBook::vietnam().unwrap();
    let day = |at: &str| book.day_of(at.parse::<Timestamp>().unwrap()).to_string();
    assert_eq!(day("2026-12-31T16:59:59Z"), "2026-12-31");
    assert_eq!(day("2026-12-31T17:00:00Z"), "2027-01-01");
}

#[test]
fn moi_quy_tac_mac_dinh_co_can_cu() {
    let book = RuleBook::vietnam().unwrap();
    assert!(book.reviewed().contains("AI rà"));
    assert!(book.rates().iter().all(|rule| !rule.basis.is_empty()));
    let keys: Vec<&str> = book.policies()[0].basis.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "cash_rounding",
            "discount_rounding",
            "discount_timing",
            "prices",
            "tax_method",
            "tax_rounding"
        ]
    );
    let policy = vietnam();
    assert_eq!(policy.prices, PriceBasis::TaxIncluded);
    assert_eq!(policy.tax_method, TaxMethod::PerRate);
    for method in [TaxMethod::PerRate, TaxMethod::PerLine] {
        assert_eq!(TaxMethod::parse(method.as_str()), Some(method));
    }
    assert_eq!(TaxMethod::parse("PER_LINE"), None);
    assert_eq!(policy.tax_rounding, RoundingMode::HalfUp);
    assert_eq!(policy.discount_timing, DiscountTiming::BeforeTax);
    assert_eq!(policy.discount_rounding, RoundingMode::HalfUp.into());
    assert_eq!(policy.cash_rounding, RoundingMode::Down.into());
    assert_eq!(book.policy_on("2025-06-30".parse().unwrap()).unwrap_err().code(), "money.no_rule");
}

fn book(rates: &str) -> Result<RuleBook, MoneyError> {
    RuleBook::from_json(&format!(
        r#"{{"reviewed": "x", "utc_offset_minutes": 0, "policies": [], "rates": [{rates}]}}"#
    ))
}

fn rate(category: &str, treatment: &str, from: &str, to: &str) -> String {
    let to = if to.is_empty() { "null".to_owned() } else { format!("\"{to}\"") };
    format!(
        r#"{{"category": "{category}", "treatment": "{treatment}", "effective_from": "{from}", "effective_to": {to}, "basis": "x"}}"#
    )
}

#[test]
fn bang_tu_mau_thuan_thi_khong_nhan() {
    let good = [
        rate("a", "1%", "2026-01-01", "2026-06-30"),
        rate("a", "2%", "2026-07-01", ""),
        rate("b", "3%", "2026-01-01", ""),
    ];
    assert_eq!(book(&good.join(",")).unwrap().rates().len(), 3);
    for (name, bad) in [
        (
            "cùng ngày cuối",
            vec![rate("a", "1%", "2026-01-01", "2026-07-01"), rate("a", "2%", "2026-07-01", "")],
        ),
        (
            "không có ngày cuối",
            vec![rate("a", "2%", "2026-07-01", ""), rate("a", "1%", "2026-01-01", "")],
        ),
        ("ngược", vec![rate("a", "1%", "2026-07-01", "2026-06-30")]),
        ("không tên", vec![rate("", "1%", "2026-07-01", "")]),
        ("quên phần trăm", vec![rate("a", "8", "2026-07-01", "")]),
        ("mức sai", vec![rate("a", "-1%", "2026-07-01", "")]),
        ("ngày sai", vec![rate("a", "1%", "2026-02-30", "")]),
        ("trường lạ", vec![rate("a", "1%", "2026-01-01", "").replace("basis", "bases")]),
    ] {
        assert_eq!(book(&bad.join(",")).unwrap_err().code(), "money.invalid_rules", "{name}");
    }
    assert_eq!(RuleBook::from_json("{").unwrap_err().code(), "money.invalid_rules");
    let vn = include_str!("../../rules/vn.json");
    let step = vn.replacen("\"step\": 1", "\"step\": 0", 1);
    assert_eq!(RuleBook::from_json(&step), Err(MoneyError::InvalidStep));
    let zone = vn.replace("420", "999999999");
    assert_eq!(RuleBook::from_json(&zone).unwrap_err().code(), "money.invalid_rules");
}

#[test]
fn hai_chinh_sach_cung_ngay_thi_khong_nhan() {
    let vn: serde_json::Value = serde_json::from_str(include_str!("../../rules/vn.json")).unwrap();
    let mut twice = vn.clone();
    let policy = vn["policies"][0].clone();
    twice["policies"].as_array_mut().unwrap().push(policy);
    assert_eq!(RuleBook::from_json(&twice.to_string()).unwrap_err().code(), "money.invalid_rules");
}
