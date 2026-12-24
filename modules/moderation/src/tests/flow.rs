//! Từ lúc lưu tới lúc mục đóng: mở mục, đánh dấu không sao, mở lại, tự đóng; REST và MCP cho cùng kết quả.

use super::*;

#[tokio::test]
async fn luu_hang_thi_co_muc_can_xem() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let id = shelf.put(&tenant, root(&app), "Thuốc lá điện tử dùng 1 lần");
        let fine = shelf.put(&tenant, root(&app), "Tai nghe nghe podcast");
        for id in [id, fine] {
            saved(&tenant, id).await;
        }
        // Chưa giao event thì chưa có gì: việc lưu không chờ việc quét.
        assert_eq!(titles(&app, "ada", "").await, Vec::<String>::new());
        settle(&app).await;
        let item = only(&app).await;
        assert_eq!(text(&item, "title"), "Thuốc lá điện tử dùng 1 lần");
        assert_eq!(item["record_id"], json!(id));
        assert_eq!(item["record_url"], json!(format!("/api/v1/shop/items/{id}")));
        assert_eq!((text(&item, "kind"), text(&item, "status")), ("shop.item", "open"));
        let found = item["matches"].as_array().unwrap();
        assert_eq!(found.len(), 1, "{item}");
        assert_eq!(
            (text(&found[0], "field"), text(&found[0], "matched"), text(&found[0], "group")),
            ("name", "Thuốc lá điện tử", "e-cigarettes")
        );
        assert_eq!(item["groups"][0]["code"], json!("e-cigarettes"));
        assert!(item["groups"][0]["suggestion"]["vi"].as_str().unwrap().contains("danh mục"));

        // Một mục, qua REST và qua tool: cùng nội dung.
        let one = ok(&app, "ada", "GET", &format!("/items/{}", text(&item, "id")), None).await;
        assert_eq!(one["data"], item);
        assert_eq!(tool(&app, "ada", "list_review_items", json!({})).await, json!([item]));
        let read = json!({"id": item["id"]});
        assert_eq!(tool(&app, "ada", "get_review_item", read).await, item);

        // Sửa hết chỗ khớp thì mục tự đóng.
        shelf.set(&tenant, id, root(&app), "Máy khuếch tán tinh dầu", "");
        // Danh sách không hiện chữ cũ kể cả trước khi quét lại.
        assert_eq!(titles(&app, "ada", "").await, Vec::<String>::new());
        saved(&tenant, id).await;
        settle(&app).await;
        let (status, _) =
            send(&app, "ada", "GET", &format!("/items/{}", text(&item, "id")), "", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn noi_khong_sao_thi_khong_bao_lai_toi_khi_chu_doi_hay_tu_moi() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let id = Uuid::now_v7();
        shelf.set(&tenant, id, root(&app), "Bình shisha trang trí", "Hàng gốm");
        saved(&tenant, id).await;
        settle(&app).await;
        let item = only(&app).await;
        let (uri, version) =
            (format!("/items/{}/dismiss", text(&item, "id")), text(&item, "version"));

        // Chỉ người có quyền xem lại; phiên bản cũ thì 412.
        let (status, _) = send(&app, "bob", "POST", &uri, version, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = send(&app, "ada", "POST", &uri, "1", None).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let (status, done) = send(&app, "ada", "POST", &uri, version, None).await;
        assert_eq!((status, text(&done["data"], "status")), (StatusCode::OK, "dismissed"));
        assert_eq!(titles(&app, "ada", "").await, Vec::<String>::new());
        assert_eq!(titles(&app, "ada", "?status=dismissed").await, ["Bình shisha trang trí"]);
        // Bấm lần nữa: không đổi gì, kể cả phiên bản.
        let again = ok(&app, "ada", "POST", &uri, None).await;
        assert_eq!(again["data"]["version"], done["data"]["version"]);

        // Lưu lại không đổi gì; sửa chỗ KHÁC; hết khớp rồi quay về chữ cũ; tắt rồi bật từ khoá: đều không báo lại.
        saved(&tenant, id).await;
        settle(&app).await;
        shelf.set(&tenant, id, root(&app), "Bình shisha trang trí", "Hàng gốm Bát Tràng");
        saved(&tenant, id).await;
        settle(&app).await;
        for name in ["Bình gốm", "Bình shisha trang trí"] {
            shelf.set(&tenant, id, root(&app), name, "");
            saved(&tenant, id).await;
            settle(&app).await;
        }
        for enabled in [false, true] {
            let body = json!({"enabled": enabled});
            ok(&app, "ada", "PUT", "/defaults/nicotine-pouch-shisha", Some(body)).await;
            app.clock().advance(autoxide_kernel::time::Duration::from_mins(1));
            settle(&app).await;
        }
        assert_eq!(titles(&app, "ada", "").await, Vec::<String>::new());

        // Chữ ở chỗ khớp đổi mà vẫn khớp: báo lại, vẫn mục đó.
        shelf.set(&tenant, id, root(&app), "Bình shisha loại lớn", "");
        saved(&tenant, id).await;
        settle(&app).await;
        let reopened = only(&app).await;
        assert_eq!(reopened["id"], item["id"]);
        let uri = format!("/items/{}/dismiss", text(&reopened, "id"));
        ok(&app, "ada", "POST", &uri, None).await;

        // Từ khoá mới khớp: hàng đã có cũng được xét lại, không cần ai lưu.
        add_keyword(&app, "loại lớn").await;
        app.clock().advance(autoxide_kernel::time::Duration::from_mins(1));
        settle(&app).await;
        let item = only(&app).await;
        assert_eq!(item["matches"].as_array().unwrap().len(), 2, "{item}");
        assert_eq!(item["matches"][1]["own"], json!(true));
        // Từ của cửa hàng không xếp nhóm có gợi ý chung.
        assert_eq!(item["groups"][1]["code"], Value::Null);

        // Mở lại bằng tay.
        let id = text(&item, "id");
        ok(&app, "ada", "POST", &format!("/items/{id}/dismiss"), None).await;
        let back = ok(&app, "ada", "POST", &format!("/items/{id}/reopen"), None).await;
        assert_eq!(text(&back["data"], "status"), "open");
        assert_eq!(titles(&app, "ada", "").await, ["Bình shisha loại lớn"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xoa_hang_thi_muc_va_chu_cung_mat() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let id = shelf.put(&tenant, root(&app), "Pod 1 lần MARKER-GONE");
        saved(&tenant, id).await;
        settle(&app).await;
        let item = only(&app).await;
        ok(&app, "ada", "POST", &format!("/items/{}/dismiss", text(&item, "id")), None).await;
        // Vào thùng rác: nguồn không trả nữa. Mục đã xem được nhớ, nhưng không hiện gì.
        shelf.remove(&tenant, id);
        saved(&tenant, id).await;
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "?status=dismissed").await, Vec::<String>::new());
        assert_eq!(rows(&app).await, 1);
        // Xoá hẳn: không còn dòng nào.
        deleted(&tenant, id).await;
        settle(&app).await;
        assert_eq!(rows(&app).await, 0);
        // Event tới muộn, sai thứ tự hay của thứ khác: không sao.
        saved(&tenant, id).await;
        settle(&app).await;
        assert_eq!(rows(&app).await, 0);
    })
    .await
    .unwrap();
}

