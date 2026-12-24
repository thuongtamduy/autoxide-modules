//! File CSV của bản tin: xuất kèm bằng chứng đồng ý, nhập qua đúng luật của `import`; quyền, nhánh, khách.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_testkit::TestResponse;
use modules_common::csv::Table;
use serde_json::{Value, json};
use uuid::Uuid;

use super::kit::SqlQueries as _;
use super::newsletter::{ADA, ALL, API, Site, rows, with_mailer};
use super::*;
use crate::newsletter::entity::{Consent, Subscriber, Subscription};

const COLUMNS: [&str; 12] = [
    "email",
    "name",
    "locale",
    "status",
    "subscribed_at",
    "consent_text",
    "consent_version",
    "consent_source",
    "consented_at",
    "confirmed_at",
    "unsubscribed_at",
    "subscription_id",
];

async fn export(app: &TestApp, who: &str, list: Uuid, query: &str) -> TestResponse {
    let uri = format!("{API}/lists/{list}/subscribers/export{query}");
    app.get(&uri).token(who).send().await.unwrap()
}

fn read(answer: &TestResponse) -> Table {
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    Table::read(&answer.text(), &COLUMNS, &COLUMNS, 100).unwrap()
}

fn emails(answer: &TestResponse) -> Vec<String> {
    read(answer).rows().filter_map(|row| row.cell("email")).collect()
}

fn file(csv: &str, dry_run: bool) -> Value {
    json!({
        "csv": csv, "consent_source": "Phiếu giấy ở quầy", "consent_text": "Đồng ý nhận tin.",
        "consented_at": "2026-12-01T00:00:00Z", "dry_run": dry_run,
    })
}

