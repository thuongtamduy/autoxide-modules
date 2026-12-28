//! Số sê-ri từng chiếc: ghi khi nhập hay ghi sau, đi theo đơn, theo xe, theo phiếu xuất, về lại; không bao giờ có hai chiếc cùng số trong kho.

use super::*;
use crate::api::{Piece, ReturnRequest};

/// `số trạng_thái` các chiếc ở kho, theo số.
async fn pieces(app: &TestApp, house: &str) -> Vec<String> {
    let rows = listed(app, "ada", &format!("/serials?warehouse_id={house}")).await;
    let mut all: Vec<String> = rows
        .iter()
        .map(|row| format!("{} {}", row["code"].as_str().unwrap(), row["state"].as_str().unwrap()))
        .collect();
    all.sort();
    all
}

#[tokio::test]
async fn ghi_luc_nhap_va_ghi_sau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, phone) = (warehouse(&app, "K1", json!({})).await, goods(&app, "MAY").await);
        post(&app, with_serials(receipt(&house, &phone, 3), &["sn-1", " SN-2 "])).await;
        assert_eq!(pieces(&app, &house).await, ["SN-1 in_stock", "SN-2 in_stock"]);
        assert_eq!(stock(&app, &house, &phone).await["serials"], 2);
        let own = |codes: &[&str]| {
            Some(json!({"warehouse_id": house, "variant_id": phone, "serials": codes}))
        };
        refused(
            &app,
            "kim",
            "POST",
            "/serials",
            own(&["SN-1"]),
            (409, "inventory.serial_in_stock"),
        )
        .await;
        refused(
            &app,
            "kim",
            "POST",
            "/serials",
            own(&["SN-3", "SN-4"]),
            (409, "inventory.more_serials_than_goods"),
        )
        .await;
        assert_eq!(
            ok(&app, "kim", "POST", "/serials", own(&["SN-3"])).await,
            json!({"without_serial": 0})
        );
        let answer = refused(
            &app,
            "kim",
            "POST",
            "/serials",
            own(&["A", "a", " "]),
            (422, "validation_failed"),
        )
        .await;
        assert_eq!(problems(&answer), ["serials.1:repeated", "serials.2:length"]);
        let two = with_serials(receipt(&house, &phone, 1), &["X", "Y"]);
        let answer =
            refused(&app, "ada", "POST", "/movements", Some(two), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["lines.0.serials:length"]);
        // Cùng số ở biến thể khác là chiếc khác.
        let other = goods(&app, "KHAC").await;
        post(&app, with_serials(receipt(&house, &other, 1), &["SN-1"])).await;
        // Gỡ số ghi nhầm: hàng vẫn ở đó.
        refused(&app, "kim", "POST", "/serials/remove", own(&["SN-3"]), (403, "permission_denied"))
            .await;
        assert_eq!(
            ok(&app, "ada", "POST", "/serials/remove", own(&["SN-3"])).await,
            json!({"removed": 1})
        );
        refused(
            &app,
            "ada",
            "POST",
            "/serials/remove",
            own(&["SN-3"]),
            (409, "inventory.serial_not_here"),
        )
        .await;
        assert_eq!(numbers(&app, &house, &phone).await.0, 3);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Đã ghi số đủ thì hàng ra phải nói chiếc nào; còn chiếc chưa ghi số thì chưa cần.
