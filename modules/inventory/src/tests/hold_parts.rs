//! Giao một phần của lần giữ, đổi thứ đang giữ: qua trait (module khác) và qua REST (quầy). Tất cả hay không gì, gọi lại không làm thêm.

use autoxide_kernel::time::Timestamp;

use super::*;
use crate::api::{HoldStatus, ReturnRequest};

async fn part(app: &TestApp, key: &str, lines: &[Quantity]) -> Result<Hold, String> {
    let tenant = app.default_tenant();
    let answer =
        orders(app).commit_part(&tenant, Actor::system(), named("orders:1"), key, lines).await;
    answer.map_err(|error| error.code().to_owned())
}

async fn change(app: &TestApp, lines: &[Quantity]) -> Result<Held, String> {
    let request = HoldRequest::new(named("orders:1"), root(app), lines);
    let answer = orders(app).change(&app.default_tenant(), Actor::system(), request).await;
    answer.map_err(|error| error.code().to_owned())
}

fn err<T>(code: &str) -> Result<T, String> {
    Err(code.to_owned())
}

#[tokio::test]
async fn giao_tung_phan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        post(&app, priced(&house, &pan, 10, 100)).await;
        post(&app, receipt(&house, &lid, 10)).await;
        hold(&app, "orders:1", &[of(&pan, 5), of(&lid, 2)]).await;
        for _ in 0..2 {
            let gone = part(&app, "p1", &[of(&pan, 2)]).await.unwrap();
            assert_eq!((gone.status, gone.is_incomplete()), (HoldStatus::Held, false));
            assert_eq!(numbers(&app, &house, &pan).await, (8, 3, 5));
            assert_eq!(numbers(&app, &house, &lid).await, (10, 2, 8));
            let left: Vec<_> =
                gone.lines.iter().filter(|line| line.status == HoldStatus::Committed).collect();
            assert_eq!(
                (left.len(), left[0].quantity, left[0].cost.unwrap().amount_minor),
                (1, 2, 200)
            );
        }
        assert_eq!(part(&app, "p1", &[of(&pan, 1)]).await, err("inventory.part_key_reused"));
        assert_eq!(
            part(&app, "p2", &[of(&lid, 1), of(&pan, 4)]).await,
            err("inventory.part_too_large")
        );
        assert_eq!(numbers(&app, &house, &lid).await, (10, 2, 8));
        // Hoàn được phần đã đi khi phần kia còn giữ.
        let lines = [of(&pan, 1)];
        let request = ReturnRequest::new("r", named("orders:1"), &lines);
        orders(&app).take_back(&app.default_tenant(), Actor::system(), request).await.unwrap();
        assert_eq!(numbers(&app, &house, &pan).await, (9, 3, 6));
        // Phần cuối cùng làm cả lần giữ thành đã giao; `commit` sau đó không trừ thêm.
        let gone = part(&app, "p3", &[of(&pan, 3), of(&lid, 2)]).await.unwrap();
        assert_eq!(gone.status, HoldStatus::Committed);
        let tenant = app.default_tenant();
        orders(&app).commit(&tenant, Actor::system(), named("orders:1")).await.unwrap();
        assert_eq!(
            (numbers(&app, &house, &pan).await, numbers(&app, &house, &lid).await),
            ((6, 0, 6), (8, 0, 8))
        );
        assert_eq!(part(&app, "p4", &[of(&pan, 1)]).await, err("inventory.hold_closed"));
        // Gọi lại phần cũ sau khi đã xong: vẫn trả lần giữ, không báo lỗi.
        assert!(part(&app, "p3", &[of(&pan, 3), of(&lid, 2)]).await.is_ok());
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Đã giao một phần rồi nhả phần còn lại: đơn thiếu, và lần giữ nói rõ điều đó.
#[tokio::test]
async fn giao_mot_phan_roi_nha() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 5)).await;
        hold(&app, "orders:1", &[of(&pan, 4)]).await;
        part(&app, "p1", &[of(&pan, 1)]).await.unwrap();
        let tenant = app.default_tenant();
        for _ in 0..2 {
            let gone =
                orders(&app).release(&tenant, Actor::system(), named("orders:1")).await.unwrap();
            assert_eq!((gone.status, gone.is_incomplete()), (HoldStatus::Committed, true));
        }
        assert_eq!(numbers(&app, &house, &pan).await, (4, 0, 4));
        assert_eq!(part(&app, "p2", &[of(&pan, 1)]).await, err("inventory.hold_closed"));
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_thu_dang_giu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        for variant in [&pan, &lid] {
            post(&app, receipt(&house, variant, 6)).await;
        }
        hold(&app, "orders:1", &[of(&pan, 4)]).await;
        let held =
            async || (numbers(&app, &house, &pan).await.1, numbers(&app, &house, &lid).await.1);
        for _ in 0..2 {
            assert!(matches!(change(&app, &[of(&pan, 1), of(&lid, 3)]).await, Ok(Held::Held(_))));
            assert_eq!(held().await, (1, 3));
        }
        // Thiếu một món thì không món nào đổi, cả phần bớt.
        let Ok(Held::Short(short)) = change(&app, &[of(&lid, 9)]).await else {
            panic!("phải thiếu")
        };
        assert_eq!((short.len(), short[0].available), (1, 3));
        assert_eq!(held().await, (1, 3));
        // Giữ lại cùng khoá thì so với các dòng MỚI.
        let lines = [of(&pan, 1), of(&lid, 3)];
        let request = || HoldRequest::new(named("orders:1"), root(&app), &lines);
        let tenant = app.default_tenant();
        assert!(matches!(
            orders(&app).hold(&tenant, Actor::system(), request()).await,
            Ok(Held::Held(_))
        ));
        // Phần đã đi được tính: không giữ ít hơn số đã đi, đổi thêm thì chỉ giữ phần thêm.
        part(&app, "p1", &[of(&lid, 2)]).await.unwrap();
        assert_eq!(
            change(&app, &[of(&pan, 1), of(&lid, 1)]).await.map(drop),
            err("inventory.part_already_left")
        );
        assert!(matches!(change(&app, &[of(&lid, 5)]).await, Ok(Held::Held(_))));
        assert_eq!(held().await, (0, 3));
        // Bớt đúng bằng số đã đi: không còn gì đang giữ, đơn coi như giao xong.
        let Ok(Held::Held(done)) = change(&app, &[of(&lid, 2)]).await else {
            panic!("phải được")
        };
        assert_eq!((done.status, done.is_incomplete()), (HoldStatus::Committed, false));
        assert_eq!(held().await, (0, 0));
        assert_eq!(change(&app, &[of(&lid, 3)]).await.map(drop), err("inventory.hold_closed"));
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quay_lam_nhu_module() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 10)).await;
        let line = |quantity: i64| json!([{"variant_id": pan, "quantity": quantity}]);
        let made = json!({"key": "q1", "org_id": root(&app).as_uuid(), "lines": line(3)});
        let own = format!("/holds/{}", id(&ok(&app, "kim", "POST", "/holds", Some(made)).await));
        ok(&app, "kim", "PUT", &format!("{own}/lines"), Some(json!({"lines": line(5)}))).await;
        let answer = refused(
            &app,
            "kim",
            "PUT",
            &format!("{own}/lines"),
            Some(json!({"lines": line(11)})),
            (409, "inventory.not_enough_stock"),
        )
        .await;
        assert_eq!(answer["errors"][0]["detail"], "chỉ còn bán được 5");
        let body = json!({"key": "p", "lines": line(2)});
        let gone = ok(&app, "kim", "POST", &format!("{own}/commit-part"), Some(body)).await;
        let held = gone["lines"].as_array().unwrap().iter().filter(|line| line["status"] == "held");
        let held: i64 = held.map(|line| line["quantity"].as_i64().unwrap()).sum();
        assert_eq!((&gone["status"], held), (&json!("held"), 3));
        assert_eq!(numbers(&app, &house, &pan).await, (8, 3, 5));
        // Lần giữ của một đơn trong hệ thống: đổi ở đơn, không đổi ở đây.
        let theirs = hold(&app, "orders:1", &[of(&pan, 1)]).await.id;
        for (method, uri, body) in [
            ("PUT", "lines", json!({"lines": line(1)})),
            ("POST", "commit-part", json!({"key": "p", "lines": line(1)})),
        ] {
            refused(
                &app,
                "kim",
                method,
                &format!("/holds/{theirs}/{uri}"),
                Some(body),
                (409, "inventory.hold_owned"),
            )
            .await;
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Đặt trước 2, đổi thành 5, hàng về đúng 5: phải giao được.
#[tokio::test]
async fn doi_them_dat_truoc_roi_giao() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({"allow_backorder": true})).await;
        let pan = goods(&app, "CHAO").await;
        hold(&app, "orders:1", &[of(&pan, 2)]).await;
        let lines = [of(&pan, 5)];
        assert!(matches!(change(&app, &lines).await, Ok(Held::Held(_))));
        let tenant = app.default_tenant();
        post(&app, receipt(&house, &pan, 5)).await;
        let gone = orders(&app).commit(&tenant, Actor::system(), named("orders:1")).await;
        audit(&app).await;
        assert!(gone.is_ok(), "{:?}", gone.map_err(|error| error.to_string()));
    })
    .await
    .unwrap();
}

