//! Dữ liệu về người (`people.rs`): bản xuất đủ mọi thứ một tài khoản làm, người không có tài khoản (hồ sơ tác giả khách
//! mời) xuất / xoá được qua sổ của kernel — khi module bật lẫn khi tắt — và dấu của người bị xoá không còn ở bảng nào.
//! Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::privacy::Subject;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::ai_label::EntryAi;
use crate::org_tests::{call, id, made};
use crate::publish_tests::payloads;
use crate::schedules_tests::{PUBLISHER, at};

const ADA: u128 = 0xada;

fn users(builder: autoxide_testkit::TestAppBuilder<'_>) -> autoxide_testkit::TestAppBuilder<'_> {
    builder.user("ada", ADA, &PUBLISHER).user("eve", 0xe7e, &PUBLISHER)
}

async fn subject(app: &TestApp, subject: &Subject) -> Value {
    let all = app.modules().personal_data();
    let found = all.subjects().export(&app.default_tenant(), subject).await.unwrap();
    serde_json::to_value(found).unwrap()
}

async fn erase(app: &TestApp, subject: &Subject) {
    let all = app.modules().personal_data();
    all.subjects().erase(&app.default_tenant(), subject).await.unwrap();
}

/// Bản xuất có hồ sơ tác giả, mục đã tạo, lịch đã hẹn, yêu cầu duyệt đã gửi — chỉ của người đó.
#[tokio::test]
async fn xuat_du_thu_mot_tai_khoan_da_lam() {
    TestDatabase::run(async |test| {
        let app = users(TestApp::builder(test)).module(crate::module()).build().await.unwrap();
        for who in ["ada", "eve"] {
            let new = json!({"kind": "post", "locale": "vi", "title": format!("Bài của {who}")});
            let post = id(&made(&app, "/entries", who, new).await);
            made(&app, &format!("/entries/{post}/request-review"), who, json!({})).await;
            let when = json!({"action": "publish", "run_at": at(60)});
            made(&app, &format!("/entries/{post}/schedules"), who, when).await;
        }
        // `ada` lưu một phiên bản của bài người khác: chỉ là việc của `ada`, tiêu đề bài đó thì không.
        let other = json!({"kind": "post", "locale": "vi", "title": "Bài chung"});
        let other = id(&made(&app, "/entries", "eve", other).await);
        made(&app, &format!("/entries/{other}/revisions"), "ada", json!({})).await;
        let user = Uuid::from_u128(ADA);
        made(&app, "/authors", "eve", json!({"name": "Ada", "user_id": user})).await;
        let people = crate::people::People::offline();
        let tenant = app.default_tenant();
        let export = autoxide_kernel::privacy::PersonalData::export(&people, &tenant, user);
        let export = export.await.unwrap();
        for (part, field, value) in [
            ("authors", "name", json!("Ada")),
            ("entries", "title", json!("Bài của ada")),
            ("schedules", "action", json!("publish")),
        ] {
            assert_eq!(export[part].as_array().unwrap().len(), 1, "{export}");
            assert_eq!(export[part][0][field], value, "{export}");
        }
        assert_eq!(export["review_requests"][0]["entry_id"], export["entries"][0]["id"]);
        let saved = export["revisions"].as_array().unwrap();
        assert!(saved.iter().any(|row| row["entry_id"] == json!(other)), "{export}");
        assert!(!export.to_string().contains("eve"), "{export}");
        assert!(!export.to_string().contains("Bài chung"), "{export}");
    })
    .await
    .unwrap();
}

/// Từng cột do module tự ghi từ người đang gọi đều được nêu cho lượt quét mỗi đêm của `privacy`, và thôi nêu khi đã bỏ dấu. Tài khoản mà người quản lý gõ vào hồ sơ tác giả thì không nêu: không ai kiểm nó có thật.
#[tokio::test]
async fn neu_moi_nguoi_con_dau() {
    use crate::entity::Entry;
    use crate::revisions::Revision;
    use crate::schedules::Schedule;
    TestDatabase::run(async |test| {
        let app = users(TestApp::builder(test)).module(crate::module()).build().await.unwrap();
        let new = json!({"kind": "post", "locale": "vi", "title": "Bài"});
        let post = id(&made(&app, "/entries", "ada", new).await);
        let (status, answer) =
            call(&app, "PATCH", &format!("/entries/{post}"), "eve", Some(json!({"title": "Khác"})))
                .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        made(&app, &format!("/entries/{post}/request-review"), "ada", json!({})).await;
        let when = json!({"action": "publish", "run_at": at(60)});
        made(&app, &format!("/entries/{post}/schedules"), "eve", when).await;
        made(&app, "/authors", "ada", json!({"name": "Gõ tay", "user_id": Uuid::from_u128(0x404)}))
            .await;
        let (people, tenant) = (crate::people::People::offline(), app.default_tenant());
        let mut known = [ADA, 0xe7e].map(Uuid::from_u128);
        known.sort_unstable();
        assert_eq!(modules_common::people_check::listed(&people, &tenant).await.unwrap(), known);
        modules_common::person_marks!(people, tenant, [
            Entry[ID] CREATED_BY,
            Revision[ID] CREATED_BY,
            Schedule[ID] CREATED_BY,
            EntryAi[ENTRY_ID] REVIEW_REQUESTED_BY,
        ]);
    })
    .await
    .unwrap();
}

/// Tác giả khách mời không có tài khoản: tra theo id hồ sơ thì xuất được, xoá được (gỡ khỏi bài, có event), gọi lại vẫn
/// xong. Email / số điện thoại: module không giữ.
#[tokio::test]
async fn nguoi_khong_co_tai_khoan() {
    TestDatabase::run(async |test| {
        let app = users(TestApp::builder(test)).module(crate::module()).build().await.unwrap();
        let guest = json!({"name": "Khách mời", "bio": "Đầu bếp", "slug": "khach-moi"});
        let guest = id(&made(&app, "/authors", "ada", guest).await);
        let other = id(&made(&app, "/authors", "ada", json!({"name": "Người khác"})).await);
        let new = json!({"kind": "post", "locale": "vi", "title": "Bếp"});
        let post = id(&made(&app, "/entries", "ada", new).await);
        let uri = format!("/entries/{post}/authors");
        let both = json!({"author_ids": [guest, other]});
        assert_eq!(call(&app, "PUT", &uri, "ada", Some(both)).await.0, StatusCode::OK);

        let person = Subject::Contact(Uuid::parse_str(&guest).unwrap());
        let found = subject(&app, &person).await.to_string();
        assert!(found.contains("Khách mời") && found.contains("Đầu bếp"), "{found}");
        assert!(!found.contains("Người khác"), "{found}");
        let email = Subject::Email("khach@example.com".to_owned());
        assert!(!subject(&app, &email).await.to_string().contains("Khách mời"));
        erase(&app, &email).await;
        for _ in 0..2 {
            erase(&app, &person).await;
        }
        assert!(!subject(&app, &person).await.to_string().contains("Khách mời"));
        let (_, left) = call(&app, "GET", &uri, "ada", None).await;
        assert_eq!(left["data"].as_array().unwrap().len(), 1, "{left}");
        assert_eq!(left["data"][0]["id"], json!(other));
        assert_eq!(payloads(&app, "content.author_deleted").await.len(), 1);
    })
    .await
    .unwrap();
}

/// Module bị tắt vẫn trả lời và xoá theo yêu cầu.
#[tokio::test]
async fn module_tat_van_xuat_va_xoa() {
    TestDatabase::run(async |test| {
        let on = users(TestApp::builder(test))
            .module(crate::support_tests::Auth)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let guest = id(&made(&on, "/authors", "ada", json!({"name": "Khách mời"})).await);
        drop(on);
        let off = users(TestApp::builder(test))
            .module(crate::support_tests::Auth)
            .module_turned_off(crate::module())
            .build()
            .await
            .unwrap();
        let person = Subject::Contact(Uuid::parse_str(&guest).unwrap());
        assert!(subject(&off, &person).await.to_string().contains("Khách mời"));
        erase(&off, &person).await;
        assert!(!subject(&off, &person).await.to_string().contains("Khách mời"));
    })
    .await
    .unwrap();
}

/// Xoá tài khoản: khoá API đã tạo mục cũng bị bỏ (nối được mọi mục của một người với nhau); mục của người khác giữ nguyên.
#[tokio::test]
async fn xoa_tai_khoan_bo_ca_khoa_api_da_tao() {
    use autoxide_kernel::access::Principal;
    use autoxide_kernel::event::{Delivered, EventHandler as _};
    TestDatabase::run(async |test| {
        let key = |user: u128| {
            Principal::new(Uuid::from_u128(user), PUBLISHER.map(str::to_owned))
                .via_api_key(Uuid::from_u128(user + 1))
        };
        let app = TestApp::builder(test)
            .principal("ada", key(ADA))
            .principal("eve", key(0xe7e))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for who in ["ada", "eve"] {
            let new = json!({"kind": "post", "locale": "vi", "title": who});
            made(&app, "/entries", who, new).await;
        }
        let tenant = app.default_tenant();
        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": Uuid::from_u128(ADA)}}),
        );
        crate::people::People::offline().handle(&deleted).await.unwrap();
        let rows = tenant.db().read_latest().find::<EntryAi>().all().await.unwrap();
        let keys: Vec<Uuid> = rows.iter().filter_map(|row| row.creator_key_id).collect();
        assert_eq!((rows.len(), keys), (2, vec![Uuid::from_u128(0xe7e + 1)]));
    })
    .await
    .unwrap();
}

