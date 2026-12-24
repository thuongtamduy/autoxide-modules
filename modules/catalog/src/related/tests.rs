//! Test của gợi ý mua kèm, trên cả SQLite và PostgreSQL.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::OrgId;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::tests::tools::done;
use crate::tests::{
    ALL, Tree, app, id, ok, ok_as, on_sale, problems, public, refused, send, simple,
};

/// Tên trong hai danh sách website hiện cạnh sản phẩm `slug`.
async fn shown(app: &TestApp, slug: &str) -> [Vec<String>; 2] {
    let (status, body) = public(app, &format!("/products/{slug}/related?locale=vi")).await;
    assert!(status.is_success(), "{body}");
    ["goes_with", "similar"].map(|list| {
        let list = body["data"][list].as_array().unwrap().iter();
        list.map(|one| one["name"].as_str().unwrap().to_owned()).collect()
    })
}

#[tokio::test]
async fn giu_thu_tu_va_chi_hien_hang_dang_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut made = Vec::new();
        for (name, sku) in [("Chảo", "CHAO"), ("Vung", "VUNG"), ("Dầu", "DAU"), ("Nồi", "NOI")]
        {
            made.push(on_sale(&app, "ada", simple(name, sku)).await);
        }
        let draft = ok(&app, "POST", "/products", Some(simple("Nháp", "NHAP"))).await;
        let [pan, lid, oil, pot] = &made[..] else { panic!("bốn sản phẩm") };
        let uri = format!("/products/{}/related", id(pan));
        assert_eq!(shown(&app, "chao").await, [vec![], Vec::<String>::new()]);
        let set = json!({"goes_with": [oil["id"], draft["id"], lid["id"]], "similar": [pot["id"]]});
        let after = ok(&app, "PUT", &uri, Some(set.clone())).await;
        assert_eq!(after["related"], set);
        assert_ne!(after["version"], pan["version"]);
        assert_eq!(ok(&app, "PUT", &uri, Some(set)).await, after, "gửi lại y như cũ thì không đổi");
        assert_eq!(shown(&app, "chao").await, [vec!["Dầu", "Vung"], vec!["Nồi"]]);
        assert_eq!(shown(&app, "dau").await, [vec![], Vec::<String>::new()], "một chiều");
        // Danh sách không gửi thì giữ; hàng ngừng bán không hiện, bán lại thì hiện lại.
        let after = ok(&app, "PUT", &uri, Some(json!({"similar": []}))).await;
        assert_eq!(after["related"]["goes_with"].as_array().unwrap().len(), 3);
        let stop = format!("/products/{}", id(oil));
        ok(&app, "POST", &format!("{stop}/stop-selling"), None).await;
        assert_eq!(shown(&app, "chao").await[0], ["Vung"]);
        ok(&app, "POST", &format!("{stop}/put-on-sale"), None).await;
        assert_eq!(shown(&app, "chao").await[0], ["Dầu", "Vung"]);
        // Trang của chính nó ngừng bán vẫn gợi ý được hàng khác; sản phẩm chưa có trang thì 404.
        ok(&app, "POST", &format!("/products/{}/stop-selling", id(pan)), None).await;
        assert_eq!(shown(&app, "chao").await[0], ["Dầu", "Vung"]);
        assert_eq!(public(&app, "/products/nhap/related?locale=vi").await.0.as_u16(), 404);

        let many: Vec<Uuid> = (0..31).map(|_| Uuid::now_v7()).collect();
        for (body, expected) in [
            (json!({"goes_with": [pan["id"]]}), "goes_with:self"),
            (json!({"similar": [lid["id"], lid["id"]]}), "similar:duplicate"),
            (json!({"similar": many}), "similar:length"),
            (json!({"similar": [Uuid::now_v7()]}), "similar:not_found"),
        ] {
            let answer = refused(&app, "PUT", &uri, Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [expected]);
        }
        // Sản phẩm bị xoá hẳn thì rời danh sách; đang ở thùng rác thì vẫn giữ chỗ và danh sách vẫn sửa được.
        let gone = format!("/products/{}", id(&draft));
        ok(&app, "DELETE", &gone, None).await;
        let kept = json!({"goes_with": [draft["id"], lid["id"], pot["id"]]});
        ok(&app, "PUT", &uri, Some(kept)).await;
        ok(&app, "DELETE", &format!("/trash{gone}"), None).await;
        let now = ok(&app, "GET", &format!("/products/{}", id(pan)), None).await;
        assert_eq!(now["related"]["goes_with"], json!([lid["id"], pot["id"]]));

        let ada = app.mcp("ada").await.unwrap();
        let args = json!({"id": pan["id"], "version": now["version"], "goes_with": [pot["id"]]});
        let set = done(&ada, "set_related_products", args).await;
        assert_eq!(set["related"]["goes_with"], json!([pot["id"]]));
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Số câu truy vấn của danh sách gợi ý không theo số sản phẩm trong đó.
#[tokio::test]
async fn so_cau_truy_van_khong_theo_so_goi_y() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let pan = on_sale(&app, "ada", simple("Chảo", "CHAO")).await;
        let mut ids = Vec::new();
        for number in 0..5 {
            ids.push(
                on_sale(&app, "ada", simple("Món", &format!("M{number}"))).await["id"].clone(),
            );
        }
        let count = async |ids: &[Value]| {
            let body = json!({"goes_with": ids});
            ok(&app, "PUT", &format!("/products/{}/related", id(&pan)), Some(body)).await;
            let uri = "/api/v1/catalog/public/products/chao/related?locale=vi";
            let (answer, statements) = app.statements(app.get(uri).send()).await;
            let listed = answer.unwrap().json()["data"]["goes_with"].as_array().unwrap().len();
            assert_eq!(listed, ids.len());
            statements.len()
        };
        assert_eq!(count(&ids[..1]).await, count(&ids).await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hang_nhanh_khac_bao_nhu_khong_co() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned(OrgId::from_uuid(Uuid::nil()));
        let grants: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .member("north", 1, tree.a, &grants)
            .member("south", 2, tree.b, &grants)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        tree.plant(&app, None).await;
        let shared = on_sale(&app, "ada", simple("Chung", "CHUNG")).await;
        let own = on_sale(&app, "north", simple("A", "A")).await;
        let theirs = on_sale(&app, "south", simple("B", "B")).await;
        let uri = format!("/products/{}/related", id(&own));
        let list = |ids: Value| Some(json!({"similar": ids}));
        let mut answers = Vec::new();
        for id in [theirs["id"].clone(), json!(Uuid::now_v7())] {
            let (status, answer) = send(&app, "north", "PUT", &uri, "*", list(json!([id]))).await;
            assert_eq!(status.as_u16(), 422, "{answer}");
            answers.push(answer["errors"].clone());
        }
        assert_eq!(answers[0], answers[1]);
        let set = ok_as(&app, "north", "PUT", &uri, list(json!([shared["id"]]))).await;
        assert_eq!(set["related"]["similar"], json!([shared["id"]]));
        let (status, _) = send(&app, "south", "PUT", &uri, "*", list(json!([]))).await;
        assert_eq!(status.as_u16(), 404);
        // Hàng của nút trên không gợi ý hàng riêng của một nhánh.
        let top = format!("/products/{}/related", id(&shared));
        assert_eq!(
            send(&app, "ada", "PUT", &top, "*", list(json!([own["id"]]))).await.0.as_u16(),
            422
        );
    })
    .await
    .unwrap();
}
