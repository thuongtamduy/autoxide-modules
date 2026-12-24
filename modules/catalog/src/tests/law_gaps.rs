//! Điều kiện bán theo luật: cột của K12, bộ lọc, gói luật.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::readiness::tests::start_of_day;
use crate::rules::pack::{self, Require};
use crate::rules::tests::{World, code, morning, refusal, tobacco_banned};
use crate::tests::images::{PNG, set_public, upload};
use crate::tests::{id, ok, ok_as, on_sale, problems, public, public_names, refused, send, simple};

/// K1 × K12: cột thắng thuộc tính "ở mọi chỗ người mua thấy", nhưng bộ lọc, số đếm và bộ sưu tập theo điều kiện vẫn đọc thuộc tính cũ. Người
/// mua lọc "500 g" thì ra hàng mà trang của nó ghi 1 kg.
#[tokio::test]
async fn bo_loc_theo_cot_khong_theo_thuoc_tinh_bi_thay() {
    TestDatabase::run(async |test| {
        let app = crate::tests::app(test).await;
        let net = json!({"kind": "choice", "code": "dinh-luong", "names": {"vi": "Định lượng"}, "filterable": true,
            "choices": [{"code": "500g", "names": {"vi": "500 g"}}, {"code": "1kg", "names": {"vi": "1 kg"}}]});
        ok(&app, "POST", "/attributes", Some(net)).await;
        let made = on_sale(&app, "ada", simple("Gạo", "GAO")).await;
        let uri = format!("/products/{}", id(&made));
        ok(&app, "PATCH", &format!("{uri}/attributes"), Some(json!({"values": {"dinh-luong": "500g"}}))).await;
        let own = format!("{uri}/variants/{}", id(&made["variants"][0]));
        ok(&app, "PATCH", &own, Some(json!({"net_content": {"value": 1, "unit": "kg"}}))).await;
        // Trang: chỉ còn 1 kg, thuộc tính không hiện nữa.
        let (_, page) = public(&app, "/products/gao?locale=vi").await;
        assert_eq!(page["data"]["variants"][0]["net_content"]["text"], "1 kg");
        assert_eq!(page["data"]["attributes"], json!([]), "thuộc tính đã bị cột thay");
        let filtered = public_names(&app, "/products?locale=vi&attributes=dinh-luong:500g").await;
        let (_, filters) = public(&app, "/product-filters?locale=vi").await;
        assert_eq!(
            (filtered, filters["data"]["attributes"].to_string().contains("500 g")),
            (Vec::<String>::new(), false),
            "lọc 500 g vẫn ra hàng ghi 1 kg"
        );
    })
    .await
    .unwrap();
}

/// Năm cột của K12 đang là thứ duy nhất thoả nội dung nhãn: không bỏ được khi đang bán; thêm hay bật biến thể thiếu chúng cũng không.
#[tokio::test]
async fn bo_cot_dang_thoa_nhan() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        for field in ["dinh-luong", "khoi-luong", "han-dung", "co-so-bao-hanh", "ma-so-ma-vach"] {
            world.rule(json!({"kind": "attribute", "attribute": field, "reason": "x"})).await;
        }
        let mut body = simple("Hộp", "HOP");
        body["category_ids"] = json!([other]);
        let size = |code: &str| json!({"code": code, "names": {"vi": code}});
        body["options"] = json!([{"code": "co", "names": {"vi": "Cỡ"}, "values": [size("s"), size("m"), size("l")]}]);
        let full = |sku: &str, at: &str, barcode: &str, active: bool| {
            json!({"sku": sku, "options": {"co": at}, "barcode": barcode, "active": active, "price": {"amount_minor": 1000},
                "net_content": {"value": 500, "unit": "g"}, "shelf_life": {"value": 12, "unit": "month"}})
        };
        body["variants"] = json!([full("HOP-S", "s", "4006381333931", true)]);
        let made = ok(app, "POST", "/products", Some(body)).await;
        ok(app, "POST", "/rules/attributes", Some(json!({}))).await;
        world.fill(&made, &["xuat-xu", "don-vi-chiu-trach-nhiem", "dia-chi-chiu-trach-nhiem"]).await;
        let uri = format!("/products/{}", id(&made));
        let warranty = |place: &str| json!({"term": {"value": 1, "unit": "year"}, "translations": [{"locale": "vi", "place": place}]});
        ok(app, "PUT", &format!("{uri}/warranty"), Some(warranty("1 Phố Mẫu"))).await;
        world.open(&made).await;
        let own = format!("{uri}/variants/{}", id(&made["variants"][0]));
        let not_ready = refusal(409, "catalog.not_ready");
        for (method, target, change) in [
            ("PATCH", own.clone(), json!({"net_content": null})),
            ("PATCH", own.clone(), json!({"net_content": {"value": 500, "unit": "ml"}})),
            ("PATCH", own.clone(), json!({"shelf_life": null})),
            ("PATCH", own.clone(), json!({"barcode": null})),
            ("PATCH", own.clone(), json!({"barcode": "KHONG-GTIN"})),
            ("PUT", format!("{uri}/warranty"), warranty("")),
            ("PUT", format!("{uri}/warranty"), json!({"covered": false})),
            ("POST", format!("{uri}/variants"), json!({"sku": "HOP-M", "options": {"co": "m"}, "price": {"amount_minor": 1}})),
        ] {
            assert_eq!(code(app, "ada", method, &target, Some(change.clone())).await, not_ready, "{method} {target} {change}");
        }
        assert_eq!(code(app, "ada", "DELETE", &format!("{uri}/warranty"), None).await, not_ready);
        // Biến thể tắt thêm được, bật lên thì đòi đủ.
        let bare = json!({"sku": "HOP-L", "options": {"co": "l"}, "active": false, "price": {"amount_minor": 1}});
        let after = ok(app, "POST", &format!("{uri}/variants"), Some(bare)).await;
        let bare = after["variants"].as_array().unwrap().iter().find(|one| one["sku"] == "HOP-L").unwrap();
        let bare = format!("{uri}/variants/{}", id(bare));
        assert_eq!(code(app, "ada", "PATCH", &bare, Some(json!({"active": true}))).await, not_ready);
        let (_, errors) = crate::transfers::tests::import(app, "ada", "catalog.products", "sku,active\nHOP-L,true\n", false).await;
        assert!(!errors.is_empty(), "nhập file bật được biến thể thiếu");
        assert_eq!(world.status(&made).await, "active");
    })
    .await
    .unwrap();
}