/// Xoá tài khoản đúng lúc agent sửa bài và biên tập viên đặt tác giả: không bên nào kẹt khoá (mọi bên khoá mục trước, dòng
/// nhãn AI và hồ sơ tác giả sau), mọi lệnh đều xong.
#[tokio::test]
async fn xoa_tai_khoan_cung_luc_voi_lenh_ghi() {
    use autoxide_kernel::access::{ActorKind, Principal};
    use autoxide_kernel::event::{Delivered, EventHandler as _};
    TestDatabase::run(async |test| {
        let agent = Principal::new(Uuid::from_u128(5), PUBLISHER.map(str::to_owned))
            .via_api_key(Uuid::from_u128(50))
            .with_actor_kind(ActorKind::Agent);
        let builder = users(TestApp::builder(test)).principal("bot", agent);
        let app = builder.module(crate::module()).build().await.unwrap();
        let user = Uuid::from_u128(ADA);
        let deleted = Delivered::new(
            app.default_tenant(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": user}}),
        );
        for round in 0..8 {
            let new = json!({"kind": "post", "locale": "vi", "title": format!("Bài {round}")});
            let edited = id(&made(&app, "/entries", "ada", new.clone()).await);
            let signed = id(&made(&app, "/entries", "ada", new).await);
            let profile = json!({"name": format!("Ada {round}"), "user_id": user});
            let author = id(&made(&app, "/authors", "eve", profile).await);
            let (edit, sign) = (format!("/entries/{edited}"), format!("/entries/{signed}/authors"));
            let (forgotten, edit, sign) = tokio::join!(
                async { crate::people::People::offline().handle(&deleted).await },
                call(&app, "PATCH", &edit, "bot", Some(json!({"title": "Máy sửa"}))),
                call(&app, "PUT", &sign, "eve", Some(json!({"author_ids": [author]}))),
            );
            forgotten.unwrap();
            assert_eq!(edit.0, StatusCode::OK, "{}", edit.1);
            // Hồ sơ vừa bị xoá trước thì 404; không bao giờ là lỗi máy chủ.
            assert!([StatusCode::OK, StatusCode::NOT_FOUND].contains(&sign.0), "{}", sign.1);
            let (_, left) = call(&app, "GET", &sign_uri(&signed), "eve", None).await;
            assert_eq!(left["data"], json!([]), "không còn dòng nối tới hồ sơ đã xoá");
        }
    })
    .await
    .unwrap();
}

fn sign_uri(entry: &str) -> String {
    format!("/entries/{entry}/authors")
}
