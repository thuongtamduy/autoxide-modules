//! Gói luật đi kèm: đọc được, đủ nhóm, mọi quy tắc có nguồn.

use super::super::pack::{Require, When, law};

#[test]
fn du_69_nhom_nhan_va_moi_quy_tac_co_nguon() {
    let law = law().unwrap();
    let numbers: Vec<i32> = law.groups.iter().filter_map(|group| group.number).collect();
    assert_eq!(numbers, (1..=69).collect::<Vec<i32>>(), "69 nhóm của Phụ lục I, đúng thứ tự");
    let items: usize = law.groups.iter().map(|group| group.items.len()).sum();
    assert_eq!(items, 402, "số nội dung trong phụ lục");
    for source in &law.sources {
        assert!(source.url.starts_with("https://"), "{}", source.code);
    }
    for group in &law.groups {
        for item in &group.items {
            // Bắt buộc mọi lúc thì phải thành quy tắc: có trường để điền hay có cụm từ để hiện.
            let kept = !item.fields.is_empty() || item.statement.is_some();
            assert!(item.when != When::Always || kept, "{} {}", group.code, item.point);
        }
        if group.number.is_some() {
            assert!(group.classifies && !group.rules.is_empty(), "{}", group.code);
        }
    }
    let supplements = law.group("label-03").unwrap();
    let statements = supplements.rules.iter().filter_map(|rule| match &rule.require {
        Require::Statement { texts } => texts.get("vi").cloned(),
        _ => None,
    });
    assert_eq!(
        statements.collect::<Vec<_>>(),
        [
            "Thực phẩm bảo vệ sức khỏe",
            "Thực phẩm này không phải là thuốc, không có tác dụng thay thế thuốc chữa bệnh"
        ]
    );
}

/// Vài ngành có luật riêng, chạy thật: rượu bia, thuốc, thuốc lá, hàng cấm.
#[tokio::test]
async fn nganh_co_luat_rieng() {
    use super::*;
    TestDatabase::run(async |test| {
        let world = World::before_tobacco_ban(test).await;
        let app = &world.app;
        // Bia: tuổi 18; người vận hành đặt 16 thì vẫn 18.
        let beer = world.grouped("Bia", &["beer"]).await;
        world.rule(json!({"kind": "min_age", "years": 16, "reason": "x", "category_id": beer})).await;
        let can = world.draft("Lon", &[&beer]).await;
        let of_drinks = ["dinh-luong", "thanh-phan", "canh-bao", "huong-dan-su-dung", "bao-quan"];
        world.fill(&can, &of_drinks).await;
        world.open(&can).await;
        let (_, page) = crate::tests::public(app, "/products/lon?locale=vi").await;
        // Bán trên mạng: hỏi tên và tuổi trước khi cho xem, không nhận tiền mặt.
        let asks = |of: &Value| (of["min_age"].clone(), of["age_declaration"].clone());
        assert_eq!(asks(&page["data"]["conditions"]), (json!(18), json!(true)));
        assert_eq!(page["data"]["conditions"]["no_cash"], true);
        // Bản đã đăng nhớ đủ ba điều; hàng khác thì JSON của bản không có hai trường mới, nên không bị ghi bản mới khi nâng cấp.
        world.work().await;
        let kept = ok(app, "GET", &format!("/products/{}/versions", id(&can)), None).await;
        let kept = ok(app, "GET", &format!("/products/{}/versions/{}", id(&can), id(&kept[0])), None).await;
        assert_eq!(asks(&kept["label"]), (json!(18), json!(true)), "{kept}");
        assert_eq!(kept["label"]["no_cash"], true);
        let (_, list) = crate::tests::public(app, "/products?locale=vi").await;
        assert_eq!(asks(&list["data"][0]), (json!(18), json!(true)));
        let rules = ok(app, "GET", "/rules/law/groups/label-07", None).await.to_string();
        for code in ["alcohol-age", "alcohol-declaration", "alcohol-no-cash"] {
            assert!(rules.contains(code), "{code}: {rules}");
        }

        // Thuốc: phải nói loại nào; kê đơn thì cấm bán trên mạng; không kê đơn thì đòi giấy của cơ sở, công khai.
        let medicine = world.grouped("Thuốc", &["label-12"]).await;
        let pill = world.draft("Viên", &[&medicine]).await;
        assert!(world.blocked(&pill).await.contains(&"category_ids:subgroup".to_owned()));
        world.group(&medicine, &["medicine-prescription"]).await;
        assert!(world.blocked(&pill).await.contains(&"sale:prohibited".to_owned()));
        world.group(&medicine, &["medicine-otc"]).await;
        let lacking = lacks(&world.readiness(&pill).await["missing"]);
        for wanted in [
            "attributes.chong-chi-dinh:required",
            "attributes.han-dung:required",
            "documents.chung-chi-hanh-nghe-duoc:required",
            "documents.gcn-kinh-doanh-duoc:required",
        ] {
            assert!(lacking.contains(&wanted.to_owned()), "{wanted}: {lacking:?}");
        }
        assert!(!lacking.iter().any(|one| one.contains("prohibited") || one.contains("subgroup")));
        let licence = json!({"kind": "gcn-kinh-doanh-duoc", "number": "1", "issuer": "Sở Y tế", "whole_unit": true});
        let answer = refused(app, "POST", "/documents", Some(licence.clone()), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["holder:length", "issued_on:required"]);
        // Giấy của một mặt hàng không khai là dùng chung cho cả cửa hàng được.
        let one = json!({"kind": "cong-bo-my-pham", "number": "1", "issuer": "x", "whole_unit": true});
        let answer = refused(app, "POST", "/documents", Some(one), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["whole_unit:not_allowed"]);

        // Thuốc lá: còn bán tới hết 23/12/2026; hàng cấm thì không bao giờ.
        let tobacco = world.grouped("Thuốc lá", &["label-08"]).await;
        let pack = world.draft("Bao", &[&tobacco]).await;
        world.fill(&pack, &["dinh-luong", "canh-bao", "ma-so-ma-vach"]).await;
        world.open(&pack).await;
        world.go(tobacco_banned());
        ok(app, "POST", &format!("/products/{}/stop-selling", id(&pack)), None).await;
        assert_eq!(world.blocked(&pack).await, ["sale:prohibited"]);
        let banned = world.grouped("Vape", &["banned-e-cigarettes"]).await;
        let vape = world.draft("Vape", &[&banned]).await;
        // Hai quy tắc: cấm kinh doanh, và không bán, không trưng bày trên mạng.
        assert_eq!(world.blocked(&vape).await, ["sale:prohibited", "sale:prohibited"]);
    })
    .await
    .unwrap();
}