/// NĐ 163/2025 Điều 41 khoản 1 điểm a, b buộc đăng "ngày cấp" của giấy chứng nhận và chứng chỉ; điểm c buộc có "hình ảnh thực tế của sản phẩm".
#[tokio::test]
async fn thuoc_doi_ngay_cap_va_hinh() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let medicine = world.grouped("Thuốc", &["medicine-otc"]).await;
        let made = world.draft("Hộp", &[&medicine]).await;
        let lacking = world.blocked(&made).await;
        let label = lacking.iter().filter_map(|one| one.strip_prefix("attributes.")?.split([':', '|']).next());
        world.fill(&made, &label.collect::<Vec<_>>()).await;
        for kind in ["gcn-kinh-doanh-duoc", "chung-chi-hanh-nghe-duoc"] {
            let mut paper = json!({"kind": kind, "number": "1", "issuer": "Sở Y tế", "holder": "Nhà thuốc Mẫu, 1 Phố Mẫu", "product_ids": [id(&made)]});
            let answer = refused(app, "POST", "/documents", Some(paper.clone()), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), ["issued_on:required"]);
            paper["issued_on"] = json!("2026-01-31");
            let paper = ok(app, "POST", "/documents", Some(paper)).await;
            let uri = format!("/documents/{}", id(&paper));
            assert_eq!(code(app, "ada", "PATCH", &uri, Some(json!({"issued_on": null}))).await.0, 422);
        }
        assert_eq!(world.blocked(&made).await, ["images:required"]);
        world.picture(&made).await;
        world.open(&made).await;
        // Đang bán thì không bỏ hình được.
        let uri = format!("/products/{}/images", id(&made));
        assert_eq!(code(app, "ada", "PUT", &uri, Some(json!({"file_ids": []}))).await, refusal(409, "catalog.not_ready"));
    })
    .await
    .unwrap();
}

