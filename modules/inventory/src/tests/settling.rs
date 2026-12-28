//! Nhận hàng chuyển kho nhiều lần, thiếu, thừa, rồi giải quyết phần lệch ở kho đi. Số đã gửi luôn chia hết cho các phần (`audit_papers`), giá vốn đi cùng hàng.

use autoxide_kernel::access::Scope;
use autoxide_notifications::api::Notifier;
use autoxide_notifications::api::testing::FakeNotifier;

use super::*;

struct Way {
    app: TestApp,
    from: String,
    to: String,
    pan: String,
}

impl Way {
    async fn new(test: &TestDatabase) -> Way {
        let app = app(test).await;
        let from = warehouse(&app, "A", json!({})).await;
        let to = warehouse(&app, "B", json!({})).await;
        let pan = goods(&app, "CHAO").await;
        post(&app, priced(&from, &pan, 20, 1_000)).await;
        Way { app, from, to, pan }
    }

    async fn send(&self, quantity: i64) -> Value {
        let body = json!({"from_warehouse_id": self.from, "to_warehouse_id": self.to,
            "lines": [{"variant_id": self.pan, "quantity": quantity}]});
        ok(&self.app, "kim", "POST", "/transfers", Some(body)).await
    }

    async fn receive(&self, sent: &Value, received: i64, more: Value) -> Value {
        let mut body =
            json!({"lines": [{"line_id": sent["lines"][0]["id"], "received": received}]});
        if more["more_coming"] == true {
            return part_came(&self.app, "kim", &id(sent), body).await;
        }
        for (name, value) in more.as_object().unwrap() {
            body[name] = value.clone();
        }
        ok(&self.app, "kim", "POST", &format!("/transfers/{}/receive", id(sent)), Some(body)).await
    }

    /// (có sẵn, giá vốn) ở hai kho.
    async fn both(&self) -> [(i64, i64); 2] {
        let mut all = [(0, 0); 2];
        for (at, house) in [&self.from, &self.to].into_iter().enumerate() {
            let uri = format!("/stock?warehouse_id={house}");
            for row in listed(&self.app, "ada", &uri).await {
                all[at].0 += row["on_hand"].as_i64().unwrap();
                all[at].1 += row["cost"]["amount_minor"].as_i64().unwrap_or(0);
            }
        }
        all
    }
}

fn parts(sent: &Value) -> [i64; 5] {
    ["received", "extra", "returned", "lost", "missing"]
        .map(|name| sent["lines"][0][name].as_i64().unwrap_or(0))
}

