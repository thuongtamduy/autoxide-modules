//! Sổ lệnh ẩn: dữ liệu vào, chứng cứ, xoá chứng cứ, dọn khi hết hạn, ghi đồng thời, cách ly khách, tool MCP.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::module::Module as _;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::{TestDatabase, leak_check, tool};
use uuid::Uuid;

use super::*;
use crate::restrictions::entity::{Restriction, RestrictionContent};
use crate::tests::{ALL, app, id, ok, on_sale, problems, simple};
use crate::versions::entity::DocumentHolder;

#[tokio::test]
async fn kiem_du_lieu_can_cu_va_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = on_sale(&app, "ada", simple("Một", "MOT")).await;
        let uri = format!("/products/{}/restrictions", id(&made));
        for (change, field) in [
            (json!({"basis": " "}), "basis"),
            (json!({"basis": "a\u{202e}b"}), "basis"),
            (json!({"reason": "khac"}), "reason"),
            (json!({"source": "authority"}), "authority"),
            (json!({"received_at": Timestamp::now() + Duration::from_hours(1)}), "received_at"),
        ] {
            let mut body = complaint();
            body.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            let (status, answer) = send(&app, "ada", "POST", &uri, "*", Some(body)).await;
            assert_eq!(status.as_u16(), 422, "{change}: {answer}");
            assert!(problems(&answer)[0].starts_with(field), "{answer}");
        }
        let stale = send(&app, "ada", "POST", &uri, "\"1\"", Some(complaint())).await.0;
        assert_eq!(stale.as_u16(), 412);
        assert_eq!(page(&app, "/products/mot?locale=vi").await.0, 200, "chưa lệnh nào ẩn");

        let received = Timestamp::now() - Duration::from_hours(2);
        let ask = json!({"source": "authority", "urgent": true, "reason": "illegal", "basis": "KIN-can-cu", "authority": "KIN-co-quan",
            "reference": "KIN-so", "note": "KIN-ghi-chu", "channel": "phone", "received_at": received});
        let done = restrict(&app, &format!("/products/{}", id(&made)), ask).await;
        let due: Timestamp = serde_json::from_value(done["restriction"]["due_at"].clone()).unwrap();
        assert_eq!(due.since(received).as_hours(), 6, "tính từ lúc nhận");
        assert!(!page(&app, "/products/mot?locale=vi").await.1.contains("KIN-"));
        // Theo yêu cầu của cơ quan thì hiện lại phải có căn cứ.
        let up = format!("/restrictions/{}/lift", id(&done["restriction"]));
        assert_eq!(code(&app, "ada", "POST", &up, Some(json!({"lift_reason": "x"}))).await.0, 422);
        assert_eq!(code(&app, "ada", "POST", &up, Some(json!({"lift_reason": " "}))).await.0, 422);
        assert_eq!(lift(&app, &done).await["restriction"]["lift_basis"], "Kết luận 12");
        assert_eq!(page(&app, "/products/mot?locale=vi").await.0, 200);
    })
    .await
    .unwrap();
}