/// Không cột nào của module giữ chữ của hàng, kể cả bảng event và hàng đợi job.
#[tokio::test]
async fn database_khong_giu_chu_cua_hang() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::db::Queries as _;
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let id = shelf.put(&tenant, root(&app), "Pod vị nho MARKERTEXT");
        saved(&tenant, id).await;
        settle(&app).await;
        let item = only(&app).await;
        ok(&app, "ada", "POST", &format!("/items/{}/dismiss", text(&item, "id")), None).await;
        let rows = tenant.db().read_latest().find::<crate::entity::Item>().all().await.unwrap();
        assert_eq!(rows.len(), 1);
        assert!(!format!("{rows:?}").contains("MARKERTEXT"), "{rows:?}");
        let marks = rows[0].marks().unwrap();
        assert!(marks.iter().all(|mark| mark.len() == 43), "{marks:?}");
    })
    .await
    .unwrap();
}

/// Trường nạp ra mà không khai (`code` của kệ hàng giả luôn là `pod`) thì không bao giờ được quét.
#[tokio::test]
async fn truong_khong_khai_thi_khong_quet() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let id = shelf.put(&tenant, root(&app), "Ấm đun nước");
        saved(&tenant, id).await;
        settle(&app).await;
        assert_eq!(rows(&app).await, 0);
    })
    .await
    .unwrap();
}

