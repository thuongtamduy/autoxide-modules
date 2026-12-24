//! Test của module `menus`: nhóm `safety`; hàm giúp ở `mod.rs`.

use super::*;

/// Hai người thêm mục cùng lúc vào cùng một menu với cùng phiên bản đọc được: đúng một người thắng, còn lại 412.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn them_muc_dong_thoi_cung_phien_ban_chi_mot_nguoi_thang() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let (menu, version) = header_menu(&app).await;
        let attempts: Vec<_> = (0..8)
            .map(|n| {
                let (app, menu, version) = (app.clone(), menu.clone(), version.clone());
                tokio::spawn(async move {
                    let body = json!({"label": format!("m{n}"), "url": "/x"});
                    add_item(&app, &menu, &version, body).await.status_code()
                })
            })
            .collect();
        let mut won = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                StatusCode::CREATED => won += 1,
                status => assert_eq!(status, StatusCode::PRECONDITION_FAILED),
            }
        }
        assert_eq!(won, 1);
        assert_eq!(read_menu(&app, &menu).await["items"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Ghi đè (`If-Match: *`) cùng lúc: khoá menu cho các lệnh chạy nối tiếp, nên không mục nào mất và thứ tự đánh số
/// liên tục, không trùng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn them_muc_dong_thoi_khong_mat_muc_va_thu_tu_lien_tuc() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let (menu, _) = header_menu(&app).await;
        let attempts: Vec<_> = (0..10)
            .map(|n| {
                let (app, menu) = (app.clone(), menu.clone());
                tokio::spawn(async move {
                    // Một nửa thêm ở đầu: tranh nhau cùng chỗ.
                    let position = if n % 2 == 0 { json!(0) } else { Value::Null };
                    let body = json!({"label": format!("m{n}"), "url": "/x", "position": position});
                    add_item(&app, &menu, "*", body).await.status_code()
                })
            })
            .collect();
        for attempt in attempts {
            assert_eq!(attempt.await.unwrap(), StatusCode::CREATED);
        }
        let tree = read_menu(&app, &menu).await;
        let items = tree["items"].as_array().unwrap();
        assert_eq!(items.len(), 10);
        let positions: Vec<i64> = items.iter().map(|i| i["position"].as_i64().unwrap()).collect();
        assert_eq!(positions, (0..10).collect::<Vec<i64>>());
    })
    .await
    .unwrap();
}

/// Hai request tạo cùng (vị trí, ngôn ngữ) cùng lúc: unique index chỉ cho một qua.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_vi_tri_cung_luc_chi_mot_menu() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let attempts: Vec<_> = (0..10)
            .map(|_| {
                let app = app.clone();
                tokio::spawn(async move {
                    let body = json!({"name": "Cùng lúc", "location": "header", "locale": "vi"});
                    create_menu(&app, "ada", body).await.0
                })
            })
            .collect();
        let mut created = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                StatusCode::CREATED => created += 1,
                status => assert_eq!(status, StatusCode::CONFLICT),
            }
        }
        assert_eq!(created, 1);
    })
    .await
    .unwrap();
}

/// Hai khách trên một server, một ở database chung, một ở database riêng, cùng id người dùng: không khách nào thấy
/// gì của khách kia, qua bất kỳ route đọc hay tool nào; và menu công khai của khách này không bao giờ phục vụ khách kia.
#[tokio::test]
async fn khach_khong_thay_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .domain("shared", "shared.example.com")
            .domain("own", "own.example.com")
            .user_in("shared", "token-shared", ADA, &EDITOR)
            .user_in("own", "token-own", ADA, &EDITOR)
            .module(content::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (owner, other, host, other_host) in [
            ("token-shared", "token-own", "shared.example.com", "own.example.com"),
            ("token-own", "token-shared", "own.example.com", "shared.example.com"),
        ] {
            let marker = format!("LEAK-{owner}");
            let (status, created) = create_menu(
                &app,
                owner,
                json!({"name": marker, "location": "header", "locale": "vi"}),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let id = created["data"]["id"].as_str().unwrap().to_owned();
            let added = app
                .post(&format!("/api/v1/menus/{id}/items"))
                .token(owner)
                .header("if-match", "*")
                .json(json!({"label": marker, "url": "/x", "feature": {"title": marker, "summary": marker}}))
                .send()
                .await
                .unwrap();
            assert_eq!(added.status_code(), StatusCode::CREATED);
            let item = added.json()["data"]["id"].as_str().unwrap().to_owned();

            let leaks = leak_check(&app, other, &marker, &[("id", id.clone())]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
            let uri = format!("/api/v1/menus/{id}");
            // Khách kia không sửa, không xoá, không chạm vào mục của khách này.
            let removed =
                app.delete(&uri).token(other).header("if-match", "*").send().await.unwrap();
            assert_eq!(removed.status_code(), StatusCode::NOT_FOUND);
            let touched = app
                .patch(&format!("{uri}/items/{item}"))
                .token(other)
                .header("if-match", "*")
                .json(json!({"label": "Chiếm"}))
                .send()
                .await
                .unwrap();
            assert_eq!(touched.status_code(), StatusCode::NOT_FOUND);
            assert_eq!(read_menu_as(&app, owner, &id).await["items"][0]["label"], marker);

            // Menu công khai theo tên miền: mỗi khách chỉ thấy menu của mình.
            let public = "/api/v1/menus/public/header?locale=vi";
            let mine = app.get(public).header("host", host).send().await.unwrap();
            assert_eq!(mine.status_code(), StatusCode::OK, "{host}: {}", mine.json());
            assert_eq!(mine.json()["data"]["items"][0]["label"], marker);
            let theirs = app.get(public).header("host", other_host).send().await.unwrap();
            // Khách kia chưa có menu (404) hay có menu của riêng nó (nhãn khác): không bao giờ là menu của khách này.
            assert!(!theirs.text().contains(&marker), "{other_host} thấy menu của {host}");
        }
    })
    .await
    .unwrap();
}

/// Điều `cargo autoxide check` không thấy từ mã nguồn, hỏi thẳng database: mọi bảng thuộc module (`menus_…`), không
/// foreign key ra ngoài, bảng cấp khách có `tenant_id` đứng đầu mọi key và index.
#[tokio::test]
async fn bang_theo_dung_luat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let connection = test.connect().await.unwrap();
        let ownership =
            autoxide_testkit::schema_ownership_violations(&connection, &app.module_names())
                .await
                .unwrap();
        assert_eq!(ownership, Vec::<String>::new());

        let snapshot = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
        let control_plane = app.control_plane_tables();
        let tenancy = autoxide_testkit::schema_tenancy_violations(&snapshot, &control_plane);
        assert_eq!(tenancy, Vec::<String>::new());
    })
    .await
    .unwrap();
}
