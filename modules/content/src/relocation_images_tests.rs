//! Ảnh hồ sơ tác giả sau một lượt gộp khách (`relocation_images.rs`). Chạy trên SQLite và PostgreSQL.

use autoxide_files::api::{Attachments, RecordKey};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use crate::org_tests::{call, publish};
use crate::relocation_tests::World;

/// Ảnh mới của bản chép hồ sơ (khách nhận đã xoá theo yêu cầu) CÒN nằm trong thân một bài của nhánh.
#[tokio::test]
async fn anh_ho_so_bi_tu_choi_dong_du_con_trong_bai() {
    TestDatabase::run(async |test| {
        let world = World::with(test, true).await;
        let gone = world.author("boss", world.root, "khach-moi").await;
        let post = world.post("boss", world.north, "bai", &[], &[&gone]).await;
        world.split().await;
        let face = world.image("north", "mat.png").await;
        let change = Some(json!({"photo_file_id": face}));
        let (status, body) =
            call(&world.app, "PATCH", &format!("/authors/{gone}"), "north", change).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        crate::images_tests::set_body(&world.app, "north", &post, &[&face]).await;
        publish(&world.app, "north", &post).await;
        world.settle().await;
        let (_, shown) = world.resolve("north", "/bai-viet/bai").await;
        let url = shown["data"]["entry"]["authors"][0]["photo"]["url"].clone();
        assert!(world.opens(&url).await, "{shown}");
        world.erase("acme", &gone).await;
        world.merge("acme-north", "acme", world.root).await.unwrap();
        world.settle().await;
        assert!(!world.opens(&url).await, "ảnh chân dung của người đã đòi xoá vẫn mở được");
    })
    .await
    .unwrap();
}

/// Ảnh của bản chép do NGƯỜI KHÁC tải lên (hồ sơ chỉ mượn).
#[tokio::test]
async fn anh_ho_so_bi_tu_choi_dong_du_nguoi_khac_tai_len() {
    TestDatabase::run(async |test| {
        let world = World::with(test, true).await;
        let gone = world.author("boss", world.root, "khach-moi").await;
        world.post("boss", world.north, "bai", &[], &[&gone]).await;
        let north = world.split().await;
        // Người thứ hai của khách mới: có quyền nội dung, không có `files.manage`.
        let other = autoxide_kernel::access::Principal::new(
            uuid::Uuid::from_u128(0x0e0e),
            crate::org_tests::ALL
                .iter()
                .chain(&["files.upload", "files.share", "files.share_permanent"])
                .map(|n| (*n).to_owned()),
        );
        world.app.users().set("north2", other.in_tenant(north.id()));
        let face = world.image("north2", "mat.png").await;
        let change = Some(json!({"photo_file_id": face}));
        let (status, body) =
            call(&world.app, "PATCH", &format!("/authors/{gone}"), "north", change).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        world.settle().await;
        let (_, shown) = world.resolve("north", "/bai-viet/bai").await;
        let url = shown["data"]["entry"]["authors"][0]["photo"]["url"].clone();
        assert!(world.opens(&url).await, "{shown}");
        world.erase("acme", &gone).await;
        world.merge("acme-north", "acme", world.root).await.unwrap();
        world.settle().await;
        assert!(!world.opens(&url).await, "ảnh chân dung (mượn) của người đã đòi xoá vẫn mở được");
    })
    .await
    .unwrap();
}

/// Hồ sơ hai bên cùng có, chỉ nhánh đổi ảnh: khách nhận giữ hồ sơ của mình, ảnh kia không dùng ở đâu.
#[tokio::test]
async fn anh_thua_cua_ho_so_chung_thoi_mo_duoc() {
    TestDatabase::run(async |test| {
        let world = World::with(test, true).await;
        let shared = world.author("boss", world.root, "chung").await;
        world.post("boss", world.north, "bai", &[], &[&shared]).await;
        world.split().await;
        let face = world.image("north", "mat.png").await;
        let change = Some(json!({"photo_file_id": face}));
        call(&world.app, "PATCH", &format!("/authors/{shared}"), "north", change).await;
        world.settle().await;
        let (_, shown) = world.resolve("north", "/bai-viet/bai").await;
        let url = shown["data"]["entry"]["authors"][0]["photo"]["url"].clone();
        assert!(world.opens(&url).await, "{shown}");
        world.merge("acme-north", "acme", world.root).await.unwrap();
        world.settle().await;
        let attachments = world.app.api::<dyn Attachments>().unwrap();
        let record = RecordKey::new("content.author", &shared).unwrap();
        let page = PageRequest::first(100, Order::Asc);
        let held =
            attachments.list(&world.tenant("acme").await, &record, &page).await.unwrap().data.len();
        let open = world.opens(&url).await;
        assert_eq!((held, open), (0, false), "(số ảnh thừa gắn vào hồ sơ, ảnh thừa còn mở được)");
    })
    .await
    .unwrap();
}
