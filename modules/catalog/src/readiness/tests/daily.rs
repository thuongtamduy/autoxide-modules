//! Báo trước, hạn bổ sung, ngừng bán, chạy lại, nối tiếp.

use autoxide_kernel::db::Queries as _;
use serde_json::json;

use super::*;
use crate::price_spans::PriceSpan;
use crate::price_spans::tests::every_write::exact;
use crate::rules::tests::{lacks, morning};
use crate::tests::{id, ok_as, public_names};

/// Giấy tờ sắp hết hạn: báo trước 30 ngày, một lần; hết hạn thì ngừng bán đúng ngày; mở lại phải có giấy mới.
#[tokio::test]
async fn giay_het_han_thi_ngung_ban() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        world.rule(json!({"kind": "document", "document_kind": "chung-nhan", "reason": "x"})).await;
        let made = world.draft("Hộp", &[&other]).await;
        assert_eq!(world.blocked(&made).await, ["documents.chung-nhan:required"]);
        let document = json!({"kind": "chung-nhan", "number": "1", "issuer": "Nơi cấp", "expires_on": "2027-04-10", "product_ids": [id(&made)]});
        let document = ok(app, "POST", "/documents", Some(document)).await;
        world.open(&made).await;
        start_of_day(&world).await;
        assert_eq!(issues(&world).await, json!([]), "còn hơn 30 ngày");
        assert_eq!(world.readiness(&made).await["upcoming"], json!([]));

        world.go(morning(12, 3));
        start_of_day(&world).await;
        let found = issues(&world).await;
        assert_eq!((&found[0]["state"], &found[0]["stop_on"]), (&json!("warned"), &json!("2027-04-11")));
        assert_eq!(found[0]["problems"][0]["code"], "expired");
        let report = world.readiness(&made).await;
        assert_eq!(lacks(&report["upcoming"]), ["documents.chung-nhan:expired"]);
        assert_eq!(report["missing"], json!([]));
        // Ngày hôm sau, và chạy lại trong ngày: không báo lại, không đổi gì.
        world.go(morning(13, 3));
        start_of_day(&world).await;
        start_of_day(&world).await;
        assert_eq!(issues(&world).await, found);

        // Hết ngày cuối cùng còn hạn vẫn bán.
        world.go(morning(10, 4));
        start_of_day(&world).await;
        assert_eq!(world.status(&made).await, "active");
        // 0 giờ 30 ngày 11/04 ở Việt Nam, UTC còn là ngày 10.
        world.go(autoxide_kernel::time::Timestamp::from_utc(2027, 4, 10, 17, 30, 0).unwrap());
        start_of_day(&world).await;
        assert_eq!(world.status(&made).await, "inactive");
        assert_eq!(public_names(app, "/products?locale=vi").await, Vec::<String>::new());
        exact(&app.default_tenant(), "luật cho ngừng bán").await;
        let found = issues(&world).await;
        assert_eq!((&found[0]["state"], &found[0]["stop_on"]), (&json!("stopped"), &json!("2027-04-11")));
        start_of_day(&world).await;
        assert_eq!(issues(&world).await, found, "chạy lại không đổi gì");
        assert_eq!(world.blocked(&made).await, ["documents.chung-nhan:expired"]);

        let again = json!({"kind": "chung-nhan", "number": "2", "issuer": "Nơi cấp", "product_ids": [id(&made)]});
        ok(app, "POST", "/documents", Some(again)).await;
        assert_eq!(world.status(&made).await, "inactive", "không tự mở bán lại");
        world.open(&made).await;
        assert_eq!(issues(&world).await, json!([]));
        assert_ne!(document["id"], serde_json::Value::Null);
    })
    .await
    .unwrap();
}

