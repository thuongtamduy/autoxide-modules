//! Luật của combo: không chứa combo, loại cố định từ lần mở bán đầu, đủ thành phần mới bán, thứ đã mất thì giữ chỗ trống.

use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use super::*;
use crate::tests::{app, on_sale, pan, problems, refused, send};

#[tokio::test]
async fn combo_khong_chua_combo_va_gia_tri_sai_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let pot = ok(&app, "POST", "/products", Some(simple("Nồi", "NOI"))).await;
        let one = ok(&app, "POST", "/products", Some(combo("Một", "C1"))).await;
        let two = ok(&app, "POST", "/products", Some(combo("Hai", "C2"))).await;
        let unknown = json!({"id": Uuid::now_v7()});
        let many: Vec<Value> = (0..21).map(|_| json!({"id": Uuid::now_v7()})).collect();
        let many: Vec<(&Value, i32)> = many.iter().map(|one| (one, 1)).collect();
        for (body, expected) in [
            (parts(&[(first(&two), 1)]), "components.variant_id:bundle"),
            (parts(&[(first(&one), 1)]), "components.variant_id:bundle"),
            (parts(&[(&unknown, 1)]), "components.variant_id:not_found"),
            (parts(&[(&pot, 1)]), "components.variant_id:not_found"),
            (parts(&[(first(&pot), 0)]), "components.quantity:range"),
            (parts(&[(first(&pot), 1001)]), "components.quantity:range"),
            (parts(&[(first(&pot), 1), (first(&pot), 2)]), "components:duplicate"),
            (parts(&many), "components:length"),
        ] {
            let answer = refused(&app, "PUT", &slot(&one), body, (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [expected]);
        }
        refused(&app, "PUT", &slot(&pot), parts(&[]), (409, "catalog.not_a_bundle")).await;
        let none = format!("/products/{}/variants/{}/components", id(&one), id(first(&pot)));
        refused(&app, "PUT", &none, parts(&[]), (404, "catalog.variant_not_found")).await;

        // Gửi lại y như cũ thì không đổi phiên bản; đổi thứ tự hay số lượng thì đổi.
        let set = ok(&app, "PUT", &slot(&one), parts(&[(first(&pot), 2)])).await;
        assert_eq!(ok(&app, "PUT", &slot(&one), parts(&[(first(&pot), 2)])).await, set);
        let more = ok(&app, "PUT", &slot(&one), parts(&[(first(&pot), 3)])).await;
        assert_ne!(more["version"], set["version"]);

        // Đổi loại: món đang nằm trong combo không thành combo được, combo còn món thì chưa thôi làm combo được.
        let kind = |kind: &str| Some(json!({"kind": kind}));
        let (pot_uri, one_uri) =
            (format!("/products/{}", id(&pot)), format!("/products/{}", id(&one)));
        refused(&app, "PATCH", &pot_uri, kind("bundle"), (409, "catalog.used_in_bundle")).await;
        refused(&app, "PATCH", &one_uri, kind("physical"), (409, "catalog.bundle_has_components"))
            .await;
        ok(&app, "PUT", &slot(&one), parts(&[])).await;
        ok(&app, "PATCH", &one_uri, kind("physical")).await;
        ok(&app, "PATCH", &pot_uri, kind("bundle")).await;
        ok(&app, "PUT", &slot(&pot), parts(&[(first(&one), 1)])).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_mo_ban_khi_du_mon_va_loai_co_dinh_sau_do() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let pot = ok(&app, "POST", "/products", Some(simple("Nồi", "NOI"))).await;
        let made = ok(&app, "POST", "/products", Some(combo("Bộ", "BO"))).await;
        let open = format!("/products/{}/put-on-sale", id(&made));
        let answer = refused(&app, "POST", &open, None, (409, "catalog.not_ready")).await;
        assert_eq!(problems(&answer), ["variants.components:required"]);
        ok(&app, "PUT", &slot(&made), parts(&[(first(&pot), 1)])).await;
        let answer = refused(&app, "POST", &open, None, (409, "catalog.not_ready")).await;
        assert_eq!(problems(&answer), ["variants.components:not_on_sale"], "món còn là bản nháp");
        ok(&app, "POST", &format!("/products/{}/put-on-sale", id(&pot)), None).await;
        ok(&app, "POST", &open, None).await;
        // Đang bán: không bỏ hết món, không thay bằng món chưa bán; đổi loại thì không bao giờ nữa.
        refused(&app, "PUT", &slot(&made), parts(&[]), (409, "catalog.not_ready")).await;
        let draft = ok(&app, "POST", "/products", Some(simple("Vung", "VUNG"))).await;
        refused(
            &app,
            "PUT",
            &slot(&made),
            parts(&[(first(&draft), 1)]),
            (422, "validation_failed"),
        )
        .await;
        for (product, kind) in [(&made, "physical"), (&pot, "bundle")] {
            let uri = format!("/products/{}", id(product));
            refused(
                &app,
                "PATCH",
                &uri,
                Some(json!({"kind": kind})),
                (409, "catalog.bundle_kind_fixed"),
            )
            .await;
        }
    })
    .await
    .unwrap();
}

