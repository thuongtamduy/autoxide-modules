//! Đưa hàng ra khỏi quy tắc bằng danh mục: xoá, dời, rút nhóm. Hàng đang bán không vì thế mà bán tiếp ngoài luật, và rút quy tắc ra rồi
//! đặt lại không cho thêm hạn bổ sung.

use autoxide_kernel::time::Duration;
use serde_json::json;

use super::*;
use crate::rules::tests::{code, morning, refusal};
use crate::tests::categories::category;
use crate::tests::{id, public_names};

#[tokio::test]
async fn danh_muc_con_hang_dang_ban_thi_khong_bo_duoc_luat() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let drinks = world.grouped("Rượu", &["label-07"]).await;
        let wine = category(app, "Vang", Some(&drinks)).await;
        let plain = category(app, "Khác", None).await;
        let made = world.draft("Chai", &[&wine]).await;
        let lacking = world.blocked(&made).await;
        let label = lacking
            .iter()
            .filter_map(|one| one.strip_prefix("attributes.")?.split([':', '|']).next());
        world.fill(&made, &label.collect::<Vec<_>>()).await;
        let on_sale = refusal(409, "catalog.category_on_sale");
        let done = refusal(200, "");
        let groups = |codes: Value| Some(json!({"groups": codes}));
        let of_drinks = format!("/categories/{drinks}/rule-groups");
        let moving = format!("/categories/{wine}/move");
        let to = |parent: &str| Some(json!({"parent_id": parent}));
        let gone = format!("/categories/{wine}");
        world.open(&made).await;
        for (method, uri, body) in [
            ("DELETE", &gone, None),
            ("POST", &moving, to(&plain)),
            ("PUT", &of_drinks, groups(json!([]))),
        ] {
            assert_eq!(code(app, "ada", method, uri, body).await, on_sale, "{method} {uri}");
        }
        // Đổi nhóm cho đúng thì được, và nhóm của chính danh mục con cũng tính.
        assert_eq!(
            code(app, "ada", "PUT", &of_drinks, groups(json!(["label-07", "label-other"]))).await,
            done
        );
        world.group(&wine, &["label-07"]).await;
        assert_eq!(code(app, "ada", "PUT", &of_drinks, groups(json!([]))).await, done);
        assert_eq!(code(app, "ada", "POST", &moving, to(&plain)).await, done);
        // Ngừng bán rồi thì người bán sắp xếp lại được.
        ok(app, "POST", &format!("/products/{}/stop-selling", id(&made)), None).await;
        assert_eq!(
            code(app, "ada", "PUT", &format!("{gone}/rule-groups"), groups(json!([]))).await,
            done
        );
        assert_eq!(code(app, "ada", "DELETE", &gone, None).await.0, 204);
    })
    .await
    .unwrap();
}

/// Nhóm do nhánh khác đặt không cứu được hàng của mình; danh mục khác của chính hàng đó, và hàng số, thì có.
#[tokio::test]
async fn nhom_tinh_theo_nut_cua_san_pham() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let drinks = world.grouped("Rượu", &["label-other"]).await;
        let wine = category(app, "Vang", Some(&drinks)).await;
        let red = category(app, "Vang đỏ", Some(&wine)).await;
        world.selling("Chai", &[&wine]).await;
        let of_a = world.tree.a.as_uuid();
        for child in [&wine, &red] {
            let uri = format!("/categories/{child}/rule-groups");
            let body = json!({"groups": ["label-other"], "org_id": of_a});
            crate::tests::ok_as(app, "north", "PUT", &uri, Some(body)).await;
        }
        let up = Some(json!({"parent_id": null}));
        let moving = format!("/categories/{wine}/move");
        let on_sale = refusal(409, "catalog.category_on_sale");
        assert_eq!(code(app, "ada", "POST", &moving, up).await, on_sale);

        let toys = world.grouped("Đồ chơi", &["label-other"]).await;
        let gifts = world.grouped("Quà", &["label-other"]).await;
        for name in ["H1", "H2", "H3"] {
            world.selling(name, &[&toys, &gifts]).await;
        }
        let mut body = crate::tests::simple("Sách nói", "SN");
        body["kind"] = json!("digital");
        body["category_ids"] = json!([toys]);
        let book = ok(app, "POST", "/products", Some(body)).await;
        crate::digital::tests::give(app, &book, b"%PDF-1.4", None).await;
        world.open(&book).await;
        let none = || Some(json!({"groups": []}));
        let of = |category: &str| format!("/categories/{category}/rule-groups");
        assert_eq!(code(app, "ada", "PUT", &of(&toys), none()).await, refusal(200, ""));
        assert_eq!(code(app, "ada", "PUT", &of(&gifts), none()).await, on_sale);
    })
    .await
    .unwrap();
}

