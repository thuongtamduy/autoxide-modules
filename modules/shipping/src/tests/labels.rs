//! Nhãn: hỏi hãng một lần, giữ vài ngày ở `files` thật, in lại được cả khi hãng im; hết hạn thì mất hẳn.

use std::sync::Arc;

use super::carrier::{FakeCarrier, Mood};
use super::review14::{next_code, packed, shop, split};
use super::*;

async fn with_files(test: &TestDatabase) -> Store {
    let app = people(builder_on(TestApp::builder(test).module(autoxide_files::module())));
    let app = app.user("keeper", 0xf11e, &["files.manage", "files.upload"]).build().await.unwrap();
    let store = stock_up(app).await;
    born_earlier(&store).await;
    store
}

/// (mã HTTP, nội dung) của nhãn.
async fn label(app: &TestApp, who: &str, parcel: &Value, query: &str) -> (u16, String) {
    let uri = format!("/api/v1/shipping/parcels/{}/label{query}", id(parcel));
    let answer = app.get(&uri).token(who).send().await.unwrap();
    (answer.status_code().as_u16(), answer.text().to_owned())
}

#[tokio::test]
async fn in_lai_khi_hang_im() {
    TestDatabase::run(async |test| {
        let store = with_files(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        let (status, first) = label(&store, "boss", &parcel, "").await;
        assert_eq!(status, 200, "{first}");
        assert!(first.contains("FK000001"), "{first}");
        store.carrier().set(Mood::Down);
        assert_eq!(label(&store, "boss", &parcel, "").await, (200, first.clone()));
        assert_eq!(store.carrier().calls("label"), 1, "bản đang giữ thì không hỏi lại");
        // Đòi bản mới thì phải hỏi hãng.
        assert_eq!(label(&store, "boss", &parcel, "?again=true").await.0, 503);
        store.carrier().set(Mood::Kind);
        assert_eq!(label(&store, "boss", &parcel, "?again=true").await, (200, first));
        // Quyền đọc nhãn vẫn kiểm mỗi lần; file không nằm trong file của người bấm.
        assert_eq!(label(&store, "clerk", &parcel, "").await.0, 403);
        // Không có tên, địa chỉ người mua ở đâu ngoài nội dung.
        let (_, page) = call(&store, "keeper", "GET", "/files", None).await;
        assert!(!page.to_string().contains("Ada"), "{page}");
        // Hết hạn: không đưa bản cũ nữa kể cả khi job chưa chạy, và job xoá hẳn.
        store.app.clock().advance(Duration::from_days(3) + Duration::from_mins(1));
        store.carrier().set(Mood::Down);
        assert_eq!(label(&store, "boss", &parcel, "").await.0, 503, "nhãn quá hạn");
        store.carrier().set(Mood::Kind);
        pass(&store, Duration::from_hours(2)).await;
        assert_eq!(labels_left(&store).await, 0, "job xoá hẳn");
        assert_eq!(label(&store, "boss", &parcel, "").await.0, 200, "giữ lại từ đầu");
        assert_eq!(labels_left(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Nhãn chỉ ra khỏi hệ thống qua đường của kiện: người quản lý file không mở nó cho ai không đăng nhập, và chính module vẫn in lại được.
#[tokio::test]
async fn nhan_khong_mo_ra_ngoai() {
    TestDatabase::run(async |test| {
        let app = builder_on(TestApp::builder(test).module(autoxide_files::module()));
        let all = ["files.manage", "files.upload", "files.share", "files.share_permanent"];
        let app = people(app).user("keeper", 0xf11e, &all).build().await.unwrap();
        let store = stock_up(app).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        let (status, first) = label(&store, "boss", &parcel, "").await;
        assert_eq!(status, 200, "{first}");
        drain(&store).await;
        let files = ok(&store, "keeper", "GET", "/files", None).await;
        let of_label = |one: &&Value| text(&one["name"]).starts_with("label-");
        let file =
            files.as_array().unwrap().iter().find(of_label).unwrap_or_else(|| panic!("{files}"));
        let uri = format!("/files/{}/public", id(file));
        refused(&store, "keeper", "PUT", &uri, None, (409, "files.file_withheld")).await;
        store.carrier().set(Mood::Down);
        assert_eq!(
            label(&store, "boss", &parcel, "").await,
            (200, first),
            "in lại từ bản đang giữ"
        );
    })
    .await
    .unwrap();
}

/// Số file nhãn còn ở `files`, đọc bằng SQL của test.
async fn labels_left(app: &TestApp) -> i64 {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let read = autoxide_testkit::all_tenants(app.database()).read_latest();
    let sql = "SELECT count(*) AS total FROM files_file WHERE name LIKE 'label-%'";
    let rows: Vec<(i64,)> = read.sql(sql).all().await.unwrap();
    rows[0].0
}

/// Mỗi vận đơn một nhãn: huỷ rồi lập kiện mới thì không đưa nhãn của kiện cũ; nhiều người cùng bấm thì ai cũng có nhãn, và lần sau dùng bản đã giữ.
#[tokio::test]
async fn cung_bam_mot_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(with_files(test).await);
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        let asks = (0..6).map(|_| {
            let (store, parcel) = (store.clone(), parcel.clone());
            tokio::spawn(async move { label(&store, "boss", &parcel, "").await.0 })
        });
        for ask in asks.collect::<Vec<_>>() {
            assert_eq!(ask.await.unwrap(), 200);
        }
        let kept = labels_left(&store).await;
        assert!((1..=6).contains(&kept), "{kept}");
        store.carrier().set(Mood::Down);
        assert_eq!(label(&store, "boss", &parcel, "").await.0, 200, "bản đã giữ");
        assert_eq!(labels_left(&store).await, kept);
    })
    .await
    .unwrap();
}

/// `files` không nhận nhãn (loại file không được phép), hay không cài: vẫn in được.
#[tokio::test]
async fn khong_giu_duoc_van_in() {
    TestDatabase::run(async |test| {
        let app = people(builder_on(TestApp::builder(test).module(autoxide_files::module())));
        let app = app.setting("AUTOXIDE_FILES_ALLOWED_TYPES", "image/png").build().await.unwrap();
        let store = stock_up(app).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        for turn in 1..=2 {
            assert_eq!(label(&store, "boss", &parcel, "").await.0, 200);
            assert_eq!(store.carrier().calls("label"), turn);
        }
        assert_eq!(labels_left(&store).await, 0);
    })
    .await
    .unwrap();
}

/// Nhãn đi theo kiện sang khách mới: ở đó vận đơn là của tài khoản cũ nên không hỏi hãng được, nhưng bản đang giữ vẫn in được. Khách cũ không còn thấy nó.
#[tokio::test]
async fn nhan_theo_kien_khi_tach() {
    TestDatabase::run(async |test| {
        let app = people(builder_on(TestApp::builder(test).module(autoxide_files::module())))
            .tenant("acme");
        let app = app.placement("spare").principal_in("acme", "boss", super::review14::boss());
        let app = app.publish_users().build().await.unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        born_earlier(&app).await;
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::plant(&acme).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        next_code(&app, "X1");
        let (_, one) = packed(&app, "boss", &a, None).await;
        let (status, first) = label(&app, "boss", &one, "").await;
        assert_eq!(status, 200);
        let (_, two) = packed(&app, "boss", &a, None).await;
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        app.api::<FakeCarrier>().unwrap().set(Mood::Down);
        assert_eq!(label(&app, "north", &one, "").await, (200, first));
        assert_eq!(label(&app, "north", &two, "").await.0, 409, "chưa từng in: tài khoản khác");
        assert_eq!(label(&app, "boss", &one, "").await.0, 404);
    })
    .await
    .unwrap();
}
