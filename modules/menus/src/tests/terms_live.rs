//! Test của module `menus`: `auto_children` chỉ hiện chuyên mục con có bài đang đăng trong cây con của nó.

use super::terms::{live_post, make_term, public};
use super::*;

/// Chuyên mục trống (làm sẵn cho bài nháp) không lộ qua menu và không chiếm chỗ trong `auto_children`; chuyên mục chỉ có bài ở
/// cấp dưới vẫn hiện; mục trỏ thẳng một chuyên mục trống vẫn hiện như trước.
#[tokio::test]
async fn tu_liet_ke_bo_chuyen_muc_chua_co_bai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let shop =
            make_term(&app, "ada", "category", None, &[("vi", "Cửa hàng", "cua-hang")]).await;
        let mut kids = Vec::new();
        for (name, slug) in [("Sắp ra mắt", "sap"), ("Bếp", "bep"), ("Vườn", "vuon")] {
            let parent = Some(shop.as_str());
            kids.push(make_term(&app, "ada", "category", parent, &[("vi", name, slug)]).await);
        }
        let texts = [("vi", "Dao", "dao")];
        let knives = make_term(&app, "ada", "category", Some(&kids[1]), &texts).await;
        let added = add_item(&app, &menu, &v, json!({"term_id": shop, "auto_children": 1})).await;
        assert_eq!(added.status_code(), StatusCode::CREATED, "{}", added.json());
        let direct = add_item(&app, &menu, "*", json!({"term_id": kids[0]})).await;
        assert_eq!(direct.status_code(), StatusCode::CREATED, "{}", direct.json());
        assert_eq!(shape(&public(&app).await), "Cửa hàng,Sắp ra mắt");

        live_post(&app, "ada", "Dao bếp", &knives).await;
        live_post(&app, "ada", "Cuốc", &kids[2]).await;
        assert_eq!(shape(&public(&app).await), "Cửa hàng(Bếp),Sắp ra mắt");
        let item = added.json()["data"]["id"].as_str().unwrap().to_owned();
        let more = app
            .patch(&format!("/api/v1/menus/{menu}/items/{item}"))
            .token("ada")
            .header("if-match", "*")
            .json(json!({"auto_children": 50}))
            .send()
            .await
            .unwrap();
        assert_eq!(more.status_code(), StatusCode::OK, "{}", more.json());
        assert_eq!(shape(&public(&app).await), "Cửa hàng(Bếp,Vườn),Sắp ra mắt");
    })
    .await
    .unwrap();
}
