//! Vòng đời một chương trình: soạn, sửa, bật, dừng, đóng, xoá; và kiểm đầu vào.

use super::*;

const ALL_PROGRAMS: &str = "/promotions/programs";

#[tokio::test]
async fn vong_doi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let made =
            ok(&store, "boss", "POST", ALL_PROGRAMS, Some(json!({"program": plan(json!({}))})))
                .await;
        assert_eq!(
            (&made["status"], &made["phase"], &made["priority"]),
            (&json!("draft"), &json!("draft"), &json!(100))
        );
        assert_eq!(made["org_id"], json!(root(&store).as_uuid()));
        let uri = format!("{ALL_PROGRAMS}/{}", id(&made));
        let post = async |what: &str, body: Option<Value>| {
            ok(&store, "boss", "POST", &format!("{uri}/{what}"), body).await
        };
        refused(
            &store,
            "boss",
            "POST",
            &format!("{uri}/pause"),
            Some(json!({})),
            (409, "promotions.program_not_active"),
        )
        .await;
        let on = post("activate", None).await;
        assert_eq!((&on["status"], &on["phase"]), (&json!("active"), &json!("running")));
        assert_eq!(
            post("activate", None).await["version"],
            on["version"],
            "bật lần nữa không đổi gì"
        );
        let body = Some(json!({"program": plan(json!({"name": "Khác"}))}));
        refused(&store, "boss", "PUT", &uri, body.clone(), (409, "promotions.program_running"))
            .await;
        refused(&store, "boss", "DELETE", &uri, None, (409, "promotions.program_was_active")).await;
        // Đang chạy mà dừng thì phải nói vì sao.
        let wrong = refused(
            &store,
            "boss",
            "POST",
            &format!("{uri}/pause"),
            Some(json!({})),
            (422, "validation_failed"),
        )
        .await;
        assert_eq!(problems(&wrong), ["reason:required"]);
        let wrong = refused(
            &store,
            "boss",
            "POST",
            &format!("{uri}/pause"),
            Some(json!({"reason": "vui"})),
            (422, "validation_failed"),
        )
        .await;
        assert_eq!(problems(&wrong), ["reason:choice"]);
        let off = post("pause", Some(json!({"reason": "mistake"}))).await;
        assert_eq!((&off["phase"], &off["stop_reason"]), (&json!("paused"), &json!("mistake")));
        let changed = ok(&store, "boss", "PUT", &uri, body).await;
        assert_eq!((&changed["name"], &changed["status"]), (&json!("Khác"), &json!("paused")));
        post("activate", None).await;
        let ended = post("end", Some(json!({"reason": "ordered_by_authority"}))).await;
        assert_eq!((&ended["phase"], ended["closed_at"].is_string()), (&json!("finished"), true));
        for (what, body) in [("activate", None), ("pause", Some(json!({"reason": "other"})))] {
            refused(
                &store,
                "boss",
                "POST",
                &format!("{uri}/{what}"),
                body,
                (409, "promotions.program_finished"),
            )
            .await;
        }
        assert_eq!(post("end", Some(json!({}))).await["version"], ended["version"]);
        // Bản nháp thì xoá được, cùng mã của nó.
        let draft = id(&ok(
            &store,
            "boss",
            "POST",
            ALL_PROGRAMS,
            Some(json!({"program": plan(json!({"trigger": "code"}))})),
        )
        .await);
        ok(
            &store,
            "boss",
            "POST",
            "/promotions/codes",
            Some(json!({"program_id": draft, "code": "NHAP", "terms": {}})),
        )
        .await;
        let uri = format!("{ALL_PROGRAMS}/{draft}");
        ok(&store, "boss", "DELETE", &uri, None).await;
        refused(&store, "boss", "GET", &uri, None, (404, "promotions.program_not_found")).await;
        refused(
            &store,
            "boss",
            "POST",
            "/promotions/codes/search",
            Some(json!({"code": "NHAP"})),
            (404, "promotions.code_not_found"),
        )
        .await;
    })
    .await
    .unwrap();
}