/// Chứng cứ là đúng thứ khách đang thấy lúc ẩn, còn cả khi hàng bị xoá hẳn; xoá được khi có người đòi, chỉ sau khi gỡ; job dọn chỉ xoá lệnh đã
/// gỡ quá 24 tháng.
#[tokio::test]
async fn chung_cu_va_don() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = on_sale(&app, "ada", simple("Bản vi phạm", "MOT")).await;
        let uri = format!("/products/{}", id(&made));
        let old = restrict(&app, &uri, complaint()).await;
        lift(&app, &old).await;
        let fresh = restrict(&app, &uri, complaint()).await;
        let text = json!({"translations": [{"locale": "vi", "name": "Bản đã sửa"}]});
        ok(&app, "PATCH", &uri, Some(text)).await;
        let one = format!("/restrictions/{}", id(&fresh["restriction"]));
        let kept = ok(&app, "GET", &one, None).await;
        assert_eq!(kept["product"]["texts"]["vi"]["name"], "Bản vi phạm", "{kept}");
        assert_eq!(kept["label"]["names"]["vi"], "Bản vi phạm", "{kept}");
        assert_eq!(kept["restriction"]["slugs"]["vi"], "ban-vi-pham", "{kept}");
        assert!(
            !ok(&app, "GET", "/restrictions", None).await.to_string().contains("texts"),
            "danh sách không kéo chứng cứ"
        );
        let erase = format!("{one}/erase-evidence");
        let why = || Some(json!({"erase_reason": "Yêu cầu số 7"}));
        assert_eq!(
            code(&app, "ada", "POST", &erase, why()).await,
            (409, "catalog.restriction_active".to_owned())
        );
        lift(&app, &fresh).await;
        // Tên người đứng tên giấy tờ nằm ở bảng riêng: xoá chứng cứ không xoá nó, vì chứng cứ khác có thể còn cần. Muốn xoá ngay thì
        // `erase-holder`; không thì job dọn xoá khi hết hạn giữ.
        let tenant = app.default_tenant();
        let holder = Uuid::now_v7();
        let holders = async || {
            let read = tenant.db().read_latest();
            read.find::<DocumentHolder>().count().await.unwrap()
        };
        let evidence = |holder: Uuid| {
            let paper = json!({"document_id": holder, "kind": "k", "number": "1", "issuer": "i", "holder_id": holder,
                "issued_on": null, "expires_on": null});
            json!({"label": {"names": {"vi": "Bản vi phạm"}, "lines": [], "statements": [], "min_age": null, "max_per_order": null,
                "exemption": null, "documents": [paper]}, "product": null, "category": null})
            .to_string()
        };
        let cite = async |order: &Value, holder: Uuid| {
            let transaction = tenant.db().begin_write().await.unwrap();
            let row = DocumentHolder {
                id: holder,
                tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
                org_id: Uuid::nil(),
                document_id: holder,
                name: "Người Một".to_owned(),
                erased_at: None,
                erase_reason: None,
            };
            transaction.insert(row).exec().await.unwrap();
            let order: Uuid = id(&order["restriction"]).parse().unwrap();
            let update = transaction.update::<RestrictionContent>();
            let update = update.set(RestrictionContent::CONTENT, Some(evidence(holder)));
            update.filter(RestrictionContent::ID.eq(order)).exec().await.unwrap();
            transaction.commit().await.unwrap();
        };
        cite(&fresh, holder).await;
        assert_eq!(holders().await, 1);
        for _ in 0..2 {
            ok(&app, "POST", &erase, why()).await;
        }
        assert_eq!(holders().await, 1);
        cite(&old, Uuid::now_v7()).await;
        let kept = ok(&app, "GET", &one, None).await;
        assert!(
            !kept.to_string().contains("Bản vi phạm") && !kept.to_string().contains("ban-vi-pham"),
            "{kept}"
        );
        assert_eq!(kept["restriction"]["erase_reason"], "Yêu cầu số 7");

        // Danh mục xoá rồi thì sổ và chứng cứ của nó còn.
        let shelf = crate::tests::categories::category(&app, "Kệ vi phạm", None).await;
        let shelf = format!("/categories/{shelf}");
        let hidden = restrict(&app, &shelf, complaint()).await;
        lift(&app, &hidden).await;
        ok(&app, "DELETE", &shelf, None).await;
        let row = format!("/restrictions/{}", id(&hidden["restriction"]));
        let kept = ok(&app, "GET", &row, None).await;
        assert_eq!(kept["category"]["texts"]["vi"]["name"], "Kệ vi phạm", "{kept}");

        let other = on_sale(&app, "ada", simple("Hai", "HAI")).await;
        let active = restrict(&app, &format!("/products/{}", id(&other)), complaint()).await;
        let long_ago = Timestamp::now() - Duration::from_days(800);
        let transaction = app.default_tenant().db().begin_write().await.unwrap();
        for (one, lifted) in [(&old, true), (&active, false)] {
            let mut update =
                transaction.update::<Restriction>().set(Restriction::CREATED_AT, long_ago);
            if lifted {
                update = update.set(Restriction::LIFTED_AT, Some(long_ago));
            }
            let one: Uuid = id(&one["restriction"]).parse().unwrap();
            update.filter(Restriction::ID.eq(one)).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();
        let kind = crate::restrictions::clean::CLEAN;
        let job = JobContext::for_database(app.database().clone(), kind, Value::Null, 1);
        crate::restrictions::clean::Clean
            .run(&job.declared_by(&crate::module().manifest()))
            .await
            .unwrap();
        assert_eq!(holders().await, 2, "job dọn sổ không động tới tên");
        let clean_names = async || {
            let kind = crate::versions::clean::CLEAN;
            let job = JobContext::for_database(app.database().clone(), kind, Value::Null, 1);
            let job = job.declared_by(&crate::module().manifest());
            crate::versions::clean::Clean.run(&job).await.unwrap();
        };
        clean_names().await;
        assert_eq!(holders().await, 2, "chưa hết hạn giữ");
        app.clock().advance(Duration::from_days(61 * 31));
        clean_names().await;
        assert_eq!(holders().await, 0, "hết hạn, không gì còn trỏ tới");
        let left = ok(&app, "GET", "/restrictions?order=asc", None).await;
        let left: Vec<String> = left.as_array().unwrap().iter().map(id).collect();
        assert_eq!(left, [&fresh, &hidden, &active].map(|one| id(&one["restriction"])));
    })
    .await
    .unwrap();
}

