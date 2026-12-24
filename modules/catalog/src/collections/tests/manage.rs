//! Tạo, sửa, xoá bộ sưu tập.

use super::*;
use crate::tests::tools::{call, done};
use crate::tests::{app, on_sale, problems, refused, send, simple};

#[tokio::test]
async fn tao_sua_xoa_theo_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let pan = on_sale(&app, "ada", simple("Chảo", "C")).await;
        let pot = on_sale(&app, "ada", simple("Nồi", "N")).await;
        let set = made(&app, "Quà Tết", json!({"product_ids": [pot["id"], pan["id"]], "sort_order": 5})).await;
        assert_eq!((&set["translations"][0]["slug"], &set["rules"]), (&json!("qua-tet"), &Value::Null));
        assert_eq!(set["product_ids"], json!([pot["id"], pan["id"]]));
        assert_eq!(ok(&app, "GET", &uri(&set), None).await, set);
        let (_, list) = send(&app, "bob", "GET", "/collections", "*", None).await;
        assert_eq!((&list["data"][0]["id"], &list["data"][0]["product_ids"]), (&set["id"], &Value::Null));

        // Chữ không gửi thì giữ; gửi lại y như cũ thì không đổi phiên bản.
        let texts = json!({"translations": [{"locale": "vi", "name": "Quà Tết", "description": "Đẹp", "meta_title": "T"}, {"locale": "en", "name": "Gifts"}]});
        let edited = ok(&app, "PATCH", &uri(&set), Some(texts)).await;
        let same = json!({"translations": [{"locale": "vi", "name": "Quà Tết"}], "sort_order": 5});
        assert_eq!(ok(&app, "PATCH", &uri(&set), Some(same)).await, edited);
        assert_eq!((&edited["translations"][1]["description"], &edited["translations"][0]["locale"]), (&json!("Đẹp"), &json!("en")));
        let version = set["version"].as_str().unwrap();
        let (status, _) = send(&app, "ada", "PATCH", &uri(&set), version, Some(json!({"visible": false}))).await;
        assert_eq!(status.as_u16(), 412, "phiên bản cũ");
        let sorted = json!({"product_ids": [pan["id"], pot["id"]]});
        let sorted = ok(&app, "PUT", &format!("{}/products", uri(&set)), Some(sorted)).await;
        assert_eq!(sorted["product_ids"], json!([pan["id"], pot["id"]]));
        let gone = ok(&app, "PATCH", &uri(&set), Some(json!({"remove_locales": ["en"]}))).await;
        assert_eq!(gone["translations"].as_array().unwrap().len(), 1);

        // Đổi sang điều kiện rồi về: danh sách chọn tay còn nguyên.
        let ruled = ok(&app, "PATCH", &uri(&set), Some(json!({"rules": {"price_to_minor": 5}}))).await;
        assert_eq!((&ruled["rules"]["price_to_minor"], &ruled["rules"]["price_from_minor"], &ruled["rules"]["currency"]), (&json!(5), &Value::Null, &json!("VND")));
        let products = format!("{}/products", uri(&set));
        let answer = refused(&app, "PUT", &products, Some(json!({"product_ids": [pan["id"]]})), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["product_ids:conflict"]);
        let back = ok(&app, "PATCH", &uri(&set), Some(json!({"rules": null}))).await;
        assert_eq!((&back["rules"], &back["product_ids"]), (&Value::Null, &json!([pan["id"], pot["id"]])));

        ok(&app, "DELETE", &uri(&set), None).await;
        refused(&app, "GET", &uri(&set), None, (404, "catalog.collection_not_found")).await;
        ok(&app, "GET", &format!("/products/{}", id(&pan)), None).await;
        made(&app, "Quà Tết", json!({})).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gia_tri_sai_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let pan = on_sale(&app, "ada", simple("Chảo", "C")).await;
        made(&app, "Hè", json!({})).await;
        let number =
            json!({"kind": "number", "code": "nang", "names": {"vi": "Nặng"}, "filterable": true});
        ok(&app, "POST", "/attributes", Some(number)).await;
        let hidden = json!({"kind": "boolean", "code": "kin", "names": {"vi": "Kín"}});
        ok(&app, "POST", "/attributes", Some(hidden)).await;
        let taken = named(
            "Khác",
            json!({"translations": [{"locale": "vi", "name": "Khác", "slug": "he"}]}),
        );
        refused(&app, "POST", "/collections", Some(taken), (409, "catalog.collection_slug_taken"))
            .await;
        let french = json!({"translations": [{"locale": "fr", "name": "Été"}]});
        refused(&app, "POST", "/collections", Some(french), (400, "catalog.locale_not_allowed"))
            .await;
        let unknown = Uuid::now_v7();
        for (more, expected) in [
            (json!({"translations": []}), "translations:required"),
            (json!({"product_ids": [pan["id"], pan["id"]]}), "product_ids:duplicate"),
            (json!({"product_ids": [unknown]}), "product_ids:not_found"),
            (json!({"product_ids": [pan["id"]], "rules": {"new_days": 7}}), "product_ids:conflict"),
            (
                json!({"starts_at": "2030-01-02T00:00:00Z", "ends_at": "2030-01-02T00:00:00Z"}),
                "ends_at:range",
            ),
            (json!({"sort_order": -1}), "sort_order:range"),
            (json!({"rules": {}}), "rules:required"),
            (json!({"rules": {"attributes": " "}}), "rules:required"),
            (json!({"rules": {"category_ids": [unknown]}}), "rules.category_ids:not_found"),
            (json!({"rules": {"brand_ids": [unknown]}}), "rules.brand_ids:not_found"),
            (json!({"rules": {"attributes": "khong-co:x"}}), "rules.attributes:not_found"),
            (json!({"rules": {"attributes": "kin:true"}}), "rules.attributes:not_found"),
            (json!({"rules": {"attributes": "nang:do"}}), "rules.attributes:range"),
            (json!({"rules": {"attributes": "nang"}}), "rules.attributes:format"),
        ] {
            let body = named("Mới", more);
            let answer =
                refused(&app, "POST", "/collections", Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [expected]);
        }
        let (_, list) = send(&app, "ada", "GET", "/collections", "*", None).await;
        assert_eq!(list["data"].as_array().unwrap().len(), 1, "lệnh hỏng không để lại gì");
    })
    .await
    .unwrap();
}