/// Luật 55/2026 Điều 1 khoản 3 (Điều 9 khoản 4 mới, từ 01/7/2027) cấm trưng bày hình ảnh, nhãn thuốc lá trên môi trường điện tử; hệ thống chặn sớm, từ
/// 24/12/2026. Tới ngày đó hàng tự
/// ngừng bán, và khác hàng ngừng bán khác, nó, combo có nó và danh mục của nó biến khỏi mọi đường công khai, đúng 0 giờ, không chờ job.
#[tokio::test]
async fn trang_thuoc_la_dong_tu_ngay_cam() {
    TestDatabase::run(async |test| {
        let world = World::before_tobacco_ban(test).await;
        let app = &world.app;
        let tobacco = world.grouped("Thuốc lá", &["label-08"]).await;
        let made = world.draft("Bao", &[&tobacco]).await;
        let lacking = world.blocked(&made).await;
        let label = lacking
            .iter()
            .filter_map(|one| one.strip_prefix("attributes.")?.split([':', '|']).next());
        world.fill(&made, &label.collect::<Vec<_>>()).await;
        world.open(&made).await;
        world.picture(&made).await;
        let set = json!({"kind": "bundle", "translations": [{"locale": "vi", "name": "Bộ quà"}], "variants": [{"sku": "BO", "price": {"amount_minor": 1}}]});
        let set = ok(app, "POST", "/products", Some(set)).await;
        let slot = format!("/products/{}/variants/{}/components", id(&set), id(&set["variants"][0]));
        ok(app, "PUT", &slot, Some(json!({"components": [{"variant_id": made["variants"][0]["id"]}]}))).await;
        ok(app, "POST", &format!("/products/{}/put-on-sale", id(&set)), None).await;
        let shown = async |uri: &str| {
            let (status, page) = public(app, uri).await;
            (status.as_u16(), page["code"].as_str().unwrap_or_default().to_owned())
        };
        let picture = async || {
            let (_, page) = public(app, "/products/bao?locale=vi").await;
            page["data"]["images"][0]["url"].as_str().map(str::to_owned)
        };
        let picture = picture().await.unwrap();
        let open = async || app.get(&picture).unchecked().send().await.unwrap().status_code().as_u16();
        let pages = ["/products/bao?locale=vi", "/products/bo-qua?locale=vi", "/categories/thuoc-la?locale=vi"];
        world.go(Timestamp::from_utc(2026, 12, 23, 16, 59, 59).unwrap());
        for page in pages {
            assert_eq!(shown(page).await.0, 200, "{page}");
        }
        assert_eq!(public_names(app, "/products?locale=vi").await.len(), 2);
        assert!(open().await < 400);
        // 0 giờ 24/12/2026 ở Việt Nam, chưa job nào chạy.
        world.go(tobacco_banned());
        for page in pages {
            assert_eq!(shown(page).await, (451, "catalog.public_restricted".to_owned()), "{page}");
        }
        for list in ["/products?locale=vi", "/products?locale=vi&q=bao", "/categories?locale=vi"] {
            assert_eq!(public_names(app, list).await, Vec::<String>::new(), "{list}");
        }
        let (_, typed) = public(app, "/product-suggestions?locale=vi&q=bao").await;
        assert_eq!(typed["data"]["products"], json!([]));
        assert_eq!(shown("/resolve?path=/san-pham/bao").await.0, 451);
        // Lượt kiểm đầu ngày ngừng bán và đóng ảnh; rút khỏi nhóm thì ảnh mở lại.
        start_of_day(&world).await;
        assert_eq!(world.status(&made).await, "inactive");
        assert!(open().await >= 400, "ảnh còn mở");
        world.group(&tobacco, &["label-other"]).await;
        world.work().await;
        assert!(open().await < 400, "ảnh không mở lại");
        assert_eq!(shown(pages[0]).await.0, 200);
    })
    .await
    .unwrap();
}

/// Nhiều hàng, nhiều job nối tiếp: ảnh của mọi hàng trong danh mục bị cấm (kể cả ở danh mục con) đóng hết, rút nhóm thì mở lại hết; hàng khác
/// không bị đụng tới.
#[tokio::test]
async fn anh_cua_moi_hang_cam_trung_bay_dong_va_mo_het() {
    TestDatabase::run(async |test| {
        let world = World::before_tobacco_ban(test).await;
        let app = &world.app;
        let tobacco = world.grouped("Thuốc lá", &["label-08"]).await;
        let below = crate::tests::categories::category(app, "Xì gà", Some(&tobacco)).await;
        let other = world.grouped("Khác", &["label-other"]).await;
        let mut pictures = Vec::new();
        for (n, shelf) in [&tobacco, &below, &tobacco, &below, &tobacco, &other].iter().enumerate()
        {
            let made = world.draft(&format!("Hàng {n}"), &[shelf]).await;
            if shelf != &&other {
                fill_all(&world, &made).await;
            }
            world.open(&made).await;
            world.picture(&made).await;
            let uri = format!("/products/hang-{n}?locale=vi");
            let (_, page) = public(app, &uri).await;
            pictures.push(page["data"]["images"][0]["url"].as_str().unwrap().to_owned());
        }
        let open = async || {
            let mut open = Vec::new();
            for picture in &pictures {
                let answer = app.get(picture).unchecked().send().await.unwrap();
                open.push(answer.status_code().as_u16() < 400);
            }
            open
        };
        assert_eq!(open().await, [true; 6]);
        world.go(tobacco_banned());
        start_of_day(&world).await;
        assert_eq!(open().await, [false, false, false, false, false, true]);
        world.group(&tobacco, &["label-other"]).await;
        world.work().await;
        assert_eq!(open().await, [true; 6], "rút nhóm rồi mà ảnh chưa mở lại hết");
    })
    .await
    .unwrap();
}

/// Một chi nhánh xếp danh mục chung vào nhóm: chỉ hàng của chi nhánh đó bị cấm trưng bày, ở mọi website thấy nó.
#[tokio::test]
async fn nhom_cua_chi_nhanh_chi_cam_hang_cua_no() {
    TestDatabase::run(async |test| {
        let world = World::before_tobacco_ban(test).await;
        let (app, tree) = (&world.app, &world.tree);
        tree.websites(app, "web").await;
        let shelf = world.grouped("Kệ", &["label-other"]).await;
        let made = world.selling("Của gốc", &[&shelf]).await;
        let mut own = simple("Của A", "CA");
        own["org_id"] = json!(tree.a.as_uuid());
        own["category_ids"] = json!([shelf]);
        let own = ok(app, "POST", "/products", Some(own)).await;
        fill_all(&world, &own).await;
        world.open(&own).await;
        let groups = json!({"org_id": tree.a.as_uuid(), "groups": ["label-08"]});
        ok(app, "PUT", &format!("/categories/{shelf}/rule-groups"), Some(groups)).await;
        world.go(tobacco_banned());
        for site in ["", "&site=a", "&site=a1"] {
            let list = format!("/products?locale=vi{site}");
            assert_eq!(public_names(app, &list).await, ["Của gốc"], "{site}");
            let page = format!("/products/cua-a?locale=vi{site}");
            assert_eq!(public(app, &page).await.0.as_u16(), 451, "{site}");
        }
        assert_eq!(public_names(app, "/products?locale=vi&site=b").await, ["Của gốc"]);
        assert_eq!(public(app, "/products/cua-a?locale=vi&site=b").await.0.as_u16(), 404);
        let at = "at=2026-12-23T17:00:00Z";
        for (product, restricted) in [(&made, false), (&own, true)] {
            let uri = format!("/products/{}/shown-at?{at}", id(product));
            assert_eq!(ok(app, "GET", &uri, None).await["restricted"], json!(restricted));
        }
    })
    .await
    .unwrap();
}

