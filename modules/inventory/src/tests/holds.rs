//! Giữ hàng cho đơn: gọi lại không giữ hai lần, chọn kho và lô, đặt trước, trừ, hoàn, hết hạn, ai được đụng vào.

use autoxide_kernel::time::{Duration, Timestamp};

use super::*;
use crate::api::{HoldStatus, ReturnRequest, Shortage};

fn system() -> Actor {
    Actor::system()
}

async fn try_hold(app: &TestApp, request: HoldRequest<'_>) -> Result<Hold, Vec<Shortage>> {
    match orders(app).hold(&app.default_tenant(), system(), request).await.unwrap() {
        Held::Held(hold) => Ok(hold),
        Held::Short(short) => Err(short),
    }
}

fn places(hold: &Hold) -> Vec<(Uuid, i64)> {
    let mut places: Vec<(Uuid, i64)> =
        hold.lines.iter().map(|line| (line.warehouse_id, line.quantity)).collect();
    places.sort();
    places
}

#[tokio::test]
async fn goi_lai_cung_khoa_khong_giu_hai_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 10)).await;
        let first = hold(&app, "orders:1", &[of(&pan, 2), of(&pan, 1)]).await;
        assert_eq!(
            (first.status, first.lines.len(), first.lines[0].quantity),
            (HoldStatus::Held, 1, 3)
        );
        // Cùng thứ, viết khác cách.
        let again = hold(&app, "orders:1", &[of(&pan, 3)]).await;
        assert_eq!(again, first);
        assert_eq!(numbers(&app, &house, &pan).await, (10, 3, 7));
        let other = [of(&pan, 4)];
        let request = HoldRequest::new(named("orders:1"), root(&app), &other);
        let error = orders(&app).hold(&tenant, system(), request).await.unwrap_err();
        assert_eq!(error.code(), "inventory.hold_key_reused");

        let gone = orders(&app).commit(&tenant, system(), named("orders:1")).await.unwrap();
        assert_eq!(gone.status, HoldStatus::Committed);
        assert_eq!(orders(&app).commit(&tenant, system(), named("orders:1")).await.unwrap(), gone);
        assert_eq!(numbers(&app, &house, &pan).await, (7, 0, 7));
        // Lệnh giữ tới muộn sau khi đã trừ: nói lại chuyện đã xong, không giữ thêm.
        assert_eq!(hold(&app, "orders:1", &[of(&pan, 3)]).await.status, HoldStatus::Committed);
        let error = orders(&app).release(&tenant, system(), named("orders:1")).await.unwrap_err();
        assert_eq!(error.code(), "inventory.hold_committed");

        hold(&app, "orders:2", &[of(&pan, 5)]).await;
        for _ in 0..2 {
            let let_go = orders(&app).release(&tenant, system(), named("orders:2")).await.unwrap();
            assert_eq!(let_go.status, HoldStatus::Released);
        }
        let error = orders(&app).commit(&tenant, system(), named("orders:2")).await.unwrap_err();
        assert_eq!(error.code(), "inventory.hold_closed");
        // Giữ lại bằng khoá đã nhả: lỗi, không phải "đã giữ".
        let lines = [of(&pan, 5)];
        let request = HoldRequest::new(named("orders:2"), root(&app), &lines);
        let error = orders(&app).hold(&tenant, system(), request).await.unwrap_err();
        assert_eq!(error.code(), "inventory.hold_closed");
        assert_eq!(numbers(&app, &house, &pan).await, (7, 0, 7));
        let error = orders(&app).commit(&tenant, system(), named("orders:3")).await.unwrap_err();
        assert_eq!(error.code(), "inventory.hold_not_found");
        assert_eq!(orders(&app).find_hold(&tenant, named("orders:3")).await.unwrap(), None);
        for key in ["orders:", "orders:a b", &format!("orders:{}", "x".repeat(94))] {
            let lines = [of(&pan, 1)];
            let request = HoldRequest::new(named(key), root(&app), &lines);
            let error = orders(&app).hold(&tenant, system(), request).await.unwrap_err();
            assert_eq!(error.code(), "validation_failed", "{key}");
        }
        // nhập, giữ, trừ, giữ, nhả.
        assert_eq!(audit(&app).await, 5);
    })
    .await
    .unwrap();
}