/// Ẩn đúng lúc hàng đang được mở bán lại, và hai người gỡ cùng lúc: luôn là một trong hai thứ tự, không bao giờ lộ hàng.
#[tokio::test]
async fn ghi_dong_thoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = on_sale(&app, "ada", simple("Một", "MOT")).await;
        let uri = format!("/products/{}", id(&made));
        for _ in 0..5 {
            ok(&app, "POST", &format!("{uri}/stop-selling"), None).await;
            let open = format!("{uri}/put-on-sale");
            let (opened, done) = tokio::join!(
                code(&app, "ada", "POST", &open, None),
                restrict(&app, &uri, complaint())
            );
            assert!(opened.0 == 200 || opened.1 == "catalog.product_restricted", "{opened:?}");
            assert_eq!(page(&app, "/products/mot?locale=vi").await.0, 451);
            let up = format!("/restrictions/{}/lift", id(&done["restriction"]));
            let why = || Some(json!({"lift_reason": "x"}));
            let (one, two) = tokio::join!(
                code(&app, "ada", "POST", &up, why()),
                code(&app, "ada", "POST", &up, why())
            );
            let mut both = [one.0, two.0];
            both.sort_unstable();
            assert_eq!(both, [200, 409]);
            if opened.0 != 200 {
                ok(&app, "POST", &open, None).await;
            }
            assert_eq!(page(&app, "/products/mot?locale=vi").await.0, 200);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cach_ly_khach_va_tool() {
    TestDatabase::run(async |test| {
        let names = ALL.map(str::to_owned);
        let bot = Principal::new(Uuid::from_u128(0xb07), names).with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "ada", 1, &ALL)
            .principal_in("acme", "bot", bot)
            .tenant("globex")
            .user_in("globex", "eve", 2, &ALL)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let mark = "Dấu riêng của acme";
        let made = on_sale(&app, "ada", simple(mark, "MOT")).await;
        let mut order = json!({"id": made["id"], "version": "*"});
        order.as_object_mut().unwrap().extend(complaint().as_object().unwrap().clone());
        let client = app.mcp("bot").await.unwrap();
        let done = client.call_tool(tool("catalog.restrict_product", order)).await.unwrap();
        assert_ne!(done.is_error, Some(true), "{done:?}");
        let done = id(&done.structured_content.unwrap()["data"]["restriction"]);
        // Đưa hàng trở lại: agent phải nêu đúng phiên bản, rồi tool tự xin người duyệt.
        let shown = ok_as(&app, "ada", "GET", &format!("/products/{}", id(&made)), None).await;
        for (version, code) in [
            (json!("*"), "kernel.approval_version_required"),
            (shown["version"].clone(), "kernel.approval_pending"),
        ] {
            let up = json!({"id": done, "version": version, "lift_reason": "x"});
            let answer = client.call_tool(tool("catalog.lift_catalog_restriction", up)).await;
            assert_eq!(answer.unwrap().structured_content.unwrap()["code"], code);
        }
        let list =
            client.call_tool(tool("catalog.list_catalog_restrictions", json!({"active": true})));
        let list = list.await.unwrap().structured_content.unwrap();
        assert_eq!(list["data"][0]["restricted_by_kind"], "agent", "{list}");

        let leaks =
            leak_check(&app, "eve", mark, &[("id", done.clone()), ("product_id", id(&made))])
                .await
                .unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        for (method, uri) in [
            ("GET", format!("/restrictions/{done}")),
            ("POST", format!("/restrictions/{done}/lift")),
        ] {
            let body = (method == "POST").then(|| json!({"lift_reason": "x"}));
            assert_eq!(
                code(&app, "eve", method, &uri, body).await,
                (404, "catalog.restriction_not_found".to_owned())
            );
        }
    })
    .await
    .unwrap();
}
