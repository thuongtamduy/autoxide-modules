//! Combo đang bán: người mua, module khác và trang quản trị thấy gì khi thành phần ngừng bán rồi bán lại.

use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use super::*;
use crate::api::Catalog;
use crate::tests::tools::done;
use crate::tests::{app, pan, public, public_names, refused};

const LIST: &str = "/products?locale=vi";
const PAGE: &str = "/products/bo-noi?locale=vi";

fn uuid(value: &Value) -> Uuid {
    id(value).parse().unwrap()
}

#[tokio::test]
async fn thanh_phan_ngung_ban_thi_combo_het_mua_duoc_ban_lai_thi_tu_mo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (bundle, pot, lid) = selling(&app).await;
        let (_, page) = public(&app, PAGE).await;
        let page = &page["data"];
        assert_eq!((&page["kind"], &page["sale_status"]), (&json!("bundle"), &json!("on_sale")));
        let variant = &page["variants"][0];
        assert_eq!(variant["price"]["amount_minor"], 150_000, "giá của chính nó, không cộng");
        let inside: Vec<Value> = variant["components"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| json!([one["name"], one["quantity"], one["href"]]))
            .collect();
        assert_eq!(
            inside,
            [json!(["Nồi", 2, "/san-pham/noi"]), json!(["Vung", 1, "/san-pham/vung"])]
        );

        let (tenant, catalog) = (app.default_tenant(), app.api::<dyn Catalog>().unwrap());
        let ids = [uuid(first(&bundle)), uuid(first(&pot)), Uuid::now_v7(), uuid(first(&bundle))];
        let infos = catalog.bundle_components(&tenant, &ids).await.unwrap();
        assert_eq!(infos.len(), 1, "hàng thường và ID lạ thì bỏ qua");
        let inside: Vec<_> =
            infos[0].components.iter().map(|one| (one.variant_id, one.quantity)).collect();
        assert_eq!(
            (infos[0].variant_id, inside),
            (ids[0], vec![(uuid(first(&pot)), 2), (uuid(first(&lid)), 1)])
        );
        let sellable = async || {
            let found = catalog.variants(&tenant, &ids[..1], None).await.unwrap();
            assert_eq!(found[0].kind, "bundle");
            found[0].sellable
        };
        assert!(sellable().await);
        let unavailable = "/bundles?unavailable=true";
        let listed = async |uri: &str| -> Vec<String> {
            let (_, page) = crate::tests::send(&app, "ada", "GET", uri, "*", None).await;
            page["data"].as_array().unwrap().iter().map(id).collect()
        };
        assert!(listed(unavailable).await.is_empty());
        let holding = format!("/bundles?product_id={}", id(&lid));
        assert_eq!(listed(&holding).await, [id(&bundle)]);
        assert!(listed(&format!("/bundles?product_id={}", id(&bundle))).await.is_empty());

        // Hai cách mất một món: sản phẩm ngừng bán, hay tắt đúng biến thể đó (sản phẩm hai biến thể vẫn bán).
        let uri = format!("/products/{}", id(&lid));
        ok(&app, "POST", &format!("{uri}/stop-selling"), None).await;
        assert!(!sellable().await);
        assert_eq!(public_names(&app, LIST).await, ["Nồi"]);
        let (status, page) = public(&app, PAGE).await;
        assert!(status.is_success(), "trang còn mở, link không hỏng");
        assert_eq!(page["data"]["sale_status"], "unavailable");
        assert_eq!(page["data"]["variants"][0]["components"][1]["href"], Value::Null);
        assert_eq!(listed(unavailable).await, [id(&bundle)]);
        let now = ok(&app, "GET", &format!("/products/{}", id(&bundle)), None).await;
        let state: Vec<&Value> = now["variants"][0]["components"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| &one["sellable"])
            .collect();
        assert_eq!(
            (state, &now["status"], &now["version"]),
            (vec![&json!(true), &json!(false)], &json!("active"), &bundle["version"])
        );
        // Vẫn sửa được phần khác; mở bán lại thì đòi đủ.
        let own = format!("/products/{}", id(&bundle));
        ok(&app, "PATCH", &own, Some(json!({"tax_category": "vat.standard"}))).await;
        ok(&app, "POST", &format!("{own}/stop-selling"), None).await;
        let answer =
            refused(&app, "POST", &format!("{own}/put-on-sale"), None, (409, "catalog.not_ready"))
                .await;
        assert_eq!(crate::tests::problems(&answer), ["variants.components:not_on_sale"]);

        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        ok(&app, "POST", &format!("{own}/put-on-sale"), None).await;
        assert!(sellable().await);
        assert_eq!(public_names(&app, LIST).await, ["Bộ nồi", "Vung", "Nồi"]);
    })
    .await
    .unwrap();
}

