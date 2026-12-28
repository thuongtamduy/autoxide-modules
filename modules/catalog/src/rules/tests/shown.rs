//! Người mua và `orders` thấy gì.

use std::collections::BTreeMap;

use super::*;
use crate::api::{Catalog, SaleConditions};

async fn conditions(world: &World, products: &[&Value]) -> BTreeMap<Uuid, SaleConditions> {
    let ids: Vec<Uuid> =
        products.iter().map(|one| id(&one["variants"][0]).parse().unwrap()).collect();
    let catalog = world.app.api::<dyn Catalog>().unwrap();
    let tenant = world.app.default_tenant();
    let found = catalog.sale_conditions(&tenant, &ids, Some("en")).await.unwrap();
    found.into_iter().map(|one| (one.variant_id, one)).collect()
}

/// Combo mang điều kiện của mọi món; cấm bán từ hôm nay thì không chờ job.
#[tokio::test]
async fn dieu_kien_cho_don_hang_va_combo() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        let adult = world.grouped("Người lớn", &["label-other"]).await;
        world.rule(json!({"kind": "min_age", "years": 18, "reason": "x", "category_id": adult})).await;
        world.rule(json!({"kind": "max_per_order", "quantity": 5, "reason": "x", "category_id": adult})).await;
        let warning = json!({"vi": "Tránh xa trẻ em", "en": "Keep away from children"});
        world.rule(json!({"kind": "statement", "statement": warning, "reason": "x", "category_id": adult})).await;
        let knife = world.selling("Dao", &[&adult]).await;
        let board = world.selling("Thớt", &[&other]).await;
        let mut body = simple("Bộ dao thớt", "BO");
        body["kind"] = json!("bundle");
        let set = ok(app, "POST", "/products", Some(body)).await;
        let slot = format!("/products/{}/variants/{}/components", id(&set), id(&set["variants"][0]));
        let part = |product: &Value, quantity: i32| json!({"variant_id": product["variants"][0]["id"], "quantity": quantity});
        let components = json!({"components": [part(&knife, 2), part(&board, 1)]});
        ok(app, "PUT", &slot, Some(components)).await;
        let set = world.open(&set).await;

        let found = conditions(&world, &[&knife, &board, &set]).await;
        let of = |product: &Value| &found[&id(&product["variants"][0]).parse::<Uuid>().unwrap()];
        assert_eq!((of(&knife).min_age, of(&knife).max_per_order), (Some(18), Some(5)));
        assert_eq!(of(&knife).statements, ["Keep away from children"]);
        // Không có bản tiếng Anh thì trả tiếng Việt: luật đòi tiếng Việt nên luôn có.
        assert_eq!(of(&knife).origin.as_deref(), Some("Về xuat-xu"));
        assert_eq!(of(&knife).responsible_name.as_deref(), Some("Về don-vi-chiu-trach-nhiem"));
        assert_eq!((of(&board).min_age, of(&board).allowed), (None, true));
        assert_eq!((of(&set).min_age, of(&set).max_per_order), (Some(18), Some(2)), "2 dao mỗi bộ");
        assert_eq!(of(&set).statements, ["Keep away from children"]);

        let (_, list) = crate::tests::public(app, "/products?locale=vi").await;
        let ages: BTreeMap<&str, &Value> = list["data"].as_array().unwrap().iter()
            .map(|one| (one["name"].as_str().unwrap(), &one["min_age"])).collect();
        let expected = [("Bộ dao thớt", &json!(18)), ("Dao", &json!(18)), ("Thớt", &Value::Null)];
        assert_eq!(ages, BTreeMap::from(expected));

        // Lệnh cấm có hiệu lực 0 giờ ngày 05/02: lúc 9 giờ hôm trước còn bán, sang ngày thì hỏi là biết, dù chưa job nào chạy.
        world.rule(json!({"kind": "ban", "reason": "Thu hồi", "category_id": adult, "effective_from": "2027-02-05"})).await;
        let before = conditions(&world, &[&knife]).await;
        let before = before.values().next().unwrap();
        assert!(before.allowed);
        assert_eq!(before.prohibited_from.map(|day| day.to_string()).as_deref(), Some("2027-02-05"));
        // 17:00 UTC ngày 04 là 0 giờ ngày 05 ở Việt Nam.
        world.go(Timestamp::from_utc(2027, 2, 4, 17, 0, 0).unwrap());
        let found = conditions(&world, &[&knife, &board, &set]).await;
        let allowed = |product: &Value| found[&id(&product["variants"][0]).parse::<Uuid>().unwrap()].allowed;
        assert_eq!([allowed(&knife), allowed(&board), allowed(&set)], [false, true, false]);
        let (_, page) = crate::tests::public(app, "/products/dao?locale=vi").await;
        assert_eq!((&page["data"]["sale_status"], &page["data"]["conditions"]["allowed"]), (&json!("unavailable"), &json!(false)));
    })
    .await
    .unwrap();
}

