//! Cài đặt AI: ai đặt được, phải xác nhận gì, khoá đi đâu và không đi đâu, hai khách không thấy của nhau.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::Duration;

use super::ai_scan::{Drawer, KEY, Robot, Stage, settings, stage};
use super::*;
use crate::ai::provider::{Failure, Halt};
use crate::entity::AiSettings;

fn fields(problem: &Value) -> Vec<&str> {
    let mut fields: Vec<&str> =
        problem["errors"].as_array().unwrap().iter().map(|error| text(error, "field")).collect();
    fields.sort_unstable();
    fields
}

#[tokio::test]
async fn ai_dat_duoc_va_phai_xac_nhan_gi() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        let app = &stage.app;
        // Có `moderation.manage` vẫn chưa đủ: khoá trả tiền là quyền riêng.
        for (method, uri) in
            [("PUT", "/ai"), ("DELETE", "/ai"), ("POST", "/ai/test"), ("POST", "/ai/turn-off")]
        {
            let body = (method == "PUT").then(|| settings(json!({})));
            let (status, _) = send(app, "bob", method, uri, "", body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
        }
        for uri in ["/ai/test", "/ai/turn-off"] {
            let (status, problem) = send(app, "ada", "POST", uri, "", None).await;
            let expected = (StatusCode::CONFLICT, "moderation.ai_not_set_up");
            assert_eq!((status, text(&problem, "code")), expected);
        }
        // Lưu ý phải được xác nhận đúng bản đang có hiệu lực; lần đầu phải có khoá.
        for (change, wrong) in [
            (json!({"accept_notice": null}), vec!["accept_notice"]),
            (json!({"accept_notice": "2020-01-01"}), vec!["accept_notice"]),
            (json!({"api_key": null}), vec!["api_key"]),
            (json!({"api_key": "có dấu và cách"}), vec!["api_key"]),
            (json!({"provider": "https://10.0.0.1"}), vec!["provider"]),
            (json!({"model": "a b"}), vec!["model"]),
            (json!({"model": "", "daily_limit": 0}), vec!["daily_limit", "model"]),
        ] {
            let (status, problem) =
                send(app, "ada", "PUT", "/ai", "", Some(settings(change.clone()))).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{change}: {problem}");
            assert_eq!(fields(&problem), wrong, "{change}");
        }
        assert!(stage.status().await["provider"].is_null());

        let options = ok(app, "bob", "GET", "/ai/options", None).await["data"].clone();
        assert_eq!(options["providers"].as_array().unwrap().len(), 3);
        let version = options["notice"]["version"].clone();
        let on = stage.turn_on(json!({"accept_notice": version})).await;
        assert_eq!((text(&on, "state"), &on["notice_version"]), ("on", &version));
        assert_eq!((text(&on, "key_hint"), &on["daily_limit"]), ("x7Qa", &json!(500)));
        assert!(on["accepted_at"].is_string());
        // Người chỉ xem được thì không thấy cả bốn ký tự cuối.
        let seen = ok(app, "bob", "GET", "/ai", None).await["data"].clone();
        assert_eq!((&seen["has_key"], &seen["key_hint"]), (&json!(true), &Value::Null));

        // Đang bật mà đổi model, trần: không phải xác nhận lại, khoá giữ nguyên.
        let keep = json!({"model": "other", "api_key": null, "accept_notice": null});
        let body = settings(keep);
        let (status, _) = send(app, "ada", "PUT", "/ai", "1", Some(body.clone())).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let (status, answer) =
            send(app, "ada", "PUT", "/ai", text(&on, "version"), Some(body)).await;
        assert_eq!((status, text(&answer["data"], "model")), (StatusCode::OK, "other"));
        // Thêm ảnh: loại dữ liệu mới. Đổi nhà cung cấp: nơi nhận mới, và khoá cũ không được gửi cho hãng khác.
        for (change, wrong) in [
            (json!({"pictures": true}), vec!["accept_notice"]),
            (json!({"provider": "gemini"}), vec!["accept_notice", "api_key"]),
        ] {
            let mut body = settings(change);
            body["api_key"] = Value::Null;
            body["accept_notice"] = Value::Null;
            let (status, problem) = send(app, "ada", "PUT", "/ai", "", Some(body)).await;
            assert_eq!((status, fields(&problem)), (StatusCode::UNPROCESSABLE_ENTITY, wrong));
        }

        // Tắt rồi bật lại: phải xác nhận lại, không phải nhập lại khoá.
        ok(app, "ada", "POST", "/ai/turn-off", None).await;
        stage.save(Uuid::now_v7(), "Hàng XẤU").await;
        assert!(stage.robot.take().is_empty());
        assert_eq!(text(&stage.status().await, "state"), "off");
        let mut again = settings(json!({"api_key": null, "accept_notice": null}));
        let (status, _) = send(app, "ada", "PUT", "/ai", "", Some(again.clone())).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        again["accept_notice"] = version;
        ok(app, "ada", "PUT", "/ai", Some(again)).await;
        stage.wait(Duration::from_secs(31)).await;
        assert_eq!(titles(app, "ada", "").await, ["Hàng XẤU"]);

        // Xoá: khoá, dấu băm, kết quả đều mất; mục chỉ do AI báo đóng lại; làm lần nữa không lỗi.
        for _ in 0..2 {
            let (status, _) = send(app, "ada", "DELETE", "/ai", "", None).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
        }
        settle(app).await;
        assert!(stage.checks().await.is_empty());
        assert_eq!(stage.tenant.db().read_latest().find::<AiSettings>().count().await.unwrap(), 0);
        assert_eq!(
            stage.tenant.db().read_latest().find::<crate::entity::Item>().count().await.unwrap(),
            0
        );
        assert_eq!(stage.status().await["has_key"], json!(false));
    })
    .await
    .unwrap();
}

