//! Ghi đồng thời ở đơn mua, phiếu chuyển nhận nhiều lần, số sê-ri, giao từng phần: mỗi lệnh có hiệu lực đúng một lần, không khoá chéo.

use std::future::Future;

use super::races::together;
use super::*;

/// Một lời gọi REST của `ada`, sở hữu mọi thứ nó cần; trả (mã HTTP, mã lỗi hay ID).
fn asking(
    app: &Arc<TestApp>,
    method: &'static str,
    uri: &str,
    version: &str,
    body: Value,
) -> impl Future<Output = (u16, String)> + Send + use<> {
    let (app, uri, version) = (app.clone(), format!("/inventory{uri}"), version.to_owned());
    async move {
        let (status, answer) = call(&app, "ada", method, &uri, &version, Some(body)).await;
        let what = if status.is_success() { &answer["data"]["id"] } else { &answer["code"] };
        (status.as_u16(), what.as_str().unwrap_or_default().to_owned())
    }
}

fn passed(answers: &[(u16, String)]) -> usize {
    answers.iter().filter(|(status, _)| *status < 300).count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mot_chuyen_hang_vao_mot_lan() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        for round in 1..4 {
            let order = json!({"warehouse_id": house, "key": format!("po-{round}"),
                "lines": [{"variant_id": pan, "quantity": 5, "unit_cost_minor": 7}]});
            let works = (0..6).map(|_| asking(&app, "POST", "/purchases", "*", order.clone()));
            let made = together(works).await;
            assert_eq!(passed(&made), 6, "{made:?}");
            assert!(made.iter().all(|one| one.1 == made[0].1), "{made:?}");
            let own = format!("/purchases/{}", made[0].1);
            let order = ok(&app, "ada", "GET", &own, None).await;
            let come = json!({"lines": [{"line_id": order["lines"][0]["id"], "quantity": 3}]});
            let version = order["version"].as_str().unwrap();
            let uri = format!("{own}/receive");
            let works = (0..6).map(|_| asking(&app, "POST", &uri, version, come.clone()));
            let answers = together(works).await;
            assert_eq!(passed(&answers), 1, "{answers:?}");
            let row = stock(&app, &house, &pan).await;
            assert_eq!(
                (&row["on_hand"], &row["cost"]["amount_minor"]),
                (&json!(3 * round), &json!(21 * round))
            );
        }
        assert_eq!(listed(&app, "ada", "/purchases").await.len(), 3);
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_khoa_cung_luc() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let (from, to) = (warehouse(&app, "A", json!({})).await, warehouse(&app, "B", json!({})).await);
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&from, &pan, 100)).await;
        for round in 0..3 {
            let lines = json!([{"variant_id": pan, "quantity": 2}]);
            let sending = json!({"key": format!("k{round}"), "from_warehouse_id": from, "to_warehouse_id": to, "lines": lines});
            let answers = together((0..6).map(|_| asking(&app, "POST", "/transfers", "*", sending.clone()))).await;
            assert!(passed(&answers) == 6 && answers.iter().all(|one| one.1 == answers[0].1), "{answers:?}");
            let mut out = receipt(&from, &pan, 3);
            (out["kind"], out["reason"], out["key"]) = (json!("issue"), json!("internal_use"), json!(format!("k{round}")));
            let answers = together((0..6).map(|_| asking(&app, "POST", "/movements", "*", out.clone()))).await;
            assert!(passed(&answers) == 6 && answers.iter().all(|one| one.1 == answers[0].1), "{answers:?}");
            assert_eq!(numbers(&app, &from, &pan).await.0, 100 - 5 * (round + 1));
        }
        let supplier = json!({"code": "ncc", "name": "x", "org_id": root(&app).as_uuid()});
        let answers = together((0..6).map(|_| asking(&app, "POST", "/suppliers", "*", supplier.clone()))).await;
        assert_eq!(passed(&answers), 1, "{answers:?}");
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Sáu lời gọi cùng nhận một chuyến 2 cái: đúng một lời được, và năm chuyến thì vừa hết phiếu 10 cái. Rồi bốn người cùng giải quyết một phần lệch: đúng một.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhan_tung_phan_cung_luc() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let (from, to) = (warehouse(&app, "A", json!({})).await, warehouse(&app, "B", json!({})).await);
        let pan = goods(&app, "CHAO").await;
        post(&app, priced(&from, &pan, 40, 11)).await;
        let send = async || {
            let body = json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": [{"variant_id": pan, "quantity": 10}]});
            ok(&app, "ada", "POST", "/transfers", Some(body)).await
        };
        let sent = send().await;
        let line = &sent["lines"][0]["id"];
        let some = json!({"more_coming": true, "lines": [{"line_id": line, "received": 2}]});
        let uri = format!("/transfers/{}/receive", id(&sent));
        assert_eq!(asking(&app, "POST", &uri, "*", some.clone()).await.0, 422);
        for _ in 0..5 {
            let now = ok(&app, "ada", "GET", &format!("/transfers/{}", id(&sent)), None).await;
            let version = now["version"].as_str().unwrap();
            let works = (0..6).map(|_| asking(&app, "POST", &uri, version, some.clone()));
            let answers = together(works).await;
            assert_eq!(passed(&answers), 1, "{answers:?}");
        }
        let row = stock(&app, &to, &pan).await;
        assert_eq!((&row["on_hand"], &row["cost"]["amount_minor"]), (&json!(10), &json!(110)));

        let sent = send().await;
        let line = &sent["lines"][0]["id"];
        let uri = format!("/transfers/{}", id(&sent));
        let short = json!({"lines": [{"line_id": line, "received": 7}]});
        ok(&app, "ada", "POST", &format!("{uri}/receive"), Some(short)).await;
        let found = json!({"returned": [{"line_id": line, "quantity": 1}]});
        let uri = format!("{uri}/settle");
        let answers = together((0..4).map(|_| asking(&app, "POST", &uri, "*", found.clone()))).await;
        assert_eq!(passed(&answers), 1, "{answers:?}");
        assert_eq!(numbers(&app, &from, &pan).await.0, 21);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Một số sê-ri ghi cùng lúc ở hai kho: một nơi được. Một chiếc hai đơn cùng chọn: một đơn được.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mot_so_mot_cho() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let houses = [warehouse(&app, "A", json!({"priority": 1})).await, warehouse(&app, "B", json!({"priority": 2})).await];
        let phone = goods(&app, "MAY").await;
        for house in &houses {
            post(&app, receipt(house, &phone, 20)).await;
        }
        for round in 0..4 {
            let works = (0..6).map(|n| {
                let body = json!({"warehouse_id": houses[n % 2], "variant_id": phone, "serials": [format!("SN-{round}")]});
                asking(&app, "POST", "/serials", "*", body)
            });
            let answers = together(works).await;
            assert_eq!(passed(&answers), 1, "{answers:?}");
        }
        ok(&app, "ada", "POST", "/serials", Some(json!({"warehouse_id": houses[0], "variant_id": phone, "serials": ["X"]}))).await;
        let mut held = Vec::new();
        for n in 0..4 {
            held.push(hold(&app, &format!("orders:{n}"), &[of(&phone, 1)]).await.id);
        }
        let works = held.iter().map(|hold| {
            let body = json!({"warehouse_id": houses[0], "lines": [{"variant_id": phone, "serials": ["X"]}]});
            asking(&app, "PUT", &format!("/holds/{hold}/serials"), "*", body)
        });
        let answers = together(works).await;
        assert_eq!(passed(&answers), 1, "{answers:?}");
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Giao từng phần cùng lúc: cùng khoá thì một lần, khác khoá thì tổng không quá số giữ; đổi đơn, khai giá và xuất hàng chen vào thì sổ vẫn khớp.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn giao_va_doi_cung_luc() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, priced(&house, &pan, 100, 13)).await;
        let line = |quantity: i64| json!([{"variant_id": pan, "quantity": quantity}]);
        for round in 0..3 {
            let before = numbers(&app, &house, &pan).await;
            let made = json!({"key": format!("q{round}"), "org_id": root(&app).as_uuid(), "lines": line(5)});
            let own = format!("/holds/{}", id(&ok(&app, "ada", "POST", "/holds", Some(made)).await));
            let part = format!("{own}/commit-part");
            let works = (0..5).map(|_| asking(&app, "POST", &part, "*", json!({"key": "p", "lines": line(2)})));
            assert_eq!(passed(&together(works).await), 5);
            assert_eq!(numbers(&app, &house, &pan).await, (before.0 - 2, 3, before.0 - 5));
            let works = (0..5).map(|n| asking(&app, "POST", &part, "*", json!({"key": format!("p{n}"), "lines": line(1)})));
            let answers = together(works).await;
            assert_eq!(passed(&answers), 3, "{answers:?}");
            assert_eq!(numbers(&app, &house, &pan).await, (before.0 - 5, 0, before.0 - 5));
        }
        let made = json!({"key": "doi", "org_id": root(&app).as_uuid(), "lines": line(6)});
        let own = format!("/holds/{}", id(&ok(&app, "ada", "POST", "/holds", Some(made)).await));
        let works = (0..9).map(|n| match n % 3 {
            0 => asking(&app, "PUT", &format!("{own}/lines"), "*", json!({"lines": line(4 + n)})),
            1 => asking(&app, "POST", &format!("{own}/commit-part"), "*", json!({"key": format!("p{n}"), "lines": line(1)})),
            _ => asking(&app, "POST", "/costs", "*", json!({"warehouse_id": house, "currency": "VND", "lines": [{"variant_id": pan, "unit_cost_minor": n}]})),
        });
        let answers = together(works).await;
        assert_eq!(passed(&answers), 9, "{answers:?}");
        let row = ok(&app, "ada", "GET", &own, None).await;
        let left = |status: &str| {
            let lines = row["lines"].as_array().unwrap().iter().filter(|line| line["status"] == status);
            lines.map(|line| line["quantity"].as_i64().unwrap()).sum::<i64>()
        };
        assert_eq!(left("committed"), 3);
        assert_eq!(numbers(&app, &house, &pan).await.1, left("held"));
        assert!([4, 7, 10].contains(&(left("committed") + left("held"))), "{row}");
        audit(&app).await;
    })
    .await
    .unwrap();
}
