//! Tách / gộp ở các chỗ hai bên đụng nhau: mã thuộc tính, nhóm hàng đặt ở hai nút, cây quá sâu sau khi gộp, combo thành combo lồng nhau.

use super::*;
use crate::tests::{ok, on_sale, send, simple};
use autoxide_kernel::db::Queries as _;

/// Nút trên và nhánh cùng xếp danh mục dùng chung vào một nhóm hàng của luật: tách nhánh vẫn phải được.
#[tokio::test]
async fn cung_nhom_o_hai_nut_van_tach_duoc() {
    TestDatabase::run(async |test| {
        let (app, tree) = acme(test).await;
        let shared = category_at(&app, "ada", "Chung", tree.root.as_uuid(), None).await;
        let uri = format!("/categories/{shared}/rule-groups");
        ok(&app, "PUT", &uri, Some(json!({"groups": ["label-other"]}))).await;
        ok(&app, "PUT", &uri, Some(json!({"groups": ["label-other"], "org_id": tree.a.as_uuid()})))
            .await;
        let mut body = at(simple("Hàng A", "HA"), tree.a);
        body["category_ids"] = json!([shared]);
        on_sale(&app, "ada", body).await;
        settle(&app).await;
        let done = app.split_tenant("acme", tree.a, "acme-a", "spare").await;
        assert!(done.is_ok(), "{}", done.err().map(|error| error.to_string()).unwrap_or_default());
    })
    .await
    .unwrap();
}

/// Như trên, tách nút cháu A1: hai dòng trùng đều của nút trên, A1 không đặt gì.
#[tokio::test]
async fn cung_nhom_o_hai_nut_tren_van_tach_nut_chau_duoc() {
    TestDatabase::run(async |test| {
        let (app, tree) = acme(test).await;
        let shared = category_at(&app, "ada", "Chung", tree.root.as_uuid(), None).await;
        let uri = format!("/categories/{shared}/rule-groups");
        ok(&app, "PUT", &uri, Some(json!({"groups": ["label-other"]}))).await;
        ok(&app, "PUT", &uri, Some(json!({"groups": ["label-other"], "org_id": tree.a.as_uuid()})))
            .await;
        settle(&app).await;
        let done = app.split_tenant("acme", tree.a1, "acme-a1", "spare").await;
        assert!(done.is_ok(), "{}", done.err().map(|error| error.to_string()).unwrap_or_default());
    })
    .await
    .unwrap();
}

/// Nhánh ở riêng thêm danh mục dưới bản chép; khách cũ chuyển danh mục gốc xuống sâu. Gộp về: cây quá 5 cấp. Trang danh mục của nhánh phải
/// còn mở, và quy tắc đặt ở danh mục trên cùng phải còn ràng buộc hàng của nó.
#[tokio::test]
async fn gop_ve_cay_qua_sau() {
    TestDatabase::run(async |test| {
        let (app, tree) = acme(test).await;
        let shared = category_at(&app, "ada", "Chung", tree.root.as_uuid(), None).await;
        let mut body = at(simple("Hàng A", "HA"), tree.a);
        body["category_ids"] = json!([shared]);
        let made = on_sale(&app, "ada", body).await;
        settle(&app).await;
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        settle(&app).await;
        let mut last = shared.clone();
        for name in ["A2", "A3", "A4", "A5"] {
            last = category_at(&app, "north", name, tree.a.as_uuid(), Some(&last)).await;
        }
        let uri = format!("/products/{}", id(&made));
        ok_as(&app, "north", "PATCH", &uri, Some(json!({"category_ids": [last]}))).await;
        assert_eq!(page(&app, "acme-a", "/categories/a5?locale=vi").await.0, 200);
        // Ở khách cũ.
        let mut above: Option<String> = None;
        let mut top = None;
        for name in ["G1", "G2", "G3", "G4"] {
            let made = category_at(&app, "ada", name, tree.root.as_uuid(), above.as_deref()).await;
            top.get_or_insert(made.clone());
            above = Some(made);
        }
        ok(&app, "POST", &format!("/categories/{shared}/move"), Some(json!({"parent_id": above})))
            .await;
        let age = json!({"kind": "min_age", "years": 18, "reason": "x", "category_id": top});
        ok(&app, "POST", "/rules", Some(age)).await;
        settle(&app).await;
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        settle(&app).await;
        let list = page(&app, "acme", "/products?locale=vi").await.1;
        let shown = (
            page(&app, "acme", "/categories/a5?locale=vi").await.0,
            page(&app, "acme", &format!("/products?locale=vi&category={last}")).await.0,
            list["data"][0]["min_age"].clone(),
        );
        assert_eq!(
            shown,
            (200, 200, json!(18)),
            "trang danh mục, lọc theo danh mục, tuổi theo quy tắc của danh mục trên cùng"
        );
    })
    .await
    .unwrap();
}