/// Nhóm hàng theo gói luật, kể cả nhóm được gồm; combo mang nhóm của mọi món. Module khác (khuyến mại) dựa vào đây.
#[tokio::test]
async fn nhom_hang_cho_module_khac() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        let drinks = world.grouped("Bia", &["beer"]).await;
        let (beer, cup) =
            (world.draft("Bia lon", &[&drinks]).await, world.draft("Cốc", &[&other]).await);
        let mut body = simple("Bộ bia cốc", "BIACOC");
        body["kind"] = json!("bundle");
        let set = ok(app, "POST", "/products", Some(body)).await;
        let slot =
            format!("/products/{}/variants/{}/components", id(&set), id(&set["variants"][0]));
        let part =
            |product: &Value| json!({"variant_id": product["variants"][0]["id"], "quantity": 1});
        ok(app, "PUT", &slot, Some(json!({"components": [part(&beer), part(&cup)]}))).await;
        let found = conditions(&world, &[&beer, &cup, &set]).await;
        let of = |product: &Value| {
            let row = &found[&id(&product["variants"][0]).parse::<Uuid>().unwrap()];
            row.groups.iter().map(String::as_str).collect::<Vec<_>>()
        };
        assert_eq!(of(&cup), ["label-other"]);
        assert_eq!(of(&beer), ["beer", "label-06"]);
        assert_eq!(of(&set), ["beer", "label-06", "label-other"]);
    })
    .await
    .unwrap();
}

/// Trang công khai hiện nội dung luật buộc công khai dù người bán đã ẩn thuộc tính; không hiện thuộc tính ẩn khác.
#[tokio::test]
async fn trang_cong_khai_khong_giau_duoc_noi_dung_nhan() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        let secret =
            json!({"kind": "text", "code": "gia-von", "names": {"vi": "Nội bộ"}, "visible": false});
        ok(app, "POST", "/attributes", Some(secret)).await;
        world
            .rule(json!({"kind": "attribute", "attribute": "gia-von", "reason": "Quy trình"}))
            .await;
        let made = world.draft("Hộp", &[&other]).await;
        let made = world.fill(&made, &["gia-von"]).await;
        let attributes = ok(app, "GET", "/attributes", None).await;
        let origin =
            attributes.as_array().unwrap().iter().find(|one| one["code"] == "xuat-xu").unwrap();
        ok(app, "PATCH", &format!("/attributes/{}", id(origin)), Some(json!({"visible": false})))
            .await;
        world.open(&made).await;
        let (_, page) = crate::tests::public(app, "/products/hop?locale=vi").await;
        let label: Vec<(&str, &str)> = page["data"]["conditions"]["label"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| (one["code"].as_str().unwrap(), one["value"].as_str().unwrap()))
            .collect();
        assert_eq!(
            label,
            [
                ("xuat-xu", "Về xuat-xu"),
                ("don-vi-chiu-trach-nhiem", "Về don-vi-chiu-trach-nhiem"),
                ("dia-chi-chiu-trach-nhiem", "Về dia-chi-chiu-trach-nhiem"),
            ]
        );
        assert!(!page.to_string().contains("gia-von"), "{page}");
    })
    .await
    .unwrap();
}

