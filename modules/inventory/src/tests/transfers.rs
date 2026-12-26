//! Chuyển kho hai bước: trừ lúc gửi, vào lúc nhận, nhận thiếu, huỷ, lô đi cùng hạn dùng.

use super::*;

fn sending(from: &str, to: &str, variant: &str, quantity: i64) -> Value {
    json!({"from_warehouse_id": from, "to_warehouse_id": to, "reference": "CK-1",
        "lines": [{"variant_id": variant, "quantity": quantity}]})
}

#[tokio::test]
async fn gui_nhan_thieu_va_huy() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let from = warehouse(&app, "A", json!({})).await;
        let to = warehouse(&app, "B", json!({})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_receipt(&from, &milk, 3, "CU", "2098-01-01")).await;
        post(&app, lot_receipt(&from, &milk, 5, "MOI", "2099-01-01")).await;

        let sent = ok(&app, "kim", "POST", "/transfers", Some(sending(&from, &to, &milk, 6))).await;
        assert_eq!(
            (&sent["status"], sent["lines"].as_array().unwrap().len()),
            (&json!("in_transit"), 2)
        );
        assert_eq!(numbers(&app, &from, &milk).await, (2, 0, 2));
        // Đang đi đường: chưa ở kho nào, kho đến chưa từng có dòng tồn.
        refused(
            &app,
            "ada",
            "GET",
            &format!("/warehouses/{to}/stock/{milk}"),
            None,
            (404, "inventory.stock_not_found"),
        )
        .await;
        let own = format!("/transfers/{}", id(&sent));
        let short =
            sent["lines"].as_array().unwrap().iter().find(|line| line["lot"] == "MOI").unwrap();
        assert_eq!(short["quantity"], 3);
        for (lines, problem) in [
            (json!([{"line_id": short["id"], "received": 4}]), "lines.0.received:range"),
            (json!([{"line_id": Uuid::now_v7(), "received": 1}]), "lines.0.line_id:not_found"),
        ] {
            let body = json!({"lines": lines});
            let answer = refused(
                &app,
                "kim",
                "POST",
                &format!("{own}/receive"),
                Some(body),
                (422, "validation_failed"),
            )
            .await;
            assert_eq!(problems(&answer), [problem]);
        }
        let stale = format!("/inventory{own}/receive");
        let (status, answer) = call(&app, "kim", "POST", &stale, "1", Some(json!({}))).await;
        assert_eq!((status.as_u16(), &answer["code"]), (412, &json!("precondition_failed")));
        let body = json!({"lines": [{"line_id": short["id"], "received": 1}]});
        let got = ok(&app, "kim", "POST", &format!("{own}/receive"), Some(body)).await;
        assert_eq!(got["status"], "received");
        assert_eq!(numbers(&app, &to, &milk).await, (4, 0, 4));
        let (_, page) = call(
            &app,
            "ada",
            "GET",
            &format!("/inventory/lots?warehouse_id={to}&order=asc"),
            "*",
            None,
        )
        .await;
        let lots = page["data"].as_array().unwrap().iter();
        let mut lots: Vec<String> = lots
            .map(|lot| {
                format!(
                    "{} {} {}",
                    lot["code"].as_str().unwrap(),
                    lot["expires_on"].as_str().unwrap(),
                    lot["on_hand"]
                )
            })
            .collect();
        lots.sort();
        assert_eq!(lots, ["CU 2098-01-01 3", "MOI 2099-01-01 1"]);
        for command in ["receive", "cancel"] {
            let body = (command == "receive").then(|| json!({}));
            refused(
                &app,
                "kim",
                "POST",
                &format!("{own}/{command}"),
                body,
                (409, "inventory.transfer_closed"),
            )
            .await;
        }

        // Huỷ: về đúng lô; "đang tới" chỉ tính phiếu đang đi.
        let sent = ok(&app, "kim", "POST", "/transfers", Some(sending(&from, &to, &milk, 2))).await;
        assert_eq!(stock(&app, &to, &milk).await["incoming"], 2);
        ok(&app, "kim", "POST", &format!("/transfers/{}/cancel", id(&sent)), None).await;
        assert_eq!(numbers(&app, &from, &milk).await, (2, 0, 2));
        assert_eq!(stock(&app, &to, &milk).await["incoming"], 0);
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_gui_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let from = warehouse(&app, "A", json!({})).await;
        let off = warehouse(&app, "TAT", json!({"active": false})).await;
        let to = warehouse(&app, "B", json!({})).await;
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&from, &pan, 5)).await;
        hold(&app, "orders:1", &[of(&pan, 3)]).await;
        for (to, quantity, code) in [
            (&to, 6, (409, "inventory.not_on_hand")),
            // Hàng của đơn không theo xe đi kho khác.
            (&to, 3, (409, "inventory.held_for_orders")),
            (&off, 1, (409, "inventory.warehouse_off")),
            (&from, 1, (422, "validation_failed")),
        ] {
            refused(
                &app,
                "ada",
                "POST",
                "/transfers",
                Some(sending(&from, to, &pan, quantity)),
                code,
            )
            .await;
        }
        refused(
            &app,
            "bob",
            "POST",
            "/transfers",
            Some(sending(&from, &to, &pan, 1)),
            (403, "permission_denied"),
        )
        .await;
        assert_eq!(numbers(&app, &from, &pan).await, (5, 3, 2));
        audit(&app).await;
    })
    .await
    .unwrap();
}