/// Một kho đủ cả đơn thì lấy ở đó, dù kho ưu tiên có một phần; không kho nào đủ thì chia; cấm chia thì thiếu.
#[tokio::test]
async fn chon_kho() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let near = warehouse(&app, "GAN", json!({"priority": 1})).await;
        let far = warehouse(&app, "XA", json!({"priority": 2})).await;
        let off = warehouse(&app, "TAT", json!({"priority": 0})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        for (house, variant, quantity) in [(&near, &pan, 5), (&far, &pan, 5), (&far, &lid, 2), (&off, &pan, 9)] {
            post(&app, receipt(house, variant, quantity)).await;
        }
        let body = json!({"code": "TAT", "name": "Tắt", "active": false, "priority": 0, "serves": "units_below", "allow_backorder": false});
        ok(&app, "ada", "PUT", &format!("/warehouses/{off}"), Some(body)).await;
        let (near_id, far_id) = (uuid(&near), uuid(&far));

        assert_eq!(places(&hold(&app, "orders:1", &[of(&pan, 1)]).await), [(near_id, 1)]);
        assert_eq!(places(&hold(&app, "orders:2", &[of(&pan, 1), of(&lid, 1)]).await), [(far_id, 1), (far_id, 1)]);
        // Còn 4 ở gần, 4 ở xa.
        let lines = [of(&pan, 6)];
        let whole = HoldRequest::new(named("orders:3"), root(&app), &lines).in_one_piece();
        let short = try_hold(&app, whole).await.unwrap_err();
        assert_eq!((short[0].requested, short[0].available), (6, 4));
        let split = hold(&app, "orders:3", &lines).await;
        let mut expected = [(near_id, 4), (far_id, 2)];
        expected.sort();
        assert_eq!(places(&split), expected);
        // Chỉ một kho; kho đang tắt thì như không có.
        let lines = [of(&pan, 2)];
        let only = HoldRequest::new(named("orders:4"), root(&app), &lines);
        assert_eq!(places(&try_hold(&app, only.from_warehouse(far_id)).await.unwrap()), [(far_id, 2)]);
        let closed = HoldRequest::new(named("orders:5"), root(&app), &lines).from_warehouse(uuid(&off));
        let error = orders(&app).hold(&app.default_tenant(), system(), closed).await.unwrap_err();
        assert_eq!(error.code(), "inventory.warehouse_not_found");
        // Hết: không giữ gì, kể cả thứ còn.
        let lines = [of(&pan, 1), of(&lid, 1)];
        let short = try_hold(&app, HoldRequest::new(named("orders:6"), root(&app), &lines)).await.unwrap_err();
        assert_eq!((short.len(), short[0].variant_id), (1, uuid(&pan)));
        assert_eq!(numbers(&app, &far, &lid).await, (2, 1, 1));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Combo giữ từng món, dịch vụ thì bỏ qua.
#[tokio::test]
async fn combo_va_dich_vu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        post(&app, receipt(&house, &pan, 10)).await;
        post(&app, receipt(&house, &lid, 3)).await;
        let make = async |kind: &str| {
            let body = json!({"kind": kind, "translations": [{"locale": "vi", "name": kind}], "variants": [{"sku": kind}]});
            let (_, made) = call(&app, "ada", "POST", "/catalog/products", "*", Some(body)).await;
            (id(&made["data"]), id(&made["data"]["variants"][0]))
        };
        let (product, set) = make("bundle").await;
        let (_, care) = make("service").await;
        let lines = [of(&set, 1)];
        let request = HoldRequest::new(named("orders:0"), root(&app), &lines);
        let error = orders(&app).hold(&app.default_tenant(), system(), request).await.unwrap_err();
        assert_eq!(error.code(), "inventory.bundle_empty");
        let uri = format!("/catalog/products/{product}/variants/{set}/components");
        let inside = json!({"components": [{"variant_id": pan, "quantity": 2}, {"variant_id": lid, "quantity": 1}]});
        let (status, answer) = call(&app, "ada", "PUT", &uri, "*", Some(inside)).await;
        assert!(status.is_success(), "{answer}");

        hold(&app, "orders:1", &[of(&set, 2), of(&pan, 1), of(&care, 1)]).await;
        assert_eq!(numbers(&app, &house, &pan).await, (10, 5, 5));
        assert_eq!(numbers(&app, &house, &lid).await, (3, 2, 1));
        let service = hold(&app, "orders:2", &[of(&care, 7)]).await;
        assert_eq!(service.lines, []);
        orders(&app).commit(&app.default_tenant(), system(), named("orders:2")).await.unwrap();
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Đặt trước: bán được âm, có sẵn thì không; hàng về mới trừ được, đúng lô vừa về.
#[tokio::test]
async fn dat_truoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let house = warehouse(&app, "K1", json!({"allow_backorder": true})).await;
        let milk = milk(&app, "SUA").await;
        // Chưa từng nhập cũng đặt trước được.
        let early = hold(&app, "orders:1", &[of(&milk, 4)]).await;
        assert_eq!((early.lines[0].lot.clone(), early.lines[0].quantity), (None, 4));
        assert_eq!(numbers(&app, &house, &milk).await, (0, 4, -4));
        let error = orders(&app).commit(&tenant, system(), named("orders:1")).await.unwrap_err();
        assert_eq!(error.code(), "inventory.goods_not_here");
        post(&app, lot_receipt(&house, &milk, 6, "MOI", "2099-01-01")).await;
        assert_eq!(numbers(&app, &house, &milk).await, (6, 4, 2));
        // Hàng về thuộc về đơn đặt trước: người khác chỉ giữ thêm được 2 từ hàng có thật, phần còn lại lại là đặt trước.
        hold(&app, "orders:2", &[of(&milk, 3)]).await;
        assert_eq!(numbers(&app, &house, &milk).await, (6, 7, -1));
        let gone = orders(&app).commit(&tenant, system(), named("orders:1")).await.unwrap();
        assert_eq!((gone.lines[0].lot.as_deref(), gone.lines[0].quantity), (Some("MOI"), 4));
        assert_eq!(numbers(&app, &house, &milk).await, (2, 3, -1));

        // Tắt đặt trước cho riêng biến thể này: không giữ thêm được gì.
        let uri = format!("/warehouses/{house}/stock/{milk}/settings");
        ok(&app, "ada", "PUT", &uri, Some(json!({"allow_backorder": false}))).await;
        let lines = [of(&milk, 1)];
        let short = try_hold(&app, HoldRequest::new(named("orders:3"), root(&app), &lines))
            .await
            .unwrap_err();
        assert_eq!(short[0].available, 0);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Lô hết hạn giữa lúc giữ và lúc giao thì đổi lô; không còn lô nào thì không giao.
#[tokio::test]
async fn lo_het_han_trong_luc_giu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        app.clock().set(Timestamp::parse_rfc3339("2026-06-01T03:00:00Z").unwrap());
        let (house, milk) = (warehouse(&app, "K1", json!({})).await, milk(&app, "SUA").await);
        post(&app, lot_receipt(&house, &milk, 3, "CU", "2026-06-02")).await;
        post(&app, lot_receipt(&house, &milk, 4, "MOI", "2026-12-01")).await;
        let held = hold(&app, "orders:1", &[of(&milk, 3)]).await;
        assert_eq!(held.lines[0].lot.as_deref(), Some("CU"));
        hold(&app, "orders:2", &[of(&milk, 2)]).await;
        // 02/06 giờ Việt Nam vẫn còn hạn; sang 03/06 (17:00 UTC ngày 02) thì hết.
        app.clock().set(Timestamp::parse_rfc3339("2026-06-02T16:59:00Z").unwrap());
        assert_eq!(numbers(&app, &house, &milk).await, (7, 5, 2));
        app.clock().set(Timestamp::parse_rfc3339("2026-06-02T17:00:00Z").unwrap());
        assert_eq!(numbers(&app, &house, &milk).await, (7, 5, -1));
        // Người tới trước lấy được 2 còn tự do của lô mới, thiếu 1: không lấy vào phần của đơn 2.
        let error = orders(&app).commit(&tenant, system(), named("orders:1")).await.unwrap_err();
        assert_eq!(error.code(), "inventory.goods_not_here");
        post(&app, lot_receipt(&house, &milk, 1, "MOI", "2026-12-01")).await;
        let gone = orders(&app).commit(&tenant, system(), named("orders:1")).await.unwrap();
        assert_eq!(
            (gone.lines.len(), gone.lines[0].lot.as_deref(), gone.lines[0].quantity),
            (1, Some("MOI"), 3)
        );
        assert_eq!(numbers(&app, &house, &milk).await, (5, 2, 0));
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hang_hoan_ve_dung_lo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let house = warehouse(&app, "K1", json!({})).await;
        let shop = warehouse(&app, "CH", json!({"priority": 200})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_receipt(&house, &milk, 2, "A", "2098-01-01")).await;
        post(&app, lot_receipt(&house, &milk, 5, "B", "2099-01-01")).await;
        hold(&app, "orders:1", &[of(&milk, 4)]).await;
        let one = [of(&milk, 1)];
        let early = ReturnRequest::new("orders:1:back", named("orders:1"), &one);
        let error = orders(&app).take_back(&tenant, system(), early).await.unwrap_err();
        assert_eq!(error.code(), "inventory.hold_not_committed");
        orders(&app).commit(&tenant, system(), named("orders:1")).await.unwrap();
        let three = [of(&milk, 3)];
        for _ in 0..2 {
            let request = ReturnRequest::new("orders:1:r1", named("orders:1"), &three);
            let hold = orders(&app).take_back(&tenant, system(), request).await.unwrap();
            assert_eq!(hold.lines.iter().map(|line| line.returned).sum::<i64>(), 3);
        }
        assert_eq!(numbers(&app, &house, &milk).await, (6, 0, 6));
        let two = [of(&milk, 2)];
        let much = ReturnRequest::new("orders:1:r2", named("orders:1"), &two);
        let error = orders(&app).take_back(&tenant, system(), much).await.unwrap_err();
        assert_eq!(error.code(), "inventory.returned_too_much");
        // Trả ở cửa hàng khác nơi đã xuất: vào đúng lô, ở kho đó.
        let there =
            ReturnRequest::new("orders:1:r3", named("orders:1"), &one).into_warehouse(uuid(&shop));
        orders(&app).take_back(&tenant, system(), there).await.unwrap();
        assert_eq!(numbers(&app, &shop, &milk).await, (1, 0, 1));
        let (_, page) =
            call(&app, "ada", "GET", &format!("/inventory/lots?warehouse_id={shop}"), "*", None)
                .await;
        assert_eq!(
            (&page["data"][0]["code"], &page["data"][0]["expires_on"]),
            (&json!("B"), &json!("2099-01-01"))
        );
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hết hạn giữ thì hàng tự về, đúng phút đó; gia hạn thì không; trừ kịp trước job thì vẫn được.
#[tokio::test]
async fn het_han_giu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let start = Timestamp::parse_rfc3339("2026-06-01T03:00:30Z").unwrap();
        app.clock().set(start);
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 10)).await;
        let minutes = |minutes: i64| start + Duration::from_mins(minutes);
        for (key, wanted, until) in
            [("orders:1", 1, 15), ("orders:2", 2, 15), ("orders:3", 3, 15), ("orders:4", 4, 45)]
        {
            let lines = [of(&pan, wanted)];
            let request = HoldRequest::new(named(key), root(&app), &lines).until(minutes(until));
            try_hold(&app, request).await.unwrap();
        }
        let past = [of(&pan, 1)];
        let request = HoldRequest::new(named("orders:5"), root(&app), &past).until(start);
        assert_eq!(
            orders(&app).hold(&tenant, system(), request).await.unwrap_err().code(),
            "validation_failed"
        );
        drain(&app).await;
        assert_eq!(numbers(&app, &house, &pan).await, (10, 10, 0));
        // Đơn 2 vừa trả tiền: giữ tới khi giao.
        orders(&app).keep(&tenant, system(), named("orders:2"), None).await.unwrap();
        app.clock().set(minutes(16));
        // Đơn 3 trả tiền muộn vài giây, trước lượt nhả: hàng vẫn đang giữ cho nó.
        orders(&app).commit(&tenant, system(), named("orders:3")).await.unwrap();
        drain(&app).await;
        let status = async |key: &str| {
            orders(&app).find_hold(&tenant, named(key)).await.unwrap().unwrap().status
        };
        assert_eq!(status("orders:1").await, HoldStatus::Expired);
        assert_eq!(
            (status("orders:2").await, status("orders:4").await),
            (HoldStatus::Held, HoldStatus::Held)
        );
        assert_eq!(numbers(&app, &house, &pan).await, (7, 6, 1));
        let error =
            orders(&app).keep(&tenant, system(), named("orders:1"), None).await.unwrap_err();
        assert_eq!(error.code(), "inventory.hold_closed");
        // Lượt kế tiếp tự có.
        app.clock().set(minutes(46));
        drain(&app).await;
        assert_eq!(status("orders:4").await, HoldStatus::Expired);
        assert_eq!(numbers(&app, &house, &pan).await, (7, 2, 5));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// REST: khoá riêng, báo thiếu theo biến thể; lần giữ của `orders` chỉ xem được.
