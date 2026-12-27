//! `customers` (điểm thưởng) và `promotions` cùng xét một danh sách hàng luật cấm khuyến mại, nhưng không phụ thuộc nhau nên mỗi bên giữ một bản. Sửa một bên thì phải sửa bên kia.

// A file under `tests/` is test code: a failure must stop at once and say where.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::Value;

fn banned(raw: &str) -> Vec<(Value, Value, Value, Value)> {
    let pack: Value = serde_json::from_str(raw).unwrap();
    let mut found: Vec<_> = pack["banned"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| {
            let part = |name: &str| one[name].clone();
            (part("code"), part("groups"), part("from"), part("to"))
        })
        .collect();
    found.sort_by_key(|one| one.0.to_string());
    found
}

#[test]
fn hai_danh_sach_hang_cam_khuyen_mai_giong_nhau() {
    let points = banned(include_str!("../../modules/customers/src/loyalty/law/vn.json"));
    let promotions = banned(include_str!("../../modules/promotions/src/law/vn.json"));
    assert!(points.len() >= 5, "{points:?}");
    assert_eq!(points, promotions);
}
