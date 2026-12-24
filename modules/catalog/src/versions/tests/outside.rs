//! Thứ nằm ngoài sản phẩm mà trang của nó hiện (thương hiệu, thuộc tính, quy tắc, giấy tờ), và tên người đứng tên giấy tờ.

use autoxide_testkit::TestDatabase;
use serde_json::json;

use super::*;
use crate::rules::tests::{World, code, refusal};
use crate::tests::{on_sale, public, simple};

/// Đổi tên thương hiệu, định nghĩa thuộc tính, quy tắc: job ghi bản mới cho mọi hàng đang hiện nó, lấy đúng giờ đổi, không đụng hàng khác.
#[tokio::test]
async fn thuong_hieu_thuoc_tinh_quy_tac() {
    TestDatabase::run(async |test| {
        let world = crate::price_plans::tests::World::new(test).await;
        let app = &world.app;
        let brand = id(&ok(app, "POST", "/brands", Some(json!({"name": "Hãng cũ"}))).await);
        let color = json!({"names": {"vi": "Màu"}, "kind": "text", "visible": true});
        let color = id(&ok(app, "POST", "/attributes", Some(color)).await);
        let mut branded = Vec::new();
        for sku in ["A", "B", "C"] {
            let mut body = simple(sku, sku);
            body["brand_id"] = json!(brand);
            let made = on_sale(app, "ada", body).await;
            let value = json!({"values": {"mau": {"vi": "Đen"}}});
            ok(app, "PATCH", &format!("{}/attributes", page_of(&made)), Some(value)).await;
            branded.push(page_of(&made));
        }
        let plain = page_of(&on_sale(app, "ada", simple("Trơn", "TRON")).await);
        world.work().await;
        let count = async || {
            let mut all = Vec::new();
            for uri in branded.iter().chain([&plain]) {
                all.push(versions(app, uri).await.len());
            }
            all
        };
        let start = count().await;
        let first = app.clock().now();
        let changed = later(app, 5);
        ok(app, "PATCH", &format!("/brands/{brand}"), Some(json!({"name": "Hãng mới"}))).await;
        later(app, 5);
        world.work().await;
        assert_eq!(count().await, [start[0] + 1, start[1] + 1, start[2] + 1, start[3]]);
        for uri in &branded {
            let at = async |at| shown_at(app, uri, at).await["shown"]["content"]["brand"].clone();
            assert_eq!(
                (at(first).await, at(changed).await),
                (json!("Hãng cũ"), json!("Hãng mới")),
                "đúng giờ đổi, không phải giờ job chạy"
            );
        }
        ok(
            app,
            "PATCH",
            &format!("/attributes/{color}"),
            Some(json!({"names": {"vi": "Màu sắc"}})),
        )
        .await;
        world.work().await;
        assert_eq!(count().await, [start[0] + 2, start[1] + 2, start[2] + 2, start[3]]);
        later(app, 5);
        ok(app, "POST", "/rules", Some(json!({"kind": "min_age", "years": 16, "reason": "x"})))
            .await;
        world.work().await;
        assert_eq!(count().await, [start[0] + 3, start[1] + 3, start[2] + 3, start[3] + 1]);
        assert_eq!(shown_at(app, &plain, app.clock().now()).await["shown"]["label"]["min_age"], 16);
        // Chạy lại, hay đổi thứ không ai thấy: không thêm bản.
        later(app, 5);
        ok(app, "PATCH", &format!("/brands/{brand}"), Some(json!({"name": "Hãng mới"}))).await;
        world.work().await;
        assert_eq!(count().await, [start[0] + 3, start[1] + 3, start[2] + 3, start[3] + 1]);
    })
    .await
    .unwrap();
}