/// Hàng ĐANG bán mà thiếu thông tin vì quy tắc tới sau: báo ngay, 30 ngày bổ sung kể từ hôm thấy, rồi mới ngừng. Cấm bán thì ngừng luôn.
#[tokio::test]
async fn han_bo_sung_va_cam_ban() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::with_grace(test).await;
        let app = &world.app;
        let toys = world.grouped("Đồ chơi", &["label-other"]).await;
        let books = world.grouped("Sách", &["label-other"]).await;
        let toy = world.selling("Rô-bốt", &[&toys]).await;
        let book = world.selling("Truyện", &[&books]).await;
        // Xếp lại nhóm cho danh mục đang có hàng bán: vài phút sau là biết hàng nào thiếu gì, không chờ sáng mai.
        world.group(&toys, &["label-24"]).await;
        assert_eq!(world.status(&toy).await, "active");
        world.go(autoxide_kernel::time::Timestamp::from_utc(2027, 2, 1, 2, 5, 0).unwrap());
        world.work().await;
        let found = issues(&world).await;
        assert_eq!(found.as_array().unwrap().len(), 1, "{found}");
        assert_eq!((&found[0]["product_id"], &found[0]["stop_on"]), (&toy["id"], &json!("2027-03-03")));
        assert_eq!(found[0]["problems"].as_array().unwrap().len(), 4);
        // Còn trong hạn thì vẫn bán, và sửa dần được dù chưa đủ.
        world.fill(&toy, &["thanh-phan", "canh-bao"]).await;
        world.go(morning(2, 3));
        start_of_day(&world).await;
        assert_eq!(world.status(&toy).await, "active");
        let found = issues(&world).await;
        assert_eq!(found[0]["stop_on"], "2027-03-03", "hạn tính từ lần thấy đầu");
        assert_eq!(found[0]["problems"].as_array().unwrap().len(), 2);
        world.go(morning(3, 3));
        start_of_day(&world).await;
        let priced = async |product: &serde_json::Value| {
            let tenant = app.default_tenant();
            let of_it = PriceSpan::PRODUCT_ID.eq(id(product).parse().unwrap());
            tenant.db().read_latest().find::<PriceSpan>().filter(of_it).count().await.unwrap()
        };
        assert_eq!(priced(&toy).await, 0, "không còn trong danh sách sắp theo giá");
        assert!(priced(&book).await > 0);
        assert_eq!(world.status(&toy).await, "inactive");
        assert_eq!(world.status(&book).await, "active");
        // Bổ sung đủ rồi mở lại.
        world.fill(&toy, &["thong-so-ky-thuat", "huong-dan-su-dung"]).await;
        world.open(&toy).await;

        // Cấm bán từ ngày đã định: báo trước, rồi ngừng đúng ngày, không có hạn bổ sung.
        world.rule(json!({"kind": "ban", "reason": "Thu hồi", "category_id": books, "effective_from": "2027-03-20"})).await;
        world.go(morning(4, 3));
        start_of_day(&world).await;
        let found = issues(&world).await;
        assert_eq!((&found[0]["product_id"], &found[0]["stop_on"]), (&book["id"], &json!("2027-03-20")));
        world.go(morning(20, 3));
        start_of_day(&world).await;
        assert_eq!(world.status(&book).await, "inactive");
        let stopped = ok(app, "GET", "/sale-issues?state=stopped", None).await;
        assert_eq!(stopped[0]["problems"][0]["code"], "prohibited");
        let warned = ok(app, "GET", "/sale-issues?state=warned", None).await;
        assert_eq!(warned, json!([]));
    })
    .await
    .unwrap();
}

/// Nhiều hàng hơn một lượt chạy: job nối tiếp tới hết, không sót hàng nào; mỗi nhánh chỉ thấy hàng của mình trong danh sách.
#[tokio::test]
async fn khong_sot_hang_nao() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let other = world.grouped("Khác", &["label-other"]).await;
        let mut all = Vec::new();
        for at in 0..9 {
            all.push(world.selling(&format!("H{at}"), &[&other]).await);
        }
        let mut body = crate::tests::simple("Của A", "CA");
        body["org_id"] = json!(tree.a.as_uuid());
        body["category_ids"] = json!([other]);
        let of_a = ok(app, "POST", "/products", Some(body)).await;
        let general = ["xuat-xu", "don-vi-chiu-trach-nhiem", "dia-chi-chiu-trach-nhiem"];
        world.fill(&of_a, &general).await;
        all.push(world.open(&of_a).await);
        world
            .rule(json!({"kind": "ban", "reason": "Thu hồi", "effective_from": "2027-02-02"}))
            .await;
        world.go(morning(2, 2));
        start_of_day(&world).await;
        for product in &all {
            assert_eq!(world.status(product).await, "inactive", "{product}");
        }
        let seen = ok_as(app, "north", "GET", "/sale-issues", None).await;
        let seen: Vec<_> = seen.as_array().unwrap().iter().map(|one| &one["product_id"]).collect();
        assert_eq!(seen, [&of_a["id"]]);
    })
    .await
    .unwrap();
}