/// Tác nhân tự động có đủ quyền cũng không bật được, nhưng tắt được; MCP không có tool nào nhận khoá.
#[tokio::test]
async fn chi_nguoi_that_bat_duoc() {
    TestDatabase::run(async |test| {
        let (shelf, robot) = (Arc::new(Shelf::default()), Arc::new(Robot::default()));
        let names = || ALL.iter().map(|name| (*name).to_owned());
        let bot = Principal::new(Uuid::from_u128(0xb07), names()).with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .user("payer", 0x9a, &["moderation.ai"])
            .principal("bot", bot)
            .module(Shop(shelf))
            .module(crate::module_with(robot))
            .build()
            .await
            .unwrap();
        let (status, problem) =
            send(&app, "bot", "PUT", "/ai", "", Some(settings(json!({})))).await;
        let expected = (StatusCode::FORBIDDEN, "moderation.ai_person_required");
        assert_eq!((status, text(&problem, "code")), expected);
        // Chỉ có đúng quyền này: đặt được và thấy kết quả của việc mình vừa làm, không phải 403 sau khi đã ghi xong.
        ok(&app, "payer", "PUT", "/ai", Some(settings(json!({})))).await;
        assert_eq!(tool(&app, "ada", "get_ai_settings", json!({})).await["state"], json!("on"));
        assert_eq!(tool(&app, "bot", "test_ai", json!({})).await["works"], json!(true));
        let options = tool(&app, "bot", "list_ai_options", json!({})).await;
        assert!(options["notice"]["points"].as_array().unwrap().len() > 3);
        assert_eq!(tool(&app, "bot", "turn_off_ai", json!({})).await["state"], json!("off"));
        let tools = app.mcp("ada").await.unwrap().list_all_tools().await.unwrap();
        for one in tools.iter().filter(|one| one.name.contains("_ai")) {
            let input = serde_json::to_string(&one.input_schema).unwrap();
            assert!(!input.contains("key"), "{}: {input}", one.name);
        }
    })
    .await
    .unwrap();
}

