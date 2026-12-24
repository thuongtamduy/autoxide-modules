//! Test hai hàm đọc term hàng loạt của `content::api::Content` (`terms`, `children_of_categories`), trên SQLite và PostgreSQL.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::event::Outbox;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::addresses::AddressBook;
use crate::api::Content;
use crate::publish::Published;
use crate::service::EntryService;
use crate::terms::{NewTerm, TermKind, TermService, TextInput};
use crate::terms_model::{EntryTerm, Term};

const ADA: u128 = 0xada;
const MANAGER: [&str; 4] = ["content.read", "content.write", "content.delete", "content.manage"];

fn text(locale: &str, name: &str, slug: &str) -> TextInput {
    TextInput {
        locale: locale.to_owned(),
        name: name.to_owned(),
        slug: Some(slug.to_owned()),
        description: None,
        ai_label: None,
    }
}

/// Ngôn ngữ đang bật của `tenant`: `vi`, `en`, `en-US`.
fn locales(tenant: &TenantContext) -> AddressBook {
    let settings = autoxide_testkit::FakeTenantSettings::default();
    settings.set(tenant.id(), "content.locales", "vi,en,en-US");
    AddressBook::plain(Some(std::sync::Arc::new(settings)))
}

fn terms(tenant: &TenantContext) -> TermService {
    TermService::new(Outbox::standalone("content", crate::terms::events()), locales(tenant))
}

fn principal() -> Principal {
    Principal::new(Uuid::from_u128(ADA), MANAGER.map(str::to_owned))
}

async fn make(
    tenant: &TenantContext,
    kind: TermKind,
    parent: Option<Uuid>,
    texts: Vec<TextInput>,
) -> Uuid {
    let new = NewTerm { kind, parent_id: parent, texts, org_id: None };
    // Người gọi thuộc đúng khách của request (như principal thật): quyết định quyền đọc cây tổ chức của khách đó.
    terms(tenant).create(tenant, &principal().in_tenant(tenant.id()), new).await.unwrap().term.id
}

/// Chuyên mục con tiếng Việt đã có một bài đang đăng (chuyên mục con chưa có bài thì không ra).
async fn make_live(tenant: &TenantContext, parent: Uuid, name: &str, slug: &str) -> Uuid {
    let term = make(tenant, TermKind::Category, Some(parent), vec![text("vi", name, slug)]).await;
    let (entry_id, now) = (Uuid::now_v7(), Timestamp::now());
    let tenant_id = TenantKey::new(tenant.id());
    // Ghi thẳng bản đã đăng và dòng nối: file này kiểm việc đọc, không kiểm đường đăng bài.
    let post = Published {
        entry_id,
        tenant_id,
        org_id: tenant.id().as_uuid(),
        kind: "post".to_owned(),
        locale: "vi".to_owned(),
        title: name.to_owned(),
        slug: slug.to_owned(),
        path: format!("/{slug}"),
        excerpt: String::new(),
        body: "{}".to_owned(),
        word_count: 0,
        reading_time_minutes: 0,
        published_at: now,
        updated_at: now,
        ai_label: "none".to_owned(),
        ai_reviewed: false,
        search_folded: String::new(),
        restricted: false,
    };
    let link = EntryTerm { id: Uuid::now_v7(), tenant_id, entry_id, term_id: term, sort_order: 0 };
    let write = tenant.db().begin_write().await.unwrap();
    write.insert(post).exec().await.unwrap();
    write.insert(link).exec().await.unwrap();
    write.commit().await.unwrap();
    term
}

/// Cài đặt `Content` thật (không qua HTTP): cùng đường mà module khác gọi.
fn content(tenant: &TenantContext) -> std::sync::Arc<dyn Content> {
    let outbox = Outbox::standalone("content", crate::events::all());
    std::sync::Arc::new(EntryService::with_book(outbox, locales(tenant)))
}