/// Lịch thật của core: đúng 0 giờ (giờ Việt Nam) thì chạy; máy chủ nghỉ mấy ngày thì chạy bù lúc trở lại.
#[tokio::test]
async fn job_chay_dung_dau_ngay() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let other = world.grouped("Khác", &["label-other"]).await;
        world.rule(json!({"kind": "ban", "reason": "x", "effective_from": "2027-02-02"})).await;
        let made = world.selling("Hộp", &[&other]).await;
        world.go(autoxide_kernel::time::Timestamp::from_utc(2027, 2, 1, 16, 59, 0).unwrap());
        world.work().await;
        assert_eq!(world.status(&made).await, "active");
        world.go(autoxide_kernel::time::Timestamp::from_utc(2027, 2, 1, 17, 0, 1).unwrap());
        world.work().await;
        assert_eq!(world.status(&made).await, "inactive");
        // Hàng khác, quy tắc khác, rồi máy chủ nghỉ từ trước ngày của quy tắc tới mấy ngày sau.
        let books = world.grouped("Sách", &["label-other"]).await;
        let ban = json!({"kind": "ban", "reason": "y", "category_id": books, "effective_from": "2027-02-06"});
        let all = ok(&world.app, "GET", "/rules", None).await;
        ok(&world.app, "DELETE", &format!("/rules/{}", id(&all[0])), None).await;
        let book = world.selling("Truyện", &[&books]).await;
        world.rule(ban).await;
        world.go(morning(3, 2));
        world.work().await;
        assert_eq!(world.status(&book).await, "active");
        world.go(morning(9, 2));
        world.work().await;
        assert_eq!(world.status(&book).await, "inactive");
    })
    .await
    .unwrap();
}

/// Mặc định không có thời gian bổ sung: hàng đang bán mà lượt kiểm thấy thiếu thì ngừng ngay hôm đó, không qua cảnh báo. Quy tắc có ngày bắt đầu ở phía
/// trước thì vẫn báo trước, và ngừng đúng 0 giờ ngày đó.
#[tokio::test]
async fn mac_dinh_ngung_ngay_hom_thay_thieu() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let toys = world.grouped("Đồ chơi", &["label-other"]).await;
        let books = world.grouped("Sách", &["label-other"]).await;
        let papers = world.grouped("Giấy", &["label-other"]).await;
        let toy = world.selling("Rô-bốt", &[&toys]).await;
        let book = world.selling("Truyện", &[&books]).await;
        let paper = world.selling("Vở", &[&papers]).await;
        world.group(&toys, &["label-24"]).await;
        world.rule(json!({"kind": "attribute", "attribute": "canh-bao-rieng", "reason": "x", "category_id": books, "effective_from": "2027-02-10"})).await;
        // Giấy mới nhập mà chưa người nào xác nhận thì cũng là thiếu.
        world.rule(json!({"kind": "document", "document_kind": "giay", "reason": "x", "category_id": papers})).await;
        let draft = json!({"kind": "giay", "number": "1", "issuer": "x", "product_ids": [id(&paper)]});
        ok_as(app, "bot", "POST", "/documents", Some(draft)).await;
        let at = |day: i8, hour: i8, minute: i8| {
            autoxide_kernel::time::Timestamp::from_utc(2027, 2, day, hour, minute, 0).unwrap()
        };
        world.go(at(1, 2, 5));
        world.work().await;
        for product in [&toy, &paper] {
            assert_eq!(world.status(product).await, "inactive");
        }
        let stopped = ok(app, "GET", "/sale-issues?state=stopped&order=asc", None).await;
        let stopped = stopped.as_array().unwrap();
        assert_eq!(stopped.len(), 2, "{stopped:?}");
        for issue in stopped {
            assert_eq!(issue["stop_on"], "2027-02-01", "ngừng chính hôm thấy: {issue}");
        }
        let codes = stopped.iter().map(|one| one["problems"][0]["code"].as_str().unwrap());
        assert_eq!(codes.collect::<std::collections::BTreeSet<_>>(), ["required", "unconfirmed"].into());
        let warned = ok(app, "GET", "/sale-issues?state=warned", None).await;
        assert_eq!(warned.as_array().unwrap().len(), 1, "chỉ quy tắc chưa tới ngày: {warned}");
        assert_eq!((&warned[0]["product_id"], &warned[0]["stop_on"]), (&book["id"], &json!("2027-02-10")));
        start_of_day(&world).await;
        // 23:59 ngày 09/02 ở Việt Nam còn bán; 0 giờ ngày 10/02 thì ngừng, không lệch ngày nào.
        world.go(at(9, 16, 59));
        start_of_day(&world).await;
        assert_eq!(world.status(&book).await, "active");
        world.go(at(9, 17, 0));
        start_of_day(&world).await;
        assert_eq!(world.status(&book).await, "inactive");
        let stopped = ok(app, "GET", "/sale-issues?state=stopped", None).await;
        let of_book = |one: &&serde_json::Value| one["product_id"] == book["id"];
        let of_book = stopped.as_array().unwrap().iter().find(of_book).unwrap();
        assert_eq!(of_book["stop_on"], "2027-02-10");
    })
    .await
    .unwrap();
}