/// Khoá không có ở câu trả lời nào, event nào, dòng nào của database, thông báo lỗi nào.
#[tokio::test]
async fn khoa_khong_lo_o_dau() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        let app = &stage.app;
        let mut said = vec![stage.turn_on(json!({})).await];
        for change in [json!({"model": "a b"}), json!({"api_key": format!("{KEY} {KEY}")})] {
            said.push(send(app, "ada", "PUT", "/ai", "", Some(settings(change))).await.1);
        }
        said.push(send(app, "ada", "PUT", "/ai", "", Some(json!({"api_key": KEY}))).await.1);
        for failure in [Failure::Halt(Halt::Key), Failure::Broken] {
            stage.robot.say(Err(failure));
            said.push(ok(app, "ada", "POST", "/ai/test", None).await);
        }
        stage.save(Uuid::now_v7(), "Món XẤU").await;
        said.push(stage.status().await);
        said.push(ok(app, "ada", "GET", "/items", None).await);
        for answer in &said {
            assert!(!answer.to_string().contains("MARKER"), "{answer}");
        }
        let (app, tenant) = (&stage.app, &stage.tenant);
        let everything = dump(app).await;
        assert!(everything.contains("moderation.ai_changed"), "có đọc bảng event");
        assert!(!everything.contains("MARKER"));
        // Vẫn mở lại được, chỉ với đúng khách và đúng dòng.
        let row = stage.row().await;
        assert!(autoxide_kernel::secret::is_sealed(&row.api_key));
        assert!(!row.api_key.contains(&tenant.id().to_string()));
        assert!(stage.robot.take().iter().all(|call| call.key == KEY));
    })
    .await
    .unwrap();
}

/// Mỗi khách một cài đặt: khách không bật thì không gửi gì, và không thấy gì của khách kia.
#[tokio::test]
async fn hai_khach_khong_dinh_nhau() {
    TestDatabase::run(async |test| {
        let (shelf, robot) = (Arc::new(Shelf::default()), Arc::new(Robot::default()));
        let app = TestApp::builder(test)
            .tenant("acme")
            .tenant("beta")
            .user_in("acme", "ann", 0xa, &ALL)
            .user_in("beta", "ben", 0xb, &ALL)
            .module(Shop(shelf.clone()))
            .module(crate::module_with(robot.clone()))
            .build()
            .await
            .unwrap();
        app.clock().set(autoxide_kernel::time::Timestamp::now());
        let (acme, beta) = (app.tenant("acme").await.unwrap(), app.tenant("beta").await.unwrap());
        ok(&app, "ann", "PUT", "/ai", Some(settings(json!({"daily_limit": 1})))).await;
        for tenant in [&acme, &beta] {
            let org = root_of(tenant.id()).as_uuid();
            let id = shelf.put(tenant, org, &format!("XẤU của {}", tenant.slug()));
            saved(tenant, id).await;
        }
        settle(&app).await;
        app.clock().advance(Duration::from_secs(31));
        settle(&app).await;
        let calls = robot.take();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].data.contains("acme"));
        assert_eq!(titles(&app, "ann", "").await, ["XẤU của acme"]);
        assert_eq!(titles(&app, "ben", "").await, Vec::<String>::new());
        let other = ok(&app, "ben", "GET", "/ai", None).await["data"].clone();
        assert_eq!((&other["provider"], &other["used_today"]), (&Value::Null, &json!(0)));
        // Hết lượt của khách này không ăn vào khách kia.
        let key = KEY.replace("000000", "222222");
        ok(&app, "ben", "PUT", "/ai", Some(settings(json!({"api_key": key})))).await;
        settle(&app).await;
        app.clock().advance(Duration::from_secs(31));
        settle(&app).await;
        let calls = robot.take();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].data.contains("beta") && calls[0].key == key);
        // Dòng cài đặt chép tay sang khách khác thì khoá không mở được: ngừng, không gọi.
        let stolen = acme.db().read_latest().find::<AiSettings>().one().await.unwrap().unwrap();
        let mine = beta.db().read_latest().find::<AiSettings>().one().await.unwrap().unwrap();
        let write = beta.db().begin_write().await.unwrap();
        let update = write.update::<AiSettings>().filter(AiSettings::ID.eq(mine.id));
        update.set(AiSettings::API_KEY, stolen.api_key).exec().await.unwrap();
        write.commit().await.unwrap();
        let answer = ok(&app, "ben", "POST", "/ai/test", None).await;
        assert_eq!(answer["data"]["problem"], json!("key"));
        assert!(robot.take().is_empty());
    })
    .await
    .unwrap();
}