/// Combo của nhánh có món ở nút trên; lúc ở riêng, khách cũ biến hàng đó (chưa từng mở bán) thành combo. Gộp về thì không được có combo chứa
/// combo mà bán được.
#[tokio::test]
async fn gop_ve_khong_co_combo_long_nhau() {
    TestDatabase::run(async |test| {
        let (app, tree) = acme(test).await;
        let common = ok(&app, "POST", "/products", Some(simple("Món gốc", "MG"))).await;
        let leaf = on_sale(&app, "ada", simple("Lá", "LA")).await;
        let mut body = at(simple("Bộ A", "BA"), tree.a);
        body["kind"] = json!("bundle");
        let set = ok(&app, "POST", "/products", Some(body)).await;
        let slot = |one: &Value| {
            format!("/products/{}/variants/{}/components", id(one), id(&one["variants"][0]))
        };
        let part =
            |one: &Value| Some(json!({"components": [{"variant_id": one["variants"][0]["id"]}]}));
        ok(&app, "PUT", &slot(&set), part(&common)).await;
        settle(&app).await;
        app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        settle(&app).await;
        let uri = format!("/products/{}", id(&common));
        ok(&app, "PATCH", &uri, Some(json!({"kind": "bundle"}))).await;
        ok(&app, "PUT", &slot(&common), part(&leaf)).await;
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        settle(&app).await;
        let open = format!("/products/{}/put-on-sale", id(&set));
        let (status, answer) = send(&app, "ada", "POST", &open, "*", None).await;
        assert!(!status.is_success(), "combo chứa combo mở bán được: {answer}");
    })
    .await
    .unwrap();
}

