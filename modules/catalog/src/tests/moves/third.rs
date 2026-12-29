//! Hai nhánh của một khách tách ra rồi cùng gộp vào khách THỨ BA: quy tắc, nhóm hàng, danh mục, thương hiệu ở nút trên được chép sang cả hai, cùng ID,
//! nên lúc gộp nhánh sang sau thì core coi bản của nó là dòng đã có (`relocation/merging.rs`).

use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::time::Duration;

use self::kit::{merge_into, warnings};
use super::*;
use crate::tests::{ok, on_sale, send, simple};

/// Chỗ test dùng phần thử nghiệm của core: bản chạy thử của lượt gộp.
#[cfg(test)]
mod kit {
    use autoxide_kernel::i18n::Language;
    use autoxide_kernel::unstable::tenancy::{RelocationInput, RelocationKind, TenantRelocations};
    use autoxide_testkit::TestApp;
    use uuid::Uuid;

    pub(super) fn merge_into(tenant: &str, into: &str, under: Uuid) -> RelocationInput {
        RelocationInput::new(RelocationKind::Merge, tenant, "A test asks for a plan.")
            .into(Some(into.to_owned()))
            .under_org(Some(under))
    }

    /// (bảng, mã) của mọi cảnh báo do module này góp.
    pub(super) async fn warnings(
        app: &TestApp,
        input: &RelocationInput,
        language: Language,
    ) -> Vec<(String, String)> {
        let service = app.api::<TenantRelocations>().unwrap();
        let plan = service.plan(input, language).await.unwrap();
        let own = plan.warnings.iter().filter(|one| one.code.starts_with("catalog."));
        own.map(|one| (one.table.clone(), one.code.clone())).collect()
    }
}

struct Three {
    app: TestApp,
    root: OrgId,
    north: OrgId,
    south: OrgId,
    other: OrgId,
}

