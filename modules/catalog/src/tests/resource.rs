//! Tên bản ghi của module cho phần còn lại của chương trình (`resource.rs`), hỏi qua REST thật của `files`: đúng người mới biết bản ghi nào giữ file,
//! và bản ghi không được xem thì trả lời y như bản ghi không có.

use std::collections::BTreeMap;

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::signed_in_long_ago;

use super::categories::category;
use super::images::{PNG, upload};
use super::*;
use crate::digital::tests::{book, give};
use crate::restrictions::tests::{complaint, lift, restrict};
use crate::rules::pack;

const KINDS: [&str; 5] = [
    "catalog.product",
    "catalog.category",
    "catalog.brand",
    "catalog.document",
    "catalog.digital_file",
];

fn holding(names: &[&str]) -> Vec<String> {
    names.iter().map(|one| (*one).to_owned()).collect()
}

fn someone(user: u128, names: &[&str]) -> Principal {
    Principal::new(Uuid::from_u128(user), holding(names))
}

/// `ada`: mọi quyền. `clerk`: xem hàng, không có quyền giấy tờ hay file bán. `guard`: có hai quyền đó mà không có `catalog.read`. Ai cũng thấy mọi file
/// (`files.manage`), nên câu trả lời chỉ khác nhau ở phần của module này.
fn people(test: &TestDatabase) -> autoxide_testkit::TestAppBuilder<'_> {
    let mut ada = ALL.to_vec();
    ada.extend(["files.manage", "files.upload"]);
    TestApp::builder(test)
        .user("ada", ADA, &ada)
        .user("clerk", 0xc1e, &["catalog.read", "files.manage"])
        .user("guard", 0x60a, &["catalog.documents.read", "catalog.digital.read", "files.manage"])
        .module(autoxide_files::module())
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
}

async fn get(app: &TestApp, who: &str, language: &str, uri: &str) -> (u16, Value) {
    let request = app.get(&format!("/api/v1{uri}")).token(who).header("accept-language", language);
    let answer = request.send().await.unwrap();
    (answer.status_code().as_u16(), answer.json())
}

/// (loại, tên) của mọi bản ghi giữ `file`, sắp theo loại; bản ghi không được xem là hai `null`.
async fn usages(app: &TestApp, who: &str, language: &str, file: &str) -> Vec<(Value, Value)> {
    let (status, page) = get(app, who, language, &format!("/files/{file}/usages")).await;
    assert_eq!(status, 200, "{page}");
    let rows = page["data"].as_array().unwrap().iter();
    let mut found: Vec<(Value, Value)> = rows
        .map(|row| {
            assert_eq!(row["record"].is_null(), row["kind"].is_null(), "{row}");
            assert_eq!(row["url"], Value::Null);
            (row["kind"].clone(), row["title"].clone())
        })
        .collect();
    found.sort_by_key(|(kind, _)| kind.to_string());
    found
}

/// Nguyên câu trả lời của `GET /files?attached_to=<kind>:<id>`.
async fn files_of(app: &TestApp, who: &str, kind: &str, id: &str) -> (u16, Value) {
    get(app, who, "vi", &format!("/files?attached_to={kind}:{id}")).await
}

async fn file_ids(app: &TestApp, who: &str, kind: &str, id: &str) -> Vec<String> {
    let (status, page) = files_of(app, who, kind, id).await;
    assert_eq!(status, 200, "{page}");
    page["data"].as_array().unwrap().iter().map(super::id).collect()
}

/// `who` nhận câu trả lời của một bản ghi không hề có, ở cả hai đường hỏi về bản ghi.
async fn unknown(app: &TestApp, who: &str, kind: &str, id: &str) {
    let missing = Uuid::now_v7().to_string();
    let nothing = files_of(app, who, kind, &missing).await;
    assert_eq!((nothing.0, &nothing.1["data"]), (200, &json!([])), "{nothing:?}");
    assert_eq!(files_of(app, who, kind, id).await, nothing, "{who} {kind}");
    assert_eq!(files_of(app, who, kind, "khong-phai-id").await, nothing, "{who} {kind}");
    assert_eq!(activity(app, who, kind, id).await, "kernel.record_not_found", "{who} {kind}");
}

