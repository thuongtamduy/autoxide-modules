//! Định nghĩa thuộc tính: tạo, sửa, xoá, điều cấm.

use super::*;

#[tokio::test]
async fn tao_sua_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = attribute(&app, choice("Chất liệu", &["Gang", "Gỗ sồi"])).await;
        assert_eq!((&made["code"], &made["kind"]), (&json!("chat-lieu"), &json!("choice")));
        assert_eq!(made["choices"][1], json!({"code": "go-soi", "names": {"vi": "Gỗ sồi"}}));
        assert_eq!((&made["visible"], &made["filterable"]), (&json!(true), &json!(true)));
        let uri = format!("/attributes/{}", id(&made));
        assert_eq!(ok(&app, "GET", &uri, None).await, made);
        // Thứ tự hiển thị quyết thứ tự danh sách.
        let weight = json!({"kind": "number", "code": "nang", "names": {"vi": "Nặng"}, "units": {"vi": "kg"}, "sort_order": 5});
        attribute(&app, weight).await;
        let first = ok(&app, "PATCH", &uri, Some(json!({"sort_order": 9}))).await;
        let codes = |list: Value| -> Vec<Value> {
            list.as_array().unwrap().iter().map(|one| one["code"].clone()).collect()
        };
        assert_eq!(codes(ok(&app, "GET", "/attributes", None).await), ["nang", "chat-lieu"]);
        // Đổi tên, thêm và xếp lại lựa chọn; tên lựa chọn đổi mà mã giữ nguyên.
        let edit = json!({
            "names": {"vi": "Vật liệu", "en": "Material"},
            "choices": [{"code": "go-soi", "names": {"vi": "Sồi"}}, {"names": {"vi": "Nhôm"}}, {"code": "gang", "names": {"vi": "Gang"}}],
        });
        let (status, answer) =
            send(&app, "ada", "PATCH", &uri, made["version"].as_str().unwrap(), Some(edit.clone())).await;
        assert_eq!((status.as_u16(), &answer["code"]), (412, &json!("precondition_failed")));
        let (status, answer) =
            send(&app, "ada", "PATCH", &uri, first["version"].as_str().unwrap(), Some(edit.clone())).await;
        assert!(status.is_success(), "{answer}");
        let now = answer["data"].clone();
        assert_eq!((&now["code"], &now["names"]["en"]), (&json!("chat-lieu"), &json!("Material")));
        let order: Vec<&Value> = now["choices"].as_array().unwrap().iter().map(|one| &one["code"]).collect();
        assert_eq!(order, ["go-soi", "nhom", "gang"]);
        // Gửi lại y như cũ: không đổi phiên bản.
        assert_eq!(ok(&app, "PATCH", &uri, Some(edit)).await["version"], now["version"]);
        ok(&app, "DELETE", &uri, None).await;
        refused(&app, "GET", &uri, None, (404, "catalog.attribute_not_found")).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tu_choi_dinh_nghia_sai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        attribute(&app, choice("Màu", &["Đỏ"])).await;
        refused(&app, "POST", "/attributes", Some(choice("Mẫu", &[])), (409, "catalog.attribute_code_taken")).await;
        for (body, expected) in [
            (json!({"kind": "text", "code": "a", "names": {}}), "names:length"),
            (json!({"kind": "text", "names": {"vi": "A"}, "code": "Có Dấu"}), "code:format"),
            (json!({"kind": "text", "names": {"vi": "A"}, "filterable": true}), "filterable:not_allowed"),
            (json!({"kind": "date", "names": {"vi": "A"}, "filterable": true}), "filterable:not_allowed"),
            (json!({"kind": "boolean", "names": {"vi": "A"}, "filterable": true, "visible": false}), "filterable:conflict"),
            (json!({"kind": "text", "names": {"vi": "A"}, "units": {"vi": "kg"}}), "units:not_allowed"),
            (json!({"kind": "text", "names": {"vi": "A"}, "choices": choices(&["x"])}), "choices:not_allowed"),
            (json!({"kind": "choice", "names": {"vi": "A"}, "choices": choices(&["Đỏ", "đo"])}), "choices.code:duplicate"),
            (json!({"kind": "text", "names": {"vi": "A"}, "sort_order": -1}), "sort_order:range"),
        ] {
            let answer = refused(&app, "POST", "/attributes", Some(body.clone()), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [expected], "{body}");
        }
        let french = json!({"kind": "text", "names": {"fr": "A"}});
        refused(&app, "POST", "/attributes", Some(french), (400, "catalog.locale_not_allowed")).await;
    })
    .await
    .unwrap();
}

