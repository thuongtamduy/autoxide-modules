//! Người mua và `orders` thấy gì.

use std::collections::BTreeMap;

use super::*;
use crate::api::{Catalog, SaleConditions};

async fn conditions(world: &World, products: &[&Value]) -> BTreeMap<Uuid, SaleConditions> {
    let ids: Vec<Uuid> =
        products.iter().map(|one| id(&one["variants"][0]).parse().unwrap()).collect();
    let catalog = world.app.api::<dyn Catalog>().unwrap();
    let tenant = world.app.default_tenant();
    let found = catalog.sale_conditions(&tenant, &ids, Some("en")).await.unwrap();
    found.into_iter().map(|one| (one.variant_id, one)).collect()
}

/// Combo mang điều kiện của mọi món; cấm bán từ hôm nay thì không chờ job.
#[tokio::test]
async fn dieu_kien_cho_don_hang_va_combo() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        let adult = world.grouped("Người lớn", &["label-other"]).await;
        world.rule(json!({"kind": "min_age", "years": 18, "reason": "x", "category_id": adult})).await;
        world.rule(json!({"kind": "max_per_order", "quantity": 5, "reason": "x", "category_id": adult})).await;
        let warning = json!({"vi": "Tránh xa trẻ em", "en": "Keep away from children"});
        world.rule(json!({"kind": "statement", "statement": warning, "reason": "x", "category_id": adult})).await;
        let knife = world.selling("Dao", &[&adult]).await;
        let board = world.selling("Thớt", &[&other]).await;
        let mut body = simple("Bộ dao thớt", "BO");
        body["kind"] = json!("bundle");
        let set = ok(app, "POST", "/products", Some(body)).await;
        let slot = format!("/products/{}/variants/{}/components", id(&set), id(&set["variants"][0]));
        let part = |product: &Value, quantity: i32| json!({"variant_id": product["variants"][0]["id"], "quantity": quantity});
        let components = json!({"components": [part(&knife, 2), part(&board, 1)]});
        ok(app, "PUT", &slot, Some(components)).await;
        let set = world.open(&set).await;

        let found = conditions(&world, &[&knife, &board, &set]).await;
        let of = |product: &Value| &found[&id(&product["variants"][0]).parse::<Uuid>().unwrap()];
        assert_eq!((of(&knife).min_age, of(&knife).max_per_order), (Some(18), Some(5)));
        assert_eq!(of(&knife).statements, ["Keep away from children"]);
        // Không có bản tiếng Anh thì trả tiếng Việt: luật đòi tiếng Việt nên luôn có.
        assert_eq!(of(&knife).origin.as_deref(), Some("Về xuat-xu"));
        assert_eq!(of(&knife).responsible_name.as_deref(), Some("Về don-vi-chiu-trach-nhiem"));
        assert_eq!((of(&board).min_age, of(&board).allowed), (None, true));
        assert_eq!((of(&set).min_age, of(&set).max_per_order), (Some(18), Some(2)), "2 dao mỗi bộ");
        assert_eq!(of(&set).statements, ["Keep away from children"]);

        let (_, list) = crate::tests::public(app, "/products?locale=vi").await;
        let ages: BTreeMap<&str, &Value> = list["data"].as_array().unwrap().iter()
            .map(|one| (one["name"].as_str().unwrap(), &one["min_age"])).collect();
        let expected = [("Bộ dao thớt", &json!(18)), ("Dao", &json!(18)), ("Thớt", &Value::Null)];
        assert_eq!(ages, BTreeMap::from(expected));

        // Lệnh cấm có hiệu lực 0 giờ ngày 05/02: lúc 9 giờ hôm trước còn bán, sang ngày thì hỏi là biết, dù chưa job nào chạy.
        world.rule(json!({"kind": "ban", "reason": "Thu hồi", "category_id": adult, "effective_from": "2027-02-05"})).await;
        let before = conditions(&world, &[&knife]).await;
        let before = before.values().next().unwrap();
        assert!(before.allowed);
        assert_eq!(before.prohibited_from.map(|day| day.to_string()).as_deref(), Some("2027-02-05"));
        // 17:00 UTC ngày 04 là 0 giờ ngày 05 ở Việt Nam.
        world.go(Timestamp::from_utc(2027, 2, 4, 17, 0, 0).unwrap());
        let found = conditions(&world, &[&knife, &board, &set]).await;
        let allowed = |product: &Value| found[&id(&product["variants"][0]).parse::<Uuid>().unwrap()].allowed;
        assert_eq!([allowed(&knife), allowed(&board), allowed(&set)], [false, true, false]);
        let (_, page) = crate::tests::public(app, "/products/dao?locale=vi").await;
        assert_eq!((&page["data"]["sale_status"], &page["data"]["conditions"]["allowed"]), (&json!("unavailable"), &json!(false)));
    })
    .await
    .unwrap();
}