/// Mã lỗi của trang hoạt động. App của test không có nhật ký kiểm toán: người xem được bản ghi nhận `kernel.record_history_unavailable`.
async fn activity(app: &TestApp, who: &str, kind: &str, id: &str) -> String {
    let (_, answer) = get(app, who, "vi", &format!("/kernel/records/{kind}/{id}/activity")).await;
    answer["code"].as_str().unwrap().to_owned()
}

/// Một bản ghi mỗi loại ở nút `org`, theo thứ tự của [`KINDS`]: (ID, file nó giữ). Sản phẩm, danh mục, thương hiệu chung một ảnh.
async fn one_of_each(app: &TestApp, org: Uuid, mark: &str) -> Vec<(String, String)> {
    let at = |mut body: Value| {
        body["org_id"] = json!(org);
        Some(body)
    };
    let picture = upload(app, "ada", "image/png", PNG).await;
    let mut pan = pan();
    for variant in pan["variants"].as_array_mut().unwrap() {
        variant["sku"] = json!(format!("{}{mark}", variant["sku"].as_str().unwrap()));
        variant.as_object_mut().unwrap().remove("barcode");
    }
    for text in pan["translations"].as_array_mut().unwrap() {
        text["slug"] = json!(format!("{}-{mark}", text["locale"].as_str().unwrap()));
    }
    let product = id(&ok(app, "POST", "/products", at(pan)).await);
    ok(app, "PUT", &format!("/products/{product}/images"), Some(json!({"file_ids": [picture]})))
        .await;
    let texts = json!({"visible": false, "translations": [{"locale": "vi", "name": "Đồ bếp", "slug": format!("bep-{mark}")}]});
    let category = id(&ok(app, "POST", "/categories", at(texts)).await);
    let set = Some(json!({"file_id": picture}));
    ok(app, "PUT", &format!("/categories/{category}/image"), set.clone()).await;
    let brand = json!({"name": "Mộc", "slug": format!("moc-{mark}")});
    let brand = id(&ok(app, "POST", "/brands", at(brand)).await);
    ok(app, "PUT", &format!("/brands/{brand}/logo"), set).await;
    let scan = upload(app, "ada", "application/pdf", b"%PDF-1.4 giay").await;
    let paper = json!({"kind": "gcn-kinh-doanh-duoc", "number": "12/GP", "issuer": "Sở Y tế", "holder": "Nguyễn Thị Mẫu",
        "issued_on": "2026-01-31", "note": "ghi chú", "file_id": scan});
    let paper = id(&ok(app, "POST", "/documents", at(paper)).await);
    let book = ok(app, "POST", "/products", at(book("Sổ tay", &format!("ST{mark}")))).await;
    let (sold, version) = give(app, &book, b"%PDF-1.4 ban", None).await;
    vec![
        (product, picture.clone()),
        (category, picture.clone()),
        (brand, picture),
        (paper, scan),
        (id(&version), sold),
    ]
}

/// Tên mong đợi của [`one_of_each`], theo [`KINDS`]. Không bao giờ có người đứng tên giấy.
fn titles(language: &str) -> [String; 5] {
    let kind = pack::law().unwrap().document_kind("gcn-kinh-doanh-duoc").unwrap();
    let paper = format!("{} 12/GP", crate::options::name_in(&kind.names, language, "vi"));
    let product = if language == "en" { "Cast iron pan" } else { "Chảo gang" };
    [product, "Đồ bếp", "Mộc", &paper, "anh.png"].map(str::to_owned)
}