/// Món bị xoá (chưa từng bán nên xoá được): combo giữ dòng trống và không mở bán được, không lặng lẽ thành combo ít món.
#[tokio::test]
async fn mon_da_mat_thi_giu_cho_trong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let pot = on_sale(&app, "ada", simple("Nồi", "NOI")).await;
        let lids = ok(&app, "POST", "/products", Some(pan())).await;
        let made = ok(&app, "POST", "/products", Some(combo("Bộ", "BO"))).await;
        let given = parts(&[(first(&pot), 1), (first(&lids), 1)]);
        ok(&app, "PUT", &slot(&made), given.clone()).await;
        let (uri, lid) = (format!("/products/{}", id(&made)), format!("/products/{}", id(&lids)));
        let second = async || {
            let now = ok(&app, "GET", &uri, None).await;
            now["variants"][0]["components"][1].clone()
        };
        ok(&app, "DELETE", &lid, None).await;
        assert_eq!(
            (&second().await["sku"], &second().await["sellable"]),
            (&Value::Null, &json!(false))
        );
        ok(&app, "POST", &format!("/trash{lid}/restore"), None).await;
        assert_eq!(second().await["sku"], first(&lids)["sku"], "khôi phục thì có lại");
        ok(&app, "DELETE", &format!("{lid}/variants/{}", id(first(&lids))), None).await;
        assert_eq!(second().await["variant_id"], first(&lids)["id"]);
        let answer =
            refused(&app, "POST", &format!("{uri}/put-on-sale"), None, (409, "catalog.not_ready"))
                .await;
        assert_eq!(problems(&answer), ["variants.components:not_on_sale"]);
        // Sửa combo mà vẫn nêu món đã mất thì bị từ chối: phải thay nó.
        let again = parts(&[(first(&pot), 2), (first(&lids), 1)]);
        refused(&app, "PUT", &slot(&made), again, (422, "validation_failed")).await;
        ok(&app, "PUT", &slot(&made), parts(&[(first(&pot), 2)])).await;
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        // Xoá biến thể hay cả combo thì thành phần của nó đi theo, món không còn bị giữ.
        let other = ok(&app, "POST", "/products", Some(combo("Khác", "KH"))).await;
        let spare = ok(&app, "POST", "/products", Some(simple("Rời", "ROI"))).await;
        ok(&app, "PUT", &slot(&other), parts(&[(first(&spare), 1)])).await;
        let other = format!("/products/{}", id(&other));
        ok(&app, "DELETE", &other, None).await;
        let spare = format!("/products/{}", id(&spare));
        let bundle = || Some(json!({"kind": "bundle"}));
        refused(&app, "PATCH", &spare, bundle(), (409, "catalog.used_in_bundle")).await;
        ok(&app, "DELETE", &format!("/trash{other}"), None).await;
        ok(&app, "PATCH", &spare, bundle()).await;
    })
    .await
    .unwrap();
}

