//! Job chạy lại, một dòng hỏng không được làm các dòng khác kẹt mãi.

use super::*;
use crate::tests::{ok, on_sale, simple};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::time::Duration;

/// Chạy job tới khi hết lượt thử lại.
async fn exhaust(app: &TestApp) {
    for _ in 0..30 {
        settle(app).await;
        app.clock().advance(Duration::from_mins(30));
    }
}

/// Hàng đầu (ID nhỏ nhất) có dữ liệu hỏng; hai hàng sau lành.
async fn three(app: &TestApp, more: Value, broken: bool) -> Vec<Value> {
    let mut made = Vec::new();
    for name in ["Hỏng", "Lành một", "Lành hai"] {
        let mut body = simple(name, &format!("S{}", made.len()));
        for (key, value) in more.as_object().unwrap() {
            body[key] = value.clone();
        }
        made.push(on_sale(app, "ada", body).await);
    }
    settle(app).await;
    if !broken {
        return made;
    }
    let tenant = app.tenant("acme").await.unwrap();
    let target = kit::uuid(id(&made[0]).parse().unwrap(), sqlite(app));
    let count = kit::run(
        &tenant,
        &format!(
            "UPDATE catalog_product SET options = '{{' WHERE id = {target} AND tenant_id = :tenant"
        ),
    )
    .await;
    assert_eq!(count, 1);
    made
}