/// Hai người cùng sửa: người sau phải đọc lại. Một đơn vừa dùng chương trình thì không làm hỏng lệnh đang sửa.
#[tokio::test]
async fn phien_ban() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let made =
            ok(&store, "boss", "POST", ALL_PROGRAMS, Some(json!({"program": plan(json!({}))})))
                .await;
        let (uri, version) = (format!("{ALL_PROGRAMS}/{}", id(&made)), text(&made["version"]));
        let body = |name: &str| Some(json!({"program": plan(json!({"name": name}))}));
        assert!(call_at(&store, "boss", "PUT", &uri, &version, body("Một")).await.0.is_success());
        for (method, uri, body) in [
            ("PUT", uri.clone(), body("Hai")),
            ("DELETE", uri.clone(), None),
            ("POST", format!("{uri}/activate"), None),
            ("PUT", format!("{uri}/legal"), Some(json!({}))),
        ] {
            let (status, answer) = call_at(&store, "boss", method, &uri, &version, body).await;
            assert_eq!(
                (status.as_u16(), &answer["code"]),
                (412, &json!("precondition_failed")),
                "{uri}"
            );
        }
        let pan = store.goods("CHAO", 100_000).await;
        let on = ok(&store, "boss", "POST", &format!("{uri}/activate"), None).await;
        store.guest_buys(&[(&pan, 1)], json!({})).await;
        let version = text(&on["version"]);
        let stop = Some(json!({"reason": "mistake"}));
        assert!(
            call_at(&store, "boss", "POST", &format!("{uri}/pause"), &version, stop)
                .await
                .0
                .is_success()
        );
    })
    .await
    .unwrap();
}

/// Mọi lỗi báo một lần, đúng tên trường của thân lệnh; trường không thuộc loại đang chọn thì báo chứ không lặng lẽ bỏ.
#[tokio::test]
async fn kiem_dau_vao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let wrong = async |change: Value| {
            let body = Some(json!({"program": plan(change)}));
            problems(&refused(&store, "boss", "POST", ALL_PROGRAMS, body, (422, "validation_failed")).await)
        };
        let all = json!({"name": " ", "title": "a\u{202e}b", "trigger": "x", "priority": -1, "max_uses": 0, "min_amount_minor": -1,
            "exclusion_group": "có dấu", "ends_at": OPENING, "benefit": {"percent": "101", "amount_minor": 5}});
        assert_eq!(
            wrong(all).await,
            ["name:length", "title:characters", "benefit.percent:percent", "benefit.amount_minor:not_used", "min_amount_minor:range",
             "trigger:choice", "priority:range", "exclusion_group:format", "ends_at:range", "max_uses:range"]
        );
        let kind = |kind: &str, more: Value| {
            let mut benefit = json!({"kind": kind, "percent": null});
            merge(&mut benefit, more);
            json!({"benefit": benefit})
        };
        assert_eq!(wrong(kind("vui", json!({}))).await, ["benefit.kind:choice"]);
        assert_eq!(wrong(kind("amount", json!({"max_discount_minor": 5}))).await, ["benefit.amount_minor:required", "benefit.max_discount_minor:not_used"]);
        assert_eq!(wrong(kind("buy_get", json!({"get_quantity": 0}))).await, ["benefit.buy_quantity:required", "benefit.get_quantity:range"]);
        assert_eq!(wrong(kind("tiers", json!({}))).await, ["benefit.tiers:length"]);
        let tiers = json!([{"from_quantity": 3, "percent": "5"}, {"from_quantity": 3, "percent": "5", "price_minor": 1}, {"from_quantity": 4}]);
        assert_eq!(wrong(kind("tiers", json!({"tiers": tiers, "count_by": "x"}))).await,
            ["benefit.count_by:choice", "benefit.tiers.1.from_quantity:order", "benefit.tiers.1:one_of", "benefit.tiers.2:one_of"]);
        let nowhere = Uuid::from_u128(5);
        let targets = json!({"include": [{"kind": "product", "id": nowhere}, {"kind": "variant", "id": nowhere}], "exclude": [{"kind": "brand", "id": nowhere}]});
        assert_eq!(wrong(targets).await, ["include.0.id:not_found", "include.1.id:not_found", "exclude.0.id:not_found"]);
        assert_eq!(wrong(json!({"gifts": [{"kind": "x", "id": nowhere}]})).await, ["gifts.0.kind:choice", "gifts:not_used"]);
        assert_eq!(wrong(json!({"ends_at": "2030-08-31T17:00:00Z"})).await, ["ends_at:range"]);
    })
    .await
    .unwrap();
}