/// Sản phẩm xoá hẳn thì rời bộ; đang ở thùng rác thì giữ chỗ, và bộ vẫn sắp lại được.
#[tokio::test]
async fn san_pham_bi_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let pan = on_sale(&app, "ada", simple("Chảo", "C")).await;
        let draft = ok(&app, "POST", "/products", Some(simple("Nháp", "N"))).await;
        let set = made(&app, "Hè", json!({"product_ids": [draft["id"], pan["id"]]})).await;
        assert_eq!(inside(&app, "he", "").await, ["Chảo"], "bản nháp không hiện");
        let gone = format!("/products/{}", id(&draft));
        ok(&app, "DELETE", &gone, None).await;
        let products = format!("{}/products", uri(&set));
        ok(&app, "PUT", &products, Some(json!({"product_ids": [pan["id"], draft["id"]]}))).await;
        ok(&app, "DELETE", &format!("/trash{gone}"), None).await;
        assert_eq!(ok(&app, "GET", &uri(&set), None).await["product_ids"], json!([pan["id"]]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_lam_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = app.mcp("ada").await.unwrap();
        let pan = on_sale(&app, "ada", simple("Chảo", "C")).await;
        let new = json!({"locale": "vi", "name": "Hàng mới", "new_days": 30, "price_to_minor": 200_000});
        let set = done(&ada, "create_collection", new).await;
        assert_eq!((&set["rules"]["new_days"], &set["translations"][0]["ai_label"]), (&json!(30), &json!("ai_generated")));
        assert_eq!(ok(&app, "GET", &uri(&set), None).await, set);
        let hand = done(&ada, "create_collection", json!({"locale": "vi", "name": "Tay"})).await;
        let change = json!({"id": hand["id"], "version": hand["version"], "product_ids": [pan["id"]], "sort_order": 1});
        let changed = done(&ada, "update_collection", change.clone()).await;
        assert_eq!(changed["product_ids"], json!([pan["id"]]));
        let (error, problem) = call(&ada, "update_collection", change).await;
        assert!(error && problem.to_string().contains("precondition_failed"), "{problem}");
        assert_eq!(done(&ada, "get_collection", json!({"id": hand["id"]})).await, changed);
        assert_eq!(done(&ada, "list_collections", json!({})).await["data"].as_array().unwrap().len(), 2);
        // Trang công khai mang nhãn AI, như danh mục.
        let (_, page) = crate::tests::public(&app, "/collections/tay?locale=vi").await;
        assert_eq!(page["data"]["collection"]["ai"]["label"], "ai_generated");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