/// ID → tên mà `caller` nhận được khi hỏi `ids` cùng một lô, qua sổ loại bản ghi của core.
async fn names(
    app: &TestApp,
    tenant: &TenantContext,
    kind: &str,
    caller: &Principal,
    ids: &[&str],
) -> BTreeMap<String, String> {
    let ids = holding(ids);
    let found = app.modules().resources().resolve(tenant, kind, caller, &ids, Language::Vi).await;
    found.unwrap().into_iter().map(|(id, one)| (id, one.title)).collect()
}

#[tokio::test]
async fn dung_nguoi_moi_biet_ban_ghi_giu_file() {
    TestDatabase::run(async |test| {
        let app = people(test).build().await.unwrap();
        let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id()).as_uuid();
        let made = one_of_each(&app, root, "1").await;
        let (picture, scan, sold) = (&made[0].1, &made[3].1, &made[4].1);
        for language in ["vi", "en"] {
            let [product, category, brand, paper, file] = titles(language).map(Value::from);
            let shown =
                [(json!(KINDS[2]), brand), (json!(KINDS[1]), category), (json!(KINDS[0]), product)];
            for who in ["ada", "clerk"] {
                assert_eq!(usages(&app, who, language, picture).await, shown, "{who}");
            }
            assert_eq!(usages(&app, "ada", language, scan).await, [(json!(KINDS[3]), paper)]);
            assert_eq!(usages(&app, "ada", language, sold).await, [(json!(KINDS[4]), file)]);
        }
        // Thiếu quyền của loại: biết file có nơi dùng, không biết là gì.
        let hidden = || (Value::Null, Value::Null);
        assert_eq!(usages(&app, "clerk", "vi", scan).await, [hidden()]);
        assert_eq!(usages(&app, "clerk", "vi", sold).await, [hidden()]);
        assert_eq!(usages(&app, "guard", "vi", picture).await, [hidden(), hidden(), hidden()]);
        assert_eq!(usages(&app, "guard", "vi", scan).await, [hidden()]);
        for (kind, (record, file)) in KINDS.into_iter().zip(&made) {
            assert_eq!(file_ids(&app, "ada", kind, record).await, std::slice::from_ref(file));
            let open = "kernel.record_history_unavailable";
            assert_eq!(activity(&app, "ada", kind, record).await, open, "{kind}");
            unknown(&app, "guard", kind, record).await;
            if kind == "catalog.document" || kind == "catalog.digital_file" {
                unknown(&app, "clerk", kind, record).await;
            } else {
                assert_eq!(file_ids(&app, "clerk", kind, record).await, std::slice::from_ref(file));
            }
        }
    })
    .await
    .unwrap();
}

/// Bị ẩn khỏi người mua thì danh sách quản trị vẫn kể, nên vẫn có tên; vào thùng rác thì vắng, cùng file bán của nó; khôi phục thì có lại.
#[tokio::test]
async fn thung_rac_va_lenh_an() {
    TestDatabase::run(async |test| {
        let app = people(test).build().await.unwrap();
        let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id()).as_uuid();
        let made = one_of_each(&app, root, "1").await;
        let product = &made[0].0;
        let order = restrict(&app, &format!("/products/{product}"), complaint()).await;
        restrict(&app, &format!("/categories/{}", made[1].0), complaint()).await;
        for (kind, (record, file)) in KINDS.into_iter().zip(&made).take(2) {
            assert_eq!(file_ids(&app, "clerk", kind, record).await, std::slice::from_ref(file));
        }
        // Đang bị lệnh ẩn thì module không cho bỏ vào thùng rác.
        lift(&app, &order).await;
        let all = ok(&app, "GET", "/products", None).await;
        let books = all.as_array().unwrap().iter().filter(|one| one["kind"] == "digital");
        let book = books.map(id).next().unwrap();
        for gone in [product, &book] {
            ok(&app, "DELETE", &format!("/products/{gone}"), None).await;
        }
        for at in [0, 4] {
            unknown(&app, "ada", KINDS[at], &made[at].0).await;
        }
        let hidden = (Value::Null, Value::Null);
        assert_eq!(usages(&app, "ada", "vi", &made[4].1).await, std::slice::from_ref(&hidden));
        assert!(usages(&app, "ada", "vi", &made[0].1).await.contains(&hidden));
        ok(&app, "POST", &format!("/trash/products/{book}/restore"), None).await;
        assert_eq!(
            file_ids(&app, "ada", KINDS[4], &made[4].0).await,
            std::slice::from_ref(&made[4].1)
        );
    })
    .await
    .unwrap();
}