/// NĐ 100/2014 Điều 9 khoản 1 điểm a: thức ăn bổ sung dùng cho trẻ nhỏ phải ghi câu cố định.
#[test]
fn goi_luat_co_cau_cua_thuc_an_bo_sung() {
    let law = pack::law().unwrap();
    let mut rules = law.groups.iter().flat_map(|group| &group.rules);
    let found = rules.any(|rule| {
        matches!(&rule.require, Require::Statement { texts } if texts["vi"].contains("thức ăn bổ sung") && texts["vi"].contains("06 tháng tuổi"))
    });
    assert!(found, "không nhóm nào mang câu của NĐ 100/2014 Điều 9");
}

/// Hàng ẩn vì pháp lý, đang bán: gỡ ẩn không đưa về bán thứ đã thôi đạt trong lúc ẩn; và bị cấm thì vẫn ngừng trong lúc ẩn.
#[tokio::test]
async fn go_an_khong_lach_luat() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        let made = world.selling("Hộp", &[&other]).await;
        let uri = format!("/products/{}", id(&made));
        let done = crate::restrictions::tests::restrict(
            app,
            &uri,
            crate::restrictions::tests::complaint(),
        )
        .await;
        world.rule(json!({"kind": "ban", "reason": "Thu hồi"})).await;
        world.go(morning(2, 2));
        start_of_day(&world).await;
        crate::restrictions::tests::lift(app, &done).await;
        assert_eq!(world.status(&made).await, "inactive");
        assert_eq!(public_names(app, "/products?locale=vi").await, Vec::<String>::new());
        let open = format!("{uri}/put-on-sale");
        assert_eq!(code(app, "ada", "POST", &open, None).await, refusal(409, "catalog.not_ready"));
    })
    .await
    .unwrap();
}

/// Giấy hết hạn rồi đổi sang cách khác để lấy hạn bổ sung 30 ngày: đổi giấy, thêm giấy nháp, đổi danh mục qua lại. Hết hạn thì ngừng ngay.
#[tokio::test]
async fn giay_het_han_khong_xin_them_ngay() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        let creams = world.grouped("Kem", &["label-other"]).await;
        world.rule(json!({"kind": "document", "document_kind": "chung-nhan", "reason": "x", "category_id": other})).await;
        let made = world.draft("Hộp", &[&other]).await;
        let paper = |number: &str| json!({"kind": "chung-nhan", "number": number, "issuer": "x", "expires_on": "2027-02-05", "product_ids": [id(&made)]});
        ok(app, "POST", "/documents", Some(paper("1"))).await;
        world.open(&made).await;
        world.go(morning(3, 2));
        start_of_day(&world).await;
        // Bản nháp của agent không làm "hết hạn" thành "chưa xác nhận".
        ok_as(app, "bot", "POST", "/documents", Some(json!({"kind": "chung-nhan", "number": "2", "issuer": "x", "product_ids": [id(&made)]}))).await;
        let uri = format!("/products/{}", id(&made));
        for categories in [json!([creams]), json!([other])] {
            let done = send(app, "ada", "PATCH", &uri, "*", Some(json!({"category_ids": categories}))).await;
            assert!(done.0.is_success(), "{done:?}");
        }
        world.go(morning(6, 2));
        start_of_day(&world).await;
        assert_eq!(world.status(&made).await, "inactive");
    })
    .await
    .unwrap();
}

