//! Test của giấy tờ, trên cả SQLite và PostgreSQL.

mod files;

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::rules::tests::{World, code, refusal};
use crate::tests::images::{PNG, attached_to, set_public, upload};
use crate::tests::{id, ok, ok_as, problems, public, refused, send};

fn paper(products: &[&Value], more: Value) -> Option<Value> {
    let ids: Vec<String> = products.iter().map(|one| id(one)).collect();
    let mut body =
        json!({"kind": "giay", "number": "GP-123", "issuer": "Sở Y tế", "product_ids": ids});
    for (key, value) in more.as_object().unwrap() {
        body[key] = value.clone();
    }
    Some(body)
}

/// Agent nhập nháp, người xác nhận; tờ đã xác nhận chỉ người sửa, không xoá, thôi dùng thì hàng dựa vào nó bị ngừng bán.
#[tokio::test]
async fn vong_doi_cua_giay_to() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        world.rule(json!({"kind": "document", "document_kind": "giay", "reason": "x"})).await;
        let made = world.draft("Hộp", &[&other]).await;
        let draft = ok_as(app, "bot", "POST", "/documents", paper(&[&made], json!({}))).await;
        assert_eq!(draft["confirmed_at"], Value::Null);
        let uri = format!("/documents/{}", id(&draft));
        assert_eq!(world.blocked(&made).await, ["documents.giay:unconfirmed"]);
        let person = refusal(403, "catalog.person_required");
        assert_eq!(code(app, "bot", "POST", &format!("{uri}/confirm"), None).await, person);
        // Xác nhận đúng bản đã xem: agent sửa sau khi người xem thì bản đó không được xác nhận nhầm.
        let number = |number: &str| Some(json!({"number": number}));
        world.go(app.clock().now() + autoxide_kernel::time::Duration::from_secs(1));
        ok_as(app, "bot", "PATCH", &uri, number("GP-999")).await;
        let version = draft["version"].as_str().unwrap();
        let (status, _) = send(app, "ada", "POST", &format!("{uri}/confirm"), version, None).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        ok(app, "POST", &format!("{uri}/confirm"), None).await;
        world.open(&made).await;
        assert_eq!(code(app, "bot", "PATCH", &uri, number("GP-1")).await, person);
        assert_eq!(
            code(app, "ada", "DELETE", &uri, None).await,
            refusal(409, "catalog.document_confirmed")
        );
        let drop = Some(json!({"remove_product_ids": [id(&made)]}));
        assert_eq!(
            code(app, "ada", "PATCH", &uri, drop).await,
            refusal(409, "catalog.document_in_use")
        );
        assert_eq!(code(app, "bot", "POST", &format!("{uri}/withdraw"), None).await, person);
        ok(app, "POST", &format!("{uri}/withdraw"), None).await;
        let done = refusal(409, "catalog.document_withdrawn");
        assert_eq!(code(app, "ada", "PATCH", &uri, number("GP-1")).await, done);
        world.go(app.clock().now() + autoxide_kernel::time::Duration::from_mins(5));
        world.work().await;
        assert_eq!(world.status(&made).await, "inactive");
        assert_eq!(world.blocked(&made).await, ["documents.giay:expired"]);
        // Nháp thì xoá được; agent thì chờ người duyệt.
        let draft = ok_as(app, "bot", "POST", "/documents", paper(&[], json!({}))).await;
        let own = format!("/documents/{}", id(&draft));
        let version = draft["version"].as_str().unwrap();
        assert_eq!(send(app, "bot", "DELETE", &own, version, None).await.0, StatusCode::ACCEPTED);
        assert_eq!(code(app, "ada", "DELETE", &own, None).await.0, 204);
        for (more, field) in [
            (json!({"issued_on": "2027-02-02"}), "issued_on:range"),
            (json!({"issued_on": "2027-01-02", "expires_on": "2027-01-01"}), "expires_on:range"),
            (json!({"kind": "Sai Mã"}), "kind:format"),
            (json!({"number": ""}), "number:length"),
            (json!({"whole_unit": true}), "product_ids:not_allowed"),
            (json!({"product_ids": [Uuid::now_v7()]}), "product_ids:not_found"),
        ] {
            let body = paper(&[&made], more);
            let answer = refused(app, "POST", "/documents", body, (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [field]);
        }
    })
    .await
    .unwrap();
}