/// Nhánh, API key gắn một đơn vị, khách khác, phiên phải xác nhận lại: mỗi người đúng phần danh sách của module cho họ thấy.
#[tokio::test]
async fn dung_pham_vi_va_dung_khach() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned(OrgId::from_uuid(Uuid::nil()));
        let mut all = ALL.to_vec();
        all.push("files.manage");
        let key = someone(ADA, &all).via_api_key(Uuid::from_u128(7)).with_fence(tree.a);
        let app = people(test)
            .principal("key", key.clone())
            .tenant("b")
            .user_in("b", "stranger", 5, &all)
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app, None).await;
        let in_a = one_of_each(&app, tree.a.as_uuid(), "a").await;
        let in_b = one_of_each(&app, tree.b.as_uuid(), "b").await;
        let (here, there) = (app.default_tenant(), app.tenant("b").await.unwrap());
        let north = Principal::with_grants(
            Uuid::from_u128(1),
            ALL.map(|name| (name.to_owned(), Grant::new(tree.a, Scope::Subtree))),
        );
        let boss = someone(ADA, &ALL);
        for (at, kind) in KINDS.into_iter().enumerate() {
            let (a, b) = (in_a[at].0.as_str(), in_b[at].0.as_str());
            let (missing, upper) = (Uuid::now_v7().to_string(), a.to_uppercase());
            // Cả lô: ở A, ở B, không có, sai dạng, trống, lặp lại. Không lỗi, chỉ vắng.
            let asked = [a, b, &missing, "khong-phai-id", "", a];
            let title = titles("vi")[at].clone();
            let only_a = BTreeMap::from([(a.to_owned(), title.clone())]);
            let both = BTreeMap::from([(a.to_owned(), title.clone()), (b.to_owned(), title)]);
            assert_eq!(names(&app, &here, kind, &boss, &asked).await, both, "{kind}");
            assert_eq!(names(&app, &here, kind, &north, &asked).await, only_a, "{kind}");
            assert_eq!(names(&app, &here, kind, &key, &asked).await, only_a, "{kind}");
            assert_eq!(names(&app, &here, kind, &boss, &[&upper]).await.get(&upper), None);
            let nothing = BTreeMap::new();
            let stranger = boss.clone().in_tenant(there.id());
            assert_eq!(names(&app, &there, kind, &stranger, &asked).await, nothing, "{kind}");
            let nobody = someone(9, &["files.manage"]);
            assert_eq!(names(&app, &here, kind, &nobody, &asked).await, nothing, "{kind}");
            let needed = match kind {
                "catalog.document" => "catalog.documents.read",
                "catalog.digital_file" => "catalog.digital.read",
                _ => "catalog.read",
            };
            // Khách đòi xác nhận lại mới được dùng quyền đó, mà phiên đã cũ: danh sách của module từ chối, nên ở đây không có tên nào.
            let stale = signed_in_long_ago(boss.clone(), &[needed]);
            assert_eq!(names(&app, &here, kind, &stale, &asked).await, nothing, "{kind}");

            // Xem hàng ở cả khách mà quyền riêng của loại chỉ ở A: theo quyền riêng, không theo `catalog.read`.
            if needed != "catalog.read" {
                let grants = [
                    ("catalog.read".to_owned(), Grant::new(tree.root, Scope::Tenant)),
                    (needed.to_owned(), Grant::new(tree.a, Scope::Subtree)),
                ];
                let mixed = Principal::with_grants(Uuid::from_u128(2), grants);
                assert_eq!(names(&app, &here, kind, &mixed, &asked).await, only_a, "{kind}");
            }

            unknown(&app, "stranger", kind, a).await;
            // Core chỉ nêu tên cho người có `catalog.read` trên cả khách: key gắn đơn vị không thấy gì, kể cả bản ghi của đơn vị đó.
            unknown(&app, "key", kind, b).await;
        }
    })
    .await
    .unwrap();
}