/// Hàng bị sửa đúng lúc đang quét: lượt quét thấy mình đã cũ và làm lại, không để lại kết quả theo chữ cũ.
#[tokio::test]
async fn sua_trong_luc_quet_thi_ket_qua_theo_chu_moi() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let root = root(&app);
        for (before, after, left) in [("Pod nho", "Ấm trà", 0), ("Ấm chén", "Vape táo", 1)] {
            let id = shelf.put(&tenant, root, before);
            saved(&tenant, id).await;
            settle(&app).await;
            // Lượt này đọc chữ cũ (còn khớp, có thêm chữ), rồi ngay sau đó hàng đổi. Event của lần đổi sau được giao như thường.
            shelf.set(&tenant, id, root, &format!("{before} mới"), "");
            let (tenant_too, after) = (tenant.clone(), after.to_owned());
            shelf.after_next_load(move |shelf| shelf.set(&tenant_too, id, root, &after, ""));
            saved(&tenant, id).await;
            settle(&app).await;
            saved(&tenant, id).await;
            settle(&app).await;
            assert_eq!(rows(&app).await, left, "{before}");
        }
        // Không cần event thứ hai khi lượt quét đã GHI: nó tự đọc lại và sửa.
        let id = shelf.put(&tenant, root, "Shisha nho");
        let tenant_too = tenant.clone();
        shelf.after_next_load(move |shelf| shelf.set(&tenant_too, id, root, "Ấm tích", ""));
        saved(&tenant, id).await;
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, ["Vape táo"]);
        assert_eq!(rows(&app).await, 1);
    })
    .await
    .unwrap();
}

/// Nhiều lượt quét cùng một hàng cùng lúc: đúng một mục.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quet_dong_thoi_chi_mot_muc() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let id = shelf.put(&tenant, root(&app), "Pod nho");
        for _ in 0..12 {
            saved(&tenant, id).await;
        }
        // Ba bộ phát cùng chạy, như ba tiến trình máy chủ.
        let run = async || {
            while app.deliver_events().await.unwrap() > 0 {}
        };
        tokio::join!(run(), run(), run());
        settle(&app).await;
        assert_eq!(rows(&app).await, 1);
        assert_eq!(titles(&app, "ada", "").await, ["Pod nho"]);
    })
    .await
    .unwrap();
}

/// Bộ quét hỏng thì việc lưu không hay biết; event được giao lại và mục vẫn có.
#[tokio::test]
async fn nguon_loi_thi_event_duoc_giao_lai() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        app.clock().set(autoxide_kernel::time::Timestamp::now());
        let id = shelf.put(&tenant, root(&app), "Pod nho");
        shelf.fail(1);
        saved(&tenant, id).await;
        deliver(&app).await;
        assert_eq!(rows(&app).await, 0);
        app.clock().advance(autoxide_kernel::time::Duration::from_mins(5));
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, ["Pod nho"]);
    })
    .await
    .unwrap();
}