/// Dời danh mục vào dưới danh mục bị cấm bán: ngừng trong vài phút, không chờ sáng mai.
#[tokio::test]
async fn doi_vao_danh_muc_bi_cam() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let banned = world.grouped("Cấm", &["label-other"]).await;
        world.rule(json!({"kind": "ban", "reason": "Thu hồi", "category_id": banned})).await;
        let plain = world.grouped("Thường", &["label-other"]).await;
        let made = world.selling("Hộp", &[&plain]).await;
        start_of_day(&world).await;
        world.go(app.clock().now() + Duration::from_mins(10));
        world.work().await;
        let under = Some(json!({"parent_id": banned}));
        ok(app, "POST", &format!("/categories/{plain}/move"), under).await;
        world.go(app.clock().now() + Duration::from_mins(3));
        world.work().await;
        assert_eq!(world.status(&made).await, "inactive");
        assert_eq!(public_names(app, "/products?locale=vi").await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Rút nhóm ra rồi đặt lại, hay ngừng bán rồi mở lại lúc quy tắc vắng mặt: hạn bổ sung chỉ chạy tiếp, không tính lại từ đầu.
#[tokio::test]
async fn khong_keo_dai_duoc_han_bo_sung() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::with_grace(test).await;
        let app = &world.app;
        let creams = world.grouped("Kem", &["label-other"]).await;
        let made = world.selling("Hộp", &[&creams]).await;
        let settle = async || {
            world.go(app.clock().now() + Duration::from_mins(3));
            world.work().await;
        };
        world.group(&creams, &["label-14"]).await;
        settle().await;
        assert_eq!(issues(&world).await[0]["stop_on"], "2027-03-03");
        // Hai mươi ngày đã dùng (01/02 tới hết 20/02).
        world.go(morning(20, 2));
        world.group(&creams, &["label-other"]).await;
        settle().await;
        assert_eq!(issues(&world).await, json!([]), "không còn gì để báo, và dòng nhớ thì không ai thấy");
        assert_eq!(world.readiness(&made).await["issue"], Value::Null);
        let uri = format!("/products/{}", id(&made));
        ok(app, "POST", &format!("{uri}/stop-selling"), None).await;
        world.open(&made).await;
        world.go(morning(1, 4));
        start_of_day(&world).await;
        world.group(&creams, &["label-14"]).await;
        settle().await;
        let found = issues(&world).await;
        assert_eq!(found[0]["stop_on"], "2027-04-11", "còn 10 ngày: {found}");
        // Một ngày đặt đi đặt lại nhiều lần thì mỗi lần cũng mất một ngày.
        for _ in 0..2 {
            for codes in [&["label-other"], &["label-14"]] {
                world.group(&creams, codes).await;
                settle().await;
            }
        }
        assert_eq!(issues(&world).await[0]["stop_on"], "2027-04-09");
        // Điền lúc quy tắc vắng mặt rồi xoá ngay: chưa từng bổ sung.
        world.group(&creams, &["label-other"]).await;
        settle().await;
        let filled = world.fill(&made, &["thanh-phan"]).await;
        assert_eq!(filled["status"], "active");
        let empty = json!({"values": {"thanh-phan": null}});
        ok(app, "PATCH", &format!("{uri}/attributes"), Some(empty)).await;
        world.group(&creams, &["label-14"]).await;
        settle().await;
        assert_eq!(issues(&world).await[0]["stop_on"], "2027-04-08");
        // Bổ sung thật thì quên: sau này thiếu lại là chuyện mới.
        let lacking = world.readiness(&made).await;
        let lacking = crate::rules::tests::lacks(&lacking["missing"]);
        let label = lacking.iter().filter_map(|one| one.strip_prefix("attributes.")?.split([':', '|']).next());
        world.fill(&made, &label.collect::<Vec<_>>()).await;
        let paper = json!({"kind": "cong-bo-my-pham", "number": "1", "issuer": "x", "product_ids": [id(&made)]});
        ok(app, "POST", "/documents", Some(paper)).await;
        settle().await;
        assert_eq!(issues(&world).await, json!([]));
        world.go(morning(1, 6));
        start_of_day(&world).await;
        assert_eq!(world.status(&made).await, "active");
    })
    .await
    .unwrap();
}