/// Combo hai cỡ mà một cỡ thiếu món: cỡ kia vẫn bán, giá "từ" không tính cỡ thiếu.
#[tokio::test]
async fn mot_bien_the_thieu_mon_thi_chi_no_khong_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let pot = on_sale(&app, "ada", simple("Nồi", "NOI")).await;
        let lids = on_sale(&app, "ada", pan()).await;
        let mut body = combo("Bộ nồi", "X");
        body["options"] = json!([{"code": "set", "names": {"vi": "Bộ"}, "values": [{"code": "2", "names": {"vi": "Hai món"}}, {"code": "3", "names": {"vi": "Ba món"}}]}]);
        body["variants"] = json!([
            {"sku": "B2", "options": {"set": "2"}, "price": {"amount_minor": 200_000}},
            {"sku": "B3", "options": {"set": "3"}, "price": {"amount_minor": 300_000}},
        ]);
        let made = ok(&app, "POST", "/products", Some(body)).await;
        let own = format!("/products/{}", id(&made));
        let slot = |at: usize| format!("{own}/variants/{}/components", id(&made["variants"][at]));
        ok(&app, "PUT", &slot(0), parts(&[(first(&pot), 1), (&lids["variants"][0], 1)])).await;
        ok(&app, "PUT", &slot(1), parts(&[(first(&pot), 3)])).await;
        ok(&app, "POST", &format!("{own}/put-on-sale"), None).await;
        let off = format!("/products/{}/variants/{}", id(&lids), id(&lids["variants"][0]));
        ok(&app, "PATCH", &off, Some(json!({"active": false}))).await;
        let (_, list) = public(&app, LIST).await;
        let shown = list["data"].as_array().unwrap().iter().find(|one| one["kind"] == "bundle").unwrap();
        assert_eq!((&shown["variant_count"], &shown["price_from"]["amount_minor"]), (&json!(1), &json!(300_000)));
        let (_, page) = public(&app, PAGE).await;
        let skus: Vec<&Value> = page["data"]["variants"].as_array().unwrap().iter().map(|one| &one["sku"]).collect();
        assert_eq!((skus, &page["data"]["sale_status"]), (vec![&json!("B3")], &json!("on_sale")));
        // Tắt nốt cỡ còn bán được là ngừng bán: việc của `catalog.publish`.
        let last = format!("{own}/variants/{}", id(&made["variants"][1]));
        refused(&app, "PATCH", &last, Some(json!({"active": false})), (409, "catalog.not_ready")).await;
    })
    .await
    .unwrap();
}

/// Số câu truy vấn không theo số combo, số biến thể.
#[tokio::test]
async fn so_cau_truy_van_khong_theo_so_combo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (bundle, pot, lid) = selling(&app).await;
        let (tenant, catalog) = (app.default_tenant(), app.api::<dyn Catalog>().unwrap());
        let mut ids = vec![uuid(first(&bundle))];
        let count = async |ids: &[Uuid]| {
            let list = format!("/api/v1/catalog/public{LIST}");
            let (answer, list) = app.statements(app.get(&list).send()).await;
            assert!(answer.unwrap().status_code().is_success());
            let (_, variants) = app.statements(catalog.variants(&tenant, ids, None)).await;
            let (_, inside) = app.statements(catalog.bundle_components(&tenant, ids)).await;
            (list.len(), variants.len(), inside.len())
        };
        let few = count(&ids).await;
        for number in 0..5 {
            let made =
                ok(&app, "POST", "/products", Some(combo("Bộ", &format!("B{number}")))).await;
            ok(&app, "PUT", &slot(&made), parts(&[(first(&lid), 1), (first(&pot), 1)])).await;
            ids.push(uuid(first(
                &ok(&app, "POST", &format!("/products/{}/put-on-sale", id(&made)), None).await,
            )));
        }
        assert_eq!(count(&ids).await, few);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_lam_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = app.mcp("ada").await.unwrap();
        let pot = on_sale(&app, "ada", simple("Nồi", "NOI")).await;
        let made = done(&ada, "create_product", json!({"kind": "bundle", "locale": "vi", "name": "Bộ", "amount_minor": 1})).await;
        let set = |quantities: Value| json!({"id": made["id"], "version": "*", "variant_id": first(&made)["id"], "component_ids": [first(&pot)["id"]], "quantities": quantities});
        let (error, answer) = crate::tests::tools::call(&ada, "set_bundle_components", set(json!([1, 2]))).await;
        assert!(error && answer.to_string().contains("quantities"), "{answer}");
        let done_with = done(&ada, "set_bundle_components", set(json!([3]))).await;
        assert_eq!(first(&done_with)["components"][0]["quantity"], 3);
        assert_eq!(done_with, ok(&app, "GET", &format!("/products/{}", id(&made)), None).await);
        let listed = done(&ada, "list_bundles", json!({"product_id": pot["id"]})).await;
        assert_eq!(listed["data"][0]["id"], made["id"]);
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