/// Giữ 5 ở lô A; cửa hàng đặt số ngày hạn tối thiểu (lô A thôi bán cho đơn mới); một cái của A vỡ; lô B có thêm 1: đơn cũ phải giao được 4 + 1.
#[tokio::test]
async fn lo_ngan_han_vo_mot_cai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(Timestamp::parse_rfc3339("2027-06-01T03:00:00Z").unwrap());
        let house = warehouse(&app, "K1", json!({})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_receipt(&house, &milk, 5, "A", "2027-06-20")).await;
        hold(&app, "orders:1", &[of(&milk, 5)]).await;
        let own = format!("/warehouses/{house}/stock/{milk}/settings");
        ok(&app, "ada", "PUT", &own, Some(json!({"min_days_left": 30}))).await;
        let mut lost = adjustment(&house, &milk, -1);
        lost["lines"][0]["lot"] = json!({"code": "A"});
        (lost["take_held"], lost["reason"]) = (json!(true), json!("damage"));
        post(&app, lost).await;
        post(&app, lot_receipt(&house, &milk, 1, "B", "2027-12-01")).await;
        let tenant = app.default_tenant();
        let gone = orders(&app).commit(&tenant, Actor::system(), named("orders:1")).await;
        assert!(gone.is_ok(), "{:?}", gone.map_err(|error| error.to_string()));
    })
    .await
    .unwrap();
}