/// Tên người đứng tên giấy tờ ở nút trên: bản đã đăng của hàng trỏ tới nó đã đi theo nhánh. Quá hạn giữ thì tên không được nằm lại mãi ở
/// khách cũ; và ở khách mới, đọc bản cũ không hỏng dù dòng tên ở lại.
#[tokio::test]
async fn ten_nguoi_dung_ten_giay_to_sau_khi_tach() {
    TestDatabase::run(async |test| {
        use crate::rules::tests::morning;
        use crate::versions::entity::DocumentHolder;
        test.clock().set(morning(1, 2));
        let app = TestApp::builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "ada", boss())
            .publish_users()
            .module(autoxide_files::module())
            .module(content::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.tenant("acme").await.unwrap();
        let tree = Tree::planned(root_of(tenant.id())).plant(&app, Some("acme")).await;
        let medicine = category_at(&app, "ada", "Thuốc", tree.root.as_uuid(), None).await;
        let groups = json!({"groups": ["medicine-otc"]});
        ok(&app, "PUT", &format!("/categories/{medicine}/rule-groups"), Some(groups.clone())).await;
        ok(&app, "POST", "/rules/attributes", Some(groups)).await;
        let mut body = at(simple("Hộp", "HOP"), tree.a);
        body["category_ids"] = json!([medicine]);
        let made = ok(&app, "POST", "/products", Some(body)).await;
        let open = format!("/products/{}/put-on-sale", id(&made));
        for kind in ["gcn-kinh-doanh-duoc", "chung-chi-hanh-nghe-duoc"] {
            let paper = json!({"kind": kind, "number": "1", "issuer": "Sở", "holder": "Người Cũ", "issued_on": "2026-01-31", "whole_unit": true, "org_id": tree.root.as_uuid()});
            ok(&app, "POST", "/documents", Some(paper)).await;
        }
        let (_, answer) = send(&app, "ada", "POST", &open, "*", None).await;
        let lacking = crate::tests::problems(&answer);
        let mut values = serde_json::Map::new();
        for one in &lacking {
            if let Some(code) = one.strip_prefix("attributes.").and_then(|one| one.split([':', '|']).next()) {
                values.insert(code.to_owned(), json!({"vi": "Có"}));
            }
        }
        ok(&app, "PATCH", &format!("/products/{}/attributes", id(&made)), Some(json!({"values": values}))).await;
        let file = crate::tests::images::upload(&app, "ada", "image/png", crate::tests::images::PNG).await;
        let pictures = json!({"file_ids": [file]});
        ok(&app, "PUT", &format!("/products/{}/images", id(&made)), Some(pictures)).await;
        ok(&app, "POST", &open, None).await;
        settle(&app).await;
        let holders = async |slug: &str| {
            let tenant = app.tenant(slug).await.unwrap();
            tenant.db().read_latest().find::<DocumentHolder>().all().await.unwrap().len()
        };
        assert!(holders("acme").await > 0, "giấy của nhà thuốc phải công khai kèm tên");
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        settle(&app).await;
        let list = ok_as(&app, "north", "GET", &format!("/products/{}/versions", id(&made)), None).await;
        for one in list.as_array().unwrap() {
            let uri = format!("/products/{}/versions/{}", id(&made), id(one));
            ok_as(&app, "north", "GET", &uri, None).await;
        }
        // Khách cũ thôi dùng hai giấy đó.
        for paper in ok(&app, "GET", "/documents", None).await.as_array().unwrap() {
            ok(&app, "POST", &format!("/documents/{}/withdraw", id(paper)), None).await;
        }
        settle(&app).await;
        // Sáu năm sau: không bản nào ở khách cũ còn nhắc tên đó.
        test.clock().set(autoxide_kernel::time::Timestamp::from_utc(2034, 1, 1, 0, 0, 0).unwrap());
        jobs::clean_versions(&app).await;
        assert_eq!(holders("acme").await, 0, "tên người nằm lại ở khách cũ khi không bản đã đăng nào còn nhắc tới nó");
    })
    .await
    .unwrap();
}

/// "Lúc đó website hiện gì" của danh mục dùng chung mà nhánh đã sửa bản chép lúc ở riêng: sau khi gộp về, website của nhánh hiện bản của khách
/// nhận, nên câu trả lời ở nút đó phải là bản ấy chứ không phải "không gì cả".
#[tokio::test]
async fn sau_khi_gop_van_tra_duoc_ban_dang_hien() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::time::Duration;
        test.clock().set(crate::price_plans::tests::at(8, 0));
        let (app, tree) = acme(test).await;
        let shared = category_at(&app, "ada", "Chung", tree.root.as_uuid(), None).await;
        let mut body = at(simple("Hàng A", "HA"), tree.a);
        body["category_ids"] = json!([shared]);
        on_sale(&app, "ada", body).await;
        settle(&app).await;
        app.clock().advance(Duration::from_mins(5));
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        settle(&app).await;
        app.clock().advance(Duration::from_mins(5));
        let uri = format!("/categories/{shared}");
        let change = json!({"translations": [{"locale": "vi", "name": "Chung của A"}]});
        ok_as(&app, "north", "PATCH", &uri, Some(change)).await;
        app.clock().advance(Duration::from_mins(5));
        let apart = app.clock().now();
        app.clock().advance(Duration::from_mins(5));
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        settle(&app).await;
        app.clock().advance(Duration::from_mins(5));
        let shown = async |org: Uuid, at: autoxide_kernel::time::Timestamp| {
            let uri = format!("{uri}/shown-at?at={}&org_id={org}", at.to_json_string());
            ok(&app, "GET", &uri, None).await["shown"]["content"]["texts"]["vi"]["name"].clone()
        };
        let now = app.clock().now();
        assert_eq!(page(&app, "acme", "/categories/chung?locale=vi").await.0, 200);
        let found = [
            shown(tree.root.as_uuid(), now).await,
            shown(tree.a.as_uuid(), apart).await,
            shown(tree.a.as_uuid(), now).await,
        ];
        assert_eq!(
            found,
            [json!("Chung"), json!("Chung của A"), json!("Chung")],
            "nút gốc bây giờ; nhánh lúc ở riêng; nhánh bây giờ"
        );
    })
    .await
    .unwrap();
}

