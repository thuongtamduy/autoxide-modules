//! Hàng số với module `files` thật của core: file bán không lộ ở đâu, ai được tải bản nào, thay / thôi bán / thu hồi, tách khách.

use std::collections::BTreeSet;

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::root_of;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse};
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Catalog, DigitalGoods, DigitalPurchase, DigitalUpdates};
use crate::tests::concurrency::race;
use crate::tests::images::{set_public, upload};
use crate::tests::tools::{call, done};
use crate::tests::{ALL, Tree, id, ok, ok_as, on_sale, problems, public, refused, send, simple};

const PDF: &[u8] = b"%PDF-1.4 ban mot";
const PDF_2: &[u8] = b"%PDF-1.4 ban hai, sua loi";
const PDF_3: &[u8] = b"%PDF-1.4 phu luc";

/// `ada` mọi quyền; `cam` sửa hàng nhưng không có quyền với file bán; `bob` chỉ xem hàng. Có `publish_users` để job xuất file chạy bằng quyền của họ.
pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    let mut ada = ALL.to_vec();
    ada.extend(["files.upload", "files.share", "files.share_permanent"]);
    TestApp::builder(test)
        .user("ada", 0xada, &ada)
        .user("cam", 0xca3, &["catalog.read", "catalog.write", "files.upload"])
        .user("bob", 0xb0b, &["catalog.read", "files.upload"])
        .publish_users()
        .module(autoxide_files::module())
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

pub(crate) fn book(name: &str, sku: &str) -> Value {
    let mut body = simple(name, sku);
    body["kind"] = json!("digital");
    body
}

fn slot(product: &Value) -> String {
    format!("/products/{}/variants/{}/digital-files", id(product), id(&product["variants"][0]))
}

/// Tải lên một PDF rồi thêm vào biến thể đầu của `product`; trả (ID file của `files`, dòng của phiên bản mới).
pub(crate) async fn give(
    app: &TestApp,
    product: &Value,
    content: &[u8],
    item: Option<&Value>,
) -> (String, Value) {
    let file = upload(app, "ada", "application/pdf", content).await;
    let body = json!({"file_id": file, "item_id": item});
    ok(app, "POST", &slot(product), Some(body)).await;
    (file, versions(app, product).await.remove(0))
}

