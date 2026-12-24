//! `content::api::Content` chỉ trả thứ website hiện được: chuyên mục con phải có bài đang đăng trong cây con của nó, và bài /
//! chuyên mục ở ngôn ngữ khách đã tắt không ra. Chạy trên SQLite và PostgreSQL.

use std::sync::Arc;

use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::api::Content;
use crate::org_tests::{app, call, id, made, publish};

async fn category(app: &TestApp, parent: Option<&str>, org: Option<OrgId>, slug: &str) -> String {
    let mut body = json!({"kind": "category", "parent_id": parent, "translations": [
        {"locale": "vi", "name": slug, "slug": slug}, {"locale": "en", "name": slug, "slug": slug}]});
    if let Some(org) = org {
        body["org_id"] = json!(org.as_uuid());
    }
    id(&made(app, "/terms", "boss", body).await)
}

/// Mục nháp mang các term `terms`.
async fn draft(
    app: &TestApp,
    org: Option<OrgId>,
    kind: &str,
    locale: &str,
    slug: &str,
    terms: &[&str],
) -> String {
    let mut body = json!({"kind": kind, "locale": locale, "title": slug, "slug": slug});
    if let Some(org) = org {
        body["org_id"] = json!(org.as_uuid());
    }
    let entry = id(&made(app, "/entries", "boss", body).await);
    let body = json!({"term_ids": terms});
    let (status, answer) =
        call(app, "PUT", &format!("/entries/{entry}/terms"), "boss", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    entry
}

/// Bài viết tiếng Việt đang đăng mang chuyên mục `term`.
async fn live_post(app: &TestApp, org: Option<OrgId>, slug: &str, term: &str) -> String {
    let entry = draft(app, org, "post", "vi", slug, &[term]).await;
    publish(app, "boss", &entry).await;
    entry
}

fn uuid(id: &str) -> Uuid {
    Uuid::parse_str(id).unwrap()
}

async fn children(
    content: &Arc<dyn Content>,
    tenant: &TenantContext,
    parent: &str,
    locale: &str,
    limit: u32,
    units: Option<&[Uuid]>,
) -> Vec<String> {
    let found = content
        .children_of_categories_in(tenant, &[uuid(parent)], locale, limit, units)
        .await
        .unwrap();
    found.into_iter().map(|term| term.slug).collect()
}

/// Bài ở bất kỳ cấp nào dưới chuyên mục con cũng tính; bản nháp, bài ngôn ngữ khác, trang, bài đã gỡ thì không.
#[tokio::test]
async fn chuyen_muc_con_can_bai_dang_dang_trong_cay_con() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (tenant, content) = (app.default_tenant(), app.api::<dyn Content>().unwrap());
        let root = category(&app, None, None, "goc").await;
        category(&app, Some(&root), None, "trong").await;
        let drafts = category(&app, Some(&root), None, "chi-nhap").await;
        draft(&app, None, "post", "vi", "nhap", &[&drafts]).await;
        let english = category(&app, Some(&root), None, "chi-tieng-anh").await;
        let entry = draft(&app, None, "post", "en", "english", &[&english]).await;
        publish(&app, "boss", &entry).await;
        let pages = category(&app, Some(&root), None, "chi-trang").await;
        let entry = draft(&app, None, "page", "vi", "trang", &[&pages]).await;
        publish(&app, "boss", &entry).await;
        let direct = category(&app, Some(&root), None, "co-bai").await;
        let post = live_post(&app, None, "bai-1", &direct).await;
        // Cây sâu nhất cho phép (5 cấp): bài chỉ ở cấp cuối.
        let second = category(&app, Some(&root), None, "chi-cap-duoi").await;
        let third = category(&app, Some(&second), None, "cap-3").await;
        let fourth = category(&app, Some(&third), None, "cap-4").await;
        let fifth = category(&app, Some(&fourth), None, "cap-5").await;
        live_post(&app, None, "bai-sau", &fifth).await;

        assert_eq!(
            children(&content, &tenant, &root, "vi", 50, None).await,
            ["co-bai", "chi-cap-duoi"]
        );
        assert_eq!(children(&content, &tenant, &second, "vi", 50, None).await, ["cap-3"]);
        assert_eq!(children(&content, &tenant, &root, "en", 50, None).await, ["chi-tieng-anh"]);

        // Gỡ bài cuối cùng: chuyên mục biến mất.
        let (status, _) =
            call(&app, "POST", &format!("/entries/{post}/unpublish"), "boss", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(children(&content, &tenant, &root, "vi", 50, None).await, ["chi-cap-duoi"]);
    })
    .await
    .unwrap();
}