/// Số câu SQL của danh sách không theo số mục.
#[tokio::test]
async fn danh_sach_khong_hoi_tung_muc() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let mut counts = Vec::new();
        for more in [2, 10] {
            for n in 0..more {
                let id = shelf.put(&tenant, root(&app), &format!("Pod {n}"));
                saved(&tenant, id).await;
            }
            settle(&app).await;
            let before = shelf.loads();
            let (listed, statements) = app.statements(titles(&app, "ada", "")).await;
            assert!(listed.len() >= more);
            assert_eq!(shelf.loads() - before, 1);
            counts.push(statements.len());
        }
        assert_eq!(counts[0], counts[1]);
        // Phân trang: đủ, không trùng.
        let (mut seen, mut query) = (Vec::new(), "?limit=5".to_owned());
        loop {
            let page = ok(&app, "ada", "GET", &format!("/items{query}"), None).await;
            seen.extend(page["data"].as_array().unwrap().iter().map(|row| row["id"].clone()));
            let Some(next) = page["pagination"]["next_cursor"].as_str() else { break };
            query = format!("?limit=5&cursor={next}");
        }
        assert_eq!(seen.len(), 12);
    })
    .await
    .unwrap();
}

/// Người xem gửi phiên bản đã đọc: chữ hay từ khoá đổi sau đó mà chưa kịp quét thì 412, không lặng lẽ bỏ qua chỗ khớp chưa ai thấy.
#[tokio::test]
async fn khong_bo_qua_cho_khop_chua_thay() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let id = Uuid::now_v7();
        shelf.set(&tenant, id, root(&app), "Pod nho", "");
        saved(&tenant, id).await;
        settle(&app).await;
        let seen = only(&app).await;
        let uri = format!("/items/{}/dismiss", text(&seen, "id"));
        shelf.set(&tenant, id, root(&app), "Pod nho", "Kèm shisha");
        let (status, _) = send(&app, "ada", "POST", &uri, text(&seen, "version"), None).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        // Đọc lại thì có phiên bản mới, đủ chỗ khớp, và bấm được.
        let now = only(&app).await;
        assert_ne!(now["version"], seen["version"]);
        assert_eq!(now["matches"].as_array().unwrap().len(), 2);
        let (status, _) = send(&app, "ada", "POST", &uri, text(&now, "version"), None).await;
        assert_eq!(status, StatusCode::OK);
        saved(&tenant, id).await;
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Số dòng mục trong database, kể cả dòng không hiện.
pub(super) async fn rows(app: &TestApp) -> i64 {
    use autoxide_kernel::db::Queries as _;
    let tenant = app.default_tenant();
    tenant.db().read_latest().find::<crate::entity::Item>().count().await.unwrap()
}

/// Module bị tắt rồi bật lại: thứ lưu trong lúc đó vẫn được quét, mục của thứ đã xoá thì bỏ.
#[tokio::test]
async fn bat_lai_thi_quet_thu_da_lo() {
    TestDatabase::run(async |test| {
        let (on, shelf) = app(test).await;
        let tenant = on.default_tenant();
        let old = shelf.put(&tenant, root(&on), "Pod");
        saved(&tenant, old).await;
        settle(&on).await;
        assert_eq!(titles(&on, "ada", "").await, ["Pod"]);
        drop((on, tenant));

        let off = TestApp::builder(test).module(Shop(shelf.clone()));
        let off = off.module_turned_off(crate::module()).build().await.unwrap();
        let tenant = off.default_tenant();
        shelf.remove(&tenant, old);
        deleted(&tenant, old).await;
        let new = shelf.put(&tenant, root(&off), "Vape");
        saved(&tenant, new).await;
        settle(&off).await;
        drop((off, tenant));

        let on = builder(test, &shelf).build().await.unwrap();
        settle(&on).await;
        assert_eq!(titles(&on, "ada", "").await, ["Vape"]);
    })
    .await
    .unwrap();
}