/// Các phiên bản của biến thể đầu, mới trước.
async fn versions(app: &TestApp, product: &Value) -> Vec<Value> {
    let (status, page) = send(app, "ada", "GET", &slot(product), "*", None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    page["data"].as_array().unwrap().clone()
}

async fn download(app: &TestApp, who: &str, product: &Value, version: &Value) -> TestResponse {
    let uri = format!("/api/v1/catalog{}/{}/content", slot(product), id(version));
    app.get(&uri).token(who).send().await.unwrap()
}

pub(crate) async fn goods(app: &TestApp, product: &Value) -> DigitalGoods {
    let catalog = app.api::<dyn Catalog>().unwrap();
    let ids: [Uuid; 1] = [id(&product["variants"][0]).parse().unwrap()];
    catalog.digital_goods(&app.default_tenant(), &ids).await.unwrap().remove(0)
}

/// Nội dung người đã mua `bought` nhận khi tải `file`.
async fn fetch(
    app: &TestApp,
    bought: &[Uuid],
    updates: DigitalUpdates,
    file: Uuid,
) -> Result<Vec<u8>, Error> {
    let catalog = app.api::<dyn Catalog>().unwrap();
    let purchase = DigitalPurchase::new(bought, updates);
    let mut opened =
        catalog.open_digital_file(&app.default_tenant(), purchase, file).await?.content;
    let mut bytes = Vec::new();
    while let Some(chunk) = opened.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    Ok(bytes)
}

/// Số phiên bản người đã mua `bought` tải được.
async fn open_to(app: &TestApp, bought: &[Uuid], updates: DigitalUpdates) -> Vec<i32> {
    let catalog = app.api::<dyn Catalog>().unwrap();
    let purchase = DigitalPurchase::new(bought, updates);
    let found = catalog.digital_downloads(&app.default_tenant(), purchase).await.unwrap();
    found.iter().map(|one| one.version).collect()
}

/// Tên, ID file, ID dòng, địa chỉ không có ở đâu ngoài các endpoint cần `catalog.digital.read`; và không ai công khai file đó được nữa.
#[tokio::test]
async fn file_ban_khong_lo_o_dau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(book("Sổ tay", "ST"))).await;
        let open = format!("/products/{}/put-on-sale", id(&made));
        let answer = refused(&app, "POST", &open, None, (409, "catalog.not_ready")).await;
        assert_eq!(problems(&answer), ["variants.digital_files:required"]);
        let file = upload(&app, "ada", "application/pdf", PDF).await;
        // Đang công khai thì ai cũng có thể đã tải: từ chối.
        set_public(&app, &file, true).await;
        let body = Some(json!({"file_id": file}));
        let answer =
            refused(&app, "POST", &slot(&made), body.clone(), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["file_id:public"]);
        set_public(&app, &file, false).await;
        // Link chia sẻ có từ trước thì thôi mở được.
        let share = format!("/api/v1/files/{file}/share-links");
        let link =
            app.post(&share).token("ada").json(json!({"permanent": true})).send().await.unwrap();
        assert_eq!(link.status_code(), StatusCode::CREATED, "{}", link.text());
        let link = link.json()["data"]["url"].as_str().unwrap().to_owned();
        assert_eq!(app.get(&link).send().await.unwrap().status_code(), StatusCode::OK);
        let answer =
            refused(&app, "POST", &slot(&made), body.clone(), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["file_id:was_shared"]);
        assert_ne!(app.get(&link).send().await.unwrap().status_code(), StatusCode::OK);
        ok(&app, "POST", &slot(&made), body).await;
        // Job phòng khi lệnh thêm chết giữa chừng: dòng đã ghi thì nó không gỡ gì.
        app.clock().advance(autoxide_kernel::time::Duration::from_hours(2));
        while app.run_jobs().await.unwrap() > 0 {}
        assert_ne!(app.get(&link).send().await.unwrap().status_code(), StatusCode::OK);
        ok(&app, "POST", &open, None).await;
        let row = versions(&app, &made).await.remove(0);
        assert_eq!(
            (&row["name"], &row["version"], &row["size_bytes"]),
            (&json!("anh.png"), &json!(1), &json!(PDF.len()))
        );

        // Kể cả người tải lên, có mọi quyền chia sẻ.
        for request in [
            app.put(&format!("/api/v1/files/{file}/public")),
            app.post(&share).json(json!({"permanent": true})),
        ] {
            let answer = request.token("ada").send().await.unwrap();
            assert_eq!(answer.json()["code"], "files.file_withheld", "{}", answer.text());
        }

        let secrets = [
            file.clone(),
            id(&row),
            "anh.png".to_owned(),
            row["sha256"].as_str().unwrap().to_owned(),
        ];
        let clean = |at: &str, text: &str| {
            for secret in &secrets {
                assert!(!text.contains(secret.as_str()), "{at} lộ {secret}: {text}");
            }
        };
        for uri in [
            "/products?locale=vi",
            "/products/so-tay?locale=vi",
            "/product-suggestions?locale=vi&q=so",
            "/products?locale=vi&q=anh.png",
            "/product-filters?locale=vi",
        ] {
            let (status, answer) = public(&app, uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
            clean(uri, &answer.to_string());
        }
        let own = format!("/products/{}", id(&made));
        for uri in ["/products", own.as_str()] {
            let (_, answer) = send(&app, "bob", "GET", uri, "*", None).await;
            clean(uri, &answer.to_string());
        }
        let bob = app.mcp("bob").await.unwrap();
        clean(
            "get_product",
            &done(&bob, "get_product", json!({"id": made["id"]})).await.to_string(),
        );
        let list = json!({"id": made["id"], "variant_id": made["variants"][0]["id"]});
        let refused_tool =
            bob.call_tool(autoxide_testkit::tool("catalog.list_digital_files", list.clone())).await;
        if let Ok(answer) = &refused_tool {
            assert_eq!(answer.is_error, Some(true));
            clean("list_digital_files", &format!("{answer:?}"));
        }
        bob.cancel().await.unwrap();
        let (status, answer) = send(&app, "bob", "GET", &slot(&made), "*", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        clean("danh sách", &answer.to_string());
        assert_eq!(download(&app, "bob", &made, &row).await.status_code(), StatusCode::FORBIDDEN);
        // Cam sửa được hàng nhưng không có quyền gì với file bán.
        for (method, uri, body) in [
            ("POST", slot(&made), Some(json!({"file_id": file}))),
            ("DELETE", format!("{}/{}", slot(&made), id(&row)), None),
            ("GET", slot(&made), None),
        ] {
            let (status, answer) = send(&app, "cam", method, &uri, "*", body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method}");
            clean(method, &answer.to_string());
        }
        // File CSV xuất.
        let export = id(&ok(&app, "POST", "/exports", Some(json!({"kind": "products"}))).await);
        while app.run_jobs().await.unwrap() > 0 {}
        let csv = app
            .get(&format!("/api/v1/catalog/exports/{export}/file"))
            .token("ada")
            .send()
            .await
            .unwrap();
        assert!(csv.text().contains("\"ST\""), "{}", csv.text());
        clean("CSV", &csv.text());

        // Người có quyền tải được, dạng tải xuống, không lưu cache.
        let answer = download(&app, "ada", &made, &row).await;
        assert_eq!(answer.status_code(), StatusCode::OK);
        assert_eq!(answer.body(), PDF);
        assert_eq!(answer.header("cache-control"), "no-store");
        assert!(answer.header("content-disposition").starts_with("attachment"));
        let anonymous = format!("/api/v1/catalog{}/{}/content", slot(&made), id(&row));
        assert_eq!(
            app.get(&anonymous).send().await.unwrap().status_code(),
            StatusCode::UNAUTHORIZED
        );
    })
    .await
    .unwrap();
}

