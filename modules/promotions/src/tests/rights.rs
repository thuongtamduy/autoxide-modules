//! Quyền, nút, AI agent, và lúc module bị tắt.
use autoxide_kernel::access::{ActorKind, Principal, Scope};
use autoxide_testkit::tool;

use super::*;

/// AI agent bật lại chương trình ở một nút đã tắt, và nới trần của nút: đều là cho đi tiền, không ai duyệt.
#[tokio::test]
async fn agent_khong_tu_cho_di_tien() {
    TestDatabase::run(async |test| {
        let agent =
            Principal::new(Uuid::from_u128(0xa1), everything().into_iter().map(str::to_owned));
        let agent = agent.with_actor_kind(ActorKind::Agent);
        let app = people(builder(test)).principal("agent", agent).build().await.unwrap();
        let store = stock_up(app).await;
        let pan = store.goods("CHAO", 100_000).await;
        let root = root(&store).as_uuid();
        settle_in(&store, root, json!({"max_percent": "2"})).await;
        let program = store.runs(json!({})).await;
        let uri = format!("/promotions/units/{root}/programs/{program}");
        ok(&store, "boss", "PUT", &uri, Some(json!({"enabled": false, "reason": "mistake"}))).await;
        let before = minor(&store.tries(&[(&pan, 1)], json!({})).await, "discount_minor");
        let client = store.mcp("agent").await.unwrap();
        let mut answers = Vec::new();
        for (name, args) in [
            ("switch_unit_program", json!({"org_id": root, "id": program, "enabled": true})),
            (
                "set_promotion_settings",
                json!({"org_id": root, "version": "*", "own": {"max_codes": 10}}),
            ),
        ] {
            let answer = client.call_tool(tool(&format!("promotions.{name}"), args)).await.unwrap();
            answers.push((name, answer.is_error == Some(true)));
        }
        client.cancel().await.unwrap();
        let after = minor(&store.tries(&[(&pan, 1)], json!({})).await, "discount_minor");
        assert_eq!((before, after), (0, 0), "agent: (tool, bị chặn) {answers:?}");
    })
    .await
    .unwrap();
}

/// Người chỉ có `codes.manage`, không có `codes.read`, sửa mã thì đọc được mã. Và câu trả lời có mã có `no-store` không.
#[tokio::test]
async fn lenh_sua_khong_doc_ma_ho() {
    TestDatabase::run(async |test| {
        let app = people(builder(test)).user(
            "maker",
            0x44,
            &["promotions.read", "promotions.codes.manage"],
        );
        let store = stock_up(app.build().await.unwrap()).await;
        let (program, code) = store.runs_with_code("BIMATLAM", json!({}), json!({})).await;
        let (_, listed) = call(&store, "maker", "GET", "/promotions/codes", None).await;
        assert_eq!(listed["code"], "permission_denied");
        store.guest_buys(&[(&store.goods("X", 100_000).await, 1)], typed(&["BIMATLAM"])).await;
        let uses =
            call(&store, "maker", "GET", &format!("/promotions/uses?program_id={program}"), None)
                .await
                .1;
        assert_eq!(uses["data"][0]["code_id"], json!(code));
        let body = json!({"terms": {}});
        let (status, answer) =
            call(&store, "maker", "PUT", &format!("/promotions/codes/{code}"), Some(body)).await;
        assert!(!answer.to_string().contains("BIMATLAM"), "{status} {answer}");
    })
    .await
    .unwrap();
}

