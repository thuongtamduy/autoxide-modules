//! Hồ sơ nghi trùng: lượt kiểm sáng đánh dấu / gỡ dấu đúng, thông báo tới đúng nhóm người, tối đa một tin mỗi ngày, không mang dữ liệu của ai.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::{Notification, Recipient};

use super::*;
use crate::duplicates::check;
use crate::entity::{Contact, Customer};

#[tokio::test]
async fn luot_kiem_tu_sua_dau() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let ada = customer(&app, "boss", json!({"name": "Ada", "email": "ada@example.com"})).await;
        let mut more = Vec::new();
        for name in ["B", "C", "D"] {
            let body = json!({"name": name, "email": format!("{name}@example.com")});
            more.push(uuid(&customer(&app, "boss", body).await));
        }
        ok(&app, "PATCH", "/me", "lan", Some(json!({"name": "Lan", "email": "ada@example.com"})))
            .await;
        // Như sau một lượt gộp khách thuê: dòng khách sang mà không giữ được email của mình.
        let tenant = app.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        write
            .delete::<Contact>()
            .filter(Contact::CUSTOMER_ID.is_in(more.clone()))
            .exec()
            .await
            .unwrap();
        let claim = Contact {
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            kind: "email".to_owned(),
            value: "b@example.com".to_owned(),
            customer_id: uuid(&ada),
            self_typed: false,
        };
        write.insert(claim).exec().await.unwrap();
        write.commit().await.unwrap();
        check(&tenant).await.unwrap();
        let marked = names(&ok(&app, "GET", "?duplicates=true", "boss", None).await);
        assert_eq!(marked, ["Lan", "B"]);
        // Ada đổi email: Lan giữ được email đó và hết nghi trùng ở lượt sau. Dòng thừa ở Ada cũng được nhả.
        ok(&app, "PATCH", &format!("/{ada}"), "boss", Some(json!({"email": "moi@example.com"})))
            .await;
        check(&tenant).await.unwrap();
        assert_eq!(ok(&app, "GET", "?duplicates=true", "boss", None).await, json!([]));
        let held: i64 = tenant.db().read_latest().find::<Contact>().count().await.unwrap();
        assert_eq!(held, 5);
        assert!(rows::<Customer>(&app).await.iter().all(|row| row.duplicate_since.is_none()));
        // Chạy lại không đổi phiên bản của ai.
        let before = rows::<Customer>(&app).await;
        check(&tenant).await.unwrap();
        assert_eq!(rows::<Customer>(&app).await, before);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bao_nguoi_gop_duoc_moi_ngay_mot_tin() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        app.clock().set(Timestamp::parse_rfc3339("2026-12-22T03:00:00Z").unwrap());
        settle(&app).await;
        let notifier = app.api::<FakeNotifier>().unwrap();
        assert!(notifier.sent().is_empty(), "nothing waits");
        customer(&app, "boss", json!({"name": "Ada", "email": "ada@example.com"})).await;
        ok(&app, "PATCH", "/me", "lan", Some(json!({"name": "Lan", "email": "ada@example.com"})))
            .await;
        // Sang ngày hôm sau; lượt của các khách thuê trải trong nửa giờ.
        for step in [24 * 60, 31] {
            app.clock().advance(Duration::from_mins(step));
            settle(&app).await;
        }
        let sent = notifier.sent();
        let [Notification { kind, recipient: Recipient::HoldersAcross(group), link, .. }] =
            &sent[..]
        else {
            panic!("{sent:?}")
        };
        assert_eq!(
            (kind.as_str(), group.permission.as_str()),
            ("customers.duplicates_waiting", "customers.merge")
        );
        assert_eq!(link.as_deref(), Some("/customers?duplicates=true"));
        assert!(
            !format!("{sent:?}").contains("Lan") && !format!("{sent:?}").contains("example.com")
        );
        // Hôm sau vẫn còn nghi trùng nhưng không có gì mới: không nhắc lại.
        for step in [48 * 60, 31] {
            app.clock().advance(Duration::from_mins(step));
            settle(&app).await;
        }
        assert_eq!(notifier.sent().len(), 1);
    })
    .await
    .unwrap();
}
