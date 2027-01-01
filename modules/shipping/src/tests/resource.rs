//! Tên kiện cho phần còn lại của chương trình (`resource.rs`), hỏi qua REST thật của `files`: chỉ người in được nhãn biết file nhãn là của kiện nào, và
//! tên không có gì về người mua.

use std::collections::BTreeMap;

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::i18n::Language;
use autoxide_testkit::signed_in_long_ago;

use super::*;
use crate::entity::Parcel;

const KIND: &str = "shipping.parcel";

fn someone(user: u128, names: &[&str]) -> Principal {
    Principal::new(Uuid::from_u128(user), names.iter().map(|one| (*one).to_owned()))
}

/// Ai cũng thấy mọi file (`files.manage`). `desk`: xem kiện và in nhãn; `packer`: xem kiện, không in nhãn; `printer`: in nhãn mà không xem kiện;
/// `keeper`: không có quyền nào của module.
fn with_files(test: &TestDatabase) -> TestAppBuilder<'_> {
    people(builder_on(TestApp::builder(test).module(autoxide_files::module())))
        .user("desk", 0xde5c, &["shipping.read", "shipping.labels.read", "files.manage"])
        .user("packer", 0xbac, &["shipping.read", "shipping.write", "files.manage"])
        .user("printer", 0x931, &["shipping.labels.read", "files.manage"])
        .user("keeper", 0xf11e, &["files.manage"])
}

/// Nguyên câu trả lời của `GET /files?attached_to=shipping.parcel:<id>`.
async fn files_of(app: &TestApp, who: &str, id: &str) -> (StatusCode, Value) {
    call(app, who, "GET", &format!("/files?attached_to={KIND}:{id}"), None).await
}

/// `who` nhận câu trả lời của một kiện không hề có.
async fn unknown(app: &TestApp, who: &str, id: &str) {
    let nothing = files_of(app, who, &Uuid::now_v7().to_string()).await;
    assert_eq!((nothing.0, &nothing.1["data"]), (StatusCode::OK, &json!([])), "{nothing:?}");
    assert_eq!(files_of(app, who, id).await, nothing, "{who}");
    assert_eq!(files_of(app, who, "khong-phai-id").await, nothing, "{who}");
    assert_eq!(activity(app, who, id).await, "kernel.record_not_found", "{who}");
}

/// Mã lỗi của trang hoạt động. App của test không có nhật ký kiểm toán: người xem được bản ghi nhận `kernel.record_history_unavailable`.
async fn activity(app: &TestApp, who: &str, id: &str) -> String {
    let uri = format!("/kernel/records/{KIND}/{id}/activity");
    text(&call(app, who, "GET", &uri, None).await.1["code"])
}

#[tokio::test]
async fn chi_nguoi_in_duoc_nhan_biet_file_cua_kien_nao() {
    TestDatabase::run(async |test| {
        let app = with_files(test).tenant("b");
        let everything = ["shipping.read", "shipping.labels.read", "files.manage"];
        let app = app.user_in("b", "stranger", 5, &everything).build().await.unwrap();
        let store = stock_up(app).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        let record = id(&parcel);
        ok_label(&store, &record).await;
        let (_, page) = files_of(&store, "desk", &record).await;
        let files = page["data"].as_array().unwrap();
        assert!(files.len() == 1 && text(&files[0]["name"]).starts_with("label-"), "{page}");
        assert_eq!(activity(&store, "desk", &record).await, "kernel.record_history_unavailable");

        let uri = format!("/files/{}/usages", id(&files[0]));
        let (_, used) = call(&store, "desk", "GET", &uri, None).await;
        let row = &used["data"][0];
        assert_eq!(row["record"], format!("{KIND}:{record}"));
        assert_eq!((&row["kind"], &row["title"]), (&json!(KIND), &parcel["number"]));
        assert_eq!(row["url"], Value::Null);
        // Đơn là của "Ada Example", 0912345678, 12 Trang Tien.
        for secret in ["Ada", "0912345678", "ada@example.com", "Trang Tien"] {
            assert!(!used.to_string().contains(secret), "{used}");
        }
        for who in ["packer", "printer", "keeper"] {
            let (_, used) = call(&store, who, "GET", &uri, None).await;
            let row = &used["data"][0];
            for name in ["record", "kind", "title", "url"] {
                assert_eq!(row[name], Value::Null, "{who}: {used}");
            }
            unknown(&store, who, &record).await;
        }
        unknown(&store, "stranger", &record).await;
    })
    .await
    .unwrap();
}

/// `boss` in nhãn, nên một bản được giữ ở `files`.
async fn ok_label(app: &TestApp, parcel: &str) {
    let uri = format!("/api/v1/shipping/parcels/{parcel}/label");
    let answer = app.get(&uri).token("boss").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
}

/// Kiện `number` ở nút `org` của khách `tenant`, ghi thẳng vào bảng.
async fn put(tenant: &TenantContext, org: OrgId, number: &str) -> String {
    let row = Parcel {
        id: Uuid::now_v7(),
        tenant_id: tenant.id().into(),
        org_id: org.as_uuid(),
        order_id: Uuid::now_v7(),
        number: number.to_owned(),
        ..blank_parcel()
    };
    let write = tenant.db().begin_write().await.unwrap();
    write.insert(row.clone()).exec().await.unwrap();
    write.commit().await.unwrap();
    row.id.to_string()
}