/// Thay file: người mua sau được bản mới, người đã mua theo điều kiện lúc mua; thôi bán thì vẫn tải được; thu hồi thì không ai tải bản đó.
#[tokio::test]
async fn ai_tai_duoc_ban_nao() {
    use DigitalUpdates::{BoughtVersion, NewerVersions};
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(book("Sổ tay", "ST"))).await;
        let (_, first) = give(&app, &made, PDF, None).await;
        let extra = give(&app, &made, PDF_3, None).await.1;
        let made = ok(&app, "POST", &format!("/products/{}/put-on-sale", id(&made)), None).await;
        let sold = goods(&app, &made).await;
        let one: Uuid = id(&first).parse().unwrap();
        assert_eq!(
            sold.files.iter().map(|file| file.id).collect::<Vec<_>>(),
            [one, id(&extra).parse().unwrap()]
        );
        assert_eq!((sold.updates, sold.max_downloads), (NewerVersions, None));
        assert_eq!(fetch(&app, &[one], sold.updates, one).await.unwrap(), PDF);

        let (_, second) = give(&app, &made, PDF_2, Some(&first["item_id"])).await;
        assert_eq!((&second["item_id"], &second["version"]), (&first["item_id"], &json!(2)));
        let two: Uuid = id(&second).parse().unwrap();
        assert!(
            goods(&app, &made).await.files.iter().all(|file| file.id != one),
            "người mua mới không có bản cũ"
        );
        assert_eq!(open_to(&app, &[one], BoughtVersion).await, [1]);
        assert_eq!(open_to(&app, &[one], NewerVersions).await, [1, 2]);
        assert_eq!(
            open_to(&app, &[two], NewerVersions).await,
            [2],
            "không có bản trước bản đã mua"
        );
        assert_eq!(fetch(&app, &[one], NewerVersions, two).await.unwrap(), PDF_2);
        assert_eq!(fetch(&app, &[one], BoughtVersion, one).await.unwrap(), PDF);
        // Không mua thì không tải được: file khác của cùng sản phẩm, bản mới khi chỉ mua bản cũ, ID bịa.
        let other: Uuid = id(&extra).parse().unwrap();
        for (bought, updates, wanted) in [
            (&[one][..], NewerVersions, other),
            (&[one], BoughtVersion, two),
            (&[], NewerVersions, one),
            (&[one], NewerVersions, Uuid::now_v7()),
            (&[Uuid::now_v7()], NewerVersions, one),
        ] {
            let error = fetch(&app, bought, updates, wanted).await.unwrap_err();
            assert_eq!(error.code(), "catalog.digital_file_not_found");
        }

        // Thôi bán, ngừng bán cả sản phẩm: người đã mua vẫn tải được.
        let version = |row: &Value| format!("{}/{}", slot(&made), id(row));
        ok(&app, "DELETE", &version(&extra), None).await;
        assert_eq!(fetch(&app, &[other], BoughtVersion, other).await.unwrap(), PDF_3);
        refused(&app, "DELETE", &version(&second), None, (409, "catalog.not_ready")).await;
        ok(&app, "POST", &format!("/products/{}/stop-selling", id(&made)), None).await;
        assert_eq!(open_to(&app, &[one, other], BoughtVersion).await, [1, 1]);

        // Thu hồi bản đầu: ai mua nó được bản sau, dù điều kiện chỉ là bản đã mua.
        let recalled = ok(&app, "POST", &format!("{}/recall", version(&first)), None).await;
        assert_eq!(
            ok(&app, "POST", &format!("{}/recall", version(&first)), None).await["version"],
            recalled["version"]
        );
        assert_eq!(open_to(&app, &[one], BoughtVersion).await, [2]);
        assert_eq!(
            fetch(&app, &[one], BoughtVersion, one).await.unwrap_err().code(),
            "catalog.digital_file_not_found"
        );
        assert_eq!(
            download(&app, "ada", &made, &first).await.status_code(),
            StatusCode::OK,
            "cửa hàng còn xem lại được"
        );
        // Tải đứt thì tải tiếp được phần còn lại, đúng file đó.
        let uri = format!("/api/v1/catalog{}/content", version(&extra));
        let whole = app.get(&uri).token("ada").send().await.unwrap();
        let etag = whole.header("etag").to_owned();
        assert_eq!((whole.body(), whole.header("cache-control")), (PDF_3, "no-store"));
        let part = async |range: &str, etag: &str| {
            let request = app.get(&uri).token("ada").header("range", range);
            request.header("if-range", etag).send().await.unwrap()
        };
        let rest = part("bytes=5-", &etag).await;
        assert_eq!((rest.status_code().as_u16(), rest.body()), (206, &PDF_3[5..]));
        let size = PDF_3.len();
        assert_eq!(rest.header("content-range"), format!("bytes 5-{}/{size}", size - 1));
        let other_file = part("bytes=5-", "\"khac\"").await;
        assert_eq!((other_file.status_code().as_u16(), other_file.body()), (200, PDF_3));
        let outside = part("bytes=999999-", &etag).await;
        assert_eq!(outside.status_code().as_u16(), 416, "{}", outside.text());

        ok(&app, "POST", &format!("{}/recall", version(&second)), None).await;
        assert!(open_to(&app, &[one, two], NewerVersions).await.is_empty());
        // Đưa bản đúng lên sau khi thu hồi: ai đã mua cũng được nó.
        let (_, third) = give(&app, &made, PDF, Some(&first["item_id"])).await;
        assert_eq!(third["version"], 3);
        assert_eq!(open_to(&app, &[one], BoughtVersion).await, [3]);
        ok(&app, "DELETE", &version(&third), None).await;
        refused(
            &app,
            "POST",
            &format!("/products/{}/put-on-sale", id(&made)),
            None,
            (409, "catalog.not_ready"),
        )
        .await;

        // File đã bán, dù thôi bán: người tải lên cũng không xoá được ở `files`.
        let delete = async |file: &Value| {
            let uri = format!("/api/v1/files/{}", file["file_id"].as_str().unwrap());
            app.delete(&uri).token("ada").send().await.unwrap()
        };
        while app.run_jobs().await.unwrap() > 0 {}
        for sold in [&extra, &third] {
            let answer = delete(sold).await;
            assert_eq!(answer.status_code(), StatusCode::CONFLICT, "{}", answer.text());
            assert_eq!(answer.json()["code"], "files.file_kept");
        }
        // Bản đã thu hồi (mã độc, đưa nhầm) thì xoá được; cửa hàng mở lại nó thì báo rõ là không còn nội dung.
        let answer = delete(&second).await;
        assert!(answer.status_code().is_success(), "{}", answer.text());
        let answer = download(&app, "ada", &made, &second).await;
        assert_eq!(answer.json()["code"], "catalog.digital_file_unavailable", "{}", answer.text());
        assert!(!answer.text().contains(second["file_id"].as_str().unwrap()));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dieu_kien_tai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(book("Sổ tay", "ST"))).await;
        give(&app, &made, PDF, None).await;
        ok(&app, "POST", &format!("/products/{}/put-on-sale", id(&made)), None).await;
        let terms =
            format!("/products/{}/variants/{}/download-terms", id(&made), id(&made["variants"][0]));
        let set = json!({"max_downloads": 5, "valid_days": 365, "updates": "bought_version"});
        let after = ok(&app, "PATCH", &terms, Some(set.clone())).await;
        let mut expected = set.clone();
        expected["file_count"] = json!(1);
        assert_eq!(after["variants"][0]["download"], expected);
        let (_, page) = public(&app, "/products/so-tay?locale=vi").await;
        expected["total_bytes"] = json!(PDF.len());
        assert_eq!(page["data"]["variants"][0]["download"], expected);
        let sold = goods(&app, &made).await;
        assert_eq!(
            (sold.max_downloads, sold.valid_days, sold.updates),
            (Some(5), Some(365), DigitalUpdates::BoughtVersion)
        );
        assert_eq!(
            ok(&app, "PATCH", &terms, Some(set)).await["version"],
            after["version"],
            "không đổi gì"
        );
        let after = ok(&app, "PATCH", &terms, Some(json!({"max_downloads": null}))).await;
        assert_eq!(
            (
                &after["variants"][0]["download"]["max_downloads"],
                &after["variants"][0]["download"]["valid_days"]
            ),
            (&Value::Null, &json!(365))
        );
        for (body, expected) in [
            (json!({"max_downloads": 0}), "max_downloads:range"),
            (json!({"valid_days": 3_651}), "valid_days:range"),
            (json!({"updates": "all"}), "updates:one_of"),
        ] {
            let answer =
                refused(&app, "PATCH", &terms, Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [expected]);
        }

        // Tool: cùng việc, `0` là bỏ giới hạn.
        let ada = app.mcp("ada").await.unwrap();
        let at = json!({"id": made["id"], "version": "*", "variant_id": made["variants"][0]["id"]});
        let with = |more: Value| {
            let mut args = at.clone();
            args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            args
        };
        let changed =
            done(&ada, "set_download_terms", with(json!({"valid_days": 0, "max_downloads": 3})))
                .await;
        assert_eq!(
            (
                &changed["variants"][0]["download"]["valid_days"],
                &changed["variants"][0]["download"]["max_downloads"]
            ),
            (&Value::Null, &json!(3))
        );
        let file = upload(&app, "ada", "application/pdf", PDF_2).await;
        done(&ada, "add_digital_file", with(json!({"file_id": file}))).await;
        let list =
            json!({"id": made["id"], "variant_id": made["variants"][0]["id"], "offered": true});
        let listed = done(&ada, "list_digital_files", list).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 2);
        let newest = listed["data"][0]["id"].clone();
        let stopped =
            done(&ada, "stop_digital_file", with(json!({"digital_file_id": newest}))).await;
        assert_eq!(stopped["variants"][0]["download"]["file_count"], 1);
        let (error, answer) =
            call(&ada, "stop_digital_file", with(json!({"digital_file_id": Uuid::now_v7()}))).await;
        assert!(error && answer.to_string().contains("catalog.digital_file_not_found"), "{answer}");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Lệnh hỏng, bản nháp bị bỏ thì file được trả lại cho người tải lên; hàng khác loại không có file; file đã bán thì giữ sản phẩm là hàng số.
