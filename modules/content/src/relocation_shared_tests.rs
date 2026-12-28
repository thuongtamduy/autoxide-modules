//! Tách rồi gộp THẬT khi hai khách cùng giữ một bản chép của chuyên mục, tác giả (`relocation_check.rs`): hồ sơ đã xoá theo yêu cầu không
//! trở lại, chuyên mục của khách nhận không bị khách kia đổi, hai nhánh cùng gốc gộp vào một khách thứ ba đều còn chuyên mục, cây không sâu
//! quá trần, dòng nối và địa chỉ cũ sau khi tách. Chạy trên SQLite và PostgreSQL.

use autoxide_files::api::{Attachments, RecordKey};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::privacy::{Subject, SubjectData as _};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantId};
use autoxide_kernel::time::Duration;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{FakePlans, TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::authors::{Author, EntryAuthor};
use crate::authors_erased::ErasedAuthor;
use crate::org_tests::{call, id, made, publish};
use crate::redirects::Redirect;
use crate::relocation_tests::{World, draft, put, term};
use crate::support_tests::deliver;
use crate::terms_model::EntryTerm;

const NEWS: &str = "/public/terms/category/tin?locale=vi";

impl World {
    /// Bài `slug` ở nút `org`, gắn các chuyên mục `terms` và tác giả `authors`, đã đăng.
    pub(crate) async fn post(
        &self,
        who: &str,
        org: OrgId,
        slug: &str,
        terms: &[&str],
        authors: &[&str],
    ) -> String {
        let post = draft(&self.app, who, org.as_uuid(), "post", slug).await;
        let uri = format!("/entries/{post}");
        put(&self.app, who, &format!("{uri}/terms"), json!({"term_ids": terms})).await;
        put(&self.app, who, &format!("{uri}/authors"), json!({"author_ids": authors})).await;
        publish(&self.app, who, &post).await;
        post
    }

    pub(crate) async fn author(&self, who: &str, org: OrgId, slug: &str) -> String {
        let body =
            json!({"name": format!("Tác giả {slug}"), "slug": slug, "org_id": org.as_uuid()});
        id(&made(&self.app, "/authors", who, body).await)
    }

    /// Người trong hồ sơ `author` đòi xoá dữ liệu ở khách `slug`.
    pub(crate) async fn erase(&self, slug: &str, author: &str) {
        let person = Subject::Contact(author.parse().unwrap());
        let people = crate::people::People::offline();
        people.erase(&self.tenant(slug).await, &person).await.unwrap();
    }

    pub(crate) async fn image(&self, who: &str, name: &str) -> String {
        let bytes = crate::images_tests::picture(600, 400);
        let file = crate::seo_tests::upload(&self.app, who, name, "image/png", &bytes).await;
        crate::images_tests::set_public(&self.app, who, &file, true).await;
        file
    }

    pub(crate) async fn opens(&self, url: &Value) -> bool {
        let answer = self.app.get(url.as_str().unwrap()).send().await.unwrap();
        answer.status_code() == StatusCode::OK
    }

    pub(crate) async fn settle(&self) {
        deliver(&self.app).await;
        while self.app.run_jobs().await.unwrap() > 0 {}
        deliver(&self.app).await;
    }

    /// Dời nút trong cây tổ chức của `acme`, như module tổ chức của core.
    pub(crate) async fn move_unit(&self, unit: OrgId, under: OrgId) {
        let acme = self.tenant("acme").await;
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, acme.id(), unit, under, 8).await.unwrap();
        write.commit().await.unwrap();
    }

    /// Gộp khách `from` vào dưới nút `under` của `into`; `Err`: câu của kế hoạch không cho chạy.
    pub(crate) async fn merge(&self, from: &str, into: &str, under: OrgId) -> Result<(), String> {
        let merged = self.app.merge_tenant(from, into, under).await;
        merged.map(drop).map_err(|error| error.to_string())
    }

    /// Slug các bài trên trang chuyên mục `slug`.
    pub(crate) async fn listed(&self, who: &str, slug: &str) -> Vec<String> {
        let page = self.get(who, &format!("/public/terms/category/{slug}?locale=vi")).await;
        let rows = page["data"]["entries"].as_array().unwrap();
        let mut slugs: Vec<String> =
            rows.iter().map(|row| row["slug"].as_str().unwrap().to_owned()).collect();
        slugs.sort();
        slugs
    }
}