/// Quy tắc vắng mặt lâu rồi mới có lại: là chuyện mới, báo trước và cho đủ hạn, không ngừng bán bất ngờ.
#[tokio::test]
async fn lau_roi_thi_tinh_lai_tu_dau() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::with_grace(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        let made = world.selling("Hộp", &[&other]).await;
        let ask = || json!({"kind": "attribute", "attribute": "canh-bao-rieng", "reason": "x"});
        let rule = world.rule(ask()).await;
        start_of_day(&world).await;
        world.go(morning(2, 3));
        ok(app, "GET", &format!("/products/{}", id(&made)), None).await;
        assert_eq!(code(app, "ada", "DELETE", &format!("/rules/{}", id(&rule)), None).await.0, 204);
        start_of_day(&world).await;
        world.go(morning(1, 7));
        start_of_day(&world).await;
        world.rule(ask()).await;
        world.go(app.clock().now() + Duration::from_mins(3));
        world.work().await;
        assert_eq!(world.status(&made).await, "active");
        assert_eq!(issues(&world).await[0]["stop_on"], "2027-07-31");
    })
    .await
    .unwrap();
}

/// Lựa chọn chỉ có tên tiếng Anh thì người mua Việt Nam không đọc được: chưa tính là có.
#[tokio::test]
async fn lua_chon_phai_co_ten_tieng_viet() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let choices = json!([{"code": "jp", "names": {"en": "Japan"}}, {"code": "vn", "names": {"vi": "Việt Nam"}}]);
        let origin = json!({"kind": "choice", "code": "xuat-xu", "names": {"vi": "Xuất xứ"}, "choices": choices});
        let origin = ok(app, "POST", "/attributes", Some(origin)).await;
        let other = world.grouped("Khác", &["label-other"]).await;
        let mut body = crate::tests::simple("Hộp", "HOP");
        body["category_ids"] = json!([other]);
        let made = ok(app, "POST", "/products", Some(body)).await;
        world.fill(&made, &["don-vi-chiu-trach-nhiem", "dia-chi-chiu-trach-nhiem"]).await;
        let uri = format!("/products/{}/attributes", id(&made));
        ok(app, "PATCH", &uri, Some(json!({"values": {"xuat-xu": "jp"}}))).await;
        assert_eq!(world.blocked(&made).await, ["attributes.xuat-xu:required"]);
        ok(app, "PATCH", &uri, Some(json!({"values": {"xuat-xu": "vn"}}))).await;
        world.open(&made).await;
        // Đang có hàng mang nó thì không bỏ tên tiếng Việt được, như không bỏ lựa chọn được.
        let unnamed = json!({"choices": [{"code": "jp", "names": {"en": "Japan"}}, {"code": "vn", "names": {"en": "Vietnam"}}]});
        let target = format!("/attributes/{}", id(&origin));
        let in_use = refusal(409, "catalog.attribute_choice_in_use");
        assert_eq!(code(app, "ada", "PATCH", &target, Some(unnamed)).await, in_use);
    })
    .await
    .unwrap();
}