/// Tách khách: khoá ở lại, kết quả AI đi theo hàng, khách mới chưa bật gì.
#[tokio::test]
async fn tach_khach_khoa_o_lai() {
    TestDatabase::run(async |test| {
        let (shelf, robot) = (Arc::new(Shelf::default()), Arc::new(Robot::default()));
        let names = || ALL.iter().map(|name| (*name).to_owned());
        let boss = || Principal::new(Uuid::from_u128(0xada), names());
        let app = TestApp::builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "boss", boss())
            .module(Shop(shelf.clone()))
            .module(crate::module_with(robot.clone()))
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let north = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        let top = OrgTree::insert_root(&write, acme.id()).await.unwrap();
        OrgTree::insert(&write, acme.id(), north, top, 8).await.unwrap();
        write.commit().await.unwrap();
        ok(&app, "boss", "PUT", "/ai", Some(settings(json!({})))).await;
        let gone = shelf.put(&acme, north.as_uuid(), "Hàng XẤU");
        saved(&acme, gone).await;
        settle(&app).await;
        app.clock().advance(Duration::from_secs(31));
        settle(&app).await;
        assert_eq!(robot.take().len(), 1);
        // Hàng chuyển nút mà không đổi chữ: dòng của AI đi theo, không gọi lại.
        for unit in [top.as_uuid(), north.as_uuid()] {
            shelf.set(&acme, gone, unit, "Hàng XẤU", "");
            saved(&acme, gone).await;
            settle(&app).await;
            let row = acme.db().read_latest().find::<crate::entity::AiCheck>().one().await;
            assert_eq!(row.unwrap().unwrap().org_id, unit);
        }
        assert!(robot.take().is_empty());
        shelf.send(&acme, "north", &[gone], &[]);
        let fresh = app.split_tenant("acme", north, "north", "spare").await.unwrap();
        settle(&app).await;
        assert_eq!(fresh.db().read_latest().find::<AiSettings>().count().await.unwrap(), 0);
        let rows = fresh.db().read_latest().find::<crate::entity::AiCheck>().all().await.unwrap();
        assert_eq!((rows.len(), rows[0].record_id), (1, gone));
        assert!(!rows[0].verdicts().unwrap().is_empty());
        let items = fresh.db().read_latest().find::<crate::entity::Item>().count().await.unwrap();
        assert_eq!(items, 1);
        assert!(robot.take().is_empty());
        assert_eq!(acme.db().read_latest().find::<AiSettings>().count().await.unwrap(), 1);
    })
    .await
    .unwrap();
}

/// Khách `acme` ở database riêng, để gộp được vào `beta`.
async fn two(test: &TestDatabase) -> (TestApp, Arc<Shelf>, Arc<Robot>, [TenantContext; 2]) {
    let (shelf, robot) = (Arc::new(Shelf::default()), Arc::new(Robot::default()));
    let app = TestApp::builder(test)
        .tenant_dedicated("acme")
        .tenant("beta")
        .user_in("acme", "ann", 0xa, &ALL)
        .user_in("beta", "ben", 0xb, &ALL)
        .module(Shop(shelf.clone()))
        .module(crate::module_with(robot.clone()))
        .build()
        .await
        .unwrap();
    app.clock().set(autoxide_kernel::time::Timestamp::now());
    let tenants = [app.tenant("acme").await.unwrap(), app.tenant("beta").await.unwrap()];
    for tenant in &tenants {
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        write.commit().await.unwrap();
    }
    (app, shelf, robot, tenants)
}

