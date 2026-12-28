//! Tách, gộp khi hai bên cùng đổi quy tắc, hồ sơ rời / gộp / xoá trong lúc tách.

use super::super::review5::kept;
use super::*;
use crate::loyalty::entity::{Program, Tier, Version};

async fn writes(club: &Club, day: &str, name: &str, change: Value) -> Value {
    let mut body = rules(change);
    body["starts_on"] = json!(day);
    body["name"] = json!(name);
    ok(club, "POST", "/loyalty/versions", club.who, Some(body)).await
}

async fn told_rules(tenant: &TenantContext) -> Vec<(String, String, usize)> {
    let read = tenant.db().read_latest();
    let programs = read.find::<Program>().all().await.unwrap();
    let versions = read.find::<Version>().order_asc(Version::STARTS_ON).all().await.unwrap();
    let tiers = read.find::<Tier>().all().await.unwrap();
    assert!(programs.len() <= 1, "{programs:?}");
    assert!(versions.iter().all(|one| one.program_id == programs[0].id), "{versions:?}");
    assert!(tiers.iter().all(|one| versions.iter().any(|v| v.id == one.version_id)), "tiers");
    let count = |id: Uuid| tiers.iter().filter(|one| one.version_id == id).count();
    versions.iter().map(|v| (v.starts_on.to_string(), v.name.clone(), count(v.id))).collect()
}

/// Hai bên cùng soạn quy tắc trong lúc tách: cùng ngày, khác ngày, sửa bộ đang chờ, xoá bộ đang chờ. Gộp về: chỉ còn quy tắc của bên nhận.
#[tokio::test]
async fn hai_ben_cung_doi_quy_tac() {
    TestDatabase::run(async |test| {
        let mut world = world(test).await;
        // Hứa không kém bộ nào mà hai bên sắp chen vào trước nó, không thì việc chen bị từ chối.
        let worth = json!({"point_value_minor": 500});
        let waiting = writes(&world.club, "2026-09-10", "Chờ chung", worth).await;
        let same = |worth: i64| json!({"point_value_minor": worth, "tiers": kept(&waiting)});
        let ada = world.member_at("Ada", world.north).await;
        world.club.gives(ada, 100).await;
        let acme = world.acme.clone();
        let moved = world.split().await;
        writes(&world.club, "2026-08-25", "Bắc 25", same(500)).await;
        writes(&world.club, "2026-08-23", "Bắc 23", json!({"tiers": []})).await;
        // Bắc sửa bộ chờ chung, acme xoá nó.
        let mut body = rules(json!({"name": "Bắc sửa", "point_value_minor": 200}));
        body["starts_on"] = json!("2026-09-11");
        let uri = format!("/loyalty/versions/{}", text(&waiting["id"]));
        call_at(&world.club, "PUT", &uri, "north", Some(body), Some(&text(&waiting["version"])))
            .await;
        world.club.go(&acme, "boss");
        writes(&world.club, "2026-08-25", "Gốc 25", same(300)).await;
        call_at(&world.club, "DELETE", &uri, "boss", None, Some(&text(&waiting["version"]))).await;
        let before = told_rules(&acme).await;
        world.club.go(&moved, "north");
        world.club.morning_of("2026-08-24").await;
        world.club.gives(ada, 10).await;
        world.merge_back(&[]).await;
        assert_eq!(told_rules(&world.acme).await, before);
        assert_eq!(world.club.points(ada).await, 110);
        world.club.audit().await;
    })
    .await
    .unwrap();
}

/// Khách sang bên mới với đơn ở lại; bên đó họ rời, vào lại, mua thêm; đơn ở bên cũ bị huỷ và trả hàng; gộp về.
#[tokio::test]
async fn roi_vao_lai_luc_tach() {
    TestDatabase::run(async |test| {
        let mut world = world(test).await;
        let ada = world.member_at("Ada", world.north).await;
        let root = world.root;
        // Đơn của nút gốc.
        let place = async |club: &Club, points: i64| {
            let id = club.places(ada, &[goods(1_000_000)], points).await.unwrap();
            assert_eq!(club.orders.get(id).org_id, root);
            id
        };
        let old = place(&world.club, 0).await;
        world.club.completes(old).await;
        let spent = place(&world.club, 100).await;
        world.club.told(spent).await;
        let acme = world.acme.clone();
        let moved = world.split().await;
        let uri = format!("/{ada}/membership");
        assert_eq!(call(&world.club, "DELETE", &uri, "north", None).await.0.as_u16(), 204);
        world.club.enrol(ada).await;
        world.club.gives(ada, 50).await;
        // Ở bên cũ: huỷ đơn đã trả bằng điểm. Bên có khách chưa biết.
        world.club.go(&acme, "boss");
        world.club.cancels(spent).await;
        world.club.go(&moved, "north");
        world.club.start_day().await;
        assert_eq!(world.club.points(ada).await, 50);
        world.merge_back(&[]).await;
        world.club.audit().await;
        // Điểm của lần trước đã mất lúc rời: không về, cũng không ăn vào 50 điểm mới.
        assert_eq!(world.club.points(ada).await, 50);
    })
    .await
    .unwrap();
}

/// Tách rồi: hồ sơ Ada gộp vào Bob ở bên giữ khách, Bob gộp tiếp vào Cy, rồi gộp về; đơn cũ của Ada hoàn tất, huỷ ở bên kia. Rồi lại tách, trả hàng, gộp.
#[tokio::test]
async fn gop_day_chuyen_luc_tach() {
    TestDatabase::run(async |test| {
        let mut world = world(test).await;
        let ada = world.member_at("Ada", world.north).await;
        let bob = world.member_at("Bob", world.north).await;
        let cy = world.member_at("Cy", world.north).await;
        world.club.gives(ada, 300).await;
        world.club.gives(bob, 30).await;
        let done = world.club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
        let gone = world.club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
        for id in [done, gone] {
            world.club.told(id).await;
        }
        let acme = world.acme.clone();
        let moved = world.split().await;
        for (from, to, who_left) in [(ada, bob, true), (bob, cy, false)] {
            if who_left {
                // Bob đã rời trước khi nhận hồ sơ của Ada: 30 điểm mất.
                let uri = format!("/{bob}/membership");
                assert_eq!(call(&world.club, "DELETE", &uri, "north", None).await.0.as_u16(), 204);
            }
            let body = json!({"source_id": from, "source_version": "*"});
            let sent = world.club.post(&format!("{API}/{to}/merge")).token("north");
            let sent = sent.header("if-match", "*").json(body).send().await.unwrap();
            assert!(sent.status_code().is_success(), "{}", sent.text());
        }
        assert_eq!(world.club.points(cy).await, 100);
        world.club.go(&acme, "boss");
        world.club.completes(done).await;
        world.club.cancels(gone).await;
        world.club.go(&moved, "north");
        world.merge_back(&[]).await;
        world.club.audit().await;
        assert_eq!(world.club.points(cy).await, 100 + 100 + 99);
        world.club.returns(done, 0).await;
        world.club.audit().await;
        assert_eq!(world.club.points(cy).await, 300);
    })
    .await
    .unwrap();
}
