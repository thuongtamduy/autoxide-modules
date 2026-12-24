//! Test danh sách công khai, trang chuyên mục / tác giả, số truy vấn (không N+1) và cách ly khách của endpoint công
//! khai. Chạy trên SQLite và PostgreSQL như mọi test của module.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, leak_check};
use serde_json::{Value, json};

use crate::public_tests::{PUBLISHER, act, app, author, entry, published, put, term};

const ADA: u128 = 0xada;

async fn get(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    let answer = app.get(uri).send().await.unwrap();
    (answer.status_code(), answer.json())
}

fn titles(list: &Value) -> Vec<String> {
    list.as_array().unwrap().iter().map(|item| item["title"].as_str().unwrap().to_owned()).collect()
}

/// Danh sách: chỉ bài đã đăng ở đúng ngôn ngữ, mặc định bài viết, mới đăng trước, không thân bài; keyset theo
/// `next_cursor`; lọc theo loại, chuyên mục / thẻ, tác giả.
#[tokio::test]
async fn danh_sach_bai_da_dang_loc_va_phan_trang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let one = published(&app, "post", "vi", "Một", "mot").await;
        let two = published(&app, "post", "vi", "Hai", "hai").await;
        let three = published(&app, "post", "vi", "Ba", "ba").await;
        published(&app, "page", "vi", "Trang", "trang").await;
        published(&app, "post", "en", "English", "english").await;
        entry(&app, "post", "vi", "NHÁP", "nhap").await;
        let archived = published(&app, "post", "vi", "LƯU-TRỮ", "luu-tru").await;
        act(&app, &archived, "archive").await;

        let (status, list) = get(&app, "/api/v1/content/public/entries?locale=vi").await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(titles(&list["data"]), ["Ba", "Hai", "Một"]);
        let first = &list["data"][0];
        assert_eq!(first["id"], three.as_str());
        assert_eq!(first["path"], "/bai-viet/ba");
        assert_eq!(first["excerpt"], "Tóm tắt Ba");
        assert!(first.get("body").is_none(), "danh sách không trả thân bài");
        assert_eq!(list["pagination"]["next_cursor"], Value::Null);

        let (_, oldest) = get(&app, "/api/v1/content/public/entries?locale=vi&order=asc").await;
        assert_eq!(titles(&oldest["data"]), ["Một", "Hai", "Ba"]);
        let (_, pages) = get(&app, "/api/v1/content/public/entries?locale=vi&kind=page").await;
        assert_eq!(titles(&pages["data"]), ["Trang"]);
        assert_eq!(pages["data"][0]["path"], "/trang");
        let (_, english) = get(&app, "/api/v1/content/public/entries?locale=en").await;
        assert_eq!(titles(&english["data"]), ["English"]);

        // Keyset: hai bài một trang, trang sau bắt đầu đúng sau bài cuối.
        let (_, page1) = get(&app, "/api/v1/content/public/entries?locale=vi&limit=2").await;
        assert_eq!(titles(&page1["data"]), ["Ba", "Hai"]);
        let cursor = page1["pagination"]["next_cursor"].as_str().unwrap().to_owned();
        let (_, page2) =
            get(&app, &format!("/api/v1/content/public/entries?locale=vi&limit=2&cursor={cursor}"))
                .await;
        assert_eq!(titles(&page2["data"]), ["Một"]);
        assert_eq!(page2["pagination"]["next_cursor"], Value::Null);

        // Lọc chuyên mục / thẻ / tác giả.
        let travel = term(&app, "category", &[("vi", "Du lịch", "du-lich")]).await;
        put(&app, &format!("/api/v1/content/entries/{one}/terms"), json!({"term_ids": [travel]}))
            .await;
        put(&app, &format!("/api/v1/content/entries/{three}/terms"), json!({"term_ids": [travel]}))
            .await;
        let an = author(&app, json!({"name": "An", "slug": "an"})).await;
        put(&app, &format!("/api/v1/content/entries/{two}/authors"), json!({"author_ids": [an]}))
            .await;
        let (_, by_term) =
            get(&app, &format!("/api/v1/content/public/entries?locale=vi&term={travel}")).await;
        assert_eq!(titles(&by_term["data"]), ["Ba", "Một"]);
        assert_eq!(by_term["data"][0]["categories"][0]["name"], "Du lịch");
        let (_, by_author) =
            get(&app, &format!("/api/v1/content/public/entries?locale=vi&author={an}")).await;
        assert_eq!(titles(&by_author["data"]), ["Hai"]);
        assert_eq!(by_author["data"][0]["authors"][0]["slug"], "an");
        let (_, both) = get(
            &app,
            &format!("/api/v1/content/public/entries?locale=vi&term={travel}&author={an}"),
        )
        .await;
        assert_eq!(both["data"], json!([]));

        assert!(!list.to_string().contains("NHÁP") && !list.to_string().contains("LƯU-TRỮ"));
        let (status, problem) =
            get(&app, "/api/v1/content/public/entries?locale=vi&cursor=hong").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
    })
    .await
    .unwrap();
}