#[tokio::test]
async fn nhan_nhieu_lan() {
    TestDatabase::run(async |test| {
        let way = Way::new(test).await;
        let sent = way.send(10).await;
        let got = way.receive(&sent, 4, json!({"more_coming": true})).await;
        assert_eq!((&got["status"], parts(&got)), (&json!("in_transit"), [4, 0, 0, 0, 6]));
        assert_eq!(way.both().await, [(10, 10_000), (4, 4_000)]);
        assert_eq!(stock(&way.app, &way.to, &way.pan).await["incoming"], 6);
        let got = way.receive(&sent, 6, json!({"more_coming": true})).await;
        // Đủ rồi thì xong, dù người nhận còn nói là chờ.
        assert_eq!(
            (&got["status"], &got["discrepancy"], parts(&got)),
            (&json!("received"), &json!(false), [10, 0, 0, 0, 0])
        );
        assert_eq!(way.both().await, [(10, 10_000), (10, 10_000)]);
        let settle = format!("/transfers/{}/settle", id(&sent));
        refused(
            &way.app,
            "ada",
            "POST",
            &settle,
            Some(json!({})),
            (409, "inventory.nothing_to_settle"),
        )
        .await;

        // Huỷ khi đã nhận một phần: phần chưa nhận về kho đi, phần đã nhận ở lại.
        let sent = way.send(5).await;
        way.receive(&sent, 2, json!({"more_coming": true})).await;
        let own = format!("/transfers/{}", id(&sent));
        let got = ok(&way.app, "kim", "POST", &format!("{own}/cancel"), None).await;
        assert_eq!(
            (&got["status"], &got["discrepancy"], parts(&got)),
            (&json!("received"), &json!(false), [2, 0, 3, 0, 0])
        );
        assert_eq!(way.both().await, [(8, 8_000), (12, 12_000)]);
        audit(&way.app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thieu_thi_giai_quyet_o_kho_di() {
    TestDatabase::run(async |test| {
        let way = Way::new(test).await;
        let app = &way.app;
        let sent = way.send(10).await;
        let got = way.receive(&sent, 6, json!({})).await;
        assert_eq!(
            (&got["status"], &got["discrepancy"], parts(&got)),
            (&json!("received"), &json!(true), [6, 0, 0, 0, 4])
        );
        // Thiếu mà phiếu đã xong thì không còn "đang tới".
        assert_eq!(stock(app, &way.to, &way.pan).await["incoming"], 0);
        assert_eq!(
            listed(app, "ada", "/transfers?direction=outgoing&discrepancy=true").await.len(),
            1
        );
        let settle = format!("/transfers/{}/settle", id(&sent));
        let line = &sent["lines"][0]["id"];
        let found =
            |quantity: i64| Some(json!({"returned": [{"line_id": line, "quantity": quantity}]}));
        let answer =
            refused(app, "ada", "POST", &settle, found(5), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["returned.0.quantity:range"]);
        // Thủ kho không tự xoá được phần thiếu.
        refused(app, "kim", "POST", &settle, found(4), (403, "permission_denied")).await;
        let done = ok(app, "ada", "POST", &settle, found(1)).await;
        assert_eq!((&done["discrepancy"], parts(&done)), (&json!(false), [6, 0, 1, 3, 0]));
        assert!(done["settled_at"].is_string());
        assert_eq!(way.both().await, [(11, 11_000), (6, 6_000)]);
        refused(app, "ada", "POST", &settle, found(0), (409, "inventory.nothing_to_settle")).await;
        // Giá vốn của phần mất còn ở phiếu, cho kế toán.
        let read = app
            .default_tenant()
            .db()
            .read_latest()
            .find::<TransferLine>()
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!((read.lost, read.costed, read.cost_minor), (3, 3, 3_000));
        audit(app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thua_thi_noi_ro_co_tru_khong() {
    TestDatabase::run(async |test| {
        let way = Way::new(test).await;
        let app = &way.app;
        for (deduct, left) in [(true, (13, 13_000)), (false, (8, 8_000))] {
            let sent = way.send(5).await;
            let receive = format!("/transfers/{}/receive", id(&sent));
            let body = json!({"lines": [{"line_id": sent["lines"][0]["id"], "received": 7}]});
            let answer =
                refused(app, "kim", "POST", &receive, Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), ["lines.0.received:range"]);
            let got = way.receive(&sent, 7, json!({"accept_extra": true})).await;
            assert_eq!((&got["discrepancy"], parts(&got)), (&json!(true), [5, 2, 0, 0, 0]));
            let settle = format!("/transfers/{}/settle", id(&sent));
            let answer =
                refused(app, "ada", "POST", &settle, Some(json!({})), (422, "validation_failed"))
                    .await;
            assert_eq!(problems(&answer), ["deduct_extra:required"]);
            ok(app, "ada", "POST", &settle, Some(json!({"deduct_extra": deduct}))).await;
            assert_eq!(way.both().await[0], left, "{deduct}");
        }
        assert_eq!(way.both().await[1], (14, 14_000));
        // Kho đi không còn đủ để trừ: không cắt bớt cho vừa.
        let sent = way.send(8).await;
        way.receive(&sent, 9, json!({"accept_extra": true})).await;
        let settle = format!("/transfers/{}/settle", id(&sent));
        refused(
            app,
            "ada",
            "POST",
            &settle,
            Some(json!({"deduct_extra": true})),
            (409, "inventory.not_on_hand"),
        )
        .await;
        audit(app).await;
    })
    .await
    .unwrap();
}

/// Gửi lại cùng khoá thì vẫn một phiếu; phiếu nhập và điều chỉnh cũng vậy. Khoá riêng từng kho và từng loại lệnh.
#[tokio::test]
async fn cung_khoa_mot_phieu() {
    TestDatabase::run(async |test| {
        let way = Way::new(test).await;
        let app = &way.app;
        let mut body = json!({"key": "k-1", "from_warehouse_id": way.from, "to_warehouse_id": way.to,
            "lines": [{"variant_id": way.pan, "quantity": 2}]});
        let first = ok(app, "kim", "POST", "/transfers", Some(body.clone())).await;
        assert_eq!(ok(app, "kim", "POST", "/transfers", Some(body.clone())).await, first);
        body["lines"][0]["quantity"] = json!(3);
        refused(app, "kim", "POST", "/transfers", Some(body), (409, "inventory.key_reused")).await;
        let mut paper = receipt(&way.from, &way.pan, 5);
        paper["key"] = json!("k-1");
        let first = ok(app, "kim", "POST", "/movements", Some(paper.clone())).await;
        assert_eq!(ok(app, "kim", "POST", "/movements", Some(paper.clone())).await, first);
        paper["warehouse_id"] = json!(way.to);
        assert_ne!(ok(app, "kim", "POST", "/movements", Some(paper)).await, first);
        let fix = json!({"warehouse_id": way.from, "reason": "damage", "key": "k-2", "lines": [{"variant_id": way.pan, "quantity": -1}]});
        for _ in 0..2 {
            ok(app, "ada", "POST", "/adjustments", Some(fix.clone())).await;
        }
        let answer = refused(app, "ada", "POST", "/adjustments", Some(json!({"warehouse_id": way.from, "reason": "damage", "key": "có dấu", "lines": [{"variant_id": way.pan, "quantity": -1}]})), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["key:format"]);
        assert_eq!((way.both().await[0].0, way.both().await[1].0), (20 - 2 + 5 - 1, 5));
        audit(app).await;
    })
    .await
    .unwrap();
}

/// Chênh lệch báo cho người điều chỉnh được ở kho ĐI, một tin mỗi phiếu; giải quyết trước khi tin đi thì thôi.
#[tokio::test]
async fn bao_nguoi_cua_kho_di() {
    TestDatabase::run(async |test| {
        let notifier = Arc::new(FakeNotifier::new());
        let tree = Tree::planned();
        let read = [("inventory.read", Scope::Subtree), ("inventory.write", Scope::Subtree)];
        let app = builder(test)
            .member("south", 0x2, tree.b, &read)
            .provide::<dyn Notifier>(notifier.clone())
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let from = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let to = warehouse(&app, "B", json!({"org_id": tree.b.as_uuid()})).await;
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&from, &pan, 20)).await;
        for settled in [true, false] {
            let body = json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": [{"variant_id": pan, "quantity": 5}]});
            let sent = ok(&app, "ada", "POST", "/transfers", Some(body)).await;
            let own = format!("/transfers/{}", id(&sent));
            let body = json!({"lines": [{"line_id": sent["lines"][0]["id"], "received": 3}]});
            ok(&app, "south", "POST", &format!("{own}/receive"), Some(body)).await;
            // Người ở kho đến không tự giải quyết được: hàng thiếu là của kho đi.
            refused(&app, "south", "POST", &format!("{own}/settle"), Some(json!({})), (403, "permission_denied")).await;
            if settled {
                ok(&app, "ada", "POST", &format!("{own}/settle"), Some(json!({}))).await;
            }
            drain(&app).await;
        }
        let sent = notifier.sent();
        let odd: Vec<_> = sent.iter().filter(|one| one.kind == "inventory.transfer_discrepancy").collect();
        assert_eq!(odd.len(), 1);
        let (numbers, link) = FakeNotifier::content_for(odd[0], &[tree.a.as_uuid()]).unwrap();
        assert_eq!((&numbers["missing"], &numbers["extra"]), (&json!(2), &json!(0)));
        assert!(link.unwrap().starts_with("/inventory/transfers/"));
        audit(&app).await;
    })
    .await
    .unwrap();
}

async fn value(app: &TestApp, house: &str, variant: &str) -> (i64, i64) {
    let row = stock(app, house, variant).await;
    let cost = &row["cost"];
    (cost["goods"].as_i64().unwrap_or(0), cost["amount_minor"].as_i64().unwrap_or(0))
}

/// Về thừa ở chuyến SAU chuyến đã nhận đủ dòng đó, rồi trừ bù ở kho đi: tổng giá vốn hai kho phải còn nguyên.
#[tokio::test]
async fn hang_thua_khong_mat_tien() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (from, to) =
            (warehouse(&app, "A", json!({})).await, warehouse(&app, "B", json!({})).await);
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        post(&app, priced(&from, &pan, 20, 100)).await;
        post(&app, priced(&from, &lid, 20, 100)).await;
        let body = json!({"from_warehouse_id": from, "to_warehouse_id": to,
            "lines": [{"variant_id": pan, "quantity": 5}, {"variant_id": lid, "quantity": 5}]});
        let sent = ok(&app, "ada", "POST", "/transfers", Some(body)).await;
        let line = |variant: &str| {
            let lines = sent["lines"].as_array().unwrap();
            id(lines.iter().find(|line| line["variant_id"] == variant).unwrap())
        };
        let own = format!("/transfers/{}", id(&sent));
        let first = json!({"lines": [{"line_id": line(&pan), "received": 5}]});
        part_came(&app, "ada", &id(&sent), first).await;
        let last = json!({"accept_extra": true, "lines": [{"line_id": line(&pan), "received": 1}, {"line_id": line(&lid), "received": 6}]});
        ok(&app, "ada", "POST", &format!("{own}/receive"), Some(last)).await;
        ok(&app, "ada", "POST", &format!("{own}/settle"), Some(json!({"deduct_extra": true}))).await;
        audit(&app).await;
        let (a, b) = (value(&app, &from, &pan).await, value(&app, &to, &pan).await);
        let (c, d) = (value(&app, &from, &lid).await, value(&app, &to, &lid).await);
        assert_eq!((a.1 + b.1, c.1 + d.1), (2_000, 2_000));
    })
    .await
    .unwrap();
}

/// Về thừa mà kho đi ghi đủ số sê-ri: phiếu không đoán chiếc nào đã đi nhầm; điều chỉnh đúng chiếc rồi đóng phần lệch.
#[tokio::test]
async fn tru_bu_hang_ghi_du_so() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (from, to) =
            (warehouse(&app, "A", json!({})).await, warehouse(&app, "B", json!({})).await);
        let phone = goods(&app, "MAY").await;
        post(&app, with_serials(receipt(&from, &phone, 3), &["A", "B", "C"])).await;
        let body = json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": [{"variant_id": phone, "quantity": 1, "serials": ["A"]}]});
        let sent = ok(&app, "ada", "POST", "/transfers", Some(body)).await;
        let own = format!("/transfers/{}", id(&sent));
        let last = json!({"accept_extra": true, "lines": [{"line_id": id(&sent["lines"][0]), "received": 2}]});
        ok(&app, "ada", "POST", &format!("{own}/receive"), Some(last)).await;
        refused(&app, "ada", "POST", &format!("{own}/settle"), Some(json!({"deduct_extra": true})), (409, "inventory.serials_required")).await;
        let lost = json!({"warehouse_id": from, "reason": "correction", "lines": [{"variant_id": phone, "quantity": -1, "serials": ["B"]}]});
        ok(&app, "ada", "POST", "/adjustments", Some(lost)).await;
        ok(&app, "ada", "POST", &format!("{own}/settle"), Some(json!({"deduct_extra": false}))).await;
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Cùng một lô, kho gửi có ngày sản xuất, kho đến không ghi: hàng tới nơi phải nhận được.
#[tokio::test]
async fn nhan_lo_khac_ngay_san_xuat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (a, b) = (warehouse(&app, "K1", json!({})).await, warehouse(&app, "K2", json!({})).await);
        let milk = milk(&app, "SUA").await;
        let mut body = lot_receipt(&a, &milk, 5, "L", "2098-01-01");
        body["lines"][0]["lot"]["manufactured_on"] = json!("2027-01-01");
        post(&app, body).await;
        post(&app, lot_receipt(&b, &milk, 1, "L", "2098-01-01")).await;
        let sent = json!({"from_warehouse_id": a, "to_warehouse_id": b, "lines": [{"variant_id": milk, "quantity": 2}]});
        let paper = id(&ok(&app, "ada", "POST", "/transfers", Some(sent)).await);
        let (status, answer) = call(&app, "ada", "POST", &format!("/inventory/transfers/{paper}/receive"), "*", Some(json!({}))).await;
        audit(&app).await;
        assert!(status.is_success(), "{answer}");
    })
    .await
    .unwrap();
}