fn names(entry: &Value, what: &str) -> Vec<String> {
    let rows = entry["data"]["entry"][what].as_array().unwrap();
    rows.iter().map(|row| row["name"].as_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn ho_so_da_xoa_theo_yeu_cau_khong_tro_lai() {
    TestDatabase::run(async |test| {
        let world = World::with(test, true).await;
        let gone = world.author("boss", world.root, "khach-moi").await;
        let kept = world.author("boss", world.root, "bien-tap").await;
        world.post("boss", world.north, "bai", &[], &[&gone, &kept]).await;
        let north = world.split().await;
        // Khách mới đổi ảnh của bản chép: file này khách cũ chưa từng có.
        let face = world.image("north", "mat.png").await;
        let change = Some(json!({"photo_file_id": face}));
        let (status, body) =
            call(&world.app, "PATCH", &format!("/authors/{gone}"), "north", change).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        world.settle().await;
        let (_, shown) = world.resolve("north", "/bai-viet/bai").await;
        let face = shown["data"]["entry"]["authors"][0]["photo"]["url"].clone();
        assert!(world.opens(&face).await, "{shown}");

        world.erase("acme", &gone).await;
        let acme = world.tenant("acme").await;
        let erased = acme.db().read_latest().find::<ErasedAuthor>().all().await.unwrap();
        let erased: Vec<String> = erased.iter().map(|row| row.id.to_string()).collect();
        assert_eq!(erased, [gone.as_str()]);
        // Khách mới tự giữ hồ sơ của mình: yêu cầu gửi tới khách cũ không xoá ở đó.
        assert_eq!(names(&world.resolve("north", "/bai-viet/bai").await.1, "authors").len(), 2);

        world.merge("acme-north", "acme", world.root).await.unwrap();
        let (status, back) =
            call(&world.app, "GET", &format!("/authors/{gone}"), "boss", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{back}");
        let (_, shown) = world.resolve("boss", "/bai-viet/bai").await;
        assert_eq!(names(&shown, "authors"), ["Tác giả bien-tap"]);
        let read = acme.db().read_latest();
        assert_eq!(read.find::<EntryAuthor>().count().await.unwrap(), 1, "không dòng nối nào treo");
        world.settle().await;
        assert!(!world.opens(&face).await, "ảnh của hồ sơ không sang thì không mở được");
        drop(north);
    })
    .await
    .unwrap();
}

/// Sổ đi theo dữ liệu: khách tách ra SAU khi xoá cũng nhớ, và khách gộp vào mang sổ của nó theo. Yêu cầu gửi tới khách bị gộp không xoá hồ sơ mà
/// khách nhận đang dùng; xoá tay thì không vào sổ.
#[tokio::test]
async fn so_ho_so_da_xoa_di_theo_du_lieu() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let shared = world.author("boss", world.root, "dung-chung").await;
        let by_hand = world.author("boss", world.root, "xoa-tay").await;
        world.post("boss", world.north, "bac", &[], &[&shared, &by_hand]).await;
        world.post("boss", world.south, "nam", &[], &[&shared]).await;
        world.split_off(world.north, "north", "spare").await;
        let (status, _) =
            call(&world.app, "DELETE", &format!("/authors/{by_hand}"), "boss", None).await;
        assert!(status.is_success());
        let erased = async |slug: &str| {
            let tenant = world.tenant(slug).await;
            tenant.db().read_latest().find::<ErasedAuthor>().count().await.unwrap()
        };
        assert_eq!(erased("acme").await, 0, "xoá tay không phải yêu cầu của người trong hồ sơ");

        world.erase("acme-north", &shared).await;
        world.merge("acme-north", "acme", world.root).await.unwrap();
        assert_eq!(erased("acme").await, 1);
        let known = async |who: &str, author: &str| {
            call(&world.app, "GET", &format!("/authors/{author}"), who, None).await.0
        };
        assert_eq!(known("boss", &shared).await, StatusCode::OK, "khách nhận giữ hồ sơ của mình");
        assert_eq!(
            known("boss", &by_hand).await,
            StatusCode::OK,
            "xoá tay: trở lại cùng bài dùng nó"
        );
        assert_eq!(
            names(&world.resolve("boss", "/bai-viet/bac").await.1, "authors"),
            ["Tác giả xoa-tay"]
        );

        world.split_off(world.south, "south", "spare2").await;
        assert_eq!(erased("acme-south").await, 1);
        assert_eq!(known("south", &shared).await, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Chuyên mục hai khách cùng có là của khách nhận: tên, ngôn ngữ, SEO, ảnh, địa chỉ cũ mà khách kia thêm vào bản chép của nó đều không sang.
#[tokio::test]
async fn gop_khong_doi_chuyen_muc_cua_khach_nhan() {
    TestDatabase::run(async |test| {
        let world = World::with(test, true).await;
        let root = world.root.as_uuid();
        let news = term(&world.app, "boss", root, "category", "tin", None).await;
        for (org, slug) in [(world.north, "bac"), (world.south, "nam")] {
            world.post("boss", org, slug, &[&news], &[]).await;
        }
        world.split().await;
        let own = term(&world.app, "north", world.north.as_uuid(), "category", "rieng", Some(&news)).await;
        let change = json!({"translations": [
            {"locale": "vi", "name": "Tin của Bắc", "slug": "tin-bac"},
            {"locale": "en", "name": "North news", "slug": "north-news"},
        ]});
        let uri = format!("/terms/{news}");
        let (status, body) = call(&world.app, "PATCH", &uri, "north", Some(change)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let picture = world.image("north", "seo.png").await;
        let seo = json!({"meta_title": "Bắc", "noindex": true, "canonical_url": "https://bac.example.com/tin", "og_file_id": picture});
        put(&world.app, "north", &format!("/terms/{news}/seo/vi"), seo).await;
        world.settle().await;

        let read = async || {
            let admin = world.get("boss", &uri).await["data"].clone();
            let seo = world.get("boss", &format!("{uri}/seo")).await["data"].clone();
            (admin, seo, world.get("boss", NEWS).await["data"]["term"].clone())
        };
        let before = read().await;
        let held = async |slug: &str| {
            let attachments = world.app.api::<dyn Attachments>().unwrap();
            let record = RecordKey::new(crate::terms_seo::RECORD_KIND, &news).unwrap();
            let page = PageRequest::first(100, Order::Asc);
            attachments.list(&world.tenant(slug).await, &record, &page).await.unwrap().data.len()
        };
        assert_eq!(held("acme-north").await, 1);
        world.merge("acme-north", "acme", world.root).await.unwrap();
        // Bộ test chạy hết job sau lượt gộp: liên kết file đã sang theo ID của chuyên mục, rồi được gỡ.
        assert_eq!(read().await, before);
        assert_eq!(world.listed("boss", "tin").await, ["bac", "nam"]);
        // Chuyên mục chỉ khách kia có thì sang trọn, vẫn dưới chuyên mục chung.
        let own = world.get("boss", &format!("/terms/{own}")).await;
        assert_eq!(own["data"]["parent_id"], json!(news));
        assert_eq!(own["data"]["translations"][0]["slug"], "rieng");
        let acme = world.tenant("acme").await;
        assert_eq!(acme.db().read_latest().find::<Redirect>().count().await.unwrap(), 0);
        world.settle().await;
        assert_eq!(held("acme").await, 0, "ảnh SEO không sang thì không gắn vào chuyên mục của khách nhận");
    })
    .await
    .unwrap();
}

/// Hai nhánh cùng dùng chuyên mục (và cha của nó), tác giả ở nút gốc, tách ra rồi cùng gộp vào một khách thứ ba: nhánh sang sau dùng bản nhánh
/// trước đem tới, nên bản đó phải ở nút chung của cả hai.
#[tokio::test]
async fn hai_nhanh_gop_vao_khach_khac_deu_con_chuyen_muc_va_tac_gia() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let root = world.root.as_uuid();
        let top = term(&world.app, "boss", root, "category", "tren", None).await;
        let news = term(&world.app, "boss", root, "category", "tin", Some(&top)).await;
        let author = world.author("boss", world.root, "chung").await;
        for (org, slug) in [(world.north, "bac"), (world.south, "nam")] {
            world.post("boss", org, slug, &[&news], &[&author]).await;
        }
        // Đổi địa chỉ: người đọc ở cả hai nhánh có thể còn giữ địa chỉ cũ.
        let change = json!({"translations": [{"locale": "vi", "name": "Tin", "slug": "tin-moi"}]});
        let (status, _) =
            call(&world.app, "PATCH", &format!("/terms/{news}"), "boss", Some(change)).await;
        assert_eq!(status, StatusCode::OK);
        world.split_off(world.north, "north", "spare").await;
        world.split_off(world.south, "south", "spare2").await;
        // Chỉ Bắc có: ở lại nút của Bắc.
        let own = term(&world.app, "north", world.north.as_uuid(), "category", "rieng", None).await;
        let other = OrgId::from_uuid(world.tenant("other").await.id().as_uuid());
        for from in ["acme-north", "acme-south"] {
            world.merge(from, "other", other).await.unwrap();
        }
        let (north, south) = (world.north.as_uuid(), world.south.as_uuid());
        world.sites("other", json!({"bac": {"org_id": north}, "nam": {"org_id": south}})).await;
        for site in ["bac", "nam"] {
            let uri = format!("/public/terms/category/tin-moi?locale=vi&site={site}");
            let page = world.get("other", &uri).await;
            assert_eq!(page["data"]["entries"][0]["slug"], site, "{page}");
            assert_eq!(page["data"]["entries"].as_array().unwrap().len(), 1);
            let (_, post) = world.resolve("other", &format!("/bai-viet/{site}&site={site}")).await;
            assert_eq!(names(&post, "categories"), ["Tin"], "{site}");
            assert_eq!(names(&post, "authors"), ["Tác giả chung"], "{site}");
            let old = format!("/chuyen-muc/tin&site={site}");
            let (_, old) = world.resolve("other", &old).await;
            assert_eq!(old["data"]["redirect"]["location"], "/chuyen-muc/tin-moi", "{old}");
        }
        for (uri, org) in [("terms", &top), ("terms", &news), ("authors", &author)] {
            let row = world.get("other", &format!("/{uri}/{org}")).await;
            assert_eq!(row["data"]["org_id"], json!(other), "{row}");
        }
        assert_eq!(
            world.get("other", &format!("/terms/{own}")).await["data"]["org_id"],
            json!(north)
        );
    })
    .await
    .unwrap();
}

/// Ghép hai cây mà có chuyên mục sâu quá trần thì không gộp, không chép gì; dời lên rồi gộp được, trang của chuyên mục trên cùng thấy đủ bài.
#[tokio::test]
async fn gop_lam_cay_qua_sau_thi_tu_choi() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (root, north) = (world.root.as_uuid(), world.north.as_uuid());
        let news = term(&world.app, "boss", root, "category", "tin", None).await;
        world.post("boss", world.north, "bac", &[&news], &[]).await;
        let mut above = term(&world.app, "boss", root, "category", "c1", None).await;
        let first = above.clone();
        for slug in ["c2", "c3"] {
            above = term(&world.app, "boss", root, "category", slug, Some(&above)).await;
        }
        world.split().await;
        let second = term(&world.app, "north", north, "category", "n2", Some(&news)).await;
        let third = term(&world.app, "north", north, "category", "n3", Some(&second)).await;
        world.post("north", world.north, "sau", &[&third], &[]).await;
        let place = async |under: &str| {
            let body = Some(json!({"parent_id": under}));
            let uri = format!("/terms/{news}/move");
            let (status, body) = call(&world.app, "POST", &uri, "boss", body).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        };
        // c1 → c2 → c3 → tin → n2 → n3: sáu cấp.
        place(&above).await;
        let refused = world.merge("acme-north", "acme", world.root).await.unwrap_err();
        assert!(refused.contains("content.merge_terms_too_deep"), "{refused}");
        assert!(refused.contains(&third), "nêu chuyên mục phải dời: {refused}");
        assert_eq!(world.listed("north", "n3").await, ["sau"], "chưa đổi gì");
        // c1 → tin → n2 → n3.
        place(&first).await;
        world.merge("acme-north", "acme", world.root).await.unwrap();
        for slug in ["tin", "c1"] {
            assert_eq!(world.listed("boss", slug).await, ["bac", "sau"], "{slug}");
        }
    })
    .await
    .unwrap();
}

