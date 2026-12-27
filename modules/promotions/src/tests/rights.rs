//! Quyền, nút, AI agent, và lúc module bị tắt hay gói của khách không có nó.
use std::sync::Mutex;

use autoxide_kernel::access::{ActorKind, Principal, Scope};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantAccess, TenantEntitlements,
};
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

/// Gói của khách: `false`, không có `promotions`.
#[derive(Default)]
struct Without(Mutex<bool>);

#[autoxide_kernel::async_trait]
impl Entitlements for Without {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let mut plan = TenantEntitlements::unrestricted();
        if *self.0.lock().unwrap() {
            plan = TenantEntitlements::limited(
                TenantAccess::Full,
                Default::default(),
                Default::default(),
                Default::default(),
            );
            for name in ["content", "catalog", "customers", "inventory", "orders"] {
                plan = plan.enable_module(name);
            }
        }
        Ok(Arc::new(plan))
    }
    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

struct Planned {
    app: TestApp,
    acme: TenantContext,
    plans: Arc<Without>,
    goods: String,
    root: Uuid,
}

async fn planned(test: &TestDatabase) -> Planned {
    let plans = Arc::new(Without::default());
    let app = builder(test)
        .tenant("acme")
        .user_in("acme", "boss", BOSS, &everything())
        .provide::<dyn Entitlements>(plans.clone())
        .build()
        .await
        .unwrap();
    app.clock().set(at(OPENING));
    let acme = app.tenant("acme").await.unwrap();
    let root = root_of(acme.id()).as_uuid();
    settle_in(&app, root, json!({})).await;
    let (_, goods) = goods_at(&app, "DV", 100_000, None, json!({"kind": "service"})).await;
    Planned { app, acme, plans, goods, root }
}

impl Planned {
    fn off(&self, off: bool) {
        *self.plans.0.lock().unwrap() = off;
    }
    async fn sells(&self, key: &str, change: Value) -> Value {
        let mut body = json!({"key": key, "org_id": self.root, "name": "Ada Example", "phone": "0912345678",
            "lines": [{"variant_id": self.goods, "quantity": 1}], "payment_method": "cod"});
        merge(&mut body, change);
        let order = ok(&self.app, "boss", "POST", "/orders", Some(body)).await;
        ok(&self.app, "boss", "GET", &format!("/orders/{}", id(&order)), None).await
    }
}

/// Gói của khách không có `promotions`: endpoint 403 nên cửa hàng không dừng được, mà đơn vẫn được giảm.
#[tokio::test]
async fn goi_khong_co_module_thi_khong_giam() {
    TestDatabase::run(async |test| {
        let shop = planned(test).await;
        let program = runs_at(&shop.app, shop.root, json!({})).await;
        shop.off(true);
        let end = call(
            &shop.app,
            "boss",
            "POST",
            &format!("/promotions/programs/{program}/end"),
            Some(json!({"reason": "other"})),
        )
        .await;
        assert_eq!((end.0.as_u16(), &end.1["code"]), (403, &json!("module_not_enabled")));
        let order = shop.sells("1", json!({})).await;
        assert_eq!(minor(&order["amounts"], "discount_minor"), 0);
    })
    .await
    .unwrap();
}

/// Khách bị xoá, gộp trong lúc module bị gói tắt: bật lại thì không ai bù, người mua được thêm lượt, dấu của người đã xoá còn đó.
#[tokio::test]
async fn event_lo_khi_tat_duoc_khop_lai() {
    TestDatabase::run(async |test| {
        let shop = planned(test).await;
        let app = &shop.app;
        let program = runs_at(app, shop.root, json!({"max_uses_per_buyer": 1})).await;
        let customer = async |name: &str| {
            let body =
                json!({"org_id": shop.root, "name": name, "email": format!("{name}@example.com")});
            id(&ok(app, "boss", "POST", "/customers", Some(body)).await)
        };
        let (one, two, three) =
            (customer("mot").await, customer("hai").await, customer("ba").await);
        let first = shop.sells("1", json!({"customer_id": one})).await;
        let third = shop.sells("3", json!({"customer_id": three})).await;
        assert_eq!(minor(&first["amounts"], "discount_minor"), 10_000);
        drain(app).await;
        shop.off(true);
        let merge = json!({"source_id": one, "source_version": "*"});
        ok(app, "boss", "POST", &format!("/customers/{two}/merge"), Some(merge)).await;
        ok(app, "boss", "DELETE", &format!("/customers/{three}"), None).await;
        ok(
            app,
            "boss",
            "POST",
            &format!("/orders/{}/cancel", id(&third)),
            Some(json!({"reason": "other"})),
        )
        .await;
        for _ in 0..3 {
            app.run_jobs().await.unwrap();
            app.deliver_events().await.unwrap();
        }
        shop.off(false);
        pass(app, Duration::from_hours(2)).await;
        crate::jobs::check_all(&service(app), &shop.acme).await.unwrap();
        let read = shop.acme.db().read_latest();
        let left = read
            .find::<Use>()
            .filter(Use::CUSTOMER_ID.eq(Some(uuid(&three))))
            .count()
            .await
            .unwrap();
        let again = shop.sells("2", json!({"customer_id": two})).await;
        let seen = ok(app, "boss", "GET", &format!("/promotions/programs/{program}"), None).await;
        assert_eq!(
            (minor(&again["amounts"], "discount_minor"), left),
            // Hồ sơ của người thứ ba bị xoá mà đơn còn nêu nó: ID không dẫn tới đâu, để nguyên như ở đơn, vì hồ sơ không thấy được cũng có thể đang ở khách khác.
            (0, 1),
            "used_count {}",
            seen["used_count"]
        );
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

/// Gói bỏ `promotions` giữa chừng: đơn huỷ lúc đó không trả lượt; bật lại thì bao lâu mới khớp.
#[tokio::test]
async fn huy_don_luc_goi_tat() {
    TestDatabase::run(async |test| {
        let shop = planned(test).await;
        let app = &shop.app;
        let program = runs_at(app, shop.root, json!({"max_uses": 1})).await;
        let order = shop.sells("1", json!({})).await;
        drain(app).await;
        shop.off(true);
        ok(
            app,
            "boss",
            "POST",
            &format!("/orders/{}/cancel", id(&order)),
            Some(json!({"reason": "other"})),
        )
        .await;
        for _ in 0..4 {
            app.run_jobs().await.unwrap();
            app.deliver_events().await.unwrap();
        }
        shop.off(false);
        let used = async || {
            minor(
                &ok(app, "boss", "GET", &format!("/promotions/programs/{program}"), None).await,
                "used_count",
            )
        };
        let mut seen = vec![used().await];
        pass(app, Duration::from_hours(3)).await;
        seen.push(used().await);
        crate::jobs::check_all(&service(app), &shop.acme).await.unwrap();
        seen.push(used().await);
        assert_eq!(audit_tenant(&shop.acme).await, 0);
        assert_eq!(seen[1], 0, "{seen:?}");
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
        crate::jobs::check_all(&service(&app), &app.default_tenant()).await.unwrap();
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