/// Gộp khách: khoá không sang bên nhận, kể cả khi bên nhận chưa từng đặt gì; không ai bên đó đã đồng ý gửi dữ liệu đi.
#[tokio::test]
async fn gop_khach_khoa_khong_sang() {
    TestDatabase::run(async |test| {
        let (app, shelf, robot, [_, beta]) = two(test).await;
        ok(&app, "ann", "PUT", "/ai", Some(settings(json!({})))).await;
        settle(&app).await;
        shelf.put(&beta, root_of(beta.id()).as_uuid(), "Hàng của beta XẤU");
        app.merge_tenant("acme", "beta", root_of(beta.id())).await.unwrap();
        settle(&app).await;
        app.clock().advance(Duration::from_mins(5));
        settle(&app).await;
        assert!(robot.take().is_empty());
        let status = ok(&app, "ben", "GET", "/ai", None).await["data"].clone();
        assert_eq!((text(&status, "state"), &status["has_key"]), ("off", &json!(false)));
    })
    .await
    .unwrap();
}

/// Hai bên cùng bật; bên bị gộp còn việc chờ tới hôm sau vì hết lượt: việc đó sang bên nhận thì được làm, bằng khoá của bên nhận.
#[tokio::test]
async fn gop_khach_viec_dang_cho_duoc_lam_tiep() {
    TestDatabase::run(async |test| {
        let (app, shelf, robot, [acme, beta]) = two(test).await;
        ok(&app, "ann", "PUT", "/ai", Some(settings(json!({"daily_limit": 1})))).await;
        let key = KEY.replace("000000", "222222");
        ok(&app, "ben", "PUT", "/ai", Some(settings(json!({"api_key": key})))).await;
        let org = root_of(acme.id()).as_uuid();
        let ids = [shelf.put(&acme, org, "Một XẤU"), shelf.put(&acme, org, "Hai XẤU")];
        for id in ids {
            saved(&acme, id).await;
        }
        settle(&app).await;
        app.clock().advance(Duration::from_secs(31));
        settle(&app).await;
        assert_eq!(robot.take().len(), 1);
        shelf.send(&acme, "beta", &ids, &[]);
        app.merge_tenant("acme", "beta", root_of(beta.id())).await.unwrap();
        settle(&app).await;
        app.clock().advance(Duration::from_secs(31));
        settle(&app).await;
        let calls = robot.take();
        assert!(calls.len() == 1 && calls[0].key == key, "{}", calls.len());
        assert_eq!(titles(&app, "ben", "").await.len(), 2);
    })
    .await
    .unwrap();
}

/// `privacy` của core biết dữ liệu đang được gửi cho ai, chỉ khi đang gửi.
#[tokio::test]
async fn khai_ben_xu_ly_du_lieu() {
    TestDatabase::run(async |test| {
        let stage: Stage = stage(test).await;
        let _: &Arc<Drawer> = &stage.drawer;
        assert!(processors(&stage).await.is_empty());
        stage.turn_on(json!({"pictures": true})).await;
        let found = processors(&stage).await;
        assert_eq!((found[0].key.as_str(), found[0].name.as_str()), ("moderation.ai", "OpenAI"));
        assert_eq!(found[0].data, ["free_text", "name", "image"]);
        assert!(found[0].outside("VN"));
        // Chưa biết máy chủ ở đâu thì coi như ra nước ngoài, để cửa hàng phải hỏi.
        stage.turn_on(json!({"provider": "fpt"})).await;
        assert!(processors(&stage).await[0].outside("VN"));
        ok(&stage.app, "ada", "POST", "/ai/turn-off", None).await;
        assert!(processors(&stage).await.is_empty());
    })
    .await
    .unwrap();
}

async fn processors(stage: &Stage) -> Vec<autoxide_kernel::privacy::Processor> {
    use autoxide_kernel::privacy::DataProcessors as _;
    crate::ai::alert::Receivers.processors(&stage.tenant).await.unwrap()
}
