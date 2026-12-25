//! Số liệu tổng quan (`GET /api/v1/kernel/figures`): đúng số dòng `GET /sale-issues` trả cho cùng người.

use serde_json::json;

use super::*;
use crate::rules::tests::morning;
use crate::tests::{id, ok_as};

/// (đã bị ngừng, sắp bị ngừng) như `who` thấy; `None`: không được thấy số đó.
async fn figures(world: &World, who: &str, more: &str) -> (Option<i64>, Option<i64>) {
    let uri = format!("/api/v1/kernel/figures?limit=100{more}");
    let answer =
        world.app.get(&uri).token(who).header("accept-language", "vi").send().await.unwrap();
    assert!(answer.status_code().is_success(), "{uri}: {}", answer.text());
    let body: Value = answer.json();
    let of = |wanted: &str, label: &str| {
        let one = body["data"].as_array().unwrap().iter().find(|one| one["id"] == wanted)?;
        assert_eq!((&one["available"], &one["label"]), (&json!(true), &json!(label)), "{one}");
        one["count"].as_i64()
    };
    (
        of("catalog.sale_stopped", "Hàng bị ngừng bán vì thiếu điều kiện"),
        of("catalog.sale_at_risk", "Hàng sắp bị ngừng bán"),
    )
}

#[tokio::test]
async fn dem_dung_pham_vi() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let shared = world.grouped("Khác", &["label-other"]).await;
        world.rule(json!({"kind": "document", "document_kind": "giay", "reason": "x"})).await;
        // Hai hàng ở A (một ở A1), một ở B, giấy hết hạn hai ngày khác nhau; một hàng ở gốc không hết hạn.
        let mut made = Vec::new();
        for (name, org, expires) in [
            ("Một", world.tree.a, Some("2027-02-10")),
            ("Hai", world.tree.a1, Some("2027-02-20")),
            ("Ba", world.tree.b, Some("2027-02-10")),
            ("Bốn", world.tree.root, None),
        ] {
            let mut body = crate::tests::simple(name, &crate::text::slug_from(name).unwrap());
            body["org_id"] = json!(org.as_uuid());
            body["category_ids"] = json!([shared]);
            let product = ok(app, "POST", "/products", Some(body)).await;
            world.fill(&product, &["xuat-xu", "don-vi-chiu-trach-nhiem", "dia-chi-chiu-trach-nhiem"]).await;
            world.picture(&product).await;
            let paper = json!({"kind": "giay", "number": name, "issuer": "x", "org_id": org.as_uuid(), "expires_on": expires, "product_ids": [id(&product)]});
            ok(app, "POST", "/documents", Some(paper)).await;
            made.push(world.open(&product).await);
        }
        assert_eq!(figures(&world, "ada", "").await, (Some(0), Some(0)));
        start_of_day(&world).await;
        assert_eq!(figures(&world, "ada", "").await, (Some(0), Some(3)));
        world.go(morning(12, 2));
        start_of_day(&world).await;
        for (who, stopped, at_risk) in [("ada", 2, 1), ("bob", 2, 1), ("north", 1, 1), ("south", 1, 0)] {
            assert_eq!(figures(&world, who, "").await, (Some(stopped), Some(at_risk)), "{who}");
            for (state, count) in [("stopped", stopped), ("warned", at_risk)] {
                let listed = ok_as(app, who, "GET", &format!("/sale-issues?state={state}"), None).await;
                assert_eq!(i64::try_from(listed.as_array().unwrap().len()).unwrap(), count, "{who} {state}");
            }
        }
        let at = |org: autoxide_kernel::tenancy::OrgId, scope: &str| format!("&org_id={}&scope={scope}", org.as_uuid());
        assert_eq!(figures(&world, "ada", &at(world.tree.a, "unit")).await, (Some(1), Some(0)));
        assert_eq!(figures(&world, "ada", &at(world.tree.a, "subtree")).await, (Some(1), Some(1)));
        // Nút của nhánh khác: không ra số của nhánh đó.
        let other = figures(&world, "south", &at(world.tree.a, "subtree")).await;
        assert!([other.0, other.1].iter().all(|one| one.is_none_or(|count| count == 0)), "{other:?}");
        assert_eq!(figures(&world, "web", "").await, (None, None), "không có `catalog.read`");

        // Nộp giấy mới rồi mở bán lại thì hết tính.
        let again = json!({"kind": "giay", "number": "moi", "issuer": "x", "org_id": world.tree.a.as_uuid(), "product_ids": [id(&made[0])]});
        ok(app, "POST", "/documents", Some(again)).await;
        world.open(&made[0]).await;
        assert_eq!(figures(&world, "ada", "").await, (Some(1), Some(1)));
    })
    .await
    .unwrap();
}