/// Trang chuyên mục / thẻ theo slug ở một ngôn ngữ; trang tác giả chỉ khi tác giả có bài đang đăng ở ngôn ngữ đó.
#[tokio::test]
async fn trang_chuyen_muc_va_tac_gia() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = published(&app, "post", "vi", "Đà Lạt", "da-lat").await;
        let draft = entry(&app, "post", "vi", "Nháp", "nhap").await;
        let travel = term(&app, "category", &[("vi", "Du lịch", "du-lich")]).await;
        let food = term(&app, "tag", &[("vi", "Ẩm thực", "am-thuc"), ("en", "Food", "food")]).await;
        put(
            &app,
            &format!("/api/v1/content/entries/{post}/terms"),
            json!({"term_ids": [travel, food]}),
        )
        .await;
        put(&app, &format!("/api/v1/content/entries/{draft}/terms"), json!({"term_ids": [travel]}))
            .await;
        let user = "0190a0b0-0000-7000-8000-00000000beef";
        let an =
            author(&app, json!({"name": "An", "slug": "an", "bio": "Tiểu sử.", "user_id": user}))
                .await;
        let binh = author(&app, json!({"name": "Bình", "slug": "binh"})).await;
        put(&app, &format!("/api/v1/content/entries/{post}/authors"), json!({"author_ids": [an]}))
            .await;
        put(
            &app,
            &format!("/api/v1/content/entries/{draft}/authors"),
            json!({"author_ids": [binh]}),
        )
        .await;

        let (status, page) =
            get(&app, "/api/v1/content/public/terms/category/du-lich?locale=vi").await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["data"]["term"]["id"], travel.as_str());
        assert_eq!(page["data"]["term"]["name"], "Du lịch");
        assert_eq!(titles(&page["data"]["entries"]), ["Đà Lạt"]);
        assert_eq!(page["data"]["pagination"]["next_cursor"], Value::Null);
        let (status, tag) = get(&app, "/api/v1/content/public/terms/tag/am-thuc?locale=vi").await;
        assert_eq!(status, StatusCode::OK, "{tag}");
        // Thẻ làm sẵn cho bài nháp: không lộ tên / mô tả trước khi bài đăng.
        let secret = term(&app, "tag", &[("vi", "SẢN-PHẨM-BÍ-MẬT", "sap-ra-mat")]).await;
        put(&app, &format!("/api/v1/content/entries/{draft}/terms"), json!({"term_ids": [secret]}))
            .await;
        let hidden =
            app.get("/api/v1/content/public/terms/tag/sap-ra-mat?locale=vi").send().await.unwrap();
        assert_eq!(hidden.status_code(), StatusCode::NOT_FOUND);
        assert!(!hidden.text().contains("SẢN-PHẨM-BÍ-MẬT"));
        assert!(hidden.header("cache-control").starts_with("public"), "404 được cache ngắn");
        for wrong in [
            // Thẻ có tên `en` nhưng không bài `en` nào mang nó: không rơi về bài `vi`.
            "/api/v1/content/public/terms/tag/food?locale=en",
            "/api/v1/content/public/terms/category/du-lich?locale=en",
            "/api/v1/content/public/terms/tag/du-lich?locale=vi",
            "/api/v1/content/public/terms/khac/du-lich?locale=vi",
            "/api/v1/content/public/terms/category/khong-co?locale=vi",
        ] {
            let (status, problem) = get(&app, wrong).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{wrong}: {problem}");
            assert_eq!(problem["code"], "content.public_term_not_found");
        }

        let (status, page) = get(&app, "/api/v1/content/public/authors/an?locale=vi").await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(
            page["data"]["author"],
            json!({"id": an, "name": "An", "slug": "an", "bio": "Tiểu sử.", "photo_file_id": null, "photo_url": null, "photo": null, "ai": {"label": null, "reviewed": false, "notice_required": false}})
        );
        assert_eq!(titles(&page["data"]["entries"]), ["Đà Lạt"]);
        assert!(!page.to_string().contains(user));
        // Tác giả chỉ có bản nháp, tác giả không có bài ở ngôn ngữ hỏi, slug không có: cùng 404.
        for wrong in [
            "/api/v1/content/public/authors/binh?locale=vi",
            "/api/v1/content/public/authors/an?locale=en",
            "/api/v1/content/public/authors/khong-co?locale=vi",
        ] {
            let (status, problem) = get(&app, wrong).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{wrong}: {problem}");
            assert_eq!(problem["code"], "content.public_author_not_found");
            assert!(!problem.to_string().contains("Bình"));
        }
    })
    .await
    .unwrap();
}