/// Thuộc tính chung "500 g", hai cỡ cùng bán; cỡ S đã khai cột lượng tịnh 1 kg. Lọc 500 g không được khớp cỡ S.
#[tokio::test]
async fn loc_theo_thuoc_tinh_chung_khi_mot_co_da_khai_cot() {
    TestDatabase::run(async |test| {
        let app = crate::tests::app(test).await;
        let net = json!({"kind": "choice", "code": "dinh-luong", "names": {"vi": "Định lượng"}, "filterable": true,
            "choices": [{"code": "500g", "names": {"vi": "500 g"}}]});
        ok(&app, "POST", "/attributes", Some(net)).await;
        let size = |code: &str| json!({"code": code, "names": {"vi": code}});
        let one = |sku: &str, at: &str, amount: i64| json!({"sku": sku, "options": {"co": at}, "price": {"amount_minor": amount}});
        let made = on_sale(&app, "ada", json!({
            "kind": "physical",
            "translations": [{"locale": "vi", "name": "Gạo"}],
            "options": [{"code": "co", "names": {"vi": "Cỡ"}, "values": [size("s"), size("m")]}],
            "variants": [one("G-S", "s", 100), one("G-M", "m", 900)],
        })).await;
        let uri = format!("/products/{}", id(&made));
        ok(&app, "PATCH", &format!("{uri}/attributes"), Some(json!({"values": {"dinh-luong": "500g"}}))).await;
        let small = made["variants"].as_array().unwrap().iter().find(|one| one["sku"] == "G-S").unwrap();
        ok(&app, "PATCH", &format!("{uri}/variants/{}", id(small)), Some(json!({"net_content": {"value": 1, "unit": "kg"}}))).await;
        let (_, list) = public(&app, "/products?locale=vi&attributes=dinh-luong:500g").await;
        assert_eq!(list["data"][0]["price_from"]["amount_minor"], json!(900), "giá 'từ' khi lọc 500 g là giá của cỡ 1 kg: {}", list["data"][0]["price_from"]);
    })
    .await
    .unwrap();
}

async fn fill_all(world: &World, made: &Value) {
    let lacking = world.blocked(made).await;
    let label =
        lacking.iter().filter_map(|one| one.strip_prefix("attributes.")?.split([':', '|']).next());
    world.fill(made, &label.collect::<Vec<_>>()).await;
}

/// Mọi đường công khai có thể nói ra tên hàng; trả đường nào nói `Baothuoc`.
async fn told(app: &TestApp) -> Vec<String> {
    let mut found = Vec::new();
    for uri in [
        "/products/baothuoc?locale=vi",
        "/products/bo-qua?locale=vi",
        "/resolve?locale=vi&path=/san-pham/baothuoc",
        "/resolve?locale=vi&path=/san-pham/cu",
        "/resolve?locale=vi&path=/san-pham/bo-qua",
        "/products?locale=vi",
        "/products?locale=vi&q=baothuoc",
        "/product-suggestions?locale=vi&q=baothuoc",
        "/products/moc/related?locale=vi",
        "/products/baothuoc/related?locale=vi",
        "/collections/tay/products?locale=vi",
        "/product-filters?locale=vi",
    ] {
        let (status, body) = public(app, uri).await;
        if body.to_string().to_lowercase().contains("baothuoc") {
            found.push(format!("{uri}: {status}"));
        }
    }
    found
}

#[tokio::test]
async fn hang_cam_trung_bay_o_moi_duong() {
    TestDatabase::run(async |test| {
        let world = World::before_tobacco_ban(test).await;
        let app = &world.app;
        let shelf = world.grouped("Kệ", &["label-08"]).await;
        let other = world.grouped("Khác", &["label-other"]).await;
        let made = world.draft("Cu", &[&shelf]).await;
        fill_all(&world, &made).await;
        world.open(&made).await;
        let uri = format!("/products/{}", id(&made));
        let rename = json!({"translations": [{"locale": "vi", "name": "Baothuoc", "slug": "baothuoc"}]});
        ok(app, "PATCH", &uri, Some(rename)).await;
        let gift = world.selling("Moc", &[&other]).await;
        ok(app, "PUT", &format!("/products/{}/related", id(&gift)), Some(json!({"goes_with": [id(&made)]}))).await;
        let mut set = simple("Bộ quà", "BO");
        set["kind"] = json!("bundle");
        set["translations"][0]["slug"] = json!("bo-qua");
        let set = ok(app, "POST", "/products", Some(set)).await;
        let slot = format!("/products/{}/variants/{}/components", id(&set), id(&set["variants"][0]));
        ok(app, "PUT", &slot, Some(json!({"components": [{"variant_id": made["variants"][0]["id"]}]}))).await;
        ok(app, "POST", &format!("/products/{}/put-on-sale", id(&set)), None).await;
        let tay = json!({"translations": [{"locale": "vi", "name": "Tay"}], "product_ids": [id(&made), id(&set)]});
        ok(app, "POST", "/collections", Some(tay)).await;
        world.work().await;
        assert!(!told(app).await.is_empty(), "trước ngày cấm phải còn thấy");
        world.go(tobacco_banned());
        assert_eq!(told(app).await, Vec::<String>::new(), "đúng 0 giờ, job chưa chạy");
        assert_eq!(public(app, "/products/baothuoc?locale=vi").await.0.as_u16(), 451);
        assert_eq!(public(app, "/products/bo-qua?locale=vi").await.0.as_u16(), 451, "combo");
        assert_eq!(public(app, "/resolve?locale=vi&path=/san-pham/bo-qua").await.0.as_u16(), 451);
        start_of_day(&world).await;
        let after = told(app).await;
        assert_eq!(after, Vec::<String>::new(), "sau khi job chạy");
    })
    .await
    .unwrap();
}