/// Danh mục được chép sang khách mới: website mới đang hiện nó thì phải tra được nó đang hiện gì, dù chưa ai sửa.
#[tokio::test]
async fn danh_muc_chep_sang_tra_duoc_dang_hien_gi() {
    TestDatabase::run(async |test| {
        let (app, tree) = acme(test).await;
        let shared = category_at(&app, "ada", "Chung", tree.root.as_uuid(), None).await;
        let mut body = at(simple("Hàng A", "HA"), tree.a);
        body["category_ids"] = json!([shared]);
        on_sale(&app, "ada", body).await;
        settle(&app).await;
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        settle(&app).await;
        app.clock().advance(autoxide_kernel::time::Duration::from_mins(5));
        assert_eq!(page(&app, "acme-a", "/categories/chung?locale=vi").await.0, 200);
        let uri =
            format!("/categories/{shared}/shown-at?at={}", app.clock().now().to_json_string());
        let found = ok_as(&app, "north", "GET", &uri, None).await;
        assert_ne!(found["shown"], Value::Null, "{found}");
    })
    .await
    .unwrap();
}

/// Hàng đang bán của nhánh vừa gộp về nay theo cả quy tắc ở nút trên: phải được xét lại trong vài phút như khi đặt quy tắc, dù lượt kiểm đầu ngày
/// của khách nhận đã chạy từ trước.
#[tokio::test]
async fn gop_ve_thi_xet_lai_hang_dang_ban() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::job::JobQueue;
        use autoxide_kernel::time::Duration;
        test.clock().set(crate::rules::tests::morning(1, 2));
        let (app, tree) = acme(test).await;
        let branch = on_sale(&app, "ada", at(simple("Hàng nhánh", "NHANH"), tree.a)).await;
        let other = on_sale(&app, "ada", at(simple("Hàng ở lại", "OLAI"), tree.b)).await;
        settle(&app).await;
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        settle(&app).await;
        for tenant in [&app.tenant("acme").await.unwrap(), &north] {
            crate::readiness::job::plan(&JobQueue::new("catalog"), tenant).await.unwrap();
        }
        settle(&app).await;
        ok(&app, "POST", "/rules", Some(json!({"kind": "ban", "reason": "cam"}))).await;
        app.clock().advance(Duration::from_mins(5));
        settle(&app).await;
        let status = async |made: &Value| {
            ok(&app, "GET", &format!("/products/{}", id(made)), None).await["status"].clone()
        };
        assert_eq!(status(&other).await, "inactive", "đối chứng: quy tắc cấm có tác dụng");

        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        settle(&app).await;
        app.clock().advance(Duration::from_mins(5));
        settle(&app).await;
        assert_eq!(status(&branch).await, "inactive");
        let (_, list) = page(&app, "acme", "/products?locale=vi").await;
        assert_eq!(list["data"], json!([]));
    })
    .await
    .unwrap();
}