#[tokio::test]
async fn chi_hang_so_va_tra_file_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let file = upload(&app, "ada", "application/pdf", PDF).await;
        let body = || Some(json!({"file_id": file}));
        let shirt = ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        refused(&app, "POST", &slot(&shirt), body(), (409, "catalog.digital_only")).await;
        let terms = format!(
            "/products/{}/variants/{}/download-terms",
            id(&shirt),
            id(&shirt["variants"][0])
        );
        refused(
            &app,
            "PATCH",
            &terms,
            Some(json!({"valid_days": 1})),
            (409, "catalog.digital_only"),
        )
        .await;

        let made = ok(&app, "POST", "/products", Some(book("Sổ tay", "ST"))).await;
        // Phiên bản cũ, biến thể lạ, file lạ của người khác: không ghi gì và không giữ file.
        let (status, _) = send(&app, "ada", "POST", &slot(&made), "1", body()).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let strange = format!("/products/{}/variants/{}/digital-files", id(&made), Uuid::now_v7());
        refused(&app, "POST", &strange, body(), (404, "catalog.variant_not_found")).await;
        let unknown = Some(json!({"file_id": file, "item_id": Uuid::now_v7()}));
        refused(&app, "POST", &slot(&made), unknown, (404, "catalog.digital_file_not_found")).await;
        let of_bob = upload(&app, "bob", "application/pdf", PDF).await;
        let answer = refused(
            &app,
            "POST",
            &slot(&made),
            Some(json!({"file_id": of_bob})),
            (422, "validation_failed"),
        )
        .await;
        assert_eq!(problems(&answer), ["file_id:not_found"]);
        set_public(&app, &file, true).await;
        set_public(&app, &file, false).await;

        ok(&app, "POST", &slot(&made), body()).await;
        let answer = refused(&app, "POST", &slot(&made), body(), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["file_id:duplicate"]);
        let uri = format!("/products/{}", id(&made));
        refused(
            &app,
            "PATCH",
            &uri,
            Some(json!({"kind": "service"})),
            (409, "catalog.has_digital_files"),
        )
        .await;
        // Chưa từng bán: bỏ file là bỏ hẳn, và đổi loại được.
        let row = versions(&app, &made).await.remove(0);
        ok(&app, "DELETE", &format!("{}/{}", slot(&made), id(&row)), None).await;
        assert!(versions(&app, &made).await.is_empty());
        while app.run_jobs().await.unwrap() > 0 {}
        set_public(&app, &file, true).await;
        set_public(&app, &file, false).await;
        // Xoá hẳn sản phẩm, xoá biến thể cũng vậy.
        ok(&app, "POST", &slot(&made), body()).await;
        send(&app, "ada", "DELETE", &uri, "*", None).await;
        let (status, _) = send(&app, "ada", "DELETE", &format!("/trash{uri}"), "*", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        while app.run_jobs().await.unwrap() > 0 {}
        set_public(&app, &file, true).await;
        set_public(&app, &file, false).await;
        let made = ok(&app, "POST", "/products", Some(book("Sổ tay", "ST"))).await;
        ok(&app, "POST", &slot(&made), body()).await;
        let variant = format!("/products/{}/variants/{}", id(&made), id(&made["variants"][0]));
        ok(&app, "DELETE", &variant, None).await;
        while app.run_jobs().await.unwrap() > 0 {}
        set_public(&app, &file, true).await;

        // Đã bán thì không bỏ hẳn được nên cũng không đổi loại được.
        let sold = ok(&app, "POST", "/products", Some(book("Ảnh", "AN"))).await;
        let (_, row) = give(&app, &sold, PDF_2, None).await;
        let uri = format!("/products/{}", id(&sold));
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        ok(&app, "POST", &format!("{uri}/stop-selling"), None).await;
        ok(&app, "DELETE", &format!("{}/{}", slot(&sold), id(&row)), None).await;
        refused(
            &app,
            "PATCH",
            &uri,
            Some(json!({"kind": "service"})),
            (409, "catalog.has_digital_files"),
        )
        .await;
    })
    .await
    .unwrap();
}