#[tokio::test]
async fn hang_ra_phai_noi_chiec_nao() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, phone) = (warehouse(&app, "K1", json!({})).await, goods(&app, "MAY").await);
        post(&app, with_serials(receipt(&house, &phone, 3), &["A", "B"])).await;
        let out = |quantity: i64, codes: &[&str]| {
            let mut body = with_serials(receipt(&house, &phone, quantity), codes);
            (body["kind"], body["reason"]) = (json!("issue"), json!("internal_use"));
            Some(body)
        };
        ok(&app, "ada", "POST", "/movements", out(1, &[])).await;
        refused(&app, "ada", "POST", "/movements", out(1, &[]), (409, "inventory.serials_required")).await;
        refused(&app, "ada", "POST", "/movements", out(1, &["C"]), (409, "inventory.serial_not_here")).await;
        ok(&app, "ada", "POST", "/movements", out(1, &["b"])).await;
        assert_eq!(pieces(&app, &house).await, ["A in_stock", "B gone"]);
        // Kiểm kê thấy thiếu: chiếc nào mất thì phải nói bằng điều chỉnh, không tự bỏ bừa một số.
        let count = id(&ok(&app, "ada", "POST", "/counts", Some(json!({"warehouse_id": house}))).await);
        let lines = json!({"lines": [{"variant_id": phone, "counted": 0}]});
        ok(&app, "ada", "PUT", &format!("/counts/{count}/lines"), Some(lines)).await;
        refused(&app, "ada", "POST", &format!("/counts/{count}/post"), Some(json!({})), (409, "inventory.serials_required")).await;
        let lost = json!({"warehouse_id": house, "reason": "loss", "lines": [{"variant_id": phone, "quantity": -1, "serials": ["A"]}]});
        ok(&app, "ada", "POST", "/adjustments", Some(lost)).await;
        assert_eq!(numbers(&app, &house, &phone).await.0, 0);
        // Chiếc đã mất tìm lại được: cùng một dòng, có đủ các bước đã qua.
        post(&app, with_serials(receipt(&house, &phone, 1), &["A"])).await;
        let row = &listed(&app, "bob", "/serials?code=a").await[0];
        let steps = listed(&app, "bob", &format!("/serials/{}/moves", id(row))).await;
        let steps: Vec<&str> = steps.iter().map(|step| step["state"].as_str().unwrap()).collect();
        assert_eq!(steps, ["in_stock", "gone", "in_stock"]);
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn di_theo_don_va_ve_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, phone) = (warehouse(&app, "K1", json!({})).await, goods(&app, "MAY").await);
        post(&app, with_serials(receipt(&house, &phone, 3), &["A", "B", "C"])).await;
        let held = hold(&app, "orders:1", &[of(&phone, 2)]).await;
        let tenant = app.default_tenant();
        let commit = async || {
            let gone = orders(&app).commit(&tenant, Actor::system(), named("orders:1")).await;
            gone.map_err(|error| error.code().to_owned())
        };
        assert_eq!(commit().await.unwrap_err(), "inventory.serials_required");
        let pick = format!("/holds/{}/serials", held.id);
        let these = |codes: &[&str]| {
            Some(json!({"warehouse_id": house, "lines": [{"variant_id": phone, "serials": codes}]}))
        };
        refused(
            &app,
            "kim",
            "PUT",
            &pick,
            these(&["A", "B", "C"]),
            (409, "inventory.serial_in_other_lot"),
        )
        .await;
        refused(&app, "kim", "PUT", &pick, these(&["Z"]), (409, "inventory.serial_not_here")).await;
        ok(&app, "kim", "PUT", &pick, these(&["A", "B"])).await;
        // Chọn lại thì thay: A được trả cho đơn khác.
        ok(&app, "kim", "PUT", &pick, these(&["B", "C"])).await;
        let other = hold(&app, "orders:2", &[of(&phone, 1)]).await;
        let theirs = format!("/holds/{}/serials", other.id);
        refused(&app, "kim", "PUT", &theirs, these(&["B"]), (409, "inventory.serial_not_here"))
            .await;
        // Chiếc đã để dành cho đơn thì không xuất đi việc khác.
        let mut out = with_serials(receipt(&house, &phone, 1), &["B"]);
        (out["kind"], out["reason"], out["take_held"]) =
            (json!("issue"), json!("internal_use"), json!(true));
        refused(&app, "ada", "POST", "/movements", Some(out), (409, "inventory.serial_not_here"))
            .await;
        commit().await.unwrap();
        assert_eq!(pieces(&app, &house).await, ["A in_stock", "B sold", "C sold"]);
        assert_eq!(listed(&app, "ada", &format!("/serials?hold_id={}", held.id)).await.len(), 2);

        // Hoàn một chiếc: đúng chiếc đã đi theo đơn này.
        let lines = [of(&phone, 1)];
        let back = async |key: &str, code: &str| {
            let codes = [Piece { variant_id: uuid(&phone), code }];
            let request = ReturnRequest::new(key, named("orders:1"), &lines).of_pieces(&codes);
            let answer = orders(&app).take_back(&tenant, Actor::system(), request).await;
            answer.map(drop).map_err(|error| error.code().to_owned())
        };
        assert_eq!(back("r1", "A").await, Err("inventory.serial_did_not_leave".to_owned()));
        assert_eq!(back("r1", "c").await, Ok(()));
        assert_eq!(back("r1", "c").await, Ok(()));
        assert_eq!(back("r2", "C").await, Err("inventory.serial_did_not_leave".to_owned()));
        assert_eq!(pieces(&app, &house).await, ["A in_stock", "B sold", "C in_stock"]);
        // Nhả đơn thì chiếc đã chọn được trả ra.
        ok(&app, "kim", "PUT", &theirs, these(&["A"])).await;
        orders(&app).release(&tenant, Actor::system(), named("orders:2")).await.unwrap();
        let third = hold(&app, "orders:3", &[of(&phone, 1)]).await;
        ok(&app, "kim", "PUT", &format!("/holds/{}/serials", third.id), these(&["A"])).await;
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn di_theo_xe() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let from = warehouse(&app, "A", json!({})).await;
        let to = warehouse(&app, "B", json!({})).await;
        let phone = goods(&app, "MAY").await;
        post(&app, with_serials(receipt(&from, &phone, 4), &["A", "B", "C", "D"])).await;
        let send = |codes: &[&str]| {
            Some(json!({"from_warehouse_id": from, "to_warehouse_id": to,
                "lines": [{"variant_id": phone, "quantity": 3, "serials": codes}]}))
        };
        refused(&app, "kim", "POST", "/transfers", send(&["A"]), (409, "inventory.serials_required")).await;
        let sent = ok(&app, "kim", "POST", "/transfers", send(&["A", "B", "C"])).await;
        assert_eq!(pieces(&app, &from).await, ["A in_transit", "B in_transit", "C in_transit", "D in_stock"]);
        // Chiếc đang trên đường thì chưa ghi lại được ở đâu.
        let again = with_serials(receipt(&to, &phone, 1), &["A"]);
        refused(&app, "ada", "POST", "/movements", Some(again), (409, "inventory.serial_in_stock")).await;
        let own = format!("/transfers/{}", id(&sent));
        let line = &sent["lines"][0]["id"];
        let got = |n: i64, codes: Value, more: bool| {
            Some(json!({"more_coming": more, "lines": [{"line_id": line, "received": n, "serials": codes}]}))
        };
        let receive = format!("{own}/receive");
        for (body, problem) in [
            (got(1, Value::Null, true), "lines.0.serials:required"),
            (got(1, json!(["D"]), true), "lines.0.serials:not_found"),
        ] {
            let uri = format!("/inventory{receive}");
            let version = sent["version"].as_str().unwrap();
            let (_, answer) = call(&app, "kim", "POST", &uri, version, body).await;
            assert_eq!(problems(&answer), [problem]);
        }
        part_came(&app, "kim", &id(&sent), got(1, json!(["b"]), true).unwrap()).await;
        assert_eq!(pieces(&app, &to).await, ["B in_stock"]);
        // Chuyến cuối thiếu một chiếc: A tới, C thì không.
        ok(&app, "kim", "POST", &receive, got(1, json!(["A"]), false)).await;
        assert_eq!(pieces(&app, &from).await, ["A moved", "B moved", "C in_transit", "D in_stock"]);
        ok(&app, "ada", "POST", &format!("{own}/settle"), Some(json!({}))).await;
        assert_eq!(pieces(&app, &from).await, ["A moved", "B moved", "C gone", "D in_stock"]);
        // Về lại kho cũ rồi huỷ giữa đường: dòng cũ của chiếc đó sống lại, không thành hai chiếc.
        let back = json!({"from_warehouse_id": to, "to_warehouse_id": from, "lines": [{"variant_id": phone, "quantity": 2, "serials": ["A", "B"]}]});
        let back = id(&ok(&app, "kim", "POST", "/transfers", Some(back.clone())).await);
        ok(&app, "kim", "POST", &format!("/transfers/{back}/cancel"), None).await;
        assert_eq!(pieces(&app, &to).await, ["A in_stock", "B in_stock"]);
        let back = json!({"from_warehouse_id": to, "to_warehouse_id": from, "lines": [{"variant_id": phone, "quantity": 2, "serials": ["A", "B"]}]});
        let back = id(&ok(&app, "kim", "POST", "/transfers", Some(back)).await);
        ok(&app, "kim", "POST", &format!("/transfers/{back}/receive"), Some(json!({}))).await;
        assert_eq!(pieces(&app, &from).await, ["A in_stock", "B in_stock", "C gone", "D in_stock"]);
        assert_eq!(pieces(&app, &to).await, ["A moved", "B moved"]);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Một chiếc không lên xe hai lần: hai dòng của một phiếu nêu cùng một số thì không có phiếu, kể cả khi lô còn chiếc chưa ghi số.