#[tokio::test]
async fn mot_dong_hong_khong_chan_luot_tinh_lai_o_tim() {
    TestDatabase::run(async |test| {
        let (app, _) = acme(test).await;
        three(&app, json!({}), true).await;
        ok(&app, "POST", "/synonyms", Some(json!({"terms": ["lành", "tot"]}))).await;
        exhaust(&app).await;
        let tenant = app.tenant("acme").await.unwrap();
        let read = tenant.db().read_latest();
        let keys = read.find::<crate::entity::ProductText>().all().await.unwrap();
        let found = keys.iter().filter(|one| one.search_folded.contains(" tot")).count();
        assert_eq!(
            found,
            2,
            "từ đồng nghĩa phải tới được hai hàng lành: {:?}",
            keys.iter().map(|one| &one.search_folded).collect::<Vec<_>>()
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mot_dong_hong_khong_chan_viec_giu_ban_da_dang() {
    for broken in [false, true] {
        TestDatabase::run(async |test| {
            let (app, _) = acme(test).await;
            let brand = ok(&app, "POST", "/brands", Some(json!({"name": "Cũ"}))).await;
            let made = three(&app, json!({"brand_id": brand["id"]}), broken).await;
            ok(&app, "PATCH", &format!("/brands/{}", id(&brand)), Some(json!({"name": "Mới"})))
                .await;
            exhaust(&app).await;
            let mut kept = Vec::new();
            for one in &made[1..] {
                kept.push(
                    ok(&app, "GET", &format!("/products/{}/versions", id(one)), None)
                        .await
                        .as_array()
                        .unwrap()
                        .len(),
                );
            }
            assert_eq!(
                kept,
                [2, 2],
                "có hàng hỏng: {broken}; hai hàng lành phải có bản ghi tên hãng mới"
            );
        })
        .await
        .unwrap();
    }
}

/// Lượt kiểm theo luật: hàng bị cấm phải thôi bán dù một hàng khác có dữ liệu hỏng.
#[tokio::test]
async fn mot_dong_hong_khong_chan_luot_kiem_theo_luat() {
    for broken in [false, true] {
        TestDatabase::run(async |test| {
            let (app, _) = acme(test).await;
            let made = three(&app, json!({}), broken).await;
            ok(&app, "POST", "/rules", Some(json!({"kind": "ban", "reason": "x"}))).await;
            let tenant = app.tenant("acme").await.unwrap();
            for _ in 0..2 {
                let write = tenant.db().begin_write().await.unwrap();
                crate::readiness::job::recheck_soon(&JobQueue::new("catalog"), &write, &tenant)
                    .await
                    .unwrap();
                write.commit().await.unwrap();
                exhaust(&app).await;
            }
            let read = tenant.db().read_latest();
            let rows = read.find::<crate::entity::Product>().all().await.unwrap();
            let status = |one: &Value| {
                rows.iter().find(|row| row.id.to_string() == id(one)).unwrap().status.clone()
            };
            assert_eq!(
                (status(&made[1]), status(&made[2])),
                ("inactive".to_owned(), "inactive".to_owned()),
                "có hàng hỏng: {broken}; hàng bị cấm vẫn đang bán"
            );
        })
        .await
        .unwrap();
    }
}

/// Bốn giá hẹn giờ và một đợt giảm chen nhau: mỗi lần giá đổi vào sổ đúng một lần, đúng giờ của nó.
#[tokio::test]
async fn gia_hen_ghi_so_dung_mot_lan() {
    TestDatabase::run(async |test| {
        use crate::price_plans::tests::{at, variant};
        test.clock().set(at(8, 0));
        let (app, tree) = acme(test).await;
        let mut body = simple("Của A", "CA");
        body["org_id"] = json!(tree.a.as_uuid());
        let made = on_sale(&app, "ada", body).await;
        for (hour, amount) in [(9, 91_000), (10, 92_000), (11, 93_000), (12, 94_000)] {
            let change = json!({"items": [{"variant_id": variant(&made), "amount_minor": amount}], "starts_at": at(hour, 0)});
            ok(&app, "POST", "/price-changes", Some(change)).await;
        }
        let sale = json!({"items": [{"variant_id": variant(&made), "amount_minor": 50_000}], "starts_at": at(9, 30), "ends_at": at(11, 30)});
        ok(&app, "POST", "/price-changes", Some(sale)).await;
        for hour in 9..=12 {
            test.clock().set(at(hour, 5));
            settle(&app).await;
        }
        test.clock().set(at(13, 0));
        settle(&app).await;
        let lines = ok(&app, "GET", &format!("/price-history?limit=100&order=asc&product_id={}", id(&made)), None).await;
        let mut lines: Vec<(String, String, Value)> = lines
            .as_array()
            .unwrap()
            .iter()
            .map(|one| (one["effective_at"].as_str().unwrap().to_owned(), one["kind"].as_str().unwrap().to_owned(), one["amount_minor"].clone()))
            .collect();
        lines.sort_by_key(|one| (one.0.clone(), one.1.clone()));
        let expected: Vec<(String, &str, Value)> = vec![
            (at(8, 0).to_json_string(), "list", json!(100_000)),
            (at(9, 0).to_json_string(), "list", json!(91_000)),
            (at(9, 30).to_json_string(), "temporary", json!(50_000)),
            (at(10, 0).to_json_string(), "list", json!(92_000)),
            (at(11, 0).to_json_string(), "list", json!(93_000)),
            (at(11, 30).to_json_string(), "temporary", Value::Null),
            (at(12, 0).to_json_string(), "list", json!(94_000)),
        ];
        let expected: Vec<(String, String, Value)> = expected.into_iter().map(|(at, kind, amount)| (at, kind.to_owned(), amount)).collect();
        assert_eq!(lines, expected);
    })
    .await
    .unwrap();
}

/// Giá hẹn giờ của một hàng không ghi sổ được: giá của các hàng sau vẫn vào sổ, đợt sau của chúng vẫn được hẹn, và job báo lỗi chứ không im.
#[tokio::test]
async fn mot_dong_hong_khong_chan_viec_ghi_so_gia() {
    TestDatabase::run(async |test| {
        let (app, _) = acme(test).await;
        let made = three(&app, json!({}), false).await;
        let starts = |hours: i64| app.clock().now() + Duration::from_hours(hours);
        for (one, minute) in made.iter().zip(0..) {
            for (hours, amount) in [(1, 91_000), (30, 92_000)] {
                let item = json!({"variant_id": one["variants"][0]["id"], "amount_minor": amount});
                let at = starts(hours) + Duration::from_mins(minute);
                ok(&app, "POST", "/price-changes", Some(json!({"items": [item], "starts_at": at})))
                    .await;
            }
        }
        let target = kit::uuid(id(&made[0]).parse().unwrap(), sqlite(&app));
        // Sổ của hàng này đã có một dòng: từ đây nó từ chối mọi dòng mới.
        kit::schema(app.database(), &format!("CREATE UNIQUE INDEX broken ON catalog_price_history (product_id) WHERE product_id = {target}")).await;
        app.clock().advance(Duration::from_hours(2));
        let booked = async |one: &Value| {
            let uri = format!("/price-history?limit=100&product_id={}", id(one));
            let lines = ok(&app, "GET", &uri, None).await;
            let lines = lines.as_array().unwrap().iter();
            lines.filter(|line| [91_000, 92_000].map(Value::from).contains(&line["amount_minor"])).count()
        };
        exhaust(&app).await;
        assert_eq!((booked(&made[1]).await, booked(&made[2]).await), (1, 1));
        app.clock().advance(Duration::from_hours(30));
        exhaust(&app).await;
        assert_eq!((booked(&made[1]).await, booked(&made[2]).await), (2, 2), "đợt sau");
        assert_eq!(booked(&made[0]).await, 0);
        // Ghi lại được thì tự ghi bù, dù mọi lượt thử lại đã hết từ lâu.
        kit::schema(app.database(), "DROP INDEX broken").await;
        app.clock().advance(Duration::from_hours(6));
        settle(&app).await;
        assert_eq!(booked(&made[0]).await, 2);
    })
    .await
    .unwrap();
}