#[tokio::test]
async fn xuat_kem_bang_chung_dong_y_va_ghi_nhat_ky() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (weekly, other) = (site.list("weekly").await, site.list("other").await);
        site.join(ADA, &["weekly"]).await;
        site.join("khac@example.com", &["other"]).await;
        let import = format!("{API}/lists/{weekly}/import");
        let person = json!({"email": "bob@example.com", "name": "=HYPERLINK(\"http://x\")"});
        let body = json!({"consent_source": "Phiếu", "consent_text": "Tôi đồng ý.", "consented_at": "2026-12-01T00:00:00Z", "subscribers": [person]});
        site.done(&import, body).await;
        site.done(&format!("{API}/refusals"), json!({"email": ADA, "channel": "phone", "list_ids": [weekly]})).await;

        let answer = export(&site.app, "boss", weekly, "").await;
        assert_eq!(answer.header("cache-control"), "no-store");
        // Chữ người lạ gõ không chạy được như công thức.
        assert!(answer.text().contains("\"'=HYPERLINK("), "{}", answer.text());
        let table = read(&answer);
        let row = |email: &str| {
            let of = |row: &modules_common::csv::Row<'_>| row.cell("email").as_deref() == Some(email);
            table.rows().find(of).unwrap()
        };
        assert_eq!(table.len(), 2);
        let ada = row(ADA);
        // Người đã rời: bằng chứng là lời ĐỒNG Ý, không phải dòng từ chối ghi sau.
        assert_eq!(ada.cell("status").as_deref(), Some("unsubscribed"));
        assert!(ada.cell("consent_text").is_some() && ada.cell("unsubscribed_at").is_some());
        assert_eq!(ada.cell("consent_version").as_deref(), Some("1"));
        let bob = row("bob@example.com");
        assert_eq!(bob.cell("name").as_deref(), Some("=HYPERLINK(\"http://x\")"));
        assert_eq!(bob.cell("consent_text").as_deref(), Some("Tôi đồng ý."));
        assert_eq!(bob.cell("consent_source").as_deref(), Some("Phiếu"));
        assert!(bob.cell("consented_at").unwrap().starts_with("2026-12-01"));

        assert_eq!(emails(&export(&site.app, "boss", weekly, "?status=subscribed").await), ["bob@example.com"]);
        assert!(emails(&export(&site.app, "boss", weekly, "?to=2026-01-01T00:00:00Z").await).is_empty());
        assert_eq!(emails(&export(&site.app, "boss", other, "").await), ["khac@example.com"]);
        for wrong in ["?status=la", "?from=hom-qua", "?email=x"] {
            let answer = export(&site.app, "boss", weekly, wrong).await;
            assert!(answer.status_code().is_client_error(), "{wrong}: {}", answer.text());
        }

        // Đã đòi xoá dữ liệu thì không còn trong file nào.
        site.done(&format!("{API}/data/erase"), json!({"email": "bob@example.com"})).await;
        assert_eq!(emails(&export(&site.app, "boss", weekly, "").await), [ADA]);

        let read = autoxide_testkit::all_tenants(site.app.database()).read();
        // raw-sql: nhật ký của kernel không có record.
        let log: Vec<(String,)> = read
            .sql("SELECT CAST(payload AS TEXT) FROM kernel_events WHERE name = 'kernel.sensitive_data_read'")
            .all()
            .await
            .unwrap();
        let exports = log.iter().filter(|(row,)| row.contains("engage.newsletter_export"));
        assert_eq!(exports.count(), 5, "{log:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhap_file_chay_thu_loi_theo_dong_va_khong_trung() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        for email in [ADA, "gone@example.com"] {
            site.join(email, &["weekly"]).await;
        }
        site.done(&format!("{API}/refusals"), json!({"email": "gone@example.com", "channel": "phone"})).await;
        let import = format!("{API}/lists/{weekly}/import-file");
        let count = async || rows::<Subscription>(&site.app).await.len();
        let before = count().await;

        // Dòng sai: không ghi ai, lỗi nêu đúng dòng và cột.
        let wrong = "email;name;locale\nn1@example.com;N1;vi\nkhông-phải-email;N2;vi\n\nn3@example.com;N3;xx\n";
        let answer = site.post(&import, Some("boss"), file(wrong, false)).await;
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let answer = answer.json();
        let fields: Vec<&str> =
            answer["errors"].as_array().unwrap().iter().map(|one| one["field"].as_str().unwrap()).collect();
        assert_eq!(fields, ["lines.3.email", "lines.5.locale"], "{answer}");
        for (csv, field) in [
            ("", "lines.1"),
            ("email\n", "csv"),
            // Cột của file xuất: từ chối, không lờ đi.
            ("email,consent_text\na@example.com,x", "lines.1"),
            ("email\n\"a@example.com", "lines.2"),
            ("email\na@example.com,b", "lines.2"),
        ] {
            let answer = site.post(&import, Some("boss"), file(csv, false)).await.json();
            assert_eq!(answer["errors"][0]["field"], field, "{csv:?}: {answer}");
        }
        let many: String = (0..5_001).map(|n| format!("n{n}@example.com\n")).collect();
        let answer = site.post(&import, Some("boss"), file(&format!("email\n{many}"), true)).await;
        assert_eq!(answer.json()["errors"][0]["field"], "csv");
        let mut no_proof = file("email\nn1@example.com", false);
        no_proof["consent_text"] = json!("");
        let answer = site.post(&import, Some("boss"), no_proof).await.json();
        assert_eq!(answer["errors"][0]["field"], "consent_text", "{answer}");
        assert_eq!(count().await, before);

        let csv = "\u{feff}Email,Name\r\nN1@example.com,\"'=1+1\"\r\nn1@example.com,Lặp\r\ngone@example.com,\r\nada@example.com,\r\n";
        let wanted = json!({"added": 1, "already_subscribed": 1, "refused": 1});
        assert_eq!(site.done(&import, file(csv, true)).await, wanted);
        assert_eq!(count().await, before);
        assert_eq!(site.done(&import, file(csv, false)).await, wanted);
        assert_eq!(count().await, before + 1);
        let again = site.done(&import, file(csv, false)).await;
        assert_eq!(again, json!({"added": 0, "already_subscribed": 2, "refused": 1}));
        assert_eq!(count().await, before + 1);

        let people: Vec<Subscriber> = rows(&site.app).await;
        let n1 = people.iter().find(|person| person.email == "n1@example.com").unwrap();
        assert_eq!(n1.name.as_deref(), Some("=1+1"));
        let log: Vec<Consent> = rows(&site.app).await;
        let proof: Vec<_> = log.iter().filter(|row| row.action == "imported").collect();
        assert_eq!(proof.len(), 1);
        assert_eq!(proof[0].source.as_deref(), Some("Phiếu giấy ở quầy"));
        assert_eq!(proof[0].actor_id, Some(Uuid::from_u128(1)));
    })
    .await
    .unwrap();
}

