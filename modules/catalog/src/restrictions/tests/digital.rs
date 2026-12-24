//! Hàng số bị ẩn vì lý do pháp lý: người đã mua cũng không tải được tới khi gỡ ẩn. Và bản đã đăng, chứng cứ không mang tên hay ID file bán.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::ErrorKind;
use autoxide_kernel::tenancy::{OrgId, root_of};
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use super::*;
use crate::api::{Catalog, DigitalPurchase, DigitalUpdates};
use crate::digital::tests::{app, book, give, goods};
use crate::restrictions::entity::RestrictionContent;
use crate::tests::{Tree, id, ok};
use crate::versions::entity::Version;

#[tokio::test]
async fn nguoi_da_mua_cung_khong_tai_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tree = Tree::planned(root_of(app.default_tenant().id())).plant(&app, None).await;
        let made = ok(&app, "POST", "/products", Some(book("Sổ tay", "ST"))).await;
        let uri = format!("/products/{}", id(&made));
        give(&app, &made, b"%PDF-1.4 mot", None).await;
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        let bought: Vec<Uuid> = goods(&app, &made).await.files.iter().map(|one| one.id).collect();
        let catalog = app.api::<dyn Catalog>().unwrap();
        let tenant = app.default_tenant();
        // (số file tải được, mở được không) khi mua ở `org`.
        let can = async |org: Option<OrgId>| {
            let mut purchase = DigitalPurchase::new(&bought, DigitalUpdates::NewerVersions);
            if let Some(org) = org {
                purchase = purchase.sold_at(org);
            }
            let listed = catalog.digital_downloads(&tenant, purchase).await.unwrap().len();
            let opened = catalog.open_digital_file(&tenant, purchase, bought[0]).await;
            if let Err(error) = &opened {
                assert_eq!(error.code(), "catalog.public_restricted");
                assert_eq!(error.kind(), ErrorKind::UnavailableForLegalReasons);
            }
            assert_eq!(listed == 1, opened.is_ok());
            opened.is_ok()
        };
        assert!(can(None).await);
        let whole = restrict(&app, &uri, complaint()).await;
        assert_eq!((can(None).await, can(Some(tree.b)).await), (false, false));
        lift(&app, &whole).await;
        assert!(can(None).await, "quyền tải còn nguyên sau khi gỡ ẩn");
        // Chỉ ẩn ở A: người mua ở B tải tiếp được, ở A thì không; không biết mua ở đâu thì chặn.
        let mut only_a = complaint();
        only_a["org_id"] = json!(tree.a.as_uuid());
        restrict(&app, &uri, only_a).await;
        assert_eq!(
            (can(Some(tree.b)).await, can(Some(tree.a1)).await, can(None).await),
            (true, false, false)
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ban_da_dang_khong_mang_file_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(book("Sổ tay", "ST"))).await;
        let uri = format!("/products/{}", id(&made));
        let (one, first) = give(&app, &made, b"%PDF-1.4 mot", None).await;
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        // Thêm một file là đổi thứ trang công khai nói (số file, dung lượng): có bản mới.
        let (two, second) = give(&app, &made, b"%PDF-1.4 phu luc dai hon", None).await;
        restrict(&app, &uri, complaint()).await;
        crate::tests::closing::settle(&app).await;
        let tenant = app.default_tenant();
        let read = tenant.db().read_latest();
        let versions = read.find::<Version>().all().await.unwrap();
        assert_eq!(versions.len(), 2);
        let evidence = read.find::<RestrictionContent>().all().await.unwrap();
        let mut kept: Vec<String> = versions.into_iter().filter_map(|row| row.content).collect();
        assert_eq!(kept.iter().filter(|text| text.contains("\"file_count\":2")).count(), 1);
        kept.extend(evidence.into_iter().filter_map(|row| row.content));
        assert_eq!(kept.len(), 3);
        for text in &kept {
            for (file, row) in [(&one, &first), (&two, &second)] {
                for secret in ["file_id", "id", "item_id", "name", "sha256"] {
                    let value = row[secret].as_str().unwrap();
                    assert!(!text.contains(value), "{secret} {value}: {text}");
                }
                assert!(!text.contains(file.as_str()));
            }
        }
    })
    .await
    .unwrap();
}