/// Giấy tờ phải công khai: bản cũ có số, nơi cấp, người đứng tên; chỉ người xem được giấy tờ thấy. Người đó đòi xoá tên thì xoá khỏi mọi bản cũ,
/// không đụng tên đang phải hiện.
#[tokio::test]
async fn giay_to_va_xoa_ten() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let medicine = world.grouped("Thuốc", &["medicine-otc"]).await;
        let made = world.draft("Hộp", &[&medicine]).await;
        let lacking = world.blocked(&made).await;
        let label = lacking.iter().filter_map(|one| one.strip_prefix("attributes.")?.split([':', '|']).next());
        world.fill(&made, &label.collect::<Vec<_>>()).await;
        let mut papers = Vec::new();
        let scan = crate::tests::images::upload(app, "ada", "image/png", crate::tests::images::PNG).await;
        for (kind, holder, file) in [("gcn-kinh-doanh-duoc", "Nhà thuốc Mẫu", None), ("chung-chi-hanh-nghe-duoc", "Người Một", Some(&scan))] {
            let body = json!({"kind": kind, "number": "CC-9", "issuer": "Sở Y tế", "holder": holder, "issued_on": "2026-01-31", "product_ids": [id(&made)], "file_id": file});
            papers.push(format!("/documents/{}", id(&ok(app, "POST", "/documents", Some(body)).await)));
        }
        world.picture(&made).await;
        world.open(&made).await;
        world.work().await;
        let uri = page_of(&made);
        let first = app.clock().now();
        later(app, 5);
        ok(app, "PATCH", &papers[1], Some(json!({"holder": "Người Hai"}))).await;
        world.work().await;
        let second = later(app, 5);
        let holders = async |at: Timestamp| {
            let page = shown_at(app, &uri, at).await;
            let documents = page["shown"]["label"]["documents"].as_array().unwrap().clone();
            let mut all: Vec<_> = documents.iter().map(|one| one["holder"].as_str().unwrap_or("-").to_owned()).collect();
            all.sort();
            all
        };
        assert_eq!(holders(first).await, ["Người Một", "Nhà thuốc Mẫu"]);
        assert_eq!(holders(second).await, ["Người Hai", "Nhà thuốc Mẫu"]);
        // Không có quyền giấy tờ: chỉ biết là có.
        let seen = crate::tests::ok_as(app, "bob", "GET", &format!("{uri}/shown-at?at={}", moment(first)), None).await;
        assert_eq!(seen["shown"]["label"]["documents_hidden"], true, "{seen}");
        for secret in ["Người Một", "CC-9", "Sở Y tế"] {
            assert!(!seen.to_string().contains(secret), "{secret}: {seen}");
        }
        let erase = format!("{}/erase-holder", papers[1]);
        let why = || Some(json!({"erase_reason": "Yêu cầu số 3"}));
        assert_eq!(code(app, "bob", "POST", &erase, why()).await.0, 403);
        assert_eq!(code(app, "dan", "POST", &erase, why()).await.0, 403);
        assert_eq!(code(app, "north", "POST", &erase, why()).await, refusal(404, "catalog.document_not_found"));
        assert_eq!(code(app, "ada", "POST", &erase, Some(json!({"erase_reason": " "}))).await.0, 422);
        assert_eq!(ok(app, "POST", &erase, why()).await["erased"], 1);
        assert_eq!(holders(first).await, ["-", "Nhà thuốc Mẫu"]);
        assert_eq!(holders(second).await, ["Người Hai", "Nhà thuốc Mẫu"]);
        assert!(public(app, "/products/hop?locale=vi").await.1.to_string().contains("Người Hai"));
        // Tên đang phải hiện thì chưa xoá được; thôi dùng giấy rồi thì xoá được, kể cả trên chính nó.
        assert_eq!(code(app, "ada", "POST", &erase, why()).await, refusal(409, "catalog.document_holder_in_use"));
        later(app, 5);
        ok(app, "POST", &format!("{}/withdraw", papers[1]), None).await;
        world.work().await;
        // Bản quét của giấy đã xác nhận không ai xoá được; xoá tên theo yêu cầu rồi thì được, vì bản quét cũng mang tên đó.
        let delete = async || {
            let answer = app.delete(&format!("/api/v1/files/{scan}")).token("ada").send().await;
            answer.unwrap().status_code().as_u16()
        };
        assert_eq!(delete().await, 409);
        assert_eq!(ok(app, "POST", &erase, why()).await["erased"], 2);
        world.work().await;
        assert!(delete().await < 300);
        assert_eq!(holders(second).await, ["-", "Nhà thuốc Mẫu"]);
        assert!(!ok(app, "GET", &papers[1], None).await.to_string().contains("Người Hai"));
        assert_eq!(ok(app, "POST", &erase, why()).await["erased"], 0);
    })
    .await
    .unwrap();
}

/// Món trong combo đổi thứ mà trang combo hiện (SKU, cảnh báo, tuổi): combo cũng có bản mới, đúng giờ món đổi.
#[tokio::test]
async fn mon_doi_thi_combo_co_ban_moi() {
    TestDatabase::run(async |test| {
        let world = crate::price_plans::tests::World::new(test).await;
        let app = &world.app;
        let part = on_sale(app, "ada", simple("Món", "MON-1")).await;
        let mut bundle = simple("Combo", "COMBO");
        bundle["kind"] = json!("bundle");
        let bundle = ok(app, "POST", "/products", Some(bundle)).await;
        let uri = page_of(&bundle);
        let slot = format!("{uri}/variants/{}/components", id(&bundle["variants"][0]));
        let parts = json!({"components": [{"variant_id": part["variants"][0]["id"]}]});
        ok(app, "PUT", &slot, Some(parts)).await;
        ok(app, "POST", &format!("{uri}/put-on-sale"), None).await;
        world.work().await;
        let first = app.clock().now();
        let changed = later(app, 5);
        let variant = format!("{}/variants/{}", page_of(&part), id(&part["variants"][0]));
        ok(app, "PATCH", &variant, Some(json!({"sku": "MON-2"}))).await;
        later(app, 5);
        world.work().await;
        for (at, sku) in [(first, "MON-1"), (changed, "MON-2")] {
            let page = shown_at(app, &uri, at).await;
            let variant = &page["shown"]["content"]["variants"][0];
            assert_eq!(variant["components"][0]["sku"], sku, "{page}");
        }
        assert_eq!(versions(app, &uri).await.len(), 2);
    })
    .await
    .unwrap();
}