/// File và ghi chú chỉ người có quyền giấy tờ thấy; trang công khai chỉ có số, nơi cấp, ngày của loại giấy phải công khai.
#[tokio::test]
async fn khong_lo_file_va_ghi_chu() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        // Luật buộc công khai hai giấy của nhà thuốc. Quy tắc của cửa hàng thì không công khai được giấy nào: người đặt quy tắc có khi không
        // được xem giấy tờ.
        let medicine = world.grouped("Thuốc", &["medicine-otc"]).await;
        let publish = json!({"kind": "document", "document_kind": "noi-bo", "public": true, "reason": "x"});
        assert_eq!(code(app, "ada", "POST", "/rules", Some(publish)).await.0, 422);
        world.rule(json!({"kind": "document", "document_kind": "noi-bo", "reason": "x"})).await;
        let made = world.draft("Hộp", &[&medicine]).await;
        let lacking = world.blocked(&made).await;
        let label = lacking.iter().filter_map(|one| one.strip_prefix("attributes.")?.split([':', '|']).next());
        world.fill(&made, &label.collect::<Vec<_>>()).await;
        let file = upload(app, "ada", "image/png", PNG).await;
        // File đang công khai, file của người khác, file không phải ảnh / PDF đều bị từ chối.
        set_public(app, &file, true).await;
        let with = |file: &str| {
            let more = json!({"kind": "gcn-kinh-doanh-duoc", "holder": "Nhà thuốc Mẫu", "issued_on": "2026-01-31", "file_id": file, "note": "bí mật nhé"});
            paper(&[&made], more)
        };
        let answer = refused(app, "POST", "/documents", with(&file), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["file_id:public"]);
        set_public(app, &file, false).await;
        let text = upload(app, "ada", "text/plain", b"abc").await;
        let answer = refused(app, "POST", "/documents", with(&text), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["file_id:not_document"]);
        let (status, answer) = send(app, "north", "POST", "/documents", "*", with(&file)).await;
        assert_eq!((status.as_u16(), problems(&answer)), (422, vec!["file_id:not_found".to_owned()]));

        let shown = ok(app, "POST", "/documents", with(&file)).await;
        let hidden = json!({"kind": "noi-bo", "number": "NB-777"});
        ok(app, "POST", "/documents", paper(&[&made], hidden)).await;
        let licence = json!({"kind": "chung-chi-hanh-nghe-duoc", "number": "CC-9", "issued_on": "2026-01-31", "holder": "Người phụ trách"});
        ok(app, "POST", "/documents", paper(&[&made], licence)).await;
        let uri = format!("/documents/{}", id(&shown));
        let attached = attached_to(app, "catalog.document", &id(&shown)).await;
        assert_eq!(attached, std::slice::from_ref(&file));
        world.picture(&made).await;
        world.open(&made).await;
        let (_, page) = public(app, "/products/hop?locale=vi").await;
        let documents = page["data"]["conditions"]["documents"].as_array().unwrap();
        let mut numbers: Vec<_> = documents.iter().map(|one| one["number"].as_str().unwrap()).collect();
        numbers.sort_unstable();
        assert_eq!(numbers, ["CC-9", "GP-123"]);
        let fields: Vec<_> = documents[0].as_object().unwrap().keys().collect();
        assert_eq!(fields, ["expires_on", "holder", "issued_on", "issuer", "kind", "name", "number"]);
        for secret in ["bí mật", "NB-777", "noi-bo", file.as_str(), &id(&shown)] {
            assert!(!page.to_string().contains(secret), "{secret}: {page}");
        }
        // `bob` xem được hàng, không xem được giấy; `dan` có quyền giấy thì tải được file của người khác tải lên, không sửa được.
        for target in ["/documents".to_owned(), uri.clone(), format!("{uri}/file")] {
            assert_eq!(code(app, "bob", "GET", &target, None).await.0, 403, "{target}");
        }
        let full = format!("/api/v1/catalog{uri}/file");
        let got = app.get(&full).token("dan").send().await.unwrap();
        assert_eq!((got.status_code(), got.body()), (StatusCode::OK, PNG));
        let header = |name: &str| got.header(name).to_owned();
        assert!(header("content-disposition").starts_with("attachment"), "{}", header("content-disposition"));
        assert_eq!(header("cache-control"), "no-store");
        assert_eq!(app.get(&full).send().await.unwrap().status_code(), StatusCode::UNAUTHORIZED);
        assert_eq!(code(app, "dan", "PATCH", &uri, Some(json!({"note": "x"}))).await.0, 403);
        // Người khác sửa ghi chú và gửi lại nguyên file đang có: file không phải của họ nhưng cũng không đổi.
        let again = Some(json!({"file_id": file, "note": "mới"}));
        assert_eq!(code(app, "south", "PATCH", &uri, again.clone()).await.0, 404);
        assert_eq!(code(app, "key", "PATCH", &uri, again.clone()).await.0, 403);
        let boss = ok_as(app, "boss", "PATCH", &uri, again).await;
        assert_eq!((&boss["note"], &boss["file_id"]), (&json!("mới"), &json!(file)));
        // "Vì sao chưa bán được" nói thiếu loại giấy nào, không nói số giấy hay ghi chú.
        let report = ok_as(app, "bob", "GET", &format!("/products/{}/sale-readiness", id(&made)), None).await;
        assert!(!report.to_string().contains("GP-123"), "{report}");
        // Bỏ file: gỡ liên kết.
        ok(app, "PATCH", &uri, Some(json!({"file_id": null}))).await;
        assert_eq!(attached_to(app, "catalog.document", &id(&shown)).await, Vec::<String>::new());
        assert_eq!(code(app, "dan", "GET", &format!("{uri}/file"), None).await, refusal(404, "catalog.document_has_no_file"));
    })
    .await
    .unwrap();
}

