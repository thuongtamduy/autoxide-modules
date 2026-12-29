//! Lệnh ẩn vì lý do pháp lý trên danh mục dùng chung, đặt ở mọi độ sâu của cây: tách rồi gộp ở mọi độ sâu thì website nào đang ẩn vẫn ẩn, kể cả lúc event
//! chưa tới, và website nào đang hiện vẫn hiện.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantId};
use autoxide_kernel::time::Duration;
use autoxide_testkit::FakePlans;

use super::*;
use crate::entity::Category;
use crate::restrictions::Hidden;
use crate::restrictions::entity::Restriction;
use crate::restrictions::tests::{complaint, restrict};
use crate::tests::{ok, on_sale, simple};

/// (nút của website, danh mục) → đang ẩn. Chỉ những gì khách này có.
type Seen = BTreeMap<(&'static str, String), bool>;

struct World {
    units: [(&'static str, OrgId); 5],
    /// "nút của danh mục@nút của lệnh" → ID danh mục.
    categories: BTreeMap<String, Uuid>,
}

impl World {
    fn unit(&self, name: &str) -> OrgId {
        self.units.iter().find(|one| one.0 == name).unwrap().1
    }

    async fn seen(&self, tenant: &TenantContext) -> Seen {
        let read = tenant.db().read_latest();
        let here = read.find::<Category>().select((Category::ID,)).all().await.unwrap();
        let here: BTreeSet<Uuid> = here.into_iter().map(|(id,)| id).collect();
        let mut seen = Seen::new();
        for (name, unit) in self.units {
            if !OrgTree::contains(&read, tenant.id(), unit).await.unwrap() {
                continue;
            }
            let units = crate::scope::chain(&read, tenant, unit.as_uuid()).await.unwrap();
            let hidden = Hidden::at(&read, tenant.id(), Some(&units)).await.unwrap();
            let own = self.categories.iter().filter(|(_, id)| here.contains(id));
            seen.extend(own.map(|(label, id)| ((name, label.clone()), hidden.category(*id))));
        }
        seen
    }
}

/// Chỗ `after` khác `before`, chỉ so thứ cả hai cùng có.
fn changed(step: &str, before: &Seen, after: &Seen) -> Vec<String> {
    let differ = after.iter().filter(|(key, now)| before.get(*key).is_some_and(|old| old != *now));
    differ
        .map(|((unit, label), now)| format!("{step}: website {unit}, {label}: ẩn = {now}"))
        .collect()
}

async fn planned(test: &TestDatabase, plans: &FakePlans) -> (TestApp, Tree) {
    let app = TestApp::builder(test)
        .plans(plans)
        .tenant("acme")
        .placement("spare")
        .principal_in("acme", "ada", boss())
        .publish_users()
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", CACHE_SECONDS)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::planned(root_of(acme.id())).plant(&app, Some("acme")).await;
    (app, tree)
}

/// Tách A1, A rồi P (nút trên của A), mỗi lần gộp về chỗ cũ. `without`: gói của khách mới chưa có `catalog` lúc tách, thêm vào sau.
async fn there_and_back(without: bool) {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let (app, tree) = planned(test, &plans).await;
        let acme = app.tenant("acme").await.unwrap();
        let above = nest(&app, &tree).await;
        let units =
            [("gốc", tree.root), ("P", above), ("A", tree.a), ("A1", tree.a1), ("B", tree.b)];
        let mut world = World { units, categories: BTreeMap::new() };
        let places = [
            ("gốc", &["", "gốc", "P", "A", "A1", "B"][..]),
            ("P", &["P", "A", "A1"]),
            ("A", &["A", "A1"]),
        ];
        for (home, orders) in places {
            for order in orders {
                let name = format!("{home}@{order}");
                let made = category_at(&app, "ada", &name, world.unit(home).as_uuid(), None).await;
                if !order.is_empty() {
                    let body = at(complaint(), world.unit(order));
                    restrict(&app, &format!("/categories/{made}"), body).await;
                }
                world.categories.insert(name, made.parse().unwrap());
            }
        }
        // Danh mục của nút trên chỉ được chép sang khi nhánh có hàng trong đó.
        for (unit, homes) in [
            ("A1", &["gốc", "P", "A"][..]),
            ("A", &["gốc", "P", "A"]),
            ("P", &["gốc", "P"]),
            ("B", &["gốc"]),
        ] {
            for home in homes {
                let own = world
                    .categories
                    .iter()
                    .filter(|(label, _)| label.starts_with(&format!("{home}@")));
                let mut body = at(
                    simple(&format!("{unit} {home}"), &uuid::Uuid::now_v7().simple().to_string()),
                    world.unit(unit),
                );
                body["category_ids"] = json!(own.map(|(_, id)| id).collect::<Vec<_>>());
                on_sale(&app, "ada", body).await;
            }
        }
        settle(&app).await;
        let start = world.seen(&acme).await;
        assert!(
            start[&("A1", "gốc@P".to_owned())] && !start[&("P", "gốc@A".to_owned())],
            "{start:?}"
        );

        let mut wrong = Vec::new();
        for (slug, unit, under) in
            [("t-a1", tree.a1, tree.a), ("t-a", tree.a, above), ("t-p", above, tree.root)]
        {
            if without {
                plans.set_modules(TenantId::from_uuid(unit.as_uuid()), &["content"]);
            }
            let new = app.split_tenant("acme", unit, slug, "spare").await.unwrap();
            wrong.extend(changed(&format!("{slug} vừa tách"), &start, &world.seen(&new).await));
            settle(&app).await;
            if without {
                wrong.extend(changed(
                    &format!("{slug} chưa có module"),
                    &start,
                    &world.seen(&new).await,
                ));
                plans.set_modules(new.id(), &["content", "catalog"]);
                for _ in 0..3 {
                    app.clock().advance(Duration::from_hours(1));
                    settle(&app).await;
                }
            }
            wrong.extend(changed(&format!("{slug} đã tách"), &start, &world.seen(&new).await));
            wrong.extend(changed(
                &format!("khách cũ, {slug} đã đi"),
                &start,
                &world.seen(&acme).await,
            ));
            app.merge_tenant(slug, "acme", under).await.unwrap();
            // Lúc event chưa tới chỉ được ẩn thừa, không được hiện lại.
            let early = world.seen(&acme).await;
            let shown = changed(&format!("{slug} vừa gộp"), &start, &early).into_iter();
            wrong.extend(shown.filter(|one| one.ends_with("ẩn = false")));
            settle(&app).await;
            wrong.extend(changed(&format!("{slug} đã gộp"), &start, &world.seen(&acme).await));
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        // Đi về ba lượt: mỗi nơi áp dụng của một lệnh vẫn chỉ có một dòng sổ.
        let rows = acme.db().read_latest().find::<Restriction>().all().await.unwrap();
        let places: BTreeSet<_> =
            rows.iter().map(|row| (row.origin_id, row.org_id, row.whole)).collect();
        assert_eq!(places.len(), rows.len());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lenh_an_o_moi_do_sau_qua_tach_gop() {
    there_and_back(false).await;
}

#[tokio::test]
async fn lenh_an_o_moi_do_sau_khi_goi_thieu_module() {
    there_and_back(true).await;
}

/// Nhánh gộp về dưới một nút KHÁC, không còn nằm dưới nút giữa đang giữ lệnh: danh mục vẫn ẩn ở website của nhánh, dù gói của khách mới có module hay không.
#[tokio::test]
async fn gop_ve_duoi_nut_khac_van_an() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let (app, tree) = planned(test, &plans).await;
        let above = nest(&app, &tree).await;
        tree.websites(&app, "ada").await;
        for (name, site, unit, without) in
            [("Có", "a1", tree.a1, false), ("Thiếu", "a", tree.a, true)]
        {
            let shelf = category_at(&app, "ada", name, tree.root.as_uuid(), None).await;
            let mut body = at(simple(name, site), unit);
            body["category_ids"] = json!([shelf]);
            on_sale(&app, "ada", body).await;
            restrict(&app, &format!("/categories/{shelf}"), at(complaint(), above)).await;
            settle(&app).await;
            let slug = crate::text::slug_from(name).unwrap();
            let shown = async |step: &str| {
                let uri = format!("/categories/{slug}?locale=vi&site={site}");
                assert_eq!(page(&app, "acme", &uri).await.0, 451, "{name}, {step}");
            };
            shown("đầu").await;
            if without {
                plans.set_modules(TenantId::from_uuid(unit.as_uuid()), &["content"]);
            }
            app.split_tenant("acme", unit, &format!("t-{site}"), "spare").await.unwrap();
            settle(&app).await;
            app.merge_tenant(&format!("t-{site}"), "acme", tree.b).await.unwrap();
            shown("vừa gộp").await;
            settle(&app).await;
            shown("đã gộp").await;
        }
    })
    .await
    .unwrap();
}

/// Lệnh đặt ở nút giữa, nhìn từ trang công khai và từ người của khách mới: ẩn ngay từ yêu cầu đầu tiên, họ đọc và gỡ được nó, khách cũ không đổi.
#[tokio::test]
async fn lenh_o_nut_giua_di_theo_nhanh() {
    TestDatabase::run(async |test| {
        let (app, tree) = acme(test).await;
        let above = nest(&app, &tree).await;
        tree.websites(&app, "ada").await;
        let shelf = category_at(&app, "ada", "Kệ", tree.root.as_uuid(), None).await;
        let mut body = at(simple("Hàng", "HA"), tree.a);
        body["category_ids"] = json!([shelf]);
        on_sale(&app, "ada", body).await;
        let uri = format!("/categories/{shelf}");
        // Một lệnh đã gỡ và một lệnh còn hiệu lực.
        restrict(&app, &uri, at(complaint(), above)).await;
        let rows = ok(&app, "GET", "/restrictions", None).await;
        let lift = |row: &Value| format!("/restrictions/{}/lift", id(row));
        ok(&app, "POST", &lift(&rows[0]), Some(json!({"lift_reason": "x"}))).await;
        restrict(&app, &uri, at(complaint(), above)).await;
        settle(&app).await;
        assert_eq!(page(&app, "acme", "/categories/ke?locale=vi&site=a").await.0, 451);
        assert_eq!(page(&app, "acme", "/categories/ke?locale=vi&site=b").await.0, 200);

        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        for step in ["event chưa tới", "event đã tới"] {
            assert_eq!(page(&app, "acme-a", "/categories/ke?locale=vi").await.0, 451, "{step}");
            assert_eq!(
                page(&app, "acme", "/categories/ke?locale=vi&site=b").await.0,
                200,
                "{step}"
            );
            settle(&app).await;
        }
        let ledger = ok_as(&app, "north", "GET", "/restrictions", None).await;
        let ledger = ledger.as_array().unwrap();
        assert_eq!(ledger.len(), 2, "{ledger:?}");
        assert!(
            ledger
                .iter()
                .all(|row| row["org_id"] == json!(tree.a.as_uuid()) && row["everywhere"] == true),
            "{ledger:?}"
        );
        let active = ledger.iter().find(|row| row["lifted_at"].is_null()).unwrap();
        ok_as(&app, "north", "POST", &lift(active), Some(json!({"lift_reason": "x"}))).await;
        assert_eq!(page(&app, "acme-a", "/categories/ke?locale=vi").await.0, 200);
        assert_eq!(
            ok(&app, "GET", "/restrictions?active=true", None).await.as_array().unwrap().len(),
            1
        );
    })
    .await
    .unwrap();
}