#[tokio::test]
async fn giu_qua_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 3)).await;
        let body = |key: &str, quantity: i64| Some(json!({"key": key, "org_id": root(&app).as_uuid(), "lines": [{"variant_id": pan, "quantity": quantity}]}));
        let made = ok(&app, "kim", "POST", "/holds", body("pos-1", 2)).await;
        assert_eq!((&made["key"], &made["status"]), (&json!("pos-1"), &json!("held")));
        assert_eq!(ok(&app, "kim", "POST", "/holds", body("pos-1", 2)).await["id"], made["id"]);
        let answer = refused(&app, "kim", "POST", "/holds", body("pos-2", 2), (409, "inventory.not_enough_stock")).await;
        assert_eq!(problems(&answer), [format!("{pan}:short")]);
        refused(&app, "bob", "POST", "/holds", body("pos-3", 1), (403, "permission_denied")).await;
        let own = format!("/holds/{}", id(&made));
        ok(&app, "kim", "POST", &format!("{own}/keep"), Some(json!({"until": "2099-01-01T00:00:00Z"}))).await;
        ok(&app, "kim", "POST", &format!("{own}/commit"), None).await;
        let back = json!({"key": "r1", "lines": [{"variant_id": pan, "quantity": 1}], "warehouse_id": house});
        let hold = ok(&app, "kim", "POST", &format!("{own}/returns"), Some(back)).await;
        assert_eq!(hold["lines"][0]["returned"], 1);

        let theirs = super::hold(&app, "orders:9", &[of(&pan, 1)]).await;
        let own = format!("/holds/{}", theirs.id);
        assert_eq!(ok(&app, "bob", "GET", &own, None).await["key"], "9");
        for command in ["release", "commit"] {
            refused(&app, "ada", "POST", &format!("{own}/{command}"), None, (409, "inventory.hold_owned")).await;
        }
        let (_, page) = call(&app, "bob", "GET", "/inventory/holds?status=held&count=true", "*", None).await;
        assert_eq!((page["data"].as_array().unwrap().len(), &page["pagination"]["total"]), (1, &json!(1)));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Đơn đặt trước xác nhận TRƯỚC đơn đã giữ hàng thật: không lấy được hàng của đơn kia, dù hàng không theo lô.