/// Giấy của nhánh nào dùng cho hàng của nhánh đó; giấy chung của nút trên thì nhánh dưới dùng được.
#[tokio::test]
async fn giay_theo_nhanh() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let other = world.grouped("Khác", &["label-other"]).await;
        world.rule(json!({"kind": "document", "document_kind": "giay", "reason": "x"})).await;
        ok(app, "POST", "/rules/attributes", Some(json!({}))).await;
        let general = ["xuat-xu", "don-vi-chiu-trach-nhiem", "dia-chi-chiu-trach-nhiem"];
        let mut made = Vec::new();
        for (name, org) in [("A1", tree.a1), ("B", tree.b)] {
            let mut body = crate::tests::simple(name, name);
            body["org_id"] = json!(org.as_uuid());
            body["category_ids"] = json!([other]);
            let product = ok(app, "POST", "/products", Some(body)).await;
            made.push(world.fill(&product, &general).await);
        }
        let (of_a1, of_b) = (&made[0], &made[1]);
        // `north` không gắn giấy của A cho hàng của B, không thấy giấy của B.
        let at_a = json!({"org_id": tree.a.as_uuid()});
        let (status, answer) =
            send(app, "north", "POST", "/documents", "*", paper(&[of_a1, of_b], at_a)).await;
        assert_eq!(
            (status.as_u16(), problems(&answer)),
            (422, vec!["product_ids:not_found".to_owned()])
        );
        let whole = json!({"org_id": tree.a.as_uuid(), "whole_unit": true});
        ok_as(app, "north", "POST", "/documents", paper(&[], whole)).await;
        world.open(of_a1).await;
        assert_eq!(world.blocked(of_b).await, ["documents.giay:required"]);
        let at_b = json!({"org_id": tree.b.as_uuid(), "whole_unit": true});
        let hidden = ok_as(app, "south", "POST", "/documents", paper(&[], at_b.clone())).await;
        let uri = format!("/documents/{}", id(&hidden));
        let missing = refusal(404, "catalog.document_not_found");
        for (method, target) in [
            ("GET", uri.clone()),
            ("PATCH", uri.clone()),
            ("DELETE", uri.clone()),
            ("GET", format!("{uri}/file")),
            ("POST", format!("{uri}/confirm")),
            ("POST", format!("{uri}/withdraw")),
        ] {
            let body = (method == "PATCH").then(|| json!({"note": "x"}));
            assert_eq!(
                code(app, "north", method, &target, body).await,
                missing,
                "{method} {target}"
            );
        }
        assert_eq!(
            ok_as(app, "north", "GET", "/documents", None).await.as_array().unwrap().len(),
            1
        );
        assert_eq!(code(app, "north", "POST", "/documents", paper(&[], at_b)).await.0, 403);
        world.open(of_b).await;
    })
    .await
    .unwrap();
}