/// Bấm nhận một chuyến không có gì, rồi huỷ: chưa nhận gì thì phiếu là đã huỷ.
#[tokio::test]
async fn nhan_chuyen_rong_roi_huy() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (a, b) = (warehouse(&app, "K1", json!({})).await, warehouse(&app, "K2", json!({})).await);
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&a, &pan, 5)).await;
        let sent = json!({"from_warehouse_id": a, "to_warehouse_id": b, "lines": [{"variant_id": pan, "quantity": 2}]});
        let paper = ok(&app, "ada", "POST", "/transfers", Some(sent)).await;
        let line = paper["lines"][0]["id"].clone();
        part_came(&app, "ada", &id(&paper), json!({"lines": [{"line_id": line, "received": 0}]})).await;
        let paper = ok(&app, "ada", "POST", &format!("/transfers/{}/cancel", id(&paper)), None).await;
        audit(&app).await;
        assert_eq!(paper["status"], "cancelled", "{paper}");
    })
    .await
    .unwrap();
}

/// Gửi lại đúng lệnh cũ (mất câu trả lời) sau khi kho đến bị tắt: phải ra phiếu cũ.
#[tokio::test]
async fn goi_lai_phieu_chuyen_khi_kho_den_da_tat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = warehouse(&app, "A", json!({})).await;
        let b = warehouse(&app, "B", json!({})).await;
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&a, &pan, 9)).await;
        let body = json!({"key": "k1", "from_warehouse_id": a, "to_warehouse_id": b, "lines": [{"variant_id": pan, "quantity": 4}]});
        let sent = ok(&app, "ada", "POST", "/transfers", Some(body.clone())).await;
        let row = ok(&app, "ada", "GET", &format!("/warehouses/{b}"), None).await;
        let off = json!({"code": "B", "name": "b", "priority": row["priority"], "serves": row["serves"], "allow_backorder": false, "active": false});
        ok(&app, "ada", "PUT", &format!("/warehouses/{b}"), Some(off)).await;
        let again = call(&app, "ada", "POST", "/inventory/transfers", "*", Some(body)).await;
        assert_eq!((again.0.is_success(), &again.1["data"]["id"]), (true, &sent["id"]), "{again:?}");
    }).await.unwrap();
}