#[tokio::test]
async fn doc_term_theo_ngon_ngu_va_bo_id_la() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(crate::module()).build().await.unwrap();
        let tenant = app.default_tenant();
        let content = content(&tenant);
        let cat = make(
            &tenant,
            TermKind::Category,
            None,
            vec![text("vi", "Nhà bếp", "nha-bep"), text("en-US", "Kitchen", "kitchen")],
        )
        .await;
        let child =
            make(&tenant, TermKind::Category, Some(cat), vec![text("vi", "Dao", "dao")]).await;
        let tag = make(&tenant, TermKind::Tag, None, vec![text("en", "Sale", "sale")]).await;
        let missing = Uuid::now_v7();

        // Lặp id tính một lần; id không có và term thiếu ngôn ngữ bị bỏ.
        let vi = content.terms(&tenant, &[cat, cat, child, tag, missing], "vi").await.unwrap();
        let got: Vec<(Uuid, &str, &str, Option<Uuid>)> =
            vi.iter().map(|t| (t.id, t.kind.as_str(), t.name.as_str(), t.parent_id)).collect();
        let mut want =
            vec![(cat, "category", "Nhà bếp", None), (child, "category", "Dao", Some(cat))];
        want.sort_by_key(|row| row.0);
        assert_eq!(got, want);

        // Ngôn ngữ so không phân biệt hoa thường.
        let en = content.terms(&tenant, &[cat, tag], "en-us").await.unwrap();
        assert_eq!(en.len(), 1);
        assert_eq!(
            (en[0].id, en[0].slug.as_str(), en[0].locale.as_str()),
            (cat, "kitchen", "en-US")
        );
        assert!(content.terms(&tenant, &[], "vi").await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doc_chuyen_muc_con_co_gioi_han_moi_cha() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(crate::module()).build().await.unwrap();
        let tenant = app.default_tenant();
        let content = content(&tenant);
        let a = make(&tenant, TermKind::Category, None, vec![text("vi", "A", "a")]).await;
        let b = make(&tenant, TermKind::Category, None, vec![text("vi", "B", "b")]).await;
        let mut a_children = Vec::new();
        for n in 0..4 {
            let (name, slug) = (format!("A{n}"), format!("a{n}"));
            a_children.push(make_live(&tenant, a, &name, &slug).await);
        }
        // Con chỉ có tiếng Anh: không tính vào giới hạn của bản tiếng Việt.
        make(&tenant, TermKind::Category, Some(b), vec![text("en", "B-en", "b-en")]).await;
        let b_vi = make_live(&tenant, b, "B1", "b1").await;
        // Cháu (con của con) không lên.
        make_live(&tenant, a_children[0], "Cháu", "chau").await;

        let got = content.children_of_categories(&tenant, &[a, b, a], "vi", 3).await.unwrap();
        let of = |parent: Uuid| -> Vec<Uuid> {
            got.iter().filter(|t| t.parent_id == Some(parent)).map(|t| t.id).collect()
        };
        assert_eq!(of(a), a_children[..3].to_vec(), "cũ trước, tối đa 3");
        assert_eq!(of(b), vec![b_vi]);
        assert_eq!(got.len(), 4, "không có cháu");
        // Giới hạn 0 thành 1; thẻ và id lạ không có con.
        assert_eq!(content.children_of_categories(&tenant, &[a], "vi", 0).await.unwrap().len(), 1);
        assert!(
            content
                .children_of_categories(&tenant, &[Uuid::now_v7()], "vi", 5)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(content.children_of_categories(&tenant, &[], "vi", 5).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// Hai khách: term của khách kia không bao giờ ra, kể cả khi biết id.
#[tokio::test]
async fn doc_term_khong_lo_sang_khach_khac() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let mine = app.tenant("shared").await.unwrap();
        let other = app.tenant("own").await.unwrap();
        let (content, other_content) = (content(&mine), content(&other));
        let parent =
            make(&other, TermKind::Category, None, vec![text("vi", "Của khách kia", "kia")]).await;
        let child = make_live(&other, parent, "Con", "con").await;
        assert!(content.terms(&mine, &[parent, child], "vi").await.unwrap().is_empty());
        assert!(
            content.children_of_categories(&mine, &[parent], "vi", 10).await.unwrap().is_empty()
        );
        // Chính khách đó vẫn thấy.
        assert_eq!(other_content.terms(&other, &[parent, child], "vi").await.unwrap().len(), 2);
        assert_eq!(
            other_content.children_of_categories(&other, &[parent], "vi", 10).await.unwrap().len(),
            1
        );
    })
    .await
    .unwrap();
}

/// Cha đông con không chen mất cha khác, và mỗi cha chỉ trả tối đa 50 con.
#[tokio::test]
async fn cha_dong_con_khong_chen_cha_khac() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(crate::module()).build().await.unwrap();
        let tenant = app.default_tenant();
        let content = content(&tenant);
        let big = make(&tenant, TermKind::Category, None, vec![text("vi", "Đông", "dong")]).await;
        for n in 0..55 {
            let (name, slug) = (format!("C{n}"), format!("c{n}"));
            make_live(&tenant, big, &name, &slug).await;
        }
        let small = make(&tenant, TermKind::Category, None, vec![text("vi", "Ít", "it")]).await;
        let kid = make_live(&tenant, small, "Con", "con").await;
        let got = content.children_of_categories(&tenant, &[big, small], "vi", 50).await.unwrap();
        assert_eq!(got.iter().filter(|t| t.parent_id == Some(big)).count(), 50);
        assert_eq!(
            got.iter().filter(|t| t.parent_id == Some(small)).map(|t| t.id).collect::<Vec<_>>(),
            vec![kid]
        );
    })
    .await
    .unwrap();
}

/// Lọc theo nút đứng TRƯỚC mức 50 con mỗi cha: hơn 50 con cũ của nút khác không che con của nút được hỏi. Danh sách
/// nút rỗng là không có gì. Term làm không qua cây tổ chức nên nút của chúng là nút gốc (id của khách).
#[tokio::test]
async fn loc_theo_nut_truoc_muc_50_con() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(crate::module()).build().await.unwrap();
        let tenant = app.default_tenant();
        let content = content(&tenant);
        let parent = make(&tenant, TermKind::Category, None, vec![text("vi", "Cha", "cha")]).await;
        let other = Uuid::now_v7();
        for n in 0..51 {
            let (name, slug) = (format!("K{n}"), format!("k{n}"));
            let child = make_live(&tenant, parent, &name, &slug).await;
            let write = tenant.db().begin_write().await.unwrap();
            write
                .update::<Term>()
                .set(Term::ORG_ID, other)
                .filter(Term::ID.eq(child))
                .exec()
                .await
                .unwrap();
            write.commit().await.unwrap();
        }
        let mine = make_live(&tenant, parent, "Của tôi", "toi").await;
        let root = [tenant.id().as_uuid()];
        let got = content
            .children_of_categories_in(&tenant, &[parent], "vi", 5, Some(&root))
            .await
            .unwrap();
        assert_eq!(got.iter().map(|t| t.id).collect::<Vec<_>>(), vec![mine]);
        let none = content.children_of_categories_in(&tenant, &[parent], "vi", 5, Some(&[])).await;
        assert!(none.unwrap().is_empty());
    })
    .await
    .unwrap();
}