/// `acme`: gốc → Bắc, Nam. `other`: khách khác, chỉ nút gốc.
async fn three(test: &TestDatabase) -> Three {
    let app = TestApp::builder(test)
        .tenant("acme")
        .tenant_dedicated("other")
        .placement("spare")
        .placement("spare2")
        .principal_in("acme", "ada", boss())
        .principal_in("other", "other", boss())
        .publish_users()
        .module(autoxide_files::module())
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
    let mut roots = Vec::new();
    for slug in ["acme", "other"] {
        let tenant = app.tenant(slug).await.unwrap();
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        if slug == "acme" {
            OrgTree::insert(&write, tenant.id(), north, root, 8).await.unwrap();
            OrgTree::insert(&write, tenant.id(), south, root, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        roots.push(root);
    }
    Three { app, root: roots[0], north, south, other: roots[1] }
}

impl Three {
    async fn split(&self) {
        for (unit, slug, who, place) in
            [(self.north, "acme-bac", "bac", "spare"), (self.south, "acme-nam", "nam", "spare2")]
        {
            let moved = self.app.split_tenant("acme", unit, slug, place).await.unwrap();
            self.app.users().set(who, boss().in_tenant(moved.id()));
        }
        settle(&self.app).await;
    }

    async fn merge(&self, slug: &str, into: &str, under: OrgId) {
        self.app.merge_tenant(slug, into, under).await.unwrap();
        settle(&self.app).await;
    }

    async fn open(&self, who: &str, product: &str) -> (u16, String) {
        let uri = format!("/products/{product}/put-on-sale");
        let (status, answer) = send(&self.app, who, "POST", &uri, "*", None).await;
        (status.as_u16(), answer["code"].as_str().unwrap_or_default().to_owned())
    }

    /// (loại, nút) của mọi quy tắc cửa hàng tự đặt.
    async fn rules(&self, who: &str) -> Vec<(String, Uuid)> {
        let rules = ok_as(&self.app, who, "GET", "/rules", None).await;
        let mut rules: Vec<(String, Uuid)> = rules
            .as_array()
            .unwrap()
            .iter()
            .map(|one| {
                let kind = one["rule"]["kind"].as_str().unwrap_or_default().to_owned();
                (kind, one["org_id"].as_str().unwrap().parse().unwrap())
            })
            .collect();
        rules.sort();
        rules
    }
}

/// Hàng bị cấm ở nút trên không mở bán được ở nhánh nào, và giới hạn tuổi còn ở trang của cả hai nhánh.
#[tokio::test]
async fn nhanh_sang_sau_giu_quy_tac_cua_nut_tren() {
    TestDatabase::run(async |test| {
        let world = three(test).await;
        let app = &world.app;
        let adults = category_at(app, "ada", "Người lớn", world.root.as_uuid(), None).await;
        let banned = category_at(app, "ada", "Cấm", world.root.as_uuid(), None).await;
        let rule = json!({"kind": "min_age", "years": 18, "reason": "x", "category_id": adults});
        ok(app, "POST", "/rules", Some(rule)).await;
        let rule = json!({"kind": "ban", "reason": "cam", "category_id": banned});
        ok(app, "POST", "/rules", Some(rule)).await;
        let mut drafts = Vec::new();
        for (name, unit) in [("Bac", world.north), ("Nam", world.south)] {
            let mut body = at(simple(&format!("Rượu {name}"), &format!("R{name}")), unit);
            body["category_ids"] = json!([adults]);
            on_sale(app, "ada", body).await;
            let mut body = at(simple(&format!("Cấm {name}"), &format!("C{name}")), unit);
            body["category_ids"] = json!([banned]);
            drafts.push(id(&ok(app, "POST", "/products", Some(body)).await));
        }
        settle(app).await;
        world.split().await;
        let rules = |unit: OrgId| {
            let unit = unit.as_uuid();
            [("ban".to_owned(), unit), ("min_age".to_owned(), unit)]
        };
        assert_eq!(world.rules("nam").await, rules(world.south));
        world.merge("acme-bac", "other", world.other).await;
        world.merge("acme-nam", "other", world.other).await;
        let mut both = [rules(world.north), rules(world.south)].concat();
        both.sort();
        assert_eq!(world.rules("other").await, both, "mỗi nhánh giữ quy tắc của nó");
        let no = (409, "catalog.not_ready".to_owned());
        for draft in &drafts {
            assert_eq!(world.open("other", draft).await, no);
        }
        for uri in ["/products/ruou-bac?locale=vi", "/products/ruou-nam?locale=vi"] {
            let (status, body) = page(app, "other", uri).await;
            assert_eq!((status, &body["data"]["conditions"]["min_age"]), (200, &json!(18)));
        }
        // Bỏ quy tắc của Bắc không nới cho Nam.
        let list = ok_as(app, "other", "GET", "/rules", None).await;
        for one in list.as_array().unwrap() {
            if one["org_id"] == json!(world.north.as_uuid()) {
                ok_as(app, "other", "DELETE", &format!("/rules/{}", id(one)), None).await;
            }
        }
        assert_eq!(world.open("other", &drafts[1]).await, no);
        assert_eq!(world.open("other", &drafts[0]).await.0, 200);
    })
    .await
    .unwrap();
}

/// Cũng vậy với NHÓM HÀNG mà nút trên xếp cho danh mục: gói luật cấm nhóm nào thì hàng của nhánh sang sau vẫn thuộc nhóm đó.
#[tokio::test]
async fn nhanh_sang_sau_giu_nhom_hang() {
    TestDatabase::run(async |test| {
        let world = three(test).await;
        let app = &world.app;
        let shelf = category_at(app, "ada", "Kệ", world.root.as_uuid(), None).await;
        let groups = json!({"groups": ["label-other", "medicine-otc"]});
        ok(app, "PUT", &format!("/categories/{shelf}/rule-groups"), Some(groups)).await;
        for (name, unit) in [("Bac", world.north), ("Nam", world.south)] {
            let mut body = at(simple(name, &format!("S{name}")), unit);
            body["category_ids"] = json!([shelf]);
            ok(app, "POST", "/products", Some(body)).await;
        }
        settle(app).await;
        world.split().await;
        world.merge("acme-bac", "other", world.other).await;
        world.merge("acme-nam", "other", world.other).await;
        use crate::rules::entity::CategoryGroup;
        use autoxide_kernel::db::Queries as _;
        let read = app.tenant("other").await.unwrap();
        let rows = read.db().read_latest().find::<CategoryGroup>().all().await.unwrap();
        let mut rows: Vec<_> = rows.into_iter().map(|one| (one.org_id, one.group_code)).collect();
        rows.sort();
        let mut both: Vec<_> = [world.north, world.south]
            .iter()
            .flat_map(|unit| {
                ["label-other", "medicine-otc"].map(|code| (unit.as_uuid(), code.to_owned()))
            })
            .collect();
        both.sort();
        assert_eq!(rows, both);
    })
    .await
    .unwrap();
}

/// Gộp về đúng khách cũ thì không chèn gì thêm và không cảnh báo: dòng khách cũ đang giữ ở nút trên của nhánh, nên vẫn ràng buộc nó.
#[tokio::test]
async fn gop_ve_khach_cu_khong_nhan_doi() {
    TestDatabase::run(async |test| {
        let world = three(test).await;
        let app = &world.app;
        let shared = category_at(app, "ada", "Kệ", world.root.as_uuid(), None).await;
        ok(app, "POST", "/rules", Some(json!({"kind": "min_age", "years": 18, "reason": "x"})))
            .await;
        for (name, unit) in [("Bac", world.north), ("Nam", world.south)] {
            let mut body = at(simple(name, &format!("S{name}")), unit);
            body["category_ids"] = json!([shared]);
            on_sale(app, "ada", body).await;
        }
        settle(app).await;
        let before = world.rules("ada").await;
        world.split().await;
        for slug in ["acme-bac", "acme-nam"] {
            let input = merge_into(slug, "acme", world.root.as_uuid());
            assert_eq!(warnings(app, &input, Language::En).await, []);
            world.merge(slug, "acme", world.root).await;
        }
        assert_eq!(world.rules("ada").await, before);
    })
    .await
    .unwrap();
}

/// Danh mục, thương hiệu, thuộc tính thì module không tự chèn lại được: bản chạy thử phải báo trước khi gộp nhánh thứ hai.
#[tokio::test]
async fn ban_chay_thu_bao_danh_muc_o_nhanh_kia() {
    TestDatabase::run(async |test| {
        let world = three(test).await;
        let app = &world.app;
        let shared = category_at(app, "ada", "Kệ", world.root.as_uuid(), None).await;
        let brand = json!({"name": "Hãng Chung", "org_id": world.root.as_uuid()});
        let brand = id(&ok(app, "POST", "/brands", Some(brand)).await);
        for (name, unit) in [("Bac", world.north), ("Nam", world.south)] {
            let mut body = at(simple(name, &format!("S{name}")), unit);
            body["category_ids"] = json!([shared]);
            body["brand_id"] = json!(brand);
            on_sale(app, "ada", body).await;
        }
        settle(app).await;
        world.split().await;
        let asked = async |slug: &str| {
            let input = merge_into(slug, "other", world.other.as_uuid());
            warnings(app, &input, Language::En).await
        };
        assert_eq!(asked("acme-bac").await, [], "nhánh sang trước không vướng gì");
        world.merge("acme-bac", "other", world.other).await;
        app.clock().advance(Duration::from_mins(1));
        let found = asked("acme-nam").await;
        let tables: Vec<&str> = found.iter().map(|(table, _)| table.as_str()).collect();
        assert!(tables.iter().any(|one| one.contains("catalog_category")), "{found:?}");
        assert!(tables.iter().any(|one| one.contains("catalog_brand")), "{found:?}");
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().all(|(_, code)| code == "catalog.merge_shared_rows_elsewhere"));
    })
    .await
    .unwrap();
}