/// Nhóm hàng theo gói luật, kể cả nhóm được gồm; combo mang nhóm của mọi món. Module khác (khuyến mại) dựa vào đây.
#[tokio::test]
async fn nhom_hang_cho_module_khac() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        let drinks = world.grouped("Bia", &["beer"]).await;
        let (beer, cup) =
            (world.draft("Bia lon", &[&drinks]).await, world.draft("Cốc", &[&other]).await);
        let mut body = simple("Bộ bia cốc", "BIACOC");
        body["kind"] = json!("bundle");
        let set = ok(app, "POST", "/products", Some(body)).await;
        let slot =
            format!("/products/{}/variants/{}/components", id(&set), id(&set["variants"][0]));
        let part =
            |product: &Value| json!({"variant_id": product["variants"][0]["id"], "quantity": 1});
        ok(app, "PUT", &slot, Some(json!({"components": [part(&beer), part(&cup)]}))).await;
        let found = conditions(&world, &[&beer, &cup, &set]).await;
        let of = |product: &Value| {
            let row = &found[&id(&product["variants"][0]).parse::<Uuid>().unwrap()];
            row.groups.iter().map(String::as_str).collect::<Vec<_>>()
        };
        assert_eq!(of(&cup), ["label-other"]);
        assert_eq!(of(&beer), ["beer", "label-06"]);
        assert_eq!(of(&set), ["beer", "label-06", "label-other"]);
    })
    .await
    .unwrap();
}

/// Trang công khai hiện nội dung luật buộc công khai dù người bán đã ẩn thuộc tính; không hiện thuộc tính ẩn khác.
#[tokio::test]
async fn trang_cong_khai_khong_giau_duoc_noi_dung_nhan() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        let secret =
            json!({"kind": "text", "code": "gia-von", "names": {"vi": "Nội bộ"}, "visible": false});
        ok(app, "POST", "/attributes", Some(secret)).await;
        world
            .rule(json!({"kind": "attribute", "attribute": "gia-von", "reason": "Quy trình"}))
            .await;
        let made = world.draft("Hộp", &[&other]).await;
        let made = world.fill(&made, &["gia-von"]).await;
        let attributes = ok(app, "GET", "/attributes", None).await;
        let origin =
            attributes.as_array().unwrap().iter().find(|one| one["code"] == "xuat-xu").unwrap();
        ok(app, "PATCH", &format!("/attributes/{}", id(origin)), Some(json!({"visible": false})))
            .await;
        world.open(&made).await;
        let (_, page) = crate::tests::public(app, "/products/hop?locale=vi").await;
        let label: Vec<(&str, &str)> = page["data"]["conditions"]["label"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| (one["code"].as_str().unwrap(), one["value"].as_str().unwrap()))
            .collect();
        assert_eq!(
            label,
            [
                ("xuat-xu", "Về xuat-xu"),
                ("don-vi-chiu-trach-nhiem", "Về don-vi-chiu-trach-nhiem"),
                ("dia-chi-chiu-trach-nhiem", "Về dia-chi-chiu-trach-nhiem"),
            ]
        );
        assert!(!page.to_string().contains("gia-von"), "{page}");
    })
    .await
    .unwrap();
}