/// "Lúc đó người mua thấy gì" của trang đã đóng vì cấm trưng bày: từ ngày hệ thống chặn thì nói là bị ẩn, ngày trước đó trang vẫn mở nên
/// không nói vậy.
#[tokio::test]
async fn shown_at_cua_trang_da_dong() {
    TestDatabase::run(async |test| {
        let world = World::before_tobacco_ban(test).await;
        let app = &world.app;
        let shelf = world.grouped("Kệ", &["label-08"]).await;
        let made = world.draft("Bao", &[&shelf]).await;
        fill_all(&world, &made).await;
        world.open(&made).await;
        world.go(tobacco_banned());
        start_of_day(&world).await;
        world.go(tobacco_banned() + Duration::from_days(4));
        assert_eq!(public(app, "/products/bao?locale=vi").await.0.as_u16(), 451);
        for (at, restricted) in [
            ("2026-12-23T16:59:59Z", false),
            ("2026-12-23T17:00:00Z", true),
            ("2026-12-27T00:00:00Z", true),
        ] {
            for uri in [
                format!("/products/{}/shown-at?at={at}", id(&made)),
                format!("/categories/{shelf}/shown-at?at={at}"),
            ] {
                let shown = ok(app, "GET", &uri, None).await;
                assert_eq!(shown["restricted"], json!(restricted), "{uri}");
                assert!(shown["shown"].is_object(), "{uri}");
            }
        }
    })
    .await
    .unwrap();
}

/// Hôm nay, trước ngày luật cấm (01/7/2027): hệ thống đã chặn. Không mở bán được, trang danh mục 451, ảnh vừa gắn đóng ngay; và chữ người bán thấy nói
/// đúng luật cấm từ ngày nào, hệ thống chặn từ ngày nào.
#[tokio::test]
async fn thuoc_la_bi_chan_truoc_ngay_luat_cam() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let shelf = world.grouped("Thuốc lá", &["label-08"]).await;
        let made = world.draft("Bao", &[&shelf]).await;
        let first = world.blocked(&made).await;
        assert!(first.contains(&"sale:prohibited".to_owned()), "{first:?}");
        fill_all(&world, &made).await;
        let open = format!("/products/{}/put-on-sale", id(&made));
        let answer = refused(app, "POST", &open, None, (409, "catalog.not_ready")).await;
        assert_eq!(problems(&answer), ["sale:prohibited"]);
        let report = world.readiness(&made).await;
        for said in [answer.to_string(), report.to_string()] {
            assert!(said.contains("luật cấm từ 01/7/2027"), "{said}");
            assert!(said.contains("từ 24/12/2026"), "{said}");
        }
        assert_eq!(public(app, "/categories/thuoc-la?locale=vi").await.0.as_u16(), 451);
        assert_eq!(public_names(app, "/categories?locale=vi").await, Vec::<String>::new());
        let file = upload(app, "ada", "image/png", PNG).await;
        set_public(app, &file, true).await;
        let picture = crate::tests::closing::address(app, &file).await.unwrap();
        let open = async || {
            app.get(&picture).unchecked().send().await.unwrap().status_code().as_u16() < 400
        };
        assert!(open().await);
        let uri = format!("/products/{}/images", id(&made));
        ok(app, "PUT", &uri, Some(json!({"file_ids": [file]}))).await;
        assert!(!open().await, "ảnh thuốc lá còn mở");
    })
    .await
    .unwrap();
}

/// Cửa hàng không còn hàng nào ĐANG bán: hàng thuốc lá đã ngừng bán từ trước vẫn còn trang và ảnh, nên tới ngày chặn vẫn phải đóng.
#[tokio::test]
async fn anh_cua_hang_da_ngung_ban_cung_dong() {
    TestDatabase::run(async |test| {
        let world = World::before_tobacco_ban(test).await;
        let app = &world.app;
        let shelf = world.grouped("Kệ", &["label-08"]).await;
        let made = world.draft("Bao", &[&shelf]).await;
        fill_all(&world, &made).await;
        world.open(&made).await;
        world.picture(&made).await;
        ok(app, "POST", &format!("/products/{}/stop-selling", id(&made)), None).await;
        let (_, page) = public(app, "/products/bao?locale=vi").await;
        let picture = page["data"]["images"][0]["url"].as_str().unwrap().to_owned();
        let open = async || {
            app.get(&picture).unchecked().send().await.unwrap().status_code().as_u16() < 400
        };
        assert!(open().await);
        world.go(tobacco_banned());
        start_of_day(&world).await;
        assert!(!open().await);
    })
    .await
    .unwrap();
}

/// Hàng đang bán thiếu ảnh (danh mục vừa xếp vào nhóm thuốc): cảnh báo và có thời gian bổ sung, thêm ảnh thì hết cảnh báo về ảnh.
#[tokio::test]
async fn thieu_anh_co_thoi_gian_bo_sung() {
    TestDatabase::run(async |test| {
        let world = World::with_grace(test).await;
        let app = &world.app;
        let shelf = world.grouped("Kệ", &["label-other"]).await;
        let made = world.selling("Hộp", &[&shelf]).await;
        world.group(&shelf, &["label-other", "medicine-otc"]).await;
        start_of_day(&world).await;
        let issues = ok(app, "GET", "/sale-issues?order=asc", None).await;
        assert_eq!(world.status(&made).await, "active", "{issues}");
        let of_images = |issues: &Value| issues.to_string().contains("\"images");
        assert!(of_images(&issues), "{issues}");
        let tax = Some(json!({"tax_category": "vat.reduced"}));
        ok(app, "PATCH", &format!("/products/{}", id(&made)), tax).await;
        world.picture(&made).await;
        world.go(app.clock().now() + Duration::from_days(1));
        start_of_day(&world).await;
        assert!(!of_images(&ok(app, "GET", "/sale-issues?order=asc", None).await));
        world.go(app.clock().now() + Duration::from_days(28));
        start_of_day(&world).await;
        assert_eq!(world.status(&made).await, "active");
        world.go(app.clock().now() + Duration::from_days(3));
        start_of_day(&world).await;
        assert_eq!(world.status(&made).await, "inactive");
    })
    .await
    .unwrap();
}