/// Nút dời chỗ rồi tách: thứ của nhánh cũ mà bài còn gắn không sang, nên không để lại dòng nối treo hay chuyên mục có cha không tồn tại.
#[tokio::test]
async fn doi_nut_roi_tach_khong_de_lai_dong_treo() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (north, shop) = (world.north.as_uuid(), world.shop.as_uuid());
        let top = term(&world.app, "boss", north, "category", "tren", None).await;
        let own = term(&world.app, "boss", shop, "category", "duoi", Some(&top)).await;
        let author = world.author("boss", world.north, "bac").await;
        let post = world.post("boss", world.shop, "bai", &[&top, &own], &[&author]).await;
        world.move_unit(world.shop, world.south).await;
        let south = world.split_off(world.south, "south", "spare").await;
        world.settle().await;
        let read = south.db().read_latest();
        let links = read.find::<EntryTerm>().all().await.unwrap();
        let links: Vec<String> = links.iter().map(|link| link.term_id.to_string()).collect();
        assert_eq!(links, [own.as_str()]);
        assert_eq!(read.find::<EntryAuthor>().count().await.unwrap(), 0);
        assert_eq!(read.find::<Author>().count().await.unwrap(), 0);
        let kept = world.get("south", &format!("/terms/{own}")).await;
        assert_eq!(kept["data"]["parent_id"], Value::Null, "{kept}");
        // Sửa tiếp được như mọi chuyên mục cấp một.
        put(&world.app, "south", &format!("/entries/{post}/terms"), json!({"term_ids": [own]}))
            .await;
        assert_eq!(world.listed("south", "duoi").await, ["bai"]);
        // Khách cũ giữ nguyên thứ của nhánh Bắc.
        world.get("boss", &format!("/terms/{top}")).await;
    })
    .await
    .unwrap();
}