#[tokio::test]
async fn dat_truoc_khong_lay_hang_da_giu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let house = warehouse(&app, "K1", json!({"allow_backorder": true})).await;
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&house, &pan, 5)).await;
        hold(&app, "orders:first", &[of(&pan, 4)]).await;
        // Một phần có thật, một phần đặt trước.
        let late = hold(&app, "orders:late", &[of(&pan, 6)]).await;
        assert_eq!(late.lines.iter().map(|line| line.quantity).sum::<i64>(), 6);
        assert_eq!(numbers(&app, &house, &pan).await, (5, 10, -5));
        let error = orders(&app).commit(&tenant, system(), named("orders:late")).await.unwrap_err();
        assert_eq!(error.code(), "inventory.goods_not_here");
        orders(&app).commit(&tenant, system(), named("orders:first")).await.unwrap();
        post(&app, receipt(&house, &pan, 5)).await;
        orders(&app).commit(&tenant, system(), named("orders:late")).await.unwrap();
        assert_eq!(numbers(&app, &house, &pan).await, (0, 0, 0));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Khoá hoàn đã dùng cho hàng khác của cùng lần giữ: báo lỗi, không im lặng bỏ mất hàng hoàn. Gọi lại đúng lệnh cũ thì không cộng thêm.
#[tokio::test]
async fn khoa_hoan_dung_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let house = warehouse(&app, "K1", json!({})).await;
        warehouse(&app, "K2", json!({})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        post(&app, receipt(&house, &pan, 9)).await;
        for key in ["orders:1", "orders:2"] {
            hold(&app, key, &[of(&pan, 3)]).await;
            orders(&app).commit(&tenant, system(), named(key)).await.unwrap();
        }
        let back = async |hold: &str, quantity: i64| {
            let lines = [of(&pan, quantity)];
            let request = ReturnRequest::new("returns:1", named(hold), &lines);
            let answer = orders(&app).take_back(&tenant, system(), request).await;
            answer.map(drop).map_err(|error| error.code().to_owned())
        };
        assert_eq!(back("orders:1", 1).await, Ok(()));
        assert_eq!(back("orders:1", 1).await, Ok(()));
        let reused = Err("inventory.return_key_reused".to_owned());
        assert_eq!(back("orders:1", 2).await, reused);
        // Lần giữ khác có khoá hoàn riêng.
        assert_eq!(back("orders:2", 1).await, Ok(()));
        assert_eq!(numbers(&app, &house, &pan).await, (5, 0, 5));
        // Hoàn không để lại dòng tồn cho thứ kho chưa từng có.
        refused(
            &app,
            "ada",
            "GET",
            &format!("/warehouses/{house}/stock/{lid}"),
            None,
            (404, "inventory.stock_not_found"),
        )
        .await;
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hàng về thuộc về đơn đặt trước tới sớm nhất; nhả đơn đó thì tới lượt đơn sau.
#[tokio::test]
async fn dat_truoc_theo_thu_tu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let house = warehouse(&app, "K1", json!({"allow_backorder": true})).await;
        let pan = goods(&app, "CHAO").await;
        for (key, quantity) in [("orders:p", 4), ("orders:q", 3), ("orders:r", 1)] {
            hold(&app, key, &[of(&pan, quantity)]).await;
        }
        post(&app, receipt(&house, &pan, 5)).await;
        let commit = async |key: &str| {
            let answer = orders(&app).commit(&tenant, system(), named(key)).await;
            answer.map(drop).map_err(|error| error.code().to_owned())
        };
        let early = Err("inventory.goods_not_here".to_owned());
        assert_eq!(commit("orders:q").await, early);
        assert_eq!(commit("orders:r").await, early);
        orders(&app).release(&tenant, system(), named("orders:p")).await.unwrap();
        // Còn 5 cho q (3) rồi r (1): đủ cả hai, ai trước cũng được.
        assert_eq!(commit("orders:r").await, Ok(()));
        assert_eq!(commit("orders:q").await, Ok(()));
        assert_eq!(numbers(&app, &house, &pan).await, (1, 0, 1));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Đơn đã giữ thật đứng trước đơn đặt trước, cả khi lô của nó hết hạn hay bị mất và cả hai cùng chờ hàng mới về.
#[tokio::test]
async fn giu_that_dung_truoc_dat_truoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        for lost in [false, true] {
            app.clock().set(Timestamp::parse_rfc3339("2026-06-01T03:00:00Z").unwrap());
            let more = json!({"allow_backorder": true, "active": true});
            let house = warehouse(&app, &format!("K-{lost}"), more).await;
            let milk = milk(&app, &format!("SUA-{lost}")).await;
            let (firm, late) = (format!("orders:firm-{lost}"), format!("orders:late-{lost}"));
            let keep = async |key: &str| {
                let lines = [of(&milk, 5)];
                let request = HoldRequest::new(named(key), root(&app), &lines);
                let request = request.from_warehouse(uuid(&house));
                try_hold(&app, request).await.unwrap()
            };
            post(&app, lot_receipt(&house, &milk, 5, "CU", "2026-06-02")).await;
            keep(&firm).await;
            keep(&late).await;
            if lost {
                let mut gone = adjustment(&house, &milk, -5);
                gone["take_held"] = json!(true);
                post(&app, gone).await;
            } else {
                app.clock().set(Timestamp::parse_rfc3339("2026-06-03T03:00:00Z").unwrap());
            }
            post(&app, lot_receipt(&house, &milk, 5, "MOI", "2026-12-01")).await;
            let error = orders(&app).commit(&tenant, system(), named(&late)).await.unwrap_err();
            assert_eq!(error.code(), "inventory.goods_not_here", "{lost}");
            orders(&app).commit(&tenant, system(), named(&firm)).await.unwrap();
            post(&app, lot_receipt(&house, &milk, 5, "NUA", "2026-12-01")).await;
            orders(&app).commit(&tenant, system(), named(&late)).await.unwrap();
            assert_eq!(numbers(&app, &house, &milk).await.1, 0);
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}