/// Đặt chuyên mục, thẻ, tác giả, SEO cho bài rồi đăng.
async fn decorated_post(app: &TestApp, index: usize, category: &str, tag: &str, writer: &str) {
    let id = entry(app, "post", "vi", &format!("Bài {index}"), &format!("bai-{index}")).await;
    put(app, &format!("/api/v1/content/entries/{id}/terms"), json!({"term_ids": [category, tag]}))
        .await;
    put(app, &format!("/api/v1/content/entries/{id}/authors"), json!({"author_ids": [writer]}))
        .await;
    put(
        app,
        &format!("/api/v1/content/entries/{id}/seo"),
        json!({"meta_title": format!("SEO {index}")}),
    )
    .await;
    act(app, &id, "publish").await;
}

/// Không N+1: số câu SQL của một trang danh sách (và trang chuyên mục / tác giả) không tăng theo số bài — 2 bài
/// hay 20 bài, mỗi bài có chuyên mục, thẻ, tác giả, SEO.
#[tokio::test]
async fn so_truy_van_khong_tang_theo_so_bai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let category = term(&app, "category", &[("vi", "Du lịch", "du-lich")]).await;
        let tag = term(&app, "tag", &[("vi", "Ẩm thực", "am-thuc")]).await;
        let writer = author(&app, json!({"name": "An", "slug": "an"})).await;
        let uris = [
            "/api/v1/content/public/entries?locale=vi&limit=50",
            "/api/v1/content/public/terms/category/du-lich?locale=vi&limit=50",
            "/api/v1/content/public/authors/an?locale=vi&limit=50",
        ];
        let measure = async |app: &TestApp, expected: usize| {
            let mut counts = Vec::new();
            for uri in uris {
                // Lần đầu nạp cache cài đặt theo khách của core; đo lần sau.
                app.get(uri).send().await.unwrap();
                let (answer, statements) = app.statements(app.get(uri).send()).await;
                let answer = answer.unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK, "{uri}");
                let data = answer.json();
                let items = data["data"].as_array().or(data["data"]["entries"].as_array()).unwrap();
                assert_eq!(items.len(), expected, "{uri}");
                assert!(!statements.is_empty(), "{uri}: không đo được câu nào");
                counts.push(statements.len());
            }
            counts
        };
        for index in 0..2 {
            decorated_post(&app, index, &category, &tag, &writer).await;
        }
        let few = measure(&app, 2).await;
        for index in 2..20 {
            decorated_post(&app, index, &category, &tag, &writer).await;
        }
        let many = measure(&app, 20).await;
        assert_eq!(few, many, "số câu SQL tăng theo số bài (N+1)");
        // Danh sách: một câu trang + bốn câu phần kèm (term, tên term, tác giả, hồ sơ) + một câu ảnh đại diện.
        assert!(many[0] <= 6, "danh sách chạy {} câu", many[0]);
        println!("số câu SQL (danh sách, trang chuyên mục, trang tác giả): {many:?}");

        // `resolve` một bài: số câu cố định nhỏ.
        let uri = "/api/v1/content/public/resolve?locale=vi&path=/bai-viet/bai-3";
        app.get(uri).send().await.unwrap();
        let (answer, statements) = app.statements(app.get(uri).send()).await;
        assert_eq!(answer.unwrap().status_code(), StatusCode::OK);
        assert!(statements.len() <= 10, "{statements:#?}");
        println!("số câu SQL (resolve): {}", statements.len());
    })
    .await
    .unwrap();
}

