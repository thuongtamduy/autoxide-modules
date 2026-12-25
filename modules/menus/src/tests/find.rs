//! Ô tìm kiếm chung của core tìm ra menu theo tên: đúng những menu danh sách cho người đó xem, và cả menu tạo trước khi có cột tìm.

use autoxide_kernel::database::Database;
use autoxide_kernel::db::Record;
use autoxide_kernel::tenancy::{OrgId, TenantId};
use autoxide_kernel::time::Timestamp;

use super::org::{Tree, app_with, id, menu};
use super::*;

/// (tên, dòng phụ) của các menu `who` tìm ra; mọi nguồn phải trả lời.
async fn found(app: &TestApp, who: &str, query: &str) -> Vec<(String, String)> {
    let uri = format!("/api/v1/kernel/find?{query}");
    let answer = app.get(&uri).token(who).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    let data = answer.json()["data"].clone();
    assert_eq!(data["incomplete"], json!([]), "{data}");
    let groups = data["groups"].as_array().unwrap();
    let Some(group) = groups.iter().find(|group| group["kind"] == "menus.menu") else {
        return Vec::new();
    };
    let text = |item: &Value, key: &str| item[key].as_str().unwrap().to_owned();
    let items = group["items"].as_array().unwrap().iter();
    items.map(|item| (text(item, "title"), text(item, "subtitle"))).collect()
}

async fn names(app: &TestApp, who: &str, query: &str) -> Vec<String> {
    let mut names: Vec<String> =
        found(app, who, query).await.into_iter().map(|(name, _)| name).collect();
    names.sort();
    names
}

#[tokio::test]
async fn tim_menu_dung_pham_vi_cua_danh_sach() {
    TestDatabase::run(async |test| {
        let (app, Tree { a, b, .. }) =
            app_with(test, "0", |builder, _, _| builder.user("nobody", 9, &["content.read"])).await;
        menu(&app, "boss", None, "Đầu trang chung").await;
        let north = id(&menu(&app, "north", None, "Đầu trang Bắc").await);
        menu(&app, "south", None, "Đầu trang Nam").await;

        assert_eq!(
            found(&app, "boss", "q=dau%20bac").await,
            [("Đầu trang Bắc".to_owned(), "header · vi".to_owned())]
        );
        let all = ["Đầu trang Bắc", "Đầu trang Nam", "Đầu trang chung"];
        assert_eq!(names(&app, "boss", "q=DAU+TRANG").await, all);
        for who in ["north", "reader"] {
            assert_eq!(names(&app, who, "q=dau").await, ["Đầu trang Bắc"], "{who}");
        }
        assert_eq!(names(&app, "south", "q=dau").await, ["Đầu trang Nam"]);
        assert_eq!(names(&app, "nobody", "q=dau").await, Vec::<String>::new());
        // Nút đang chọn trên màn hình chỉ thu hẹp, không mở rộng.
        let at = |org: OrgId| format!("q=dau&org_id={}", org.as_uuid());
        assert_eq!(names(&app, "boss", &at(a)).await, ["Đầu trang Bắc"]);
        assert_eq!(names(&app, "north", &at(b)).await, Vec::<String>::new());

        // Đổi tên thì tìm theo tên mới, hết tìm ra theo tên cũ.
        let uri = format!("/api/v1/menus/{north}");
        let rename = app.patch(&uri).token("north").header("if-match", "*");
        let renamed = rename.json(json!({"name": "Chân trang"})).send().await.unwrap();
        assert_eq!(renamed.status_code(), StatusCode::OK, "{}", renamed.text());
        assert_eq!(names(&app, "north", "q=chan").await, ["Chân trang"]);
        assert_eq!(names(&app, "north", "q=dau").await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_khac_khong_tim_ra() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "ada", ADA, &EDITOR)
            .user_in("b", "bob", BOB, &EDITOR)
            .module(content::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        menu(&app, "ada", None, "Đầu trang").await;
        assert_eq!(names(&app, "ada", "q=dau").await, ["Đầu trang"]);
        assert_eq!(names(&app, "bob", "q=dau").await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Menu như bảng lúc `m0006`.
#[derive(Record, Clone, Debug)]
#[record(table = "menus_menu", scope = tenant)]
struct OldMenu {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    name: String,
    location: String,
    locale: String,
    created_at: Timestamp,
    updated_at: Timestamp,
}

#[tokio::test]
async fn menu_co_san_duoc_dien_khoa_tim() {
    let released = [
        "m0001_create_menu",
        "m0002_item_look",
        "m0003_item_feature",
        "m0004_item_term",
        "m0005_org",
        "m0006_item_catalog",
    ];
    let seed = async |database: &Database| {
        let now = Timestamp::now();
        let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        // Hơn một lượt của bước dữ liệu, ở hai khách.
        let rows = (0..620_u128).map(|n| OldMenu {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(TenantId::from_uuid(Uuid::from_u128(1 + n % 2))),
            org_id: Uuid::from_u128(1 + n % 2),
            name: format!("Đầu trang {n}"),
            location: format!("cho-{n}"),
            locale: "vi".to_owned(),
            created_at: now,
            updated_at: now,
        });
        for row in rows {
            write.insert(row).exec().await.unwrap();
        }
        write.commit().await.unwrap();
    };
    let check = async |database: &Database, (): &()| {
        let read = autoxide_testkit::all_tenants(database).read();
        let rows: Vec<crate::entity::Menu> = read.find().all().await.unwrap();
        assert_eq!(rows.len(), 620);
        for row in rows {
            assert_eq!(row.search_text, crate::find::search_text(&row.name));
            assert!(row.search_text.starts_with(" dau trang "), "{row:?}");
        }
    };
    TestDatabase::run_upgrade(crate::module(), &released, seed, check).await.unwrap();
}