/// Giới hạn mỗi cha tính SAU khi lọc: hơn 50 chuyên mục trống cũ hơn không chiếm chỗ của chuyên mục có bài.
#[tokio::test]
async fn chuyen_muc_trong_khong_chiem_cho() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (tenant, content) = (app.default_tenant(), app.api::<dyn Content>().unwrap());
        let root = category(&app, None, None, "goc").await;
        for n in 0..51 {
            category(&app, Some(&root), None, &format!("trong-{n}")).await;
        }
        for slug in ["mot", "hai"] {
            let child = category(&app, Some(&root), None, slug).await;
            live_post(&app, None, &format!("bai-{slug}"), &child).await;
        }
        assert_eq!(children(&content, &tenant, &root, "vi", 1, None).await, ["mot"]);
        assert_eq!(children(&content, &tenant, &root, "vi", 50, None).await, ["mot", "hai"]);
    })
    .await
    .unwrap();
}

/// Chuyên mục dùng chung mà bài chỉ có ở website khác: website này không hiện.
#[tokio::test]
async fn chi_tinh_bai_website_thay_duoc() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let (tenant, content) = (app.default_tenant(), app.api::<dyn Content>().unwrap());
        let root = category(&app, None, Some(tree.root), "goc").await;
        for (slug, org) in [("cua-a", tree.a), ("cua-b", tree.b), ("chung", tree.root)] {
            let child = category(&app, Some(&root), Some(tree.root), slug).await;
            live_post(&app, Some(org), &format!("bai-{slug}"), &child).await;
        }
        let site = [tree.a.as_uuid(), tree.root.as_uuid()];
        assert_eq!(
            children(&content, &tenant, &root, "vi", 50, Some(&site)).await,
            ["cua-a", "chung"]
        );
        assert_eq!(
            children(&content, &tenant, &root, "vi", 50, None).await,
            ["cua-a", "cua-b", "chung"]
        );
    })
    .await
    .unwrap();
}

/// Số truy vấn không tăng theo số chuyên mục cha hay số chuyên mục con.
#[tokio::test]
async fn so_truy_van_khong_tang_theo_so_chuyen_muc() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (tenant, content) = (app.default_tenant(), app.api::<dyn Content>().unwrap());
        let mut parents = Vec::new();
        for n in 0..20 {
            let parent = category(&app, None, None, &format!("cha-{n}")).await;
            for kid in 0..2 {
                let child = category(&app, Some(&parent), None, &format!("con-{n}-{kid}")).await;
                live_post(&app, None, &format!("bai-{n}-{kid}"), &child).await;
            }
            parents.push(uuid(&parent));
        }
        let ask = async |parents: &[Uuid]| {
            let asked = content.children_of_categories(&tenant, parents, "vi", 50);
            let (found, statements) = app.statements(asked).await;
            (found.unwrap().len(), statements.len())
        };
        let (one, statements_one) = ask(&parents[..1]).await;
        let (many, statements_many) = ask(&parents).await;
        assert_eq!((one, many), (2, 40));
        assert_eq!(statements_one, statements_many);
        assert!(statements_many <= 6, "{statements_many}");
    })
    .await
    .unwrap();
}

/// Khách tắt một ngôn ngữ: bài, chuyên mục, chuyên mục con ở ngôn ngữ đó không ra cho module khác nữa, như ở endpoint công
/// khai; bật lại thì ra lại.
#[tokio::test]
async fn ngon_ngu_da_tat_khong_ra() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (tenant, content) = (app.default_tenant(), app.api::<dyn Content>().unwrap());
        let root = category(&app, None, None, "goc").await;
        let child = category(&app, Some(&root), None, "con").await;
        let vietnamese = uuid(&live_post(&app, None, "bai", &child).await);
        let english = draft(&app, None, "post", "en", "post", &[&child]).await;
        publish(&app, "boss", &english).await;
        let english = uuid(&english);
        for (value, shown) in [("vi,en", true), ("vi", false), ("en,vi", true)] {
            let answer = app
                .put("/api/v1/kernel/settings/content.locales")
                .token("boss")
                .json(json!({"value": value}))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            let entries: Vec<Uuid> = content
                .published_entries(&tenant, &[vietnamese, english])
                .await
                .unwrap()
                .into_iter()
                .map(|entry| entry.id)
                .collect();
            assert!(entries.contains(&vietnamese), "{value}");
            assert_eq!(entries.contains(&english), shown, "{value}");
            for (locale, expected) in [("vi", 1), ("en", usize::from(shown))] {
                let terms = content.terms(&tenant, &[uuid(&child)], locale).await.unwrap();
                assert_eq!(terms.len(), expected, "{value} {locale}");
                let kids = children(&content, &tenant, &root, locale, 50, None).await;
                assert_eq!(kids.len(), expected, "{value} {locale}");
            }
        }
    })
    .await
    .unwrap();
}