/// Còn sản phẩm dùng thì không xoá được thuộc tính, không bỏ được lựa chọn; sản phẩm trong thùng rác không giữ.
#[tokio::test]
async fn dang_dung_thi_khong_mat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let one = attribute(&app, choice("Chất liệu", &["Gang", "Gang đúc", "Gỗ"])).await;
        let many = json!({"kind": "choices", "names": {"vi": "Dùng cho"}, "choices": choices(&["Bếp từ", "Bếp ga"])});
        let many = attribute(&app, many).await;
        let (one_uri, many_uri) = (format!("/attributes/{}", id(&one)), format!("/attributes/{}", id(&many)));
        // Sản phẩm chưa có biến thể nào cũng tính.
        let draft = json!({"kind": "service", "translations": [{"locale": "vi", "name": "Nháp"}]});
        let uri = format!("/products/{}", id(&ok(&app, "POST", "/products", Some(draft)).await));
        set(&app, &uri, json!({"chat-lieu": "gang", "dung-cho": ["bep-ga", "bep-tu"]})).await;
        for uri in [&one_uri, &many_uri] {
            refused(&app, "DELETE", uri, None, (409, "catalog.attribute_in_use")).await;
        }
        let without = |names: &[&str]| Some(json!({"choices": choices(names)}));
        refused(&app, "PATCH", &one_uri, without(&["Gang đúc", "Gỗ"]), (409, "catalog.attribute_choice_in_use")).await;
        refused(&app, "PATCH", &many_uri, without(&["Bếp từ"]), (409, "catalog.attribute_choice_in_use")).await;
        // `gang-duc` không bị nhầm với `gang`.
        ok(&app, "PATCH", &one_uri, without(&["Gang", "Gỗ"])).await;
        ok(&app, "DELETE", &uri, None).await;
        ok(&app, "PATCH", &many_uri, without(&["Bếp từ"])).await;
        ok(&app, "DELETE", &one_uri, None).await;
        let back = ok(&app, "POST", &format!("/trash{uri}/restore"), None).await;
        assert_eq!(values(&back), json!({"dung-cho": ["bep-tu", "bep-ga"]}));
        // Sửa thuộc tính khác của sản phẩm vẫn được; đặt lại lựa chọn đã bỏ thì không.
        ok(&app, "PATCH", &uri, Some(json!({"tax_category": "x"}))).await;
        refused(&app, "PATCH", &format!("{uri}/attributes"), Some(json!({"values": {"dung-cho": ["bep-ga"]}})), (422, "validation_failed")).await;
    })
    .await
    .unwrap();
}

/// Đặt giá trị cùng lúc với xoá thuộc tính (hay bỏ lựa chọn): không bao giờ còn giá trị trỏ vào chỗ trống.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn xoa_cung_luc_voi_dat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        let uri = format!("/products/{}/attributes", id(&made));
        for round in 0..6 {
            let name = format!("Màu {round}");
            let color = attribute(&app, choice(&name, &["Đỏ", "Xanh"])).await;
            let code = color["code"].as_str().unwrap().to_owned();
            let target = format!("/attributes/{}", id(&color));
            let put =
                send(&app, "ada", "PATCH", &uri, "*", Some(json!({"values": {(&code): "do"}})));
            let (method, body, clash) = if round % 2 == 0 {
                ("DELETE", None, "catalog.attribute_in_use")
            } else {
                (
                    "PATCH",
                    Some(json!({"choices": choices(&["Xanh"])})),
                    "catalog.attribute_choice_in_use",
                )
            };
            let change = send(&app, "ada", method, &target, "*", body);
            let ((put, answer), (changed, problem)) = tokio::join!(put, change);
            // Đúng một bên thắng.
            assert_ne!(put.is_success(), changed.is_success(), "{answer} {problem}");
            if put.is_success() {
                assert_eq!(problem["code"], clash);
                assert_eq!(values(&answer["data"])[&code], "do");
            } else {
                assert_eq!(put.as_u16(), 422, "{answer}");
            }
        }
    })
    .await
    .unwrap();
}