/// Hai người cùng thay một file: hai phiên bản khác số, đúng một bản đang bán.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thay_file_cung_luc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(book("Sổ tay", "ST"))).await;
        let (_, first) = give(&app, &made, PDF, None).await;
        ok(&app, "POST", &format!("/products/{}/put-on-sale", id(&made)), None).await;
        for _ in 0..3 {
            let mut files = Vec::new();
            for _ in 0..2 {
                files.push(upload(&app, "ada", "application/pdf", PDF_2).await);
            }
            let body = |file: &str| Some(json!({"file_id": file, "item_id": first["item_id"]}));
            let uri = slot(&made);
            let results = race(
                &app,
                ("POST", &uri, "*", body(&files[0])),
                ("POST", &uri, "*", body(&files[1])),
            )
            .await;
            assert_eq!(results, [(200, String::new()), (200, String::new())]);
        }
        let all = versions(&app, &made).await;
        let numbers: BTreeSet<i64> =
            all.iter().map(|one| one["version"].as_i64().unwrap()).collect();
        assert_eq!(numbers, (1..=7).collect());
        assert_eq!(all.iter().filter(|one| one["ended_at"].is_null()).count(), 1);
    })
    .await
    .unwrap();
}

/// Quyền theo nút; tách khách thì file bán đi theo hàng, vẫn khoá, khách cũ không mở được nữa; gộp về thì như trước.
#[tokio::test]
async fn theo_nut_va_tach_khach() {
    TestDatabase::run(async |test| {
        let every = || {
            ALL.into_iter().chain([
                "files.upload",
                "files.share",
                "files.share_permanent",
                "files.manage",
            ])
        };
        let boss = || Principal::new(Uuid::from_u128(0xada), every().map(str::to_owned));
        let app = TestApp::builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "ada", boss())
            .publish_users()
            .module(autoxide_files::module())
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned(root_of(acme.id())).plant(&app, Some("acme")).await;
        let mut body = book("Sổ tay", "ST");
        body["org_id"] = json!(tree.a.as_uuid());
        let made = ok(&app, "POST", "/products", Some(body)).await;
        let (file, row) = give(&app, &made, PDF, None).await;
        ok(&app, "POST", &format!("/products/{}/put-on-sale", id(&made)), None).await;

        let reader = |unit| {
            let mine = ["catalog.read", "catalog.digital.read"];
            let mine = mine.map(|name| (name.to_owned(), Grant::new(unit, Scope::Subtree)));
            Principal::with_grants(Uuid::from_u128(7), mine).in_tenant(acme.id())
        };
        app.users().set("a", reader(tree.a));
        app.users().set("b", reader(tree.b));
        assert_eq!(download(&app, "a", &made, &row).await.status_code(), StatusCode::OK);
        assert_eq!(download(&app, "b", &made, &row).await.status_code(), StatusCode::NOT_FOUND);
        let (status, _) = send(&app, "b", "GET", &slot(&made), "*", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        let moved = download(&app, "north", &made, &row).await;
        assert_eq!((moved.status_code(), moved.body()), (StatusCode::OK, PDF));
        assert_eq!(download(&app, "ada", &made, &row).await.status_code(), StatusCode::NOT_FOUND);
        let (_, listed) = send(&app, "north", "GET", &slot(&made), "*", None).await;
        let there = listed["data"][0]["file_id"].as_str().unwrap().to_owned();
        let answer =
            app.put(&format!("/api/v1/files/{there}/public")).token("north").send().await.unwrap();
        assert_eq!(answer.json()["code"], "files.file_withheld", "{}", answer.text());

        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        assert_eq!(download(&app, "ada", &made, &row).await.body(), PDF);
        assert_eq!(there, file);
    })
    .await
    .unwrap();
}

/// Mọi mã nói tới `on_sale` chung cũng dùng được với hàng số có file: bán được, không đòi giao hàng hay nhãn.
#[tokio::test]
async fn hang_so_khong_co_so_do_kho() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let shirt = on_sale(&app, "ada", simple("Áo", "AO")).await;
        assert_eq!(shirt["variants"][0]["download"], Value::Null);
        let made = ok_as(&app, "ada", "POST", "/products", Some(book("Sổ tay", "ST"))).await;
        let variant = format!("/products/{}/variants/{}", id(&made), id(&made["variants"][0]));
        refused(
            &app,
            "PATCH",
            &variant,
            Some(json!({"track_lots": true})),
            (409, "catalog.physical_only"),
        )
        .await;
        let catalog = app.api::<dyn Catalog>().unwrap();
        let ids: [Uuid; 1] = [id(&shirt["variants"][0]).parse().unwrap()];
        assert!(catalog.digital_goods(&app.default_tenant(), &ids).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}
