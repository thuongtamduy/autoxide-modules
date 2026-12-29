//! Địa chỉ của mục đang bị ẩn vì lý do pháp lý vẫn 451 khi một mục khác chuyển sang nút của website đó, và khi một chuyên mục / thẻ ở cùng địa
//! chỉ có bài đầu tiên. Chạy trên SQLite và PostgreSQL.

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};

use crate::org_tests::{call, publish};
use crate::relocation_tests::{World, draft, put, term};
use crate::restrictions_public_tests::{lift, restrict};
use crate::restrictions_sites_tests::{at, set};

const USED: &str = "content.restricted_address_used";

/// Hai website riêng: "bac" của nút Bắc, "nam" của nút Nam.
async fn two_sites(world: &World) {
    let sites =
        json!({"bac": {"org_id": world.north.as_uuid()}, "nam": {"org_id": world.south.as_uuid()}});
    set(world, "content.sites", &sites.to_string()).await.unwrap();
}

async fn transfer(world: &World, entry: &str, to: uuid::Uuid) -> (StatusCode, Value) {
    let uri = format!("/entries/{entry}/transfer");
    call(&world.app, "POST", &uri, "boss", Some(json!({"org_id": to}))).await
}

/// Đặt lần lượt các tiền tố.
async fn prefixes(world: &World, all: &[(&str, &str)]) {
    for (name, value) in all {
        set(world, &format!("content.{name}_prefix"), value).await.unwrap();
    }
}

#[tokio::test]
async fn chuyen_nut_khong_lo_dia_chi_dang_giu() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (north, south) = (world.north.as_uuid(), world.south.as_uuid());
        two_sites(&world).await;
        let page = draft(&world.app, "boss", south, "page", "x").await;
        publish(&world.app, "boss", &page).await;
        // Trang này đã rời `/y`: địa chỉ cũ của nó đi theo nó.
        let moved = draft(&world.app, "boss", south, "page", "y").await;
        publish(&world.app, "boss", &moved).await;
        let uri = format!("/entries/{moved}");
        call(&world.app, "PATCH", &uri, "boss", Some(json!({"slug": "y-moi"}))).await;
        publish(&world.app, "boss", &moved).await;
        let harmless = draft(&world.app, "boss", south, "page", "z").await;
        publish(&world.app, "boss", &harmless).await;
        let mut orders = Vec::new();
        let posts = [
            world.post("boss", world.north, "x", &[], &[]).await,
            world.post("boss", world.north, "y", &[], &[]).await,
        ];
        prefixes(&world, &[("post", "/")]).await;
        // Bài thứ hai cũng đã rời `/y`: chuyển hướng của trang đứng trước chuyển hướng của bài.
        let uri = format!("/entries/{}", posts[1]);
        call(&world.app, "PATCH", &uri, "boss", Some(json!({"slug": "y-bai"}))).await;
        publish(&world.app, "boss", &posts[1]).await;
        for post in &posts {
            orders.push(restrict(&world.app, "boss", post).await);
        }
        for path in ["/x", "/y"] {
            assert_eq!(at(&world, "bac", path).await.0, 451, "{path}");
        }
        for one in [&page, &moved] {
            let (status, body) = transfer(&world, one, north).await;
            assert_eq!(
                (status, body["code"].as_str()),
                (StatusCode::CONFLICT, Some(USED)),
                "{body}"
            );
        }
        assert_eq!(transfer(&world, &harmless, north).await.0, StatusCode::OK);
        for path in ["/x", "/y"] {
            assert_eq!(at(&world, "bac", path).await.0, 451, "{path}");
        }
        assert_eq!(at(&world, "nam", "/x").await.0, 200, "website kia không đổi");
        for order in &orders {
            lift(&world.app, "boss", order).await;
        }
        assert_eq!(transfer(&world, &page, north).await.0, StatusCode::OK, "gỡ ẩn rồi thì được");
    })
    .await
    .unwrap();
}

/// Chuyên mục `q` chưa có bài, bài `q` bị ẩn từng ở `/bai-viet/q`; `last` là các tiền tố chuyên mục nhận sau đó.
async fn empty_category(world: &World, last: &[(&str, &str)]) -> (String, String) {
    let post = world.post("boss", world.root, "q", &[], &[]).await;
    let empty = term(&world.app, "boss", world.root.as_uuid(), "category", "q", None).await;
    prefixes(world, &[("post", "/tin"), ("category", "/bai-viet")]).await;
    prefixes(world, last).await;
    let order = restrict(&world.app, "boss", &post).await;
    assert_eq!(at(world, "", "/bai-viet/q").await.0, 451);
    (empty, order)
}

/// Bài đầu tiên của chuyên mục: đăng bài mới hay gắn cho bài đang đăng, chuyên mục ở tiền tố đó hay chỉ từng ở đó.
#[tokio::test]
async fn chuyen_muc_co_bai_dau_tien_thi_van_451() {
    for last in [&[][..], &[("category", "/chuyen-muc")][..]] {
        for fresh in [true, false] {
            TestDatabase::run(async |test| {
                let world = World::new(test).await;
                let live = world.post("boss", world.root, "dang-hien", &[], &[]).await;
                let (empty, order) = empty_category(&world, last).await;
                if fresh {
                    world.post("boss", world.root, "moi", &[&empty], &[]).await;
                } else {
                    let uri = format!("/entries/{live}/terms");
                    put(&world.app, "boss", &uri, json!({"term_ids": [empty]})).await;
                }
                let (status, body) = at(&world, "", "/bai-viet/q").await;
                assert_eq!(
                    (status, body["code"].as_str()),
                    (451, Some("content.public_restricted"))
                );
                if !last.is_empty() {
                    let own = at(&world, "", "/chuyen-muc/q").await;
                    assert_eq!(own.0, 200, "trang của nó ở địa chỉ khác vẫn chạy: {}", own.1);
                }
                lift(&world.app, "boss", &order).await;
                let (status, body) = at(&world, "", "/bai-viet/q").await;
                assert_eq!(status, 200, "gỡ ẩn thì chuyên mục trở lại: {body}");
            })
            .await
            .unwrap();
        }
    }
}

/// Có mục bị ẩn ở chỗ khác không làm chuyên mục mất trang; chuyên mục bị che thì đổi slug là hiện lại.
#[tokio::test]
async fn chuyen_muc_chi_nhuong_dung_dia_chi_do() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (blocked, _) = empty_category(&world, &[]).await;
        let other = term(&world.app, "boss", world.root.as_uuid(), "category", "khac", None).await;
        world.post("boss", world.root, "moi", &[&blocked, &other], &[]).await;
        assert_eq!(at(&world, "", "/bai-viet/khac").await.0, 200);
        assert_eq!(at(&world, "", "/bai-viet/q").await.0, 451);
        let texts = json!({"translations": [{"locale": "vi", "name": "Q", "slug": "q-moi"}]});
        let uri = format!("/terms/{blocked}");
        let (status, body) = call(&world.app, "PATCH", &uri, "boss", Some(texts)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(at(&world, "", "/bai-viet/q-moi").await.0, 200);
        assert_eq!(at(&world, "", "/bai-viet/q").await.0, 451, "301 tới chuyên mục cũng nhường");
    })
    .await
    .unwrap();
}