/// Khách mới mà gói chưa có module này lúc tách: event báo tách xong bị bỏ, thêm module vào gói rồi thì job làm bù dọn.
#[tokio::test]
async fn module_tat_luc_tach_thi_don_khi_bat_lai() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let world = World::build(TestApp::builder(test).plans(&plans)).await;
        let own = term(&world.app, "boss", world.north.as_uuid(), "category", "bac", None).await;
        world.post("boss", world.shop, "bai", &[&own], &[]).await;
        world.move_unit(world.shop, world.south).await;
        let id = TenantId::from_uuid(world.south.as_uuid());
        plans.set_modules(id, &[]);
        let south = world.split_off(world.south, "south", "spare").await;
        let links = async || south.db().read_latest().find::<EntryTerm>().count().await.unwrap();
        assert_eq!(links().await, 1, "module tắt nên chưa ai dọn");
        plans.set_modules(id, &["content"]);
        for _ in 0..3 {
            world.app.clock().advance(Duration::from_hours(1));
            world.settle().await;
        }
        assert_eq!(links().await, 0);
    })
    .await
    .unwrap();
}

/// Địa chỉ cũ của chuyên mục ở nút trên đi theo bản chép: sau khi tách, người đọc của nhánh vẫn được đưa tới địa chỉ mới; gộp về không vướng dòng của
/// khách cũ.
#[tokio::test]
async fn dia_chi_cu_cua_chuyen_muc_chung_di_theo_khi_tach() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let root = world.root.as_uuid();
        let news = term(&world.app, "boss", root, "category", "tin-cu", None).await;
        let unused = term(&world.app, "boss", root, "category", "khac-cu", None).await;
        world.post("boss", world.north, "bac", &[&news], &[]).await;
        world.post("boss", world.south, "nam", &[&news, &unused], &[]).await;
        for (id, slug) in [(&news, "tin"), (&unused, "khac")] {
            let change = json!({"translations": [{"locale": "vi", "name": slug, "slug": slug}]});
            call(&world.app, "PATCH", &format!("/terms/{id}"), "boss", Some(change)).await;
        }
        let old = async |who: &str, slug: &str| {
            let (status, body) = world.resolve(who, &format!("/chuyen-muc/{slug}-cu")).await;
            (status, body["data"]["redirect"]["location"].clone())
        };
        let moved = (StatusCode::OK, json!("/chuyen-muc/tin"));
        assert_eq!(old("boss", "tin").await, moved);
        let north = world.split().await;
        assert_eq!(old("north", "tin").await, moved);
        assert_eq!(old("north", "khac").await.0, StatusCode::NOT_FOUND, "chuyên mục không sang");
        assert_eq!(old("boss", "tin").await, moved);
        assert_eq!(north.db().read_latest().find::<Redirect>().count().await.unwrap(), 1);
        world.merge("acme-north", "acme", world.root).await.unwrap();
        assert_eq!(old("boss", "tin").await, moved);
        let acme = world.tenant("acme").await;
        assert_eq!(acme.db().read_latest().find::<Redirect>().count().await.unwrap(), 2);
    })
    .await
    .unwrap();
}