/// Kho A đếm, rồi phiếu chuyển bị lệch (hay lập nhầm) được xử lý, rồi mới chốt phiếu kiểm: hai lần sửa có thể là cùng một chỗ lệch, nên phải đếm lại.
#[tokio::test]
async fn dem_roi_giai_quyet_roi_chot() {
    TestDatabase::run(async |test| {
        let way = Way::new(test).await;
        let app = &way.app;
        // (phiếu ghi gửi bao nhiêu, B nhận được bao nhiêu hay `None` là huỷ, lệnh giải quyết)
        let mut real = 20;
        for (sent, came, how) in [
            (5, Some(7), json!({"deduct_extra": true})),
            (6, Some(2), json!({"returned": 4})),
            (3, None, json!({})),
        ] {
            let paper = way.send(sent).await;
            // Hàng đã rời A đúng bằng số B nhận; huỷ là phiếu lập nhầm, hàng chưa hề đi.
            real -= came.unwrap_or(0);
            let own = format!("/transfers/{}", id(&paper));
            if let Some(came) = came {
                way.receive(&paper, came, json!({"accept_extra": came > sent})).await;
            }
            let start = json!({"warehouse_id": way.from});
            let count =
                format!("/counts/{}", id(&ok(app, "ada", "POST", "/counts", Some(start)).await));
            let lines = Some(json!({"lines": [{"variant_id": way.pan, "counted": real}]}));
            ok(app, "ada", "PUT", &format!("{count}/lines"), lines.clone()).await;
            if came.is_some() {
                let mut body = how;
                if let Some(back) = body["returned"].as_i64() {
                    body["returned"] =
                        json!([{"line_id": paper["lines"][0]["id"], "quantity": back}]);
                }
                ok(app, "ada", "POST", &format!("{own}/settle"), Some(body)).await;
            } else {
                ok(app, "ada", "POST", &format!("{own}/cancel"), None).await;
            }
            assert_eq!(numbers(app, &way.from, &way.pan).await.0, real);
            let post = format!("{count}/post");
            let expected = (409, "inventory.corrected_since_counted");
            refused(app, "ada", "POST", &post, Some(json!({})), expected).await;
            assert_eq!(numbers(app, &way.from, &way.pan).await.0, real);
            // Đếm lại đúng dòng đó thì chốt được, và không có gì để sửa nữa.
            ok(app, "ada", "PUT", &format!("{count}/lines"), lines).await;
            ok(app, "ada", "POST", &post, Some(json!({}))).await;
            assert_eq!(numbers(app, &way.from, &way.pan).await.0, real);
        }
        // Gửi và nhận bình thường không phải là sửa sổ: vẫn bán, vẫn chuyển được trong lúc kiểm.
        let start = json!({"warehouse_id": way.from});
        let count =
            format!("/counts/{}", id(&ok(app, "ada", "POST", "/counts", Some(start)).await));
        let lines = Some(json!({"lines": [{"variant_id": way.pan, "counted": real - 1}]}));
        ok(app, "ada", "PUT", &format!("{count}/lines"), lines).await;
        let paper = way.send(2).await;
        way.receive(&paper, 2, json!({})).await;
        ok(app, "ada", "POST", &format!("{count}/post"), Some(json!({}))).await;
        assert_eq!(numbers(app, &way.from, &way.pan).await.0, real - 3);
        audit(app).await;
    })
    .await
    .unwrap();
}