/// Thuốc lá điện tử, nung nóng từng bán dưới một danh mục khác, rồi danh mục được xếp đúng nhóm: ngừng bán, trang và combo có nó đóng, ảnh đóng.
/// Rút nhóm thì trang và ảnh mở lại, nhưng không tự bán lại. Lệnh cấm BÁN có từ trước, còn `shown-at` chỉ nói bị ẩn từ ngày hệ thống ẩn trang.
#[tokio::test]
async fn thuoc_la_dien_tu_tung_ban_thi_an_ca_trang_va_anh() {
    TestDatabase::run(async |test| {
        let world = World::before_tobacco_ban(test).await;
        let app = &world.app;
        let shelf = world.grouped("Phụ kiện", &["label-other"]).await;
        let made = world.selling("Vape", &[&shelf]).await;
        world.picture(&made).await;
        let set = json!({"kind": "bundle", "translations": [{"locale": "vi", "name": "Bộ quà"}], "variants": [{"sku": "BO", "price": {"amount_minor": 1}}]});
        let set = ok(app, "POST", "/products", Some(set)).await;
        let slot = format!("/products/{}/variants/{}/components", id(&set), id(&set["variants"][0]));
        ok(app, "PUT", &slot, Some(json!({"components": [{"variant_id": made["variants"][0]["id"]}]}))).await;
        ok(app, "POST", &format!("/products/{}/put-on-sale", id(&set)), None).await;
        let (_, page) = public(app, "/products/vape?locale=vi").await;
        let picture = page["data"]["images"][0]["url"].as_str().unwrap().to_owned();
        let open = async || {
            app.get(&picture).unchecked().send().await.unwrap().status_code().as_u16() < 400
        };
        let pages = ["/products/vape?locale=vi", "/products/bo-qua?locale=vi", "/categories/phu-kien?locale=vi"];
        let statuses = async || {
            let mut found = Vec::new();
            for page in pages {
                found.push(public(app, page).await.0.as_u16());
            }
            found
        };
        world.go(tobacco_banned() + Duration::from_hours(9));
        assert_eq!((statuses().await, open().await), (vec![200, 200, 200], true));

        world.group(&shelf, &["banned-e-cigarettes"]).await;
        assert_eq!(statuses().await, [451, 451, 451], "ngay khi xếp nhóm, chưa job nào chạy");
        world.go(app.clock().now() + Duration::from_mins(3));
        world.work().await;
        assert_eq!(world.status(&made).await, "inactive");
        assert!(!open().await, "ảnh còn mở");
        assert_eq!(public_names(app, "/products?locale=vi").await, Vec::<String>::new());
        let report = world.readiness(&made).await.to_string();
        assert!(report.contains("luật cấm trưng bày từ 01/7/2027"), "{report}");
        for (at, restricted) in
            [("2026-12-23T16:59:59Z", false), ("2026-12-23T17:00:00Z", true)]
        {
            let uri = format!("/products/{}/shown-at?at={at}", id(&made));
            let shown = ok(app, "GET", &uri, None).await;
            assert_eq!(shown["restricted"], json!(restricted), "{at}");
            assert!(shown["shown"].is_object(), "{at}");
        }

        world.group(&shelf, &["label-other"]).await;
        world.go(app.clock().now() + Duration::from_mins(3));
        world.work().await;
        assert_eq!((statuses().await, open().await), (vec![200, 200, 200], true));
        assert_eq!(world.status(&made).await, "inactive", "không tự bán lại");
    })
    .await
    .unwrap();
}

/// Chỉ thuốc lá các loại bị cấm trưng bày; hàng cấm kinh doanh khác không đổi theo.
#[test]
fn chi_thuoc_la_bi_cam_trung_bay() {
    let hidden =
        |rule: &&pack::LawRule| matches!(rule.require, Require::Ban { no_display: true, .. });
    let law = pack::law().unwrap();
    let found =
        law.groups.iter().flat_map(|group| group.rules.iter().map(move |rule| (group, rule)));
    let found = found.filter(|(_, rule)| hidden(rule));
    let found: Vec<_> =
        found.map(|(group, rule)| (group.code.as_str(), rule.code.as_str())).collect();
    assert_eq!(
        found,
        [
            ("label-08", "tobacco-online"),
            ("nicotine-pouch-shisha", "nicotine-pouch-shisha-online"),
            ("nicotine-pouch-shisha", "nicotine-pouch-shisha-ban"),
            ("e-cigarette-parts", "e-cigarette-parts-online"),
            ("e-cigarette-parts", "e-cigarette-parts-ban"),
            ("tobacco-materials", "tobacco-materials-online"),
            ("tobacco-materials", "tobacco-materials-ban"),
            ("banned-e-cigarettes", "e-cigarettes-online"),
        ]
    );
}