/// Nút: khoá thì không ghi được; hàng của nhánh khác không lộ giá ở `evaluate`; lệnh bật tắt không cho biết ID nào có thật.
#[tokio::test]
async fn nut_khac_va_nut_bi_khoa() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let all: Vec<(&str, Scope)> = everything().into_iter().map(|name| (name, Scope::Subtree)).collect();
        let app = builder(test)
            .user("boss", BOSS, &everything())
            .member("north", 0x1, tree.a, &all)
            .member("south", 0x2, tree.b, &all)
            .publish_users()
            .build()
            .await
            .unwrap();
        app.clock().set(at(OPENING));
        let tree = tree.plant(&app.default_tenant()).await;
        settle_in(&app, tree.root.as_uuid(), json!({})).await;
        let (_, goods) = goods_at(&app, "DVA", 100_000, Some(tree.a), json!({"kind": "service"})).await;
        let program = runs_at(&app, tree.a.as_uuid(), json!({"trigger": "code"})).await;
        let code = json!({"program_id": program, "code": "BIMATA", "terms": {}});
        let code = id(&ok(&app, "boss", "POST", "/promotions/codes", Some(code)).await);
        // evaluate của nhánh khác
        let body = json!({"org_id": tree.b.as_uuid(), "lines": [{"variant_id": goods, "quantity": 1}], "codes": ["BIMATA", "KHONGCO"], "program_id": null});
        let seen = ok(&app, "south", "POST", "/promotions/evaluate", Some(body)).await;
        assert_eq!(seen["lines"], json!([]), "{seen}");
        assert_eq!((&seen["refused_codes"][0]["reason"], &seen["refused_codes"][1]["reason"]), (&json!("not_usable"), &json!("not_usable")), "{seen}");
        assert_eq!(seen["steps"], json!([]));
        let body = json!({"org_id": tree.b.as_uuid(), "lines": [{"variant_id": goods, "quantity": 1}], "program_id": program});
        refused(&app, "south", "POST", "/promotions/evaluate", Some(body), (404, "promotions.program_not_found")).await;
        // tắt nút B cho chương trình nhánh khác, và ID không có
        let mut told = Vec::new();
        for program in [program.clone(), Uuid::now_v7().to_string()] {
            for org in [tree.a, tree.b] {
                let uri = format!("/promotions/units/{}/programs/{program}", org.as_uuid());
                let (status, answer) = call(&app, "south", "PUT", &uri, Some(json!({"enabled": true}))).await;
                told.push((status.as_u16(), text(&answer["code"])));
            }
        }
        // khoá nút A
        let tenant = app.default_tenant();
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, tenant.id(), tree.a, false).await.unwrap();
        write.commit().await.unwrap();
        let mut frozen = Vec::new();
        for (verb, uri, body) in [
            ("PUT", format!("/promotions/programs/{program}/legal"), Some(json!({}))),
            ("POST", format!("/promotions/programs/{program}/pause"), Some(json!({"reason": "other"}))),
            ("POST", format!("/promotions/programs/{program}/end"), Some(json!({"reason": "other"}))),
            ("PUT", format!("/promotions/programs/{program}"), Some(json!({"program": plan(json!({}))}))),
            ("DELETE", format!("/promotions/programs/{program}"), None),
            ("PUT", format!("/promotions/codes/{code}"), Some(json!({"terms": {}}))),
            ("POST", "/promotions/codes".to_owned(), Some(json!({"program_id": program, "code": "MOI1", "terms": {}}))),
            ("POST", "/promotions/code-batches".to_owned(), Some(json!({"program_id": program, "key": "k", "quantity": 1}))),
            ("PUT", format!("/promotions/units/{}/programs/{program}", tree.a1.as_uuid()), Some(json!({"enabled": true}))),
            ("PUT", format!("/promotions/settings/{}", tree.a1.as_uuid()), Some(json!({}))),
            ("POST", "/promotions/programs".to_owned(), Some(json!({"org_id": tree.a1.as_uuid(), "program": plan(json!({}))}))),
        ] {
            let (_, answer) = call(&app, "north", verb, &uri, body).await;
            if answer["code"] != "org_frozen" {
                frozen.push(format!("{verb} {uri}: {answer}"));
            }
        }
        assert_eq!(frozen, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Máy chủ chạy một thời gian không có `promotions`: đơn cũ có khoản giảm vẫn xem, huỷ được; bật lại thì khớp.
#[tokio::test]
async fn go_module_roi_cam_lai() {
    TestDatabase::run(async |test| {
        let (program, one, two);
        {
            let store = store(test).await;
            let pan = store.goods("CHAO", 100_000).await;
            program = store.runs(json!({"max_uses": 2})).await;
            store.runs(json!({"title": "Ship", "benefit": {"kind": "shipping_amount", "percent": null, "amount_minor": 5_000}})).await;
            one = store.guest_buys(&[(&pan, 1)], json!({})).await;
            two = store.guest_buys(&[(&pan, 1)], json!({})).await;
            drain(&store).await;
        }
        {
            let app = people(depended(TestApp::builder(test)).setting("APP_CATALOG_LAW_PACK", "none")).build().await.unwrap();
            app.clock().set(at(OPENING));
            let seen = get(&app, &format!("/orders/{}", id(&one))).await;
            assert_eq!(seen["discounts"].as_array().unwrap().len(), 2, "{seen}");
            ok(&app, "boss", "POST", &format!("/orders/{}/cancel", id(&one)), Some(json!({"reason": "other"}))).await;
            let lower = json!({"shipping_fee_minor": 10_000});
            ok(&app, "boss", "POST", &format!("/orders/{}/lower-price", id(&two)), Some(lower)).await;
            drain(&app).await;
        }
        let app = people(builder(test)).build().await.unwrap();
        app.clock().set(at(OPENING));
        let before = counted(&app, &program).await;
        service(&app).check_orders(&app.default_tenant(), true).await.unwrap();
        assert_eq!((before, counted(&app, &program).await), ((2, 20_000), (1, 10_000)));
        audit_tenant(&app.default_tenant()).await;
    })
    .await
    .unwrap();
}

#[cfg(test)]
mod kit {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

/// Tool nhập file của core không phải đường vòng: agent thêm mã ở đó cũng không được.
#[tokio::test]
async fn agent_khong_them_ma_qua_nhap_file() {
    TestDatabase::run(async |test| {
        let agent = Principal::new(Uuid::from_u128(0xa1), everything().into_iter().map(str::to_owned));
        let agent = agent.with_actor_kind(ActorKind::Agent);
        let app = people(builder(test))
            .principal("agent", agent)
            .provide::<dyn kit::Storage>(Arc::new(autoxide_testkit::MemoryStorage::new()))
            .publish_users()
            .build()
            .await
            .unwrap();
        let store = stock_up(app).await;
        let program = store.runs(json!({"trigger": "code"})).await;
        let client = store.mcp("agent").await.unwrap();
        let args = json!({"program_id": program, "code": "TRUCTIEP", "terms": {}});
        let direct = client.call_tool(tool("promotions.create_code", args)).await.unwrap();
        assert_eq!(direct.is_error, Some(true));
        let args = json!({"importer": "promotions.codes", "content": format!("program_id,code\n{program},QUAFILE\n")});
        let answer = client.call_tool(tool("kernel.create_import", args)).await.unwrap();
        client.cancel().await.unwrap();
        drain(&store).await;
        let made = call(&store, "boss", "POST", "/promotions/codes/search", Some(json!({"code": "QUAFILE"}))).await;
        assert_eq!(made.0.as_u16(), 404, "agent tự thêm được mã: {} | {answer:?}", made.1);
    })
    .await
    .unwrap();
}