/// Ba khách trên một server — hai chung một database, một database riêng — cùng slug bài / chuyên mục / tác giả: endpoint
/// công khai của mỗi khách chỉ thấy dữ liệu của chính nó (thiếu lọc `tenant_id` ở khách chung database sẽ lộ ở đây),
/// khách không có dữ liệu không thấy gì; không route đọc / tool nào lộ dữ liệu sang khách khác.
#[tokio::test]
async fn khach_khong_thay_nhau_qua_endpoint_cong_khai() {
    TestDatabase::run(async |test| {
        let tenants = ["shared", "neighbour", "own"];
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant("neighbour")
            .tenant("empty")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &PUBLISHER)
            .user_in("neighbour", "token-neighbour", ADA, &PUBLISHER)
            .user_in("own", "token-own", ADA, &PUBLISHER)
            .user_in("empty", "token-empty", ADA, &PUBLISHER)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let send = async |token: &str, uri: &str, body: Value| {
            let answer = app.post(uri).token(token).json(body).send().await.unwrap();
            assert!(answer.status_code().is_success(), "{uri}: {}", answer.json());
            answer.json()["data"]["id"].as_str().unwrap_or_default().to_owned()
        };
        for tenant in tenants {
            let owner = format!("token-{tenant}");
            let marker = format!("LEAK-{tenant}");
            let id = send(
                &owner,
                "/api/v1/content/entries",
                json!({"kind": "post", "locale": "vi", "title": marker, "slug": "bai"}),
            )
            .await;
            let category = send(
                &owner,
                "/api/v1/content/terms",
                json!({"kind": "category",
                "translations": [{"locale": "vi", "name": marker, "slug": "cm"}]}),
            )
            .await;
            let writer =
                send(&owner, "/api/v1/content/authors", json!({"name": marker, "slug": "tg"}))
                    .await;
            for (path, body) in [
                ("terms", json!({"term_ids": [category]})),
                ("authors", json!({"author_ids": [writer]})),
            ] {
                let uri = format!("/api/v1/content/entries/{id}/{path}");
                let answer = app
                    .put(&uri)
                    .token(&owner)
                    .header("if-match", "*")
                    .json(body)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK);
            }
            let uri = format!("/api/v1/content/entries/{id}/publish");
            let answer = app.post(&uri).token(&owner).header("if-match", "*").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        }
        let public = async |tenant: &str, uri: &str| {
            let answer = app.get(uri).header("autoxide-tenant", tenant).send().await.unwrap();
            (answer.status_code(), answer.text())
        };
        let uris = [
            "/api/v1/content/public/resolve?locale=vi&path=/bai-viet/bai",
            "/api/v1/content/public/terms/category/cm?locale=vi",
            "/api/v1/content/public/authors/tg?locale=vi",
            "/api/v1/content/public/entries?locale=vi",
        ];
        for tenant in tenants {
            for uri in uris {
                let (status, body) = public(tenant, uri).await;
                assert_eq!(status, StatusCode::OK, "{tenant} {uri}: {body}");
                assert!(body.contains(&format!("LEAK-{tenant}")), "{tenant} {uri}: {body}");
                for other in tenants.iter().filter(|other| **other != tenant) {
                    assert!(!body.contains(&format!("LEAK-{other}")), "{tenant} {uri}: {body}");
                }
            }
        }
        for uri in &uris[..3] {
            let (status, body) = public("empty", uri).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {body}");
            assert!(!body.contains("LEAK-"), "{uri}: {body}");
        }
        let (_, body) = public("empty", uris[3]).await;
        assert!(!body.contains("LEAK-"), "{body}");
        // Mọi route đọc / tool của module, gọi bằng tài khoản của khách kia.
        for owner in tenants {
            for other in tenants.iter().filter(|other| **other != owner) {
                let marker = format!("LEAK-{owner}");
                let leaks =
                    leak_check(&app, &format!("token-{other}"), &marker, &[]).await.unwrap();
                assert_eq!(leaks, Vec::<String>::new());
            }
        }
    })
    .await
    .unwrap();
}