#[tokio::test]
async fn mot_so_o_hai_dong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let from = warehouse(&app, "A", json!({})).await;
        let to = warehouse(&app, "B", json!({})).await;
        for (sku, codes) in [("MAY", ["A", "B"].as_slice()), ("CHAO", ["A"].as_slice())] {
            let variant = goods(&app, sku).await;
            post(&app, with_serials(receipt(&from, &variant, 2), codes)).await;
            let line = |code: &str| json!({"variant_id": variant, "quantity": 1, "serials": [code]});
            let body = json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": [line("A"), line("a")]});
            let answer = refused(&app, "ada", "POST", "/transfers", Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), ["lines.1.serials:repeated"]);
            assert_eq!(numbers(&app, &from, &variant).await, (2, 0, 2));
        }
        assert_eq!(pieces(&app, &from).await, ["A in_stock", "A in_stock", "B in_stock"]);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Một lần chọn nêu tối đa 200 biến thể.
#[tokio::test]
async fn chon_qua_nhieu_dong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K", json!({})).await;
        let phone = goods(&app, "MAY").await;
        post(&app, receipt(&house, &phone, 1)).await;
        let held = hold(&app, "orders:1", &[of(&phone, 1)]).await;
        let lines: Vec<Value> =
            (0..201).map(|_| json!({"variant_id": Uuid::now_v7(), "serials": []})).collect();
        let body = json!({"warehouse_id": house, "lines": lines});
        let uri = format!("/holds/{}/serials", held.id);
        let answer =
            refused(&app, "ada", "PUT", &uri, Some(body), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["lines:length"]);
        ok(&app, "ada", "PUT", &uri, Some(json!({"warehouse_id": house, "lines": []}))).await;
    })
    .await
    .unwrap();
}