/// ID → tên mà `caller` nhận được khi hỏi `ids` cùng một lô, qua sổ loại bản ghi của core.
async fn names(
    app: &TestApp,
    tenant: &TenantContext,
    caller: &Principal,
    ids: &[&str],
) -> BTreeMap<String, String> {
    let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
    let found = app.modules().resources().resolve(tenant, KIND, caller, &ids, Language::Vi).await;
    found.unwrap().into_iter().map(|(id, one)| (id, one.title)).collect()
}

/// Nhánh, API key gắn một đơn vị, khách khác, phiên phải xác nhận lại; một câu cho cả lô.
#[tokio::test]
async fn dung_pham_vi_va_dung_khach() {
    TestDatabase::run(async |test| {
        let app = with_files(test).tenant("b").build().await.unwrap();
        let (here, there) = (app.default_tenant(), app.tenant("b").await.unwrap());
        let tree = Tree::plant(&here).await;
        let a = put(&here, tree.a, "DH-A-1").await;
        let b = put(&here, tree.b, "DH-B-1").await;
        let other = put(&there, root_of(there.id()), "DH-C-1").await;
        let missing = Uuid::now_v7().to_string();
        let asked = [a.as_str(), &b, &other, &missing, "khong-phai-id", "", &a];
        let some = |rows: &[(&str, &str)]| -> BTreeMap<String, String> {
            rows.iter().map(|(id, name)| ((*id).to_owned(), (*name).to_owned())).collect()
        };
        let both = some(&[(&a, "DH-A-1"), (&b, "DH-B-1")]);
        let only_a = some(&[(&a, "DH-A-1")]);
        let desk = someone(1, &["shipping.read", "shipping.labels.read"]);
        assert_eq!(names(&app, &here, &desk, &asked).await, both);
        let key = desk.clone().via_api_key(Uuid::from_u128(7)).with_fence(tree.a);
        assert_eq!(names(&app, &here, &key, &asked).await, only_a);
        // Xem kiện ở cả khách mà chỉ in nhãn ở A, và ngược lại: chỉ phần có cả hai.
        for (wide, narrow) in
            [("shipping.read", "shipping.labels.read"), ("shipping.labels.read", "shipping.read")]
        {
            let grants = [
                (wide.to_owned(), Grant::new(tree.root, Scope::Tenant)),
                (narrow.to_owned(), Grant::new(tree.a, Scope::Subtree)),
            ];
            let mixed = Principal::with_grants(Uuid::from_u128(2), grants);
            assert_eq!(names(&app, &here, &mixed, &asked).await, only_a, "{narrow}");
            let lone = someone(3, &[wide]);
            assert_eq!(names(&app, &here, &lone, &asked).await, some(&[]), "{wide}");
            let stale = signed_in_long_ago(desk.clone(), &[narrow]);
            assert_eq!(names(&app, &here, &stale, &asked).await, some(&[]), "{narrow}");
        }
        let stranger = desk.clone().in_tenant(there.id());
        assert_eq!(names(&app, &there, &stranger, &asked).await, some(&[(&other, "DH-C-1")]));
        // Viết khác dạng chuẩn: người hỏi tra theo đúng ID đã hỏi, nên không thấy.
        let upper = a.to_uppercase();
        assert_eq!(names(&app, &here, &desk, &[&upper]).await.get(&upper), None);

        let (_, one) = app.statements(names(&app, &here, &desk, &asked)).await;
        assert_eq!(one.len(), 1, "{one:#?}");
        let (none, zero) = app.statements(names(&app, &here, &desk, &["khong-phai-id"])).await;
        assert!(none.is_empty() && zero.is_empty(), "{zero:#?}");
    })
    .await
    .unwrap();
}

/// Bản sao đọc còn cũ: kiện vừa chuyển sang đơn vị khác thì người của đơn vị cũ hết thấy ngay, kiện vừa lập thì thấy liền.
#[tokio::test]
async fn doc_ban_vua_ghi() {
    TestDatabase::run(async |test| {
        let app = with_files(test).build().await.unwrap();
        let tenant = app.default_tenant();
        let tree = Tree::plant(&tenant).await;
        let moved = put(&tenant, tree.a, "DH-A-1").await;
        let desk = someone(1, &["shipping.read", "shipping.labels.read"]);
        let key = desk.via_api_key(Uuid::from_u128(7)).with_fence(tree.a);
        assert_eq!(names(&app, &tenant, &key, &[&moved]).await.len(), 1);

        test.freeze_reads(app.database()).await.unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        let update = write.update::<Parcel>().set(Parcel::ORG_ID, tree.b.as_uuid());
        update.filter(Parcel::ID.eq(uuid(&moved))).exec().await.unwrap();
        write.commit().await.unwrap();
        let fresh = put(&tenant, tree.a, "DH-A-2").await;
        let seen = names(&app, &tenant, &key, &[&moved, &fresh]).await;
        assert_eq!(seen, BTreeMap::from([(fresh, "DH-A-2".to_owned())]));
    })
    .await
    .unwrap();
}