/// Trang nào cũng hỏi cả lô một lần: số câu không theo số bản ghi.
#[tokio::test]
async fn so_cau_khong_theo_so_ban_ghi() {
    TestDatabase::run(async |test| {
        let app = people(test).build().await.unwrap();
        let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id()).as_uuid();
        let mut sets = Vec::new();
        for mark in ["1", "2", "3"] {
            sets.push(one_of_each(&app, root, mark).await);
        }
        let (tenant, boss) = (app.default_tenant(), someone(ADA, &ALL));
        for (at, kind) in KINDS.into_iter().enumerate() {
            let ids: Vec<&str> = sets.iter().map(|set| set[at].0.as_str()).collect();
            // Lượt đầu nạp cài đặt của khách vào bộ nhớ đệm.
            names(&app, &tenant, kind, &boss, &ids).await;
            let (one, few) = app.statements(names(&app, &tenant, kind, &boss, &ids[..1])).await;
            let (all, many) = app.statements(names(&app, &tenant, kind, &boss, &ids)).await;
            assert_eq!((one.len(), all.len()), (1, 3), "{kind}");
            assert_eq!(many.len(), few.len(), "{kind}: {many:#?}");
        }
        // Không có ID nào đúng dạng thì không hỏi database.
        let wrong = names(&app, &tenant, KINDS[0], &boss, &["khong-phai-id"]);
        let (none, asked) = app.statements(wrong).await;
        assert!(none.is_empty() && asked.is_empty(), "{asked:#?}");
        let other = category(&app, "Khác", None).await;
        assert_eq!(names(&app, &tenant, KINDS[1], &boss, &[&other]).await[&other], "Khác");
    })
    .await
    .unwrap();
}

/// Bản sao đọc còn cũ: thứ vừa xoá hay vừa vào thùng rác thì hết tên ngay, số giấy vừa sửa thì hiện số mới.
#[tokio::test]
async fn doc_ban_vua_ghi() {
    TestDatabase::run(async |test| {
        let app = people(test).build().await.unwrap();
        let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id()).as_uuid();
        let made = one_of_each(&app, root, "1").await;
        let all = ok(&app, "GET", "/products", None).await;
        let books = all.as_array().unwrap().iter().filter(|one| one["kind"] == "digital");
        let book = books.map(id).next().unwrap();
        let (tenant, boss) = (app.default_tenant(), someone(ADA, &ALL));
        for (kind, (record, _)) in KINDS.into_iter().zip(&made) {
            assert_eq!(names(&app, &tenant, kind, &boss, &[record]).await.len(), 1, "{kind}");
        }

        test.freeze_reads(app.database()).await.unwrap();
        for uri in [
            format!("/products/{}", made[0].0),
            format!("/categories/{}", made[1].0),
            format!("/brands/{}", made[2].0),
            format!("/products/{book}"),
        ] {
            ok(&app, "DELETE", &uri, None).await;
        }
        let paper = &made[3].0;
        let number = Some(json!({"number": "99/GP"}));
        ok(&app, "PATCH", &format!("/documents/{paper}"), number).await;
        for at in [0, 1, 2, 4] {
            let left = names(&app, &tenant, KINDS[at], &boss, &[&made[at].0]).await;
            assert!(left.is_empty(), "{left:?}");
        }
        let title = &names(&app, &tenant, KINDS[3], &boss, &[paper]).await[paper];
        assert!(title.ends_with(" 99/GP"), "{title}");
    })
    .await
    .unwrap();
}