/// Các nhóm hệ thống chặn sớm hơn luật: đang bán thì tới 24/12/2026 ngừng, trang 451, ảnh đóng; hàng mới không mở bán được. Lúc quy tắc của
/// hệ thống nhường cho lệnh cấm của luật (01/7/2027) thì không hở giây nào, và mỗi ngày chỉ một quy tắc áp dụng.
async fn chan_som_roi_nhuong_cho_luat(group: &str) {
    TestDatabase::run(async |test| {
        let world = World::before_tobacco_ban(test).await;
        let app = &world.app;
        let shelf = world.grouped("Kệ", &[group]).await;
        let made = world.selling("Bình", &[&shelf]).await;
        world.picture(&made).await;
        let (_, page) = public(app, "/products/binh?locale=vi").await;
        let picture = page["data"]["images"][0]["url"].as_str().unwrap().to_owned();
        let open = async || {
            app.get(&picture).unchecked().send().await.unwrap().status_code().as_u16() < 400
        };
        let page = async || public(app, "/products/binh?locale=vi").await.0.as_u16();
        world.go(tobacco_banned() - Duration::from_secs(1));
        assert_eq!((page().await, open().await), (200, true));
        world.go(tobacco_banned());
        assert_eq!(page().await, 451, "đúng 0 giờ, chưa job nào chạy");
        start_of_day(&world).await;
        assert_eq!(world.status(&made).await, "inactive");
        assert!(!open().await, "ảnh còn mở");
        let draft = world.draft("Túi", &[&shelf]).await;
        assert_eq!(world.blocked(&draft).await, ["sale:prohibited"]);
        let report = world.readiness(&draft).await["missing"].to_string();
        assert!(report.contains("từ 01/7/2027, hệ thống chặn sớm hơn"), "{report}");
        // 30/6/2027 rồi 01/7/2027, giờ Việt Nam.
        for (now, wanted) in [
            (law_starts() - Duration::from_secs(1), format!("{group}-online")),
            (law_starts(), format!("{group}-ban")),
        ] {
            world.go(now);
            assert_eq!(page().await, 451, "{wanted}");
            assert_eq!(world.blocked(&draft).await, ["sale:prohibited"], "{wanted}");
            let missing = world.readiness(&draft).await["missing"].to_string();
            assert!(missing.contains(&wanted), "{missing}");
        }
        start_of_day(&world).await;
        assert!(!open().await);
    })
    .await
    .unwrap();
}

/// 0 giờ 01/7/2027 ở Việt Nam: Luật 55/2026 có hiệu lực.
fn law_starts() -> Timestamp {
    Timestamp::from_utc(2027, 6, 30, 17, 0, 0).unwrap()
}

#[tokio::test]
async fn tui_ngam_nicotine_shisha_bi_chan_nhu_thuoc_la() {
    chan_som_roi_nhuong_cho_luat("nicotine-pouch-shisha").await;
}

#[tokio::test]
async fn bo_phan_roi_cua_thuoc_la_dien_tu_bi_chan() {
    chan_som_roi_nhuong_cho_luat("e-cigarette-parts").await;
}

#[tokio::test]
async fn nguyen_lieu_thuoc_la_bi_chan() {
    chan_som_roi_nhuong_cho_luat("tobacco-materials").await;
}

/// Đồ mô phỏng thuốc lá: bán được tới hết 30/6/2027, ngừng đúng 0 giờ ngày luật có hiệu lực. Luật không cấm trưng bày chúng nên trang còn mở.
#[tokio::test]
async fn do_mo_phong_thuoc_la_ngung_dung_ngay_luat() {
    TestDatabase::run(async |test| {
        let world = World::before_tobacco_ban(test).await;
        let app = &world.app;
        let shelf = world.grouped("Kệ", &["tobacco-imitations"]).await;
        let made = world.selling("Bật lửa", &[&shelf]).await;
        let page = async || public(app, "/products/bat-lua?locale=vi").await;
        world.go(law_starts() - Duration::from_secs(1));
        start_of_day(&world).await;
        assert_eq!(world.status(&made).await, "active");
        assert_eq!(public_names(app, "/products?locale=vi").await, ["Bật lửa"]);
        let late = world.selling("Hộp", &[&shelf]).await;
        world.go(law_starts());
        start_of_day(&world).await;
        for product in [&made, &late] {
            assert_eq!(world.status(product).await, "inactive");
            assert_eq!(world.blocked(product).await, ["sale:prohibited"]);
        }
        assert_eq!(public_names(app, "/products?locale=vi").await, Vec::<String>::new());
        let (status, page) = page().await;
        assert_eq!(status.as_u16(), 200);
        assert_eq!(page["data"]["sale_status"], "discontinued");
    })
    .await
    .unwrap();
}
