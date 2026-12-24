//! Từ đồng nghĩa: hai chiều, theo kịp mọi thay đổi, đúng quyền; tool MCP như REST.

use autoxide_kernel::db::Queries as _;
use uuid::Uuid;

use super::*;
use crate::entity::{Product, ProductText};
use crate::products::assemble;
use crate::tests::problems;
use crate::tests::tools::{call, done};

#[tokio::test]
async fn tim_bang_tu_dong_nghia() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        on_sale(&app, "ada", simple("Nồi cơm điện 1 lít", "N1")).await;
        on_sale(&app, "ada", simple("Rice cooker mini", "N2")).await;
        on_sale(&app, "ada", simple("Nồi điện", "N3")).await;
        assert_eq!(found(&app, "rice cooker").await, ["Rice cooker mini"]);
        let made = ok(&app, "POST", "/synonyms", terms(&["Nồi cơm điện", "rice cooker"])).await;
        settle(&app).await;
        for q in ["rice cooker", "nồi cơm điện", "noi com", "cooker"] {
            let mut names = found(&app, q).await;
            names.sort();
            assert_eq!(names, ["Nồi cơm điện 1 lít", "Rice cooker mini"], "{q}");
        }
        assert_eq!(suggested(&app, "rice coo", "").await.0.len(), 2);
        // Hàng tạo hay đổi tên sau đó: có ngay, không chờ job.
        on_sale(&app, "ada", simple("Nồi cơm điện tách đường", "N4")).await;
        assert_eq!(found(&app, "rice cooker").await.len(), 3);
        // Sửa nhóm: từ bỏ ra thôi khớp, từ mới khớp. Xoá nhóm: về như cũ.
        let uri = format!("/synonyms/{}", id(&made));
        ok(&app, "PUT", &uri, terms(&["nồi cơm điện", "máy nấu cơm"])).await;
        settle(&app).await;
        assert_eq!(found(&app, "rice cooker").await, ["Rice cooker mini"]);
        assert_eq!(found(&app, "may nau com").await.len(), 2);
        ok(&app, "DELETE", &uri, None).await;
        settle(&app).await;
        assert_eq!(found(&app, "may nau com").await, Vec::<String>::new());
        assert_eq!(found(&app, "noi com dien").await.len(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dau_vao_quyen_va_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for (given, expected) in [
            (vec!["một"], "terms:length"),
            (vec!["Áo", "ao"], "terms:duplicate"),
            (vec!["áo", "★"], "terms:required"),
            (vec!["áo", " "], "terms:length"),
        ] {
            let refusal =
                refused(&app, "POST", "/synonyms", terms(&given), (422, "validation_failed"));
            assert_eq!(problems(&refusal.await), [expected], "{given:?}");
        }
        let made = ok(&app, "POST", "/synonyms", terms(&["áo", "shirt"])).await;
        let uri = format!("/synonyms/{}", id(&made));
        let version = made["version"].as_str().unwrap();
        let (status, _) = send(&app, "ada", "PUT", &uri, version, terms(&["áo", "tee"])).await;
        assert!(status.is_success());
        let (status, _) = send(&app, "ada", "PUT", &uri, version, terms(&["áo", "top"])).await;
        assert_eq!(status.as_u16(), 412);
        assert_eq!(
            ok_as(&app, "bob", "GET", "/synonyms", None).await[0]["terms"],
            json!(["áo", "tee"])
        );
        let (status, _) = send(&app, "bob", "POST", "/synonyms", "*", terms(&["a", "b"])).await;
        assert_eq!(status.as_u16(), 403);
        let ada = app.mcp("ada").await.unwrap();
        let tool = done(&ada, "create_synonyms", json!({"terms": ["mũ", "hat"]})).await;
        let edit = json!({"id": tool["id"], "version": tool["version"], "terms": ["mũ", "nón"]});
        assert_eq!(
            done(&ada, "update_synonyms", edit.clone()).await["terms"],
            json!(["mũ", "nón"])
        );
        let (error, problem) = call(&ada, "update_synonyms", edit).await;
        assert!(error && problem.to_string().contains("precondition_failed"), "{problem}");
        done(&ada, "delete_synonyms", json!({"id": tool["id"], "version": "*"})).await;
        assert_eq!(
            done(&ada, "list_synonyms", json!({})).await["data"].as_array().unwrap().len(),
            1
        );
        let gone = format!("/synonyms/{}", tool["id"].as_str().unwrap());
        refused(&app, "DELETE", &gone, None, (404, "catalog.synonym_not_found")).await;
    })
    .await
    .unwrap();
}

/// Người chỉ quản lý một nhánh không sửa được vốn từ chung của cả khách.
#[tokio::test]
async fn chi_nguoi_ca_khach_sua() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (status, body) =
            send(&world.app, "north", "POST", "/synonyms", "*", terms(&["áo", "shirt"])).await;
        assert_eq!(status.as_u16(), 403, "{body}");
        ok_as(&world.app, "north", "GET", "/synonyms", None).await;
    })
    .await
    .unwrap();
}

/// Lệnh ghi sản phẩm đã đọc nhóm từ nhưng chưa xong thì nhóm bị xoá, hay một nhóm mới ra đời, và job tính lại chạy trước nó: job không thấy chữ mới,
/// lệnh ghi không thấy nhóm mới. Lượt tính lại sau đó phải sửa. SQLite xếp hàng lệnh ghi nên không gặp, nhưng vẫn phải ra cùng kết quả.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ghi_hang_dung_luc_doi_nhom() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let pot = on_sale(&app, "ada", simple("Xoong", "N1")).await;
        let old = ok(&app, "POST", "/synonyms", terms(&["nồi cơm điện", "rice cooker"])).await;
        settle(&app).await;
        // Đổi tên hàng, dở dang: như `products_edit.rs`, khoá sản phẩm, ghi chữ, tính khoá tìm.
        let tenant = app.default_tenant();
        let edit = tenant.db().begin_write().await.unwrap();
        let find = edit.find::<Product>().filter(Product::ID.eq(id(&pot).parse::<Uuid>().unwrap()));
        let product = find.for_update().one().await.unwrap().unwrap();
        let mut full = assemble(&edit, vec![product]).await.unwrap().remove(0);
        full.texts[0].name = "Nồi cơm điện".to_owned();
        let named = edit.update::<ProductText>().set(ProductText::NAME, "Nồi cơm điện".to_owned());
        named.filter(ProductText::ID.eq(full.texts[0].id)).exec().await.unwrap();
        crate::search::sync(&edit, &tenant, &mut full).await.unwrap();
        let change = async {
            ok(&app, "DELETE", &format!("/synonyms/{}", id(&old)), None).await;
            ok(&app, "POST", "/synonyms", terms(&["nồi cơm điện", "bếp cơm"])).await;
            settle(&app).await;
        };
        let commit = async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            edit.commit().await.unwrap();
        };
        tokio::join!(change, commit);
        let now = autoxide_kernel::time::Timestamp::now();
        app.clock().set(now + autoxide_kernel::time::Duration::from_hours(1));
        settle(&app).await;
        assert_eq!(found(&app, "rice cooker").await, Vec::<String>::new());
        assert_eq!(found(&app, "bep com").await, ["Nồi cơm điện"]);
    })
    .await
    .unwrap();
}