/// Ghi tên mọi event nghe được.
#[derive(Clone, Default)]
struct Ear(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

#[autoxide_kernel::async_trait]
impl autoxide_kernel::event::EventHandler for Ear {
    async fn handle(
        &self,
        event: &autoxide_kernel::event::Delivered,
    ) -> Result<(), autoxide_kernel::error::Error> {
        self.0.lock().unwrap().push(event.name.clone());
        Ok(())
    }
}

impl autoxide_kernel::module::Module for Ear {
    fn manifest(&self) -> autoxide_kernel::module::Manifest {
        autoxide_kernel::module::Manifest::new("ear", "Listens.")
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        use autoxide_kernel::event::Subscription;
        context.subscribe(Subscription::new(Subscription::ALL, std::sync::Arc::new(self.clone())))
    }
}

/// Xếp danh mục vào nhóm mà luật cấm trưng bày thì trang của nó đóng ngay: phải có một event trong `PUBLIC_PAGE_EVENTS`, không thì menu giữ link cũ
/// tới khi bộ nhớ đệm hết hạn.
#[tokio::test]
async fn cam_trung_bay_thi_ben_giu_ban_chep_duoc_bao() {
    TestDatabase::run(async |test| {
        use crate::api::{Catalog, PUBLIC_PAGE_EVENTS, PageKind, PageRef};
        let ear = Ear::default();
        let world = World::before_tobacco_ban_with(test, |app| app.module(ear.clone())).await;
        let app = &world.app;
        let shelf = world.grouped("Kệ", &["label-other"]).await;
        world.go(tobacco_banned());
        let page = PageRef { kind: PageKind::Category, id: shelf.parse().unwrap() };
        let shown = async || {
            let catalog = app.api::<dyn Catalog>().unwrap();
            let site = content::api::SiteChoice::Tenant;
            let tenant = app.default_tenant();
            catalog.public_pages(&tenant, site, "vi", &[page]).await.unwrap().len()
        };
        let told = async || {
            while app.deliver_events().await.unwrap() > 0 {}
            let names = std::mem::take(&mut *ear.0.lock().unwrap());
            names.iter().any(|name| PUBLIC_PAGE_EVENTS.contains(&name.as_str()))
        };
        told().await;
        assert_eq!(shown().await, 1);
        let uri = format!("/categories/{shelf}/rule-groups");
        for (group, count) in [("label-08", 0), ("label-other", 1)] {
            ok(app, "PUT", &uri, Some(json!({"groups": [group]}))).await;
            assert_eq!(shown().await, count, "{group}");
            assert!(told().await, "{group}");
        }
    })
    .await
    .unwrap();
}

/// Địa chỉ cũ của hàng, của danh mục mà luật cấm trưng bày trả 451 như của thứ có lệnh ẩn: thứ khác không chiếm được nó.
#[tokio::test]
async fn dia_chi_cu_cua_thu_bi_cam_trung_bay_khong_bi_chiem() {
    TestDatabase::run(async |test| {
        let world = World::before_tobacco_ban(test).await;
        let app = &world.app;
        let shelf = world.grouped("Kệ", &["label-08"]).await;
        let made = world.draft("Bao", &[&shelf]).await;
        let lacking = world.blocked(&made).await;
        let codes = lacking.iter().filter_map(|one| one.strip_prefix("attributes."));
        let codes = codes.filter_map(|one| one.split([':', '|']).next()).collect::<Vec<_>>();
        world.fill(&made, &codes).await;
        world.open(&made).await;
        let renamed = |name: &str, slug: &str| {
            Some(json!({"translations": [{"locale": "vi", "name": name, "slug": slug}]}))
        };
        ok(app, "PATCH", &format!("/products/{}", id(&made)), renamed("Bao", "bao-moi")).await;
        ok(app, "PATCH", &format!("/categories/{shelf}"), renamed("Kệ", "ke-moi")).await;
        let status = async |uri: &str| crate::tests::public(app, uri).await.0.as_u16();
        // Trước ngày cấm: địa chỉ cũ chỉ chuyển hướng, ai cũng lấy được.
        let usual = world.grouped("Thường", &["label-other"]).await;
        let free = world.draft("Thử", &[&usual]).await;
        ok(app, "PATCH", &format!("/products/{}", id(&free)), renamed("Thử", "bao")).await;
        ok(app, "PATCH", &format!("/products/{}", id(&free)), renamed("Thử", "thu")).await;
        world.go(tobacco_banned());
        assert_eq!(status("/products/bao?locale=vi").await, 451);
        assert_eq!(status("/categories/ke?locale=vi").await, 451);
        let taker = world.draft("Khác", &[&usual]).await;
        let uri = format!("/products/{}", id(&taker));
        ok(app, "PATCH", &uri, renamed("Khác", "bao")).await;
        let reserved = (409, "catalog.address_reserved");
        refused(app, "POST", &format!("{uri}/put-on-sale"), None, reserved).await;
        refused(app, "POST", "/categories", renamed("Khác", "ke"), reserved).await;
        assert_eq!(status("/products/bao?locale=vi").await, 451);
        ok(app, "PATCH", &uri, renamed("Khác", "khac")).await;
        ok(app, "POST", &format!("{uri}/put-on-sale"), None).await;
    })
    .await
    .unwrap();
}