/// Danh sách: lọc theo nút, trạng thái, khoảng ngày, chữ không dấu; phân trang không sót không lặp.
#[tokio::test]
async fn danh_sach_va_loc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let summer = store.runs(json!({"name": "Mùa hè rực rỡ"})).await;
        let tet = store.runs(json!({"name": "Tết", "starts_at": "2026-12-05T00:00:00Z", "ends_at": "2026-12-25T00:00:00Z"})).await;
        let draft = id(&ok(&store, "boss", "POST", ALL_PROGRAMS, Some(json!({"program": plan(json!({"name": "Nháp"}))}))).await);
        let list = async |query: &str| -> Vec<String> {
            let page = call(&store, "boss", "GET", &format!("{ALL_PROGRAMS}?{query}"), None).await.1;
            page["data"].as_array().unwrap_or_else(|| panic!("{page}")).iter().map(id).collect()
        };
        assert_eq!(list("").await, [draft.clone(), tet.clone(), summer.clone()]);
        assert_eq!(list("status=active&order=asc").await, [summer.clone(), tet.clone()]);
        assert_eq!(list("q=mua%20he").await, std::slice::from_ref(&summer));
        assert_eq!(list("from=2026-09-01T00:00:00Z").await, std::slice::from_ref(&tet));
        assert_eq!(list("to=2026-09-01T00:00:00Z&status=active").await, std::slice::from_ref(&summer));
        assert_eq!(list(&format!("org_id={}", Uuid::from_u128(9))).await, Vec::<String>::new());
        refused(&store, "boss", "GET", &format!("{ALL_PROGRAMS}?status=x"), None, (422, "validation_failed")).await;
        let first = call(&store, "boss", "GET", &format!("{ALL_PROGRAMS}?limit=2"), None).await.1;
        let next = text(&first["pagination"]["next_cursor"]);
        assert_eq!(list(&format!("limit=2&cursor={next}")).await, [summer]);
    })
    .await
    .unwrap();
}

/// Số liệu của một chương trình khớp với các đơn thật.
#[tokio::test]
async fn so_lieu_chuong_trinh() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let (program, _) = store.runs_with_code("MUOI", json!({"max_uses": 10, "budget_minor": 100_000}), json!({})).await;
        ok(&store, "boss", "POST", "/promotions/codes", Some(json!({"program_id": program, "code": "KHAC", "terms": {}}))).await;
        let mut orders = Vec::new();
        for _ in 0..3 {
            orders.push(store.guest_buys(&[(&pan, 1)], typed(&["MUOI"])).await);
        }
        store.step(&orders[0], "cancel").await;
        for step in ["confirm", "ship", "deliver"] {
            store.step(&orders[1], step).await;
        }
        let report = get(&store, &format!("{ALL_PROGRAMS}/{program}/report")).await;
        let expected = json!({"program_id": program, "currency": "VND", "held": 1, "used": 1, "released": 1, "discount_minor": 20_000,
            "orders_total_minor": 240_000, "codes": 2, "codes_used": 1, "uses_left": 8, "budget_left_minor": 80_000});
        assert_eq!(report, expected);
        let uses = async |query: &str| call(&store, "boss", "GET", &format!("/promotions/uses?{query}"), None).await.1["data"].as_array().unwrap().len();
        assert_eq!((uses("").await, uses("status=used").await, uses("to=2026-08-20T03:00:00Z").await), (3, 1, 0));
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}