/// Quá một lô ghi (1.000 người): mọi lô đều vào, cộng đúng, chạy lại không thêm ai.
#[tokio::test]
async fn nhap_file_nhieu_lo() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        let import = format!("{API}/lists/{weekly}/import-file");
        let lines: String = (0..1_100).map(|n| format!("n{n}@example.com\n")).collect();
        let csv = format!("email\n{lines}");
        assert_eq!(site.done(&import, file(&csv, false)).await["added"], 1_100);
        let again = site.done(&import, file(&csv, false)).await;
        assert_eq!(again, json!({"added": 0, "already_subscribed": 1_100, "refused": 0}));
        // Xuất cũng đọc theo lô.
        let answer = export(&site.app, "boss", weekly, "").await;
        assert_eq!(answer.text().lines().count(), 1_101);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dung_quyen_dung_nhanh_dung_khach() {
    TestDatabase::run(async |test| {
        let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let (builder, mailer) = with_mailer(test);
        let every: Vec<_> = ALL[..5].iter().map(|name| (*name, Scope::Subtree)).collect();
        let app = builder
            .tenant("b")
            .user("boss", 1, &ALL)
            .user("reader", 4, &["engage.newsletter.read"])
            .user("exporter", 5, &["engage.newsletter.export"])
            .member("north", 2, north, &every)
            .member("south", 3, south, &every)
            .user_in("b", "stranger", 9, &ALL)
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant().id();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let top = OrgTree::insert_root(&write, tenant).await.unwrap();
        for unit in [north, south] {
            OrgTree::insert(&write, tenant, unit, top, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let site = Site { app, mailer };
        let new = json!({"key": "bac", "name": "Bắc", "locale": "vi", "consent_text": "Đồng ý."});
        let list = site.done_by("north", &format!("{API}/lists"), new).await;
        let list: Uuid = list["id"].as_str().unwrap().parse().unwrap();
        let import = format!("{API}/lists/{list}/import-file");
        site.done_by("north", &import, file("email\nbi-mat@example.com", false)).await;

        for who in ["north", "boss", "exporter"] {
            assert_eq!(
                emails(&export(&site.app, who, list, "").await),
                ["bi-mat@example.com"],
                "{who}"
            );
        }
        for (who, status) in [
            ("reader", StatusCode::FORBIDDEN),
            ("south", StatusCode::NOT_FOUND),
            ("stranger", StatusCode::NOT_FOUND),
        ] {
            let answer = export(&site.app, who, list, "").await;
            assert_eq!(answer.status_code(), status, "{who}");
            assert!(!answer.text().contains("bi-mat"), "{who}: {}", answer.text());
        }
        let nobody = site.app.get(&format!("{API}/lists/{list}/subscribers/export")).send().await;
        assert_eq!(nobody.unwrap().status_code(), StatusCode::UNAUTHORIZED);
        // Chạy thử cũng phải có quyền: không thì nó cho biết ai đang trong danh sách.
        for dry_run in [true, false] {
            for (who, status) in [
                ("reader", StatusCode::FORBIDDEN),
                ("exporter", StatusCode::FORBIDDEN),
                ("south", StatusCode::NOT_FOUND),
                ("stranger", StatusCode::NOT_FOUND),
            ] {
                let answer =
                    site.post(&import, Some(who), file("email\nx@example.com", dry_run)).await;
                assert_eq!(answer.status_code(), status, "{who}: {}", answer.text());
            }
        }
    })
    .await
    .unwrap();
}
