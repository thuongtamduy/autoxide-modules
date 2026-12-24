//! Test trang cha con: tạo dưới cha, địa chỉ tính sẵn (nháp và đã đăng), đổi slug kéo theo cây con, chuyển trang (chặn
//! vòng, giới hạn cấp, `If-Match`, quyền), luật "cha đã đăng", xoá trang còn con, lọc danh sách theo cha, ghi đồng
//! thời, cách ly khách. Chạy trên SQLite và PostgreSQL như mọi test của module.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, leak_check};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::publish::Published;
use crate::tests::{create, events};

const PUBLISHER: [&str; 5] =
    ["content.read", "content.write", "content.delete", "content.publish", "content.manage"];
const ADA: u128 = 0xada;
const CAM: u128 = 0xca3;

/// `ada` có mọi quyền, kể cả đăng; `cam` đọc, viết, xoá nhưng không đăng.
async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", ADA, &PUBLISHER)
        .user("cam", CAM, &["content.read", "content.write", "content.delete"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Một trang của `ada` (tiếng Việt), dưới `parent` nếu có. Trả `(id, ETag)`.
async fn page(app: &TestApp, slug: &str, parent: Option<&str>) -> (String, String) {
    let mut body = json!({"kind": "page", "locale": "vi", "title": slug, "slug": slug});
    if let Some(parent) = parent {
        body["parent_id"] = json!(parent);
    }
    let (status, created) = create(app, "ada", body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let data = &created["data"];
    (data["id"].as_str().unwrap().to_owned(), etag_of(data))
}

fn etag_of(data: &Value) -> String {
    format!("\"{}\"", data["version"].as_str().unwrap())
}

async fn get(app: &TestApp, id: &str) -> Value {
    let answer =
        app.get(&format!("/api/v1/content/entries/{id}")).token("ada").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK);
    answer.json()["data"].clone()
}

/// `POST /entries/{id}/<action>` (không thân) với `If-Match: *`.
async fn act(app: &TestApp, token: &str, id: &str, action: &str) -> (StatusCode, Value) {
    let answer = app
        .post(&format!("/api/v1/content/entries/{id}/{action}"))
        .token(token)
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

/// `POST /entries/{id}/move` tới `parent` (`None`: lên gốc).
async fn move_to(
    app: &TestApp,
    token: &str,
    id: &str,
    parent: Option<&str>,
    if_match: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = app
        .post(&format!("/api/v1/content/entries/{id}/move"))
        .token(token)
        .json(json!({"parent_id": parent}));
    if let Some(version) = if_match {
        request = request.header("if-match", version);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code(), answer.json())
}

/// Địa chỉ đã đăng của mục `id` (`None`: không đang đăng), đọc thẳng bảng của module.
async fn published_path(app: &TestApp, id: &str) -> Option<String> {
    let id = Uuid::parse_str(id).unwrap();
    let tenant = app.default_tenant();
    let row = tenant
        .db()
        .read()
        .find::<Published>()
        .filter(Published::ENTRY_ID.eq(id))
        .one()
        .await
        .unwrap();
    row.map(|row| row.path)
}

#[tokio::test]
async fn tao_trang_con_co_duong_dan_va_gioi_han_cap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (root, _) = page(&app, "gioi-thieu", None).await;
        assert_eq!(get(&app, &root).await["path"], "/gioi-thieu");
        assert_eq!(get(&app, &root).await["parent_id"], Value::Null);
        let (child, _) = page(&app, "doi-ngu", Some(&root)).await;
        let data = get(&app, &child).await;
        assert_eq!(data["path"], "/gioi-thieu/doi-ngu");
        assert_eq!(data["parent_id"], root);

        // Bài viết ở gốc, địa chỉ là slug của nó; bài viết không có cha.
        let (status, post) =
            create(&app, "ada", json!({"kind": "post", "locale": "vi", "title": "Tin"})).await;
        assert_eq!(status, StatusCode::CREATED, "{post}");
        assert_eq!(post["data"]["path"], "/tin");
        let post_id = post["data"]["id"].as_str().unwrap().to_owned();
        let (status, problem) = create(
            &app,
            "ada",
            json!({"kind": "post", "locale": "vi", "title": "Con", "parent_id": root}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "parent_id", "{problem}");

        // Cha phải là trang có thật, cùng ngôn ngữ.
        for (parent, locale) in
            [(post_id.clone(), "vi"), (Uuid::now_v7().to_string(), "vi"), (root.clone(), "en")]
        {
            let (status, problem) = create(
                &app,
                "ada",
                json!({"kind": "page", "locale": locale, "title": "X", "parent_id": parent}),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(problem["errors"][0]["field"], "parent_id", "{problem}");
        }

        // Tối đa 5 cấp: gioi-thieu (1) / doi-ngu (2) / c3 / c4 / c5; cấp 6 bị từ chối.
        let (c3, _) = page(&app, "c3", Some(&child)).await;
        let (c4, _) = page(&app, "c4", Some(&c3)).await;
        let (c5, _) = page(&app, "c5", Some(&c4)).await;
        assert_eq!(get(&app, &c5).await["path"], "/gioi-thieu/doi-ngu/c3/c4/c5");
        let (status, problem) = create(
            &app,
            "ada",
            json!({"kind": "page", "locale": "vi", "title": "c6", "parent_id": c5}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.tree_too_deep");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_slug_cap_nhat_duong_dan_ca_cay_con() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (a, a_etag) = page(&app, "a", None).await;
        let (b, b_etag) = page(&app, "b", Some(&a)).await;
        let (c, _) = page(&app, "c", Some(&b)).await;
        let answer = app
            .patch(&format!("/api/v1/content/entries/{a}"))
            .token("ada")
            .header("if-match", &a_etag)
            .json(json!({"slug": "aa"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        assert_eq!(answer.json()["data"]["path"], "/aa");
        assert_eq!(get(&app, &b).await["path"], "/aa/b");
        assert_eq!(get(&app, &c).await["path"], "/aa/b/c");
        // Địa chỉ là một phần của mục: phiên bản của trang con đổi theo.
        assert_ne!(etag_of(&get(&app, &b).await), b_etag);

        // Sửa không đổi slug không đụng cây con.
        let before = get(&app, &c).await;
        let a_etag = etag_of(&get(&app, &a).await);
        let answer = app
            .patch(&format!("/api/v1/content/entries/{a}"))
            .token("ada")
            .header("if-match", &a_etag)
            .json(json!({"title": "Tên mới"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        assert_eq!(get(&app, &c).await["version"], before["version"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chuyen_trang_chan_vong_gioi_han_cap_va_if_match() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (a, _) = page(&app, "a", None).await;
        let (b, _) = page(&app, "b", Some(&a)).await;
        let (c, _) = page(&app, "c", Some(&b)).await;
        let (d, d_etag) = page(&app, "d", None).await;

        // Thiếu `If-Match`: 428; phiên bản cũ: 412.
        let (status, _) = move_to(&app, "ada", &d, Some(&a), None).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
        let (status, _) = move_to(&app, "ada", &d, Some(&a), Some("\"1\"")).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);

        // Vòng: dưới chính nó, dưới cháu của nó.
        for parent in [&a, &c] {
            let (status, problem) = move_to(&app, "ada", &a, Some(parent), Some("*")).await;
            assert_eq!(status, StatusCode::CONFLICT, "{problem}");
            assert_eq!(problem["code"], "content.tree_cycle");
        }

        // Chuyển `b` (kèm `c`) sang dưới `d`: địa chỉ cả nhánh đổi, event `content.entry_moved`.
        let (status, moved) = move_to(&app, "ada", &b, Some(&d), Some("*")).await;
        assert_eq!(status, StatusCode::OK, "{moved}");
        assert_eq!(moved["data"]["path"], "/d/b");
        assert_eq!(moved["data"]["parent_id"], d);
        assert_eq!(get(&app, &c).await["path"], "/d/b/c");
        assert!(events(&app).await.contains(&"content.entry_moved".to_owned()));
        // `d` không đổi phiên bản (chỉ nhận con).
        assert_eq!(etag_of(&get(&app, &d).await), d_etag);

        // Lên gốc.
        let (status, moved) = move_to(&app, "ada", &b, None, Some("*")).await;
        assert_eq!(status, StatusCode::OK, "{moved}");
        assert_eq!(moved["data"]["path"], "/b");
        assert_eq!(get(&app, &c).await["path"], "/b/c");

        // Quá 5 cấp: nhánh b / c (2 cấp) vào dưới e1 / e2 / e3 / e4 (4 cấp) thành 6.
        let (e1, _) = page(&app, "e1", None).await;
        let (e2, _) = page(&app, "e2", Some(&e1)).await;
        let (e3, _) = page(&app, "e3", Some(&e2)).await;
        let (e4, _) = page(&app, "e4", Some(&e3)).await;
        let (status, problem) = move_to(&app, "ada", &b, Some(&e4), Some("*")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.tree_too_deep");
        let (status, moved) = move_to(&app, "ada", &b, Some(&e3), Some("*")).await;
        assert_eq!(status, StatusCode::OK, "{moved}");
        assert_eq!(get(&app, &c).await["path"], "/e1/e2/e3/b/c");

        // Bài viết không chuyển vào cây được; cha phải là trang có thật.
        let (_, post) =
            create(&app, "ada", json!({"kind": "post", "locale": "vi", "title": "Tin"})).await;
        let post = post["data"]["id"].as_str().unwrap().to_owned();
        let (status, _) = move_to(&app, "ada", &post, Some(&a), Some("*")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, _) = move_to(&app, "ada", &a, Some(&post), Some("*")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let missing = Uuid::now_v7().to_string();
        let (status, _) = move_to(&app, "ada", &missing, None, Some("*")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dia_chi_da_dang_theo_slug_da_dang_va_cha_phai_dang_truoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (a, _) = page(&app, "a", None).await;
        let (b, _) = page(&app, "b", Some(&a)).await;
        let (c, _) = page(&app, "c", Some(&b)).await;

        // Trang con không đăng trước trang cha.
        let (status, problem) = act(&app, "ada", &b, "publish").await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.parent_not_published");
        for id in [&a, &b, &c] {
            let (status, problem) = act(&app, "ada", id, "publish").await;
            assert_eq!(status, StatusCode::OK, "{problem}");
        }
        assert_eq!(published_path(&app, &c).await.as_deref(), Some("/a/b/c"));

        // Không gỡ / lưu trữ trang còn trang con đang đăng.
        for action in ["unpublish", "archive"] {
            let (status, problem) = act(&app, "ada", &a, action).await;
            assert_eq!(status, StatusCode::CONFLICT, "{problem}");
            assert_eq!(problem["code"], "content.page_has_published_children");
        }

        // Đổi slug nháp: địa chỉ nháp đổi ngay, địa chỉ người đọc dùng giữ tới khi đăng lại.
        let etag = etag_of(&get(&app, &a).await);
        let answer = app
            .patch(&format!("/api/v1/content/entries/{a}"))
            .token("ada")
            .header("if-match", &etag)
            .json(json!({"slug": "aa"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        assert_eq!(get(&app, &c).await["path"], "/aa/b/c");
        assert_eq!(published_path(&app, &c).await.as_deref(), Some("/a/b/c"));
        assert!(!events(&app).await.contains(&"content.published_paths_changed".to_owned()));

        // Đăng lại: địa chỉ đã đăng của cả nhánh đổi cùng lúc, có event liệt kê địa chỉ cũ / mới.
        let (status, published) = act(&app, "ada", &a, "publish").await;
        assert_eq!(status, StatusCode::OK, "{published}");
        assert_eq!(published_path(&app, &a).await.as_deref(), Some("/aa"));
        assert_eq!(published_path(&app, &b).await.as_deref(), Some("/aa/b"));
        assert_eq!(published_path(&app, &c).await.as_deref(), Some("/aa/b/c"));
        assert!(events(&app).await.contains(&"content.published_paths_changed".to_owned()));

        // Chuyển trang đang đăng: cần `content.publish`; cha mới phải đang đăng.
        let (d, _) = page(&app, "d", None).await;
        let (status, _) = move_to(&app, "cam", &b, Some(&d), Some("*")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, problem) = move_to(&app, "ada", &b, Some(&d), Some("*")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.parent_not_published");
        let (status, problem) = act(&app, "ada", &d, "publish").await;
        assert_eq!(status, StatusCode::OK, "{problem}");
        let (status, moved) = move_to(&app, "ada", &b, Some(&d), Some("*")).await;
        assert_eq!(status, StatusCode::OK, "{moved}");
        assert_eq!(published_path(&app, &b).await.as_deref(), Some("/d/b"));
        assert_eq!(published_path(&app, &c).await.as_deref(), Some("/d/b/c"));
        // Trang nháp: người không có quyền đăng vẫn chuyển được.
        let (e, _) = page(&app, "e", None).await;
        let (status, moved) = move_to(&app, "cam", &e, Some(&a), Some("*")).await;
        assert_eq!(status, StatusCode::OK, "{moved}");

        // Gỡ hết trang con thì gỡ được trang cha.
        for id in [&c, &b] {
            let (status, problem) = act(&app, "ada", id, "unpublish").await;
            assert_eq!(status, StatusCode::OK, "{problem}");
        }
        let (status, problem) = act(&app, "ada", &d, "unpublish").await;
        assert_eq!(status, StatusCode::OK, "{problem}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xoa_trang_con_trang_con_bi_tu_choi_va_loc_theo_cha() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (a, _) = page(&app, "a", None).await;
        let (b, _) = page(&app, "b", Some(&a)).await;
        let (c, _) = page(&app, "c", Some(&a)).await;
        let (_d, _) = page(&app, "d", Some(&b)).await;

        // Lọc theo cha: chỉ con trực tiếp.
        let answer = app
            .get(&format!("/api/v1/content/entries?parent_id={a}"))
            .token("ada")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        let mut ids: Vec<String> = answer.json()["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["id"].as_str().unwrap().to_owned())
            .collect();
        ids.sort();
        let mut expected = vec![b.clone(), c.clone()];
        expected.sort();
        assert_eq!(ids, expected);

        let remove = |id: String| {
            let app = &app;
            async move {
                let answer = app
                    .delete(&format!("/api/v1/content/entries/{id}"))
                    .token("ada")
                    .header("if-match", "*")
                    .send()
                    .await
                    .unwrap();
                (answer.status_code(), answer.json())
            }
        };
        let (status, problem) = remove(a.clone()).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.page_has_children");
        assert!(problem["detail"].as_str().unwrap().contains(" 2 "), "{problem}");
        let (status, _) = remove(c).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = move_to(&app, "ada", &b, None, Some("*")).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = remove(a).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    })
    .await
    .unwrap();
}

/// Hai lệnh chuyển chéo nhau cùng lúc (`a` vào dưới `b`, `b` vào dưới `a`): đúng một bên qua, bên kia
/// `content.tree_cycle`; cây không bao giờ có vòng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_lenh_chuyen_cheo_nhau_mot_ben_thua() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        for round in 0..3 {
            let (a, _) = page(&app, &format!("a{round}"), None).await;
            let (b, _) = page(&app, &format!("b{round}"), None).await;
            let attempts: Vec<_> = [(a.clone(), b.clone()), (b.clone(), a.clone())]
                .into_iter()
                .map(|(id, parent)| {
                    let app = app.clone();
                    tokio::spawn(async move {
                        move_to(&app, "ada", &id, Some(&parent), Some("*")).await
                    })
                })
                .collect();
            let mut won = 0;
            for attempt in attempts {
                let (status, answer) = attempt.await.unwrap();
                if status == StatusCode::OK {
                    won += 1;
                } else {
                    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
                    assert_eq!(answer["code"], "content.tree_cycle");
                }
            }
            assert_eq!(won, 1);
            let (pa, pb) = (
                get(&app, &a).await["parent_id"].clone(),
                get(&app, &b).await["parent_id"].clone(),
            );
            assert!(pa.is_null() || pb.is_null(), "vòng: {pa} {pb}");
        }
    })
    .await
    .unwrap();
}

/// Đăng trang con cùng lúc gỡ trang cha: không bao giờ cả hai cùng qua (trang đã đăng luôn có cha đã đăng).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dang_con_cung_luc_go_cha_khong_cung_qua() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        for round in 0..3 {
            let (a, _) = page(&app, &format!("cha{round}"), None).await;
            let (b, _) = page(&app, &format!("con{round}"), Some(&a)).await;
            let (status, _) = act(&app, "ada", &a, "publish").await;
            assert_eq!(status, StatusCode::OK);
            let child = {
                let app = app.clone();
                let b = b.clone();
                tokio::spawn(async move { act(&app, "ada", &b, "publish").await })
            };
            let parent = {
                let app = app.clone();
                let a = a.clone();
                tokio::spawn(async move { act(&app, "ada", &a, "unpublish").await })
            };
            let (child, parent) = (child.await.unwrap(), parent.await.unwrap());
            assert!(
                !(child.0 == StatusCode::OK && parent.0 == StatusCode::OK),
                "cả hai cùng qua: {child:?} {parent:?}"
            );
            let child_live = published_path(&app, &b).await.is_some();
            let parent_live = published_path(&app, &a).await.is_some();
            assert!(!child_live || parent_live, "trang con đăng dưới trang cha đã gỡ");
        }
    })
    .await
    .unwrap();
}

/// Tạo trang con cùng lúc xoá trang cha: không bao giờ để lại trang con mồ côi.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tao_con_cung_luc_xoa_cha_khong_mo_coi() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        for round in 0..3 {
            let (a, _) = page(&app, &format!("goc{round}"), None).await;
            let child = {
                let app = app.clone();
                let a = a.clone();
                tokio::spawn(async move {
                    create(
                        &app,
                        "ada",
                        json!({"kind": "page", "locale": "vi", "title": "Con", "parent_id": a}),
                    )
                    .await
                })
            };
            let removal = {
                let app = app.clone();
                let a = a.clone();
                tokio::spawn(async move {
                    app.delete(&format!("/api/v1/content/entries/{a}"))
                        .token("ada")
                        .header("if-match", "*")
                        .send()
                        .await
                        .unwrap()
                        .status_code()
                })
            };
            let (child, removed) = (child.await.unwrap(), removal.await.unwrap());
            if removed == StatusCode::NO_CONTENT {
                assert_eq!(child.0, StatusCode::UNPROCESSABLE_ENTITY, "{}", child.1);
            } else {
                assert_eq!(removed, StatusCode::CONFLICT);
                assert_eq!(child.0, StatusCode::CREATED, "{}", child.1);
            }
        }
    })
    .await
    .unwrap();
}

/// Hai khách: không dùng được trang của khách kia làm cha, không chuyển được, không thấy qua bộ lọc.
#[tokio::test]
async fn khach_khong_dung_duoc_trang_cua_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &PUBLISHER)
            .user_in("own", "token-own", ADA, &PUBLISHER)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (owner, other) in [("token-shared", "token-own"), ("token-own", "token-shared")] {
            let marker = format!("LEAK-{owner}");
            let (status, root) = create(
                &app,
                owner,
                json!({"kind": "page", "locale": "vi", "title": marker, "slug": "goc"}),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{root}");
            let root = root["data"]["id"].as_str().unwrap().to_owned();
            let (status, child) = create(
                &app,
                owner,
                json!({"kind": "page", "locale": "vi", "title": marker, "slug": "con", "parent_id": root}),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{child}");
            let child = child["data"]["id"].as_str().unwrap().to_owned();

            let leaks = leak_check(&app, other, &marker, &[("id", child.clone())]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
            // Khách kia: không tạo trang dưới trang này, không chuyển trang của mình vào dưới nó, không chuyển nó.
            let (status, _) = create(
                &app,
                other,
                json!({"kind": "page", "locale": "vi", "title": "X", "parent_id": root}),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            let (status, mine) =
                create(&app, other, json!({"kind": "page", "locale": "vi", "title": "Của tôi"})).await;
            assert_eq!(status, StatusCode::CREATED, "{mine}");
            let mine = mine["data"]["id"].as_str().unwrap().to_owned();
            let (status, _) = move_to(&app, other, &mine, Some(&root), Some("*")).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            let (status, _) = move_to(&app, other, &child, None, Some("*")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let listed = app
                .get(&format!("/api/v1/content/entries?parent_id={root}"))
                .token(other)
                .send()
                .await
                .unwrap();
            assert_eq!(listed.json()["data"], json!([]));
            // Chủ vẫn thấy trang con ở chỗ cũ.
            let mine = app
                .get(&format!("/api/v1/content/entries/{child}"))
                .token(owner)
                .send()
                .await
                .unwrap();
            assert_eq!(mine.json()["data"]["path"], "/goc/con");
        }
    })
    .await
    .unwrap();
}

/// Chuyển trang đang đăng có slug nháp khác slug đã đăng: địa chỉ nháp theo slug nháp, địa chỉ đã đăng theo slug đã
/// đăng; đăng lại trang con với slug mới thì trang cháu đi theo. Module khác đọc địa chỉ đã đăng qua `content::api`.
#[tokio::test]
async fn chuyen_trang_dang_co_slug_nhap_khac_va_dang_lai_trang_con() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (a, _) = page(&app, "a", None).await;
        let (b, _) = page(&app, "b", Some(&a)).await;
        let (c, _) = page(&app, "c", Some(&b)).await;
        let (d, _) = page(&app, "d", None).await;
        for id in [&a, &b, &c, &d] {
            let (status, problem) = act(&app, "ada", id, "publish").await;
            assert_eq!(status, StatusCode::OK, "{problem}");
        }
        let etag = etag_of(&get(&app, &b).await);
        let answer = app
            .patch(&format!("/api/v1/content/entries/{b}"))
            .token("ada")
            .header("if-match", &etag)
            .json(json!({"slug": "bb"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);

        let (status, moved) = move_to(&app, "ada", &b, Some(&d), Some("*")).await;
        assert_eq!(status, StatusCode::OK, "{moved}");
        assert_eq!(moved["data"]["path"], "/d/bb");
        assert_eq!(get(&app, &c).await["path"], "/d/bb/c");
        assert_eq!(published_path(&app, &b).await.as_deref(), Some("/d/b"));
        assert_eq!(published_path(&app, &c).await.as_deref(), Some("/d/b/c"));

        // Đăng lại trang con với slug mới: trang cháu đi theo.
        let (status, problem) = act(&app, "ada", &b, "publish").await;
        assert_eq!(status, StatusCode::OK, "{problem}");
        assert_eq!(published_path(&app, &c).await.as_deref(), Some("/d/bb/c"));

        let content = app.api::<dyn crate::api::Content>().unwrap();
        let tenant = app.default_tenant();
        let seen =
            content.published_entries(&tenant, &[Uuid::parse_str(&c).unwrap()]).await.unwrap();
        assert_eq!(seen[0].path, "/d/bb/c");
    })
    .await
    .unwrap();
}