/// Hai lệnh cùng lúc: đưa A vào combo B, và biến A thành combo. Chỉ một lệnh được.
#[tokio::test]
async fn cung_luc_khong_lach_duoc_combo_long_combo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for round in 0..6 {
            let part =
                ok(&app, "POST", "/products", Some(simple("Món", &format!("M{round}")))).await;
            let made = ok(&app, "POST", "/products", Some(combo("Bộ", &format!("B{round}")))).await;
            let (part_uri, target) = (format!("/products/{}", id(&part)), slot(&made));
            let (put, patch) = tokio::join!(
                send(&app, "ada", "PUT", &target, "*", parts(&[(first(&part), 1)])),
                send(&app, "ada", "PATCH", &part_uri, "*", Some(json!({"kind": "bundle"}))),
            );
            let done = [&put, &patch].iter().filter(|(status, _)| status.is_success()).count();
            assert_eq!(done, 1, "{put:?} {patch:?}");
        }
    })
    .await
    .unwrap();
}

/// Combo từng mở bán có trang công khai, kể cả khi đang ngừng hay đang thiếu món: hàng nháp không vào được đó.
#[tokio::test]
async fn hang_nhap_khong_lo_qua_trang_combo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (made, pot, lid) = selling(&app).await;
        let marker = "Bí mật mùa sau";
        let draft = ok(&app, "POST", "/products", Some(simple(marker, "NHAP"))).await;
        let stopped = on_sale(&app, "ada", simple("Cũ", "CU")).await;
        ok(&app, "POST", &format!("/products/{}/stop-selling", id(&stopped)), None).await;
        let swap = |part: &Value| parts(&[(first(&pot), 2), (first(part), 1)]);
        let never = async || {
            let target = slot(&made);
            let answer =
                refused(&app, "PUT", &target, swap(&draft), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), ["components.variant_id:never_on_sale"]);
            let (status, page) = crate::tests::public(&app, "/products/bo-noi?locale=vi").await;
            assert!(status.is_success() && !page.to_string().contains(marker), "{page}");
        };
        // Đang thiếu một món: thay bằng món khác cũng không bán thì được, bằng hàng nháp thì không.
        ok(&app, "POST", &format!("/products/{}/stop-selling", id(&lid)), None).await;
        never().await;
        ok(&app, "PUT", &slot(&made), swap(&stopped)).await;
        ok(&app, "POST", &format!("/products/{}/stop-selling", id(&made)), None).await;
        never().await;
    })
    .await
    .unwrap();
}

/// Biến thể đang tắt của một sản phẩm đang bán (cỡ chưa ra mắt, hay cỡ vừa tắt) không hiện nhãn qua trang combo.
#[tokio::test]
async fn bien_the_tat_khong_lo_qua_trang_combo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (made, _, _) = selling(&app).await;
        let mut body = pan();
        body["options"][0]["values"][0]["names"]["vi"] = json!("Bản Tết 2027");
        body["variants"][0]["options"]["size"] = json!("28");
        let pans = on_sale(&app, "ada", body).await;
        let coming = pans["variants"]
            .as_array()
            .unwrap()
            .iter()
            .find(|one| one["options"]["size"] == "28")
            .unwrap();
        ok(&app, "PUT", &slot(&made), parts(&[(coming, 1)])).await;
        let seen = async || {
            let (status, page) = crate::tests::public(&app, "/products/bo-noi?locale=vi").await;
            assert!(status.is_success(), "{page}");
            page.to_string().contains("Bản Tết 2027")
        };
        assert!(seen().await, "đang bán thì hiện");
        let uri = format!("/products/{}/variants/{}", id(&pans), id(coming));
        ok(&app, "PATCH", &uri, Some(json!({"active": false}))).await;
        assert!(!seen().await, "combo đang thiếu món");
        ok(&app, "POST", &format!("/products/{}/stop-selling", id(&made)), None).await;
        assert!(!seen().await, "combo đã ngừng bán");
    })
    .await
    .unwrap();
}