/// Giữ 3 ở lô A và 3 ở lô B; cả lô A vỡ. Giao trước 3 cái: 3 cái lô B đang nằm đó, giữ cho chính đơn này.
#[tokio::test]
async fn giao_phan_khi_lo_dau_da_mat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_receipt(&house, &milk, 3, "A", "2098-01-01")).await;
        post(&app, lot_receipt(&house, &milk, 3, "B", "2099-01-01")).await;
        hold(&app, "orders:1", &[of(&milk, 6)]).await;
        let mut broken = receipt(&house, &milk, 3);
        broken["lines"][0]["lot"] = json!({"code": "A"});
        (broken["kind"], broken["reason"], broken["take_held"]) =
            (json!("issue"), json!("damage"), json!(true));
        post(&app, broken).await;
        let gone = part(&app, "p1", &[of(&milk, 3)]).await.map(drop);
        audit(&app).await;
        assert_eq!(gone, Ok(()));
    })
    .await
    .unwrap();
}

/// Bớt hàng thì không cần tìm kho: kho đang giữ có thể đã tắt.
#[tokio::test]
async fn bot_khi_kho_da_tat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 9)).await;
        hold(&app, "orders:1", &[of(&pan, 5)]).await;
        let off = json!({"code": "K1", "name": "x", "active": false, "priority": 1, "serves": "everyone", "allow_backorder": false});
        ok(&app, "ada", "PUT", &format!("/warehouses/{house}"), Some(off)).await;
        for (left, one_house, told) in [(4, true, false), (3, false, true), (2, true, true)] {
            let lines = [of(&pan, left)];
            let mut request = HoldRequest::new(named("orders:1"), root(&app), &lines);
            request.split = !one_house;
            request.warehouse_id = told.then(|| uuid(&house));
            let answer = orders(&app).change(&app.default_tenant(), Actor::system(), request).await;
            assert!(matches!(answer, Ok(Held::Held(_))), "{left}: {answer:?}");
            assert_eq!(numbers(&app, &house, &pan).await.1, left);
        }
        // Thêm hàng thì vẫn phải có kho dùng được.
        let Ok(Held::Short(_)) = change(&app, &[of(&pan, 3)]).await else { panic!("phải thiếu") };
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// "Mọi thứ từ một kho" tính cả phần đang giữ, không chỉ phần thêm.
#[tokio::test]
async fn doi_van_tu_mot_kho() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let far = warehouse(&app, "K2", json!({"priority": 2})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        post(&app, receipt(&far, &pan, 5)).await;
        post(&app, receipt(&far, &lid, 5)).await;
        hold(&app, "orders:1", &[of(&pan, 1)]).await;
        // Kho mở sau, được ưu tiên hơn, cũng có vung.
        let near = warehouse(&app, "K1", json!({"priority": 1})).await;
        post(&app, receipt(&near, &lid, 50)).await;
        let whole = async |lines: &[Quantity]| {
            let mut request = HoldRequest::new(named("orders:1"), root(&app), lines);
            request.split = false;
            orders(&app).change(&app.default_tenant(), Actor::system(), request).await.unwrap()
        };
        assert!(matches!(whole(&[of(&pan, 1), of(&lid, 2)]).await, Held::Held(_)));
        assert_eq!((numbers(&app, &far, &lid).await.1, numbers(&app, &near, &lid).await.1), (2, 0));
        // Kho đang giữ không đủ: nói thiếu, không lặng lẽ chia hai kho.
        let Held::Short(short) = whole(&[of(&pan, 1), of(&lid, 9)]).await else {
            panic!("phải thiếu")
        };
        assert_eq!((short.len(), short[0].available), (1, 3));
        assert_eq!(numbers(&app, &near, &lid).await.1, 0);
        // Cho chia thì kho kia giúp được.
        assert!(matches!(change(&app, &[of(&pan, 1), of(&lid, 9)]).await, Ok(Held::Held(_))));
        // Đang nằm ở hai kho rồi: thêm nữa mà đòi một kho thì không được, bớt thì được.
        let Held::Short(_) = whole(&[of(&pan, 2), of(&lid, 9)]).await else {
            panic!("phải thiếu")
        };
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Gọi lại đúng lệnh đổi vừa xong thì ra câu trả lời cũ, dù lệnh đó đã khép lần giữ hay hàng vừa bị xoá khỏi `catalog`.
#[tokio::test]
async fn doi_roi_goi_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 9)).await;
        hold(&app, "orders:1", &[of(&pan, 5)]).await;
        part(&app, "p1", &[of(&pan, 2)]).await.unwrap();
        for _ in 0..2 {
            let Ok(Held::Held(done)) = change(&app, &[of(&pan, 2)]).await else {
                panic!("phải được")
            };
            assert_eq!((done.status, done.is_incomplete()), (HoldStatus::Committed, false));
        }
        assert_eq!(change(&app, &[of(&pan, 3)]).await.map(drop), err("inventory.hold_closed"));
        // Đã nhả thì không phải "vẫn giữ như đã đổi".
        hold(&app, "orders:2", &[of(&pan, 3)]).await;
        orders(&app)
            .release(&app.default_tenant(), Actor::system(), named("orders:2"))
            .await
            .unwrap();
        let lines = [of(&pan, 3)];
        let request = HoldRequest::new(named("orders:2"), root(&app), &lines);
        let again = orders(&app).change(&app.default_tenant(), Actor::system(), request).await;
        assert_eq!(again.unwrap_err().code(), "inventory.hold_closed");
        assert_eq!(numbers(&app, &house, &pan).await, (7, 0, 7));
        audit(&app).await;
    })
    .await
    .unwrap();
}
