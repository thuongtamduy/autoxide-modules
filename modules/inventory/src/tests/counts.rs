//! Kiểm kê: chênh lệch so với số sổ lúc đếm, hàng bán ra trong lúc đếm không bị tính là mất, hàng của đơn không mất lặng lẽ.

use super::*;

async fn start(app: &TestApp, house: &str) -> String {
    let count = ok(
        app,
        "ada",
        "POST",
        "/counts",
        Some(json!({"warehouse_id": house, "reference": "KK-1"})),
    )
    .await;
    format!("/counts/{}", id(&count))
}

fn counted(lines: &[(&str, i64)]) -> Option<Value> {
    let lines: Vec<Value> = lines
        .iter()
        .map(|(variant, counted)| json!({"variant_id": variant, "counted": counted}))
        .collect();
    Some(json!({"lines": lines}))
}

#[tokio::test]
async fn chenh_lech_tinh_theo_luc_dem() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let (pan, lid, pot) =
            (goods(&app, "CHAO").await, goods(&app, "VUNG").await, goods(&app, "NOI").await);
        post(&app, receipt(&house, &pan, 10)).await;
        post(&app, receipt(&house, &lid, 4)).await;
        let own = start(&app, &house).await;
        refused(
            &app,
            "ada",
            "POST",
            &format!("{own}/post"),
            Some(json!({})),
            (409, "inventory.count_empty"),
        )
        .await;
        refused(
            &app,
            "kim",
            "PUT",
            &format!("{own}/lines"),
            counted(&[(&pan, 9)]),
            (403, "permission_denied"),
        )
        .await;
        ok(&app, "ada", "PUT", &format!("{own}/lines"), counted(&[(&pan, 3), (&lid, 4)])).await;
        // Đếm lại thì thay; thấy cả thứ chưa có trong sổ.
        let row =
            ok(&app, "ada", "PUT", &format!("{own}/lines"), counted(&[(&pan, 9), (&pot, 2)])).await;
        // Bán 3 cái và nhập 5 cái giữa lúc đếm và lúc chốt.
        hold(&app, "orders:1", &[of(&pan, 3)]).await;
        orders(&app)
            .commit(&app.default_tenant(), Actor::system(), named("orders:1"))
            .await
            .unwrap();
        post(&app, receipt(&house, &pan, 5)).await;
        let (_, page) =
            call(&app, "ada", "GET", &format!("/inventory{own}/lines?order=asc"), "*", None).await;
        let lines = page["data"].as_array().unwrap().iter();
        let lines: Vec<(&str, i64)> = lines
            .map(|line| {
                (line["goods"]["sku"].as_str().unwrap(), line["difference"].as_i64().unwrap())
            })
            .collect();
        assert_eq!(lines, [("CHAO", -1), ("VUNG", 0), ("NOI", 2)]);
        let version = row["version"].as_str().unwrap();
        let (status, posted) =
            call(&app, "ada", "POST", &format!("/inventory{own}/post"), version, Some(json!({})))
                .await;
        assert!(status.is_success(), "{posted}");
        assert_eq!(posted["data"]["status"], "posted");
        assert_eq!(numbers(&app, &house, &pan).await, (11, 0, 11));
        assert_eq!(numbers(&app, &house, &pot).await, (2, 0, 2));
        let (_, page) =
            call(&app, "ada", "GET", "/inventory/ledger?kind=count&count=true", "*", None).await;
        // Dòng khớp thì không sinh dòng sổ.
        assert_eq!(
            (&page["pagination"]["total"], &page["data"][0]["reference"]),
            (&json!(2), &json!("KK-1"))
        );
        for (method, uri, body) in [
            ("POST", format!("{own}/post"), Some(json!({}))),
            ("PUT", format!("{own}/lines"), counted(&[(&pan, 1)])),
            ("POST", format!("{own}/cancel"), None),
        ] {
            refused(&app, "ada", method, &uri, body, (409, "inventory.count_closed")).await;
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hang_cua_don_va_lo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let (pan, milk) = (goods(&app, "CHAO").await, milk(&app, "SUA").await);
        post(&app, receipt(&house, &pan, 5)).await;
        hold(&app, "orders:1", &[of(&pan, 4)]).await;
        let own = start(&app, &house).await;
        ok(&app, "ada", "PUT", &format!("{own}/lines"), counted(&[(&pan, 2)])).await;
        refused(
            &app,
            "ada",
            "POST",
            &format!("{own}/post"),
            Some(json!({})),
            (409, "inventory.held_for_orders"),
        )
        .await;
        assert_eq!(numbers(&app, &house, &pan).await, (5, 4, 1));
        ok(&app, "ada", "POST", &format!("{own}/post"), Some(json!({"take_held": true}))).await;
        assert_eq!(numbers(&app, &house, &pan).await, (2, 4, -2));

        let own = start(&app, &house).await;
        let answer = refused(
            &app,
            "ada",
            "PUT",
            &format!("{own}/lines"),
            counted(&[(&milk, 1)]),
            (422, "validation_failed"),
        )
        .await;
        assert_eq!(problems(&answer), ["lines.0.lot:required"]);
        let line =
            |lot: Value| Some(json!({"lines": [{"variant_id": milk, "counted": 3, "lot": lot}]}));
        ok(&app, "ada", "PUT", &format!("{own}/lines"), line(json!({"code": "L1"}))).await;
        // Lô mới phải có hạn: biết lúc chốt, không ghi gì.
        let answer = refused(
            &app,
            "ada",
            "POST",
            &format!("{own}/post"),
            Some(json!({})),
            (422, "validation_failed"),
        )
        .await;
        assert_eq!(problems(&answer), ["lines.0.lot.expires_on:required"]);
        ok(
            &app,
            "ada",
            "PUT",
            &format!("{own}/lines"),
            line(json!({"code": "l1", "expires_on": "2099-01-01"})),
        )
        .await;
        ok(&app, "ada", "POST", &format!("{own}/post"), Some(json!({}))).await;
        assert_eq!(numbers(&app, &house, &milk).await, (3, 0, 3));

        // Huỷ thì không đổi gì.
        let own = start(&app, &house).await;
        ok(&app, "ada", "PUT", &format!("{own}/lines"), counted(&[(&pan, 100)])).await;
        ok(&app, "ada", "POST", &format!("{own}/cancel"), None).await;
        assert_eq!(numbers(&app, &house, &pan).await, (2, 4, -2));
        // Một dòng nêu hai lần, số âm.
        let own = start(&app, &house).await;
        let answer = refused(
            &app,
            "ada",
            "PUT",
            &format!("{own}/lines"),
            counted(&[(&pan, 1), (&pan, -1)]),
            (422, "validation_failed"),
        )
        .await;
        assert_eq!(problems(&answer), ["lines.1.counted:range", "lines.1:repeated"]);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Cùng một chỗ lệch không bị trừ hai lần: lô đã được sửa số sau lúc đếm thì phải đếm lại.
#[tokio::test]
async fn khong_sua_hai_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 10)).await;
        let (one, two) = (start(&app, &house).await, start(&app, &house).await);
        for own in [&one, &two] {
            ok(&app, "ada", "PUT", &format!("{own}/lines"), counted(&[(&pan, 7)])).await;
        }
        let done = || Some(json!({}));
        ok(&app, "ada", "POST", &format!("{one}/post"), done()).await;
        let stale = (409, "inventory.corrected_since_counted");
        refused(&app, "ada", "POST", &format!("{two}/post"), done(), stale).await;
        // Đếm lại thì chốt được; điều chỉnh tay chen vào cũng tính là đã sửa, nhập và bán thì không.
        ok(&app, "ada", "PUT", &format!("{two}/lines"), counted(&[(&pan, 6)])).await;
        post(&app, adjustment(&house, &pan, -1)).await;
        refused(&app, "ada", "POST", &format!("{two}/post"), done(), stale).await;
        ok(&app, "ada", "PUT", &format!("{two}/lines"), counted(&[(&pan, 5)])).await;
        post(&app, receipt(&house, &pan, 4)).await;
        ok(&app, "ada", "POST", &format!("{two}/post"), done()).await;
        assert_eq!(numbers(&app, &house, &pan).await, (9, 0, 9));

        // Phiếu xuất ghi "mất" cũng là sửa số; dòng đếm khớp cũng không được chốt khi sổ đã bị sửa.
        for counted_now in [6, 9] {
            let own = start(&app, &house).await;
            ok(&app, "ada", "PUT", &format!("{own}/lines"), counted(&[(&pan, counted_now)])).await;
            for (kind, reason) in [("issue", "loss"), ("receipt", "found")] {
                let mut body = receipt(&house, &pan, 3);
                (body["kind"], body["reason"]) = (json!(kind), json!(reason));
                post(&app, body).await;
                refused(&app, "ada", "POST", &format!("{own}/post"), done(), stale).await;
            }
            assert_eq!(numbers(&app, &house, &pan).await, (9, 0, 9));
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Đặt trước không mở đường cho hàng không lô, không hạn; hàng nằm nhầm lô sửa được dù phần lớn đang giữ; chỉ cần quyền điều chỉnh.
#[tokio::test]
async fn lo_rong_va_nham_lo() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("dem", 0xde, &["inventory.adjust"]).build().await.unwrap();
        let house = warehouse(&app, "K1", json!({"allow_backorder": true})).await;
        let milk = milk(&app, "SUA").await;
        hold(&app, "orders:early", &[of(&milk, 2)]).await;
        let own = start(&app, &house).await;
        let lines = format!("{own}/lines");
        let answer = refused(&app, "ada", "PUT", &lines, counted(&[(&milk, 7)]), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["lines.0.lot:required"]);
        orders(&app).release(&app.default_tenant(), Actor::system(), named("orders:early")).await.unwrap();

        post(&app, lot_receipt(&house, &milk, 10, "L1", "2099-01-01")).await;
        hold(&app, "orders:1", &[of(&milk, 8)]).await;
        let line = |lot: &str, day: &str| json!({"variant_id": milk, "counted": 5, "lot": {"code": lot, "expires_on": day}});
        let body = json!({"lines": [line("L1", "2099-01-01"), line("L2", "2099-02-01")]});
        ok(&app, "dem", "PUT", &lines, Some(body)).await;
        ok(&app, "dem", "POST", &format!("{own}/post"), Some(json!({}))).await;
        assert_eq!(numbers(&app, &house, &milk).await, (10, 8, 2));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Đếm mù ở một khu: người đếm thấy phải đếm gì, không thấy số sổ; người chốt thấy và ghi lý do từng dòng.
#[tokio::test]
async fn dem_mu_theo_khu() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("dem", 0xd, &["inventory.count"]).build().await.unwrap();
        let house = warehouse(&app, "K1", json!({})).await;
        let (pan, lid, pot) =
            (goods(&app, "CHAO").await, goods(&app, "VUNG").await, goods(&app, "NOI").await);
        for (variant, place) in [(&pan, "a-03-1"), (&lid, "A-03-2"), (&pot, "B-01")] {
            post(&app, receipt(&house, variant, 7319)).await;
            let uri = format!("/warehouses/{house}/stock/{variant}/settings");
            ok(&app, "ada", "PUT", &uri, Some(json!({"location": place}))).await;
        }
        let body = json!({"warehouse_id": house, "location": "a-03", "blind": true});
        let made = ok(&app, "dem", "POST", "/counts", Some(body)).await;
        assert_eq!((&made["location"], &made["blind"]), (&json!("A-03"), &json!(true)));
        let own = format!("/counts/{}", id(&made));
        let sheet = listed(&app, "dem", &format!("{own}/sheet")).await;
        let mut places: Vec<_> = sheet.iter().map(|row| row["location"].as_str().unwrap()).collect();
        places.sort_unstable();
        assert_eq!(places, ["A-03-1", "A-03-2"]);
        ok(&app, "dem", "PUT", &format!("{own}/lines"), counted(&[(&pan, 7000), (&lid, 7319)])).await;
        let all = async |who: &str| {
            let mut all = String::new();
            for uri in ["", "/sheet", "/lines"] {
                all += &call(&app, who, "GET", &format!("/inventory{own}{uri}"), "*", None).await.1.to_string();
            }
            all
        };
        // Người gọi thấy chênh lệch nào ở các dòng. So trường, không tìm chuỗi con: ID ngẫu nhiên cũng có thể chứa con số đó.
        let gaps = async |who: &str| {
            let lines = listed(&app, who, &format!("{own}/lines")).await;
            let mut gaps: Vec<_> = lines.iter().map(|line| line["difference"].as_i64()).collect();
            gaps.sort_unstable();
            gaps
        };
        let seen = all("dem").await;
        assert_eq!(gaps("dem").await, [None, None]);
        assert!(seen.contains("\"expected\":null") && seen.contains("\"on_hand\":null"), "{seen}");
        assert!(!seen.contains("\"expected\":7319") && !seen.contains("\"on_hand\":7319"), "{seen}");
        assert!(all("bob").await.contains("\"expected\":null"));
        assert_eq!(gaps("ada").await, [Some(-319), Some(0)]);
        assert_eq!(listed(&app, "dem", &format!("{own}/sheet")).await.iter().filter(|row| row["counted"] == true).count(), 2);
        // Người đếm không chốt, không huỷ được, và không thấy gì khác của kho.
        for uri in ["post", "cancel"] {
            let body = (uri == "post").then(|| json!({}));
            refused(&app, "dem", "POST", &format!("{own}/{uri}"), body, (403, "permission_denied")).await;
        }
        refused(&app, "dem", "GET", "/stock", None, (403, "permission_denied")).await;
        assert_eq!(listed(&app, "dem", "/counts").await.len(), 1);

        let lines = listed(&app, "ada", &format!("{own}/lines")).await;
        let line = lines.iter().find(|line| line["variant_id"] == pan).unwrap();
        let bad = json!({"reasons": [{"line_id": Uuid::now_v7(), "reason": "loss"}, {"line_id": line["id"], "reason": "xxx"}]});
        let answer = refused(&app, "ada", "POST", &format!("{own}/post"), Some(bad), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["reasons.0.line_id:not_found", "reasons.1.reason:choice"]);
        let why = json!({"reasons": [{"line_id": line["id"], "reason": "loss"}]});
        ok(&app, "ada", "POST", &format!("{own}/post"), Some(why)).await;
        let entries = listed(&app, "ada", &format!("/ledger?source_id={}", id(&made))).await;
        assert_eq!((entries.len(), &entries[0]["reason"], &entries[0]["on_hand_change"]), (1, &json!("loss"), &json!(-319)));
        // Chốt rồi thì người đếm xem được kết quả.
        assert_eq!(gaps("dem").await, [Some(-319), Some(0)]);
        audit(&app).await;
    })
    .await
    .unwrap();
}
