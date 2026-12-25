//! Hai lệnh trao slug cho nhau cùng lúc (a → b, b → a). Mỗi lệnh chờ slug mà lệnh kia đang giữ nên PostgreSQL phải huỷ một bên
//! (deadlock); bên bị huỷ chạy lại và người gọi nhận câu trả lời bình thường, không phải 500. Không thứ tự nào cho lệnh nào
//! xong được (muốn lấy b thì b phải trống trước), nên đáp án duy nhất đúng là cả hai 409. SQLite ghi lần lượt: cùng kết quả.

use std::time::Duration;

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::authors::Author;
use crate::org_tests::{app, call, entry, id, made, publish};
use crate::service::Entry;
use crate::terms_model::Term;

/// Số lần thử: hai lệnh được thả cùng lúc nhưng vẫn có lần không chồng lên nhau.
const ROUNDS: usize = 4;

type Request = (&'static str, String, Option<Value>);

/// Gửi hai lệnh cùng lúc, nhiều lần; cả hai phải trả 409 `code`. `hold` khoá các dòng mà hai lệnh khoá đầu tiên: khi cả hai đã
/// xếp hàng thì thả, để chúng chạy phần ghi slug cùng lúc.
async fn collide(app: &TestApp, code: &str, requests: [Request; 2], hold: impl AsyncFn(&TenantTx)) {
    let send =
        async |(method, uri, body): &Request| call(app, method, uri, "boss", body.clone()).await;
    for round in 0..ROUNDS {
        let gate = app.default_tenant().db().begin_write().await.unwrap();
        hold(&gate).await;
        let open = async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            gate.commit().await.unwrap();
        };
        let (first, second, ()) = tokio::join!(send(&requests[0]), send(&requests[1]), open);
        for (status, answer) in [first, second] {
            assert_eq!(status, StatusCode::CONFLICT, "lần {round}: {answer}");
            assert_eq!(answer["code"], code, "lần {round}");
        }
    }
}

fn uuids(ids: &[String; 2]) -> [Uuid; 2] {
    [0, 1].map(|index| Uuid::parse_str(&ids[index]).unwrap())
}

#[tokio::test]
async fn hai_chuyen_muc_trao_slug() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let text =
            |slug: &str| json!({"translations": [{"locale": "vi", "name": slug, "slug": slug}]});
        let mut ids = [String::new(), String::new()];
        for (made_id, slug) in ids.iter_mut().zip(["a", "b"]) {
            let mut body = text(slug);
            body["kind"] = json!("category");
            *made_id = id(&made(&app, "/terms", "boss", body).await);
        }
        let patch =
            |index: usize, slug| ("PATCH", format!("/terms/{}", ids[index]), Some(text(slug)));
        let rows = uuids(&ids);
        collide(&app, "content.term_slug_taken", [patch(0, "b"), patch(1, "a")], async |gate| {
            gate.find::<Term>().filter(Term::ID.is_in(rows)).for_update().all().await.unwrap();
        })
        .await;
    })
    .await
    .unwrap();
}

/// Bản nháp trao slug; rồi hai bài đã đổi slug cho nhau (qua một slug tạm) cùng đăng lại.
#[tokio::test]
async fn hai_bai_trao_slug_va_cung_dang() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let mut ids = [String::new(), String::new()];
        for (made_id, slug) in ids.iter_mut().zip(["a", "b"]) {
            *made_id = id(&entry(&app, "boss", None, "post", slug, slug).await);
            publish(&app, "boss", made_id).await;
        }
        let rows = uuids(&ids);
        let hold = async |gate: &TenantTx| {
            gate.find::<Entry>().filter(Entry::ID.is_in(rows)).for_update().all().await.unwrap();
        };
        let patch = |index: usize, slug: &str| {
            ("PATCH", format!("/entries/{}", ids[index]), Some(json!({"slug": slug})))
        };
        collide(&app, "content.slug_taken", [patch(0, "b"), patch(1, "a")], hold).await;

        for (method, uri, body) in [patch(0, "tam"), patch(1, "a"), patch(0, "b")] {
            let (status, answer) = call(&app, method, &uri, "boss", body).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
        let post = |index: usize| ("POST", format!("/entries/{}/publish", ids[index]), None);
        collide(&app, "content.slug_taken", [post(0), post(1)], hold).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_tac_gia_trao_slug() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let mut ids = [String::new(), String::new()];
        for (made_id, slug) in ids.iter_mut().zip(["a", "b"]) {
            let body = json!({"name": slug, "slug": slug});
            *made_id = id(&made(&app, "/authors", "boss", body).await);
        }
        let patch = |index: usize, slug: &str| {
            ("PATCH", format!("/authors/{}", ids[index]), Some(json!({"slug": slug})))
        };
        let rows = uuids(&ids);
        collide(&app, "content.author_conflict", [patch(0, "b"), patch(1, "a")], async |gate| {
            gate.find::<Author>().filter(Author::ID.is_in(rows)).for_update().all().await.unwrap();
        })
        .await;
    })
    .await
    .unwrap();
}
