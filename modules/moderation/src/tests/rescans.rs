//! Quét lại dữ liệu đã có: theo lô, đứt thì làm tiếp, từ khoá đổi giữa chừng, tự chạy lần đầu.

use super::*;
use crate::entity::Rescan;
use autoxide_kernel::time::{Duration, Timestamp};

async fn runs(app: &TestApp) -> Vec<Value> {
    ok(app, "ada", "GET", "/rescans", None).await["data"].as_array().unwrap().clone()
}

/// Số bản ghi mỗi lượt đã quét, lượt mới trước; đọc thẳng từ database vì API không trả số này.
async fn counted(app: &TestApp) -> Vec<i64> {
    use autoxide_kernel::db::Queries as _;
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let runs = read.find::<Rescan>().order_desc(Rescan::ID).all().await.unwrap();
    runs.iter().map(|run| run.checked).collect()
}

/// Giữa trưa (giờ Việt Nam) ngày mai: qua giờ chạy của lượt đêm, và còn xa lượt kế tiếp, dù test chạy lúc nào.
fn noon(app: &TestApp) {
    let day = 86_400_000_000;
    let noon = (Timestamp::now().as_unix_micros() / day + 1) * day + 5 * 3_600_000_000;
    app.clock().set(Timestamp::from_unix_micros(noon).unwrap());
}

/// Lượt mỗi ngày của hôm nay chạy xong khi kệ còn trống, để không xen vào kịch bản đếm từng job.
async fn today_done(app: &TestApp) {
    noon(app);
    settle(app).await;
    // Lượt đã qua giờ thì core cũng rải ra, tính từ lúc này.
    app.clock().advance(Duration::from_hours(3));
    settle(app).await;
    assert_eq!(text(&runs(app).await[0], "reason"), "daily");
}

#[tokio::test]
async fn quet_lai_du_lieu_da_co() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        // Hàng có từ trước khi cài module: không event nào. Test chạy lô 2, nên phải qua nhiều phần nối tiếp.
        for n in 0..11 {
            let name = if n % 5 == 0 { format!("Pod {n}") } else { format!("Ấm {n}") };
            shelf.put(&tenant, root(&app), &name);
        }
        let run = ok(&app, "ada", "POST", "/rescans", None).await["data"].clone();
        assert_eq!((text(&run, "status"), text(&run, "reason")), ("waiting", "manual"));
        // Bấm lần nữa khi chưa xong: chính lượt đó.
        assert_eq!(tool(&app, "ada", "start_rescan", json!({})).await["id"], run["id"]);
        settle(&app).await;
        // Đồng hồ thật (thứ tự các mục cần giờ khác nhau), nên lượt đêm có thể chen vào: chỉ đếm lượt do người bấm.
        let mut done = runs(&app).await;
        done.retain(|run| run["reason"] == "manual");
        assert_eq!(done.len(), 1);
        assert_eq!((text(&done[0], "status"), counted(&app).await.last()), ("done", Some(&11)));
        // Tổng số bản ghi của cả khách không phải ai xem được danh sách này cũng được biết.
        assert_eq!(done[0].get("checked"), None);
        assert_eq!(titles(&app, "ada", "?order=asc").await, ["Pod 0", "Pod 5", "Pod 10"]);
        let (status, _) = send(&app, "bob", "POST", "/rescans", "", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

/// Nguồn hỏng giữa chừng: job được chạy lại và làm TIẾP từ lô đang dở, không quét lại từ đầu.
#[tokio::test]
async fn dut_giua_chung_thi_lam_tiep() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        today_done(&app).await;
        for n in 0..8 {
            shelf.put(&tenant, root(&app), &format!("Ấm {n}"));
        }
        ok(&app, "ada", "POST", "/rescans", None).await;
        // Một phần (hai lô) xong thì nguồn hỏng.
        app.run_jobs().await.unwrap();
        let seen = counted(&app).await[0];
        assert!(seen >= 2, "{seen}");
        shelf.fail(1);
        app.run_jobs().await.unwrap();
        app.clock().advance(Duration::from_mins(5));
        settle(&app).await;
        let done = runs(&app).await;
        // Quét lại từ đầu thì số này đã quá 8. Số 0 là lượt mỗi ngày, trước khi có hàng.
        assert_eq!((text(&done[0], "status"), counted(&app).await), ("done", vec![8, 0]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hong_han_thi_noi_ro_va_bam_lai_duoc() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        today_done(&app).await;
        shelf.put(&tenant, root(&app), "Pod nho");
        ok(&app, "ada", "POST", "/rescans", None).await;
        shelf.fail(1_000);
        // Dừng khi đã hỏng hẳn: đi tiếp thì tới lượt mỗi ngày kế tiếp, nó lập lượt mới.
        for _ in 0..40 {
            app.run_jobs().await.unwrap();
            if text(&runs(&app).await[0], "status") == "failed" {
                break;
            }
            app.clock().advance(Duration::from_hours(2));
        }
        assert_eq!(text(&runs(&app).await[0], "status"), "failed");
        shelf.fail(0);
        ok(&app, "ada", "POST", "/rescans", None).await;
        settle(&app).await;
        assert_eq!(text(&runs(&app).await[0], "status"), "done");
        assert_eq!(titles(&app, "ada", "").await, ["Pod nho"]);
    })
    .await
    .unwrap();
}

/// Thêm nhiều từ liền nhau chỉ quét một lượt; đổi từ khoá khi đang quét thì lượt mới thay lượt cũ.
#[tokio::test]
async fn doi_tu_khoa_thi_quet_lai_mot_luot() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        today_done(&app).await;
        for n in 0..8 {
            shelf.put(&tenant, root(&app), &format!("Chổi lúa {n}"));
        }
        add_keyword(&app, "abc").await;
        add_keyword(&app, "xyz").await;
        assert_eq!(runs(&app).await.len(), 2);
        // Chờ thêm một chút rồi mới chạy.
        assert_eq!(app.run_jobs().await.unwrap(), 0);
        app.clock().advance(Duration::from_mins(1));
        app.run_jobs().await.unwrap();
        assert_eq!(text(&runs(&app).await[0], "status"), "running");
        add_keyword(&app, "chổi lúa").await;
        let two = runs(&app).await;
        let statuses: Vec<&str> = two.iter().map(|run| text(run, "status")).collect();
        assert_eq!(statuses, ["waiting", "replaced", "done"]);
        app.clock().advance(Duration::from_mins(1));
        settle(&app).await;
        assert_ne!(counted(&app).await[1], 8);
        assert_eq!(titles(&app, "ada", "").await.len(), 8);
        assert_eq!(text(&runs(&app).await[0], "status"), "done");
    })
    .await
    .unwrap();
}

/// Lần đầu có việc ở một khách (vừa cài module): dữ liệu có sẵn cũng được quét, không cần ai bấm. Event lỡ lúc module tắt cũng được bù.
#[tokio::test]
async fn lan_dau_tu_quet_du_lieu_co_san() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        noon(&app);
        shelf.put(&tenant, root(&app), "Shisha cũ");
        let new = shelf.put(&tenant, root(&app), "Ấm mới");
        saved(&tenant, new).await;
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, ["Shisha cũ"]);
        assert_eq!(text(&runs(&app).await[0], "reason"), "defaults");
        // Lần sau thì không.
        saved(&tenant, new).await;
        settle(&app).await;
        assert_eq!(runs(&app).await.len(), 1);
        // Hàng bị xoá mà event đã lỡ: lượt quét lại dọn mục của nó.
        let gone = shelf.put(&tenant, root(&app), "Vape");
        saved(&tenant, gone).await;
        settle(&app).await;
        shelf.remove(&tenant, gone);
        assert_eq!(super::flow::rows(&app).await, 2);
        ok(&app, "ada", "POST", "/rescans", None).await;
        settle(&app).await;
        assert_eq!(super::flow::rows(&app).await, 1);
    })
    .await
    .unwrap();
}

/// Từ khoá đổi đúng lúc lô ĐẦU đang được so bằng từ khoá cũ: phải có lượt mới, không thì lô đó bị bỏ sót.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn doi_tu_khoa_giua_lo_dau() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let app = Arc::new(app);
        let tenant = app.default_tenant();
        shelf.put(&tenant, root(&app), "Chổi lúa");
        ok(&app, "ada", "POST", "/rescans", None).await;
        let (inside, handle) = (app.clone(), tokio::runtime::Handle::current());
        shelf.after_next_load(move |_| {
            let add = async { add_keyword(&inside, "chổi lúa").await };
            tokio::task::block_in_place(|| handle.block_on(add));
        });
        settle(&app).await;
        app.clock().advance(Duration::from_mins(1));
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, ["Chổi lúa"]);
    })
    .await
    .unwrap();
}

/// Bản ghi mất mà event đã lỡ: lượt quét lại bỏ cả mục đã nói không sao.
#[tokio::test]
async fn quet_lai_don_ca_muc_da_bo_qua() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let id = shelf.put(&tenant, root(&app), "Pod");
        saved(&tenant, id).await;
        settle(&app).await;
        let item = only(&app).await;
        ok(&app, "ada", "POST", &format!("/items/{}/dismiss", text(&item, "id")), None).await;
        shelf.remove(&tenant, id);
        ok(&app, "ada", "POST", "/rescans", None).await;
        settle(&app).await;
        assert_eq!(super::flow::rows(&app).await, 0);
    })
    .await
    .unwrap();
}

/// Lượt còn chờ mà từ khoá đang đổi trong một transaction CHƯA commit: job phải đợi rồi đọc từ khoá mới, không chạy trước bằng từ khoá cũ.
#[tokio::test]
async fn luot_dang_cho_doi_tu_khoa_dang_ghi() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        shelf.put(&tenant, root(&app), "Chổi lúa");
        ok(&app, "ada", "POST", "/rescans", None).await;
        let service = app.api::<crate::service::ModerationService>().unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        let reason = crate::rescan::Reason::Keywords;
        let run = crate::rescan::start(&service, &write, &tenant, reason).await.unwrap();
        assert_eq!(run.status, "waiting");
        let now = Timestamp::now();
        let word = crate::entity::KeywordRow {
            id: Uuid::now_v7(),
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            phrase: "chổi lúa".to_owned(),
            phrase_key: crate::matcher::key("chổi lúa"),
            group_code: None,
            match_accents: false,
            except_phrases: "[]".to_owned(),
            enabled: true,
            created_at: now,
            updated_at: now,
        };
        write.insert(word).exec().await.unwrap();
        let commit = async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            write.commit().await.unwrap();
        };
        tokio::join!(settle(&app), commit);
        assert_eq!(titles(&app, "ada", "").await, ["Chổi lúa"]);
        assert_eq!(counted(&app).await, [1]);
    })
    .await
    .unwrap();
}

/// Bản ghi được lấy ra khỏi thùng rác đúng lúc lượt quét lại đang dọn mục của nó: vẫn còn mục.
#[tokio::test]
async fn lay_ra_khoi_thung_rac_luc_dang_don() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let id = shelf.put(&tenant, root(&app), "Pod");
        saved(&tenant, id).await;
        settle(&app).await;
        shelf.remove(&tenant, id);
        ok(&app, "ada", "POST", "/rescans", None).await;
        // Kệ trống nên lần nạp tới là của phần dọn.
        let (of, org) = (tenant.clone(), root(&app));
        shelf.after_next_load(move |shelf| shelf.set(&of, id, org, "Pod", ""));
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, ["Pod"]);
    })
    .await
    .unwrap();
}

/// Job của một lượt đã mất (máy chủ dừng đúng lúc job bị bỏ): lượt đứng yên quá lâu thì lần sau lập lượt mới, không chờ nó mãi.
#[tokio::test]
async fn luot_mat_job_thi_lap_luot_moi() {
    use autoxide_kernel::db::Queries as _;
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        today_done(&app).await;
        shelf.put(&tenant, root(&app), "Pod nho");
        for status in ["waiting", "running"] {
            let now = Timestamp::now();
            let write = tenant.db().begin_write().await.unwrap();
            let last = write.find::<Rescan>().order_desc(Rescan::ID).limit(1).one().await.unwrap();
            let dead = Rescan {
                id: Uuid::now_v7(),
                status: status.to_owned(),
                finished_at: None,
                updated_at: now,
                ..last.unwrap()
            };
            let id = dead.id.to_string();
            write.insert(dead).exec().await.unwrap();
            write.commit().await.unwrap();
            // Còn mới: có thể job của nó đang chờ thử lại.
            assert_eq!(ok(&app, "ada", "POST", "/rescans", None).await["data"]["id"], json!(id));
            app.clock().advance(Duration::from_hours(3));
            let new = ok(&app, "ada", "POST", "/rescans", None).await["data"].clone();
            assert_ne!(new["id"], json!(id));
            settle(&app).await;
            let two = runs(&app).await;
            assert_eq!((text(&two[0], "status"), text(&two[1], "status")), ("done", "replaced"));
        }
        assert_eq!(titles(&app, "ada", "").await, ["Pod nho"]);
    })
    .await
    .unwrap();
}

/// Phần dọn cũng chia lô: nhiều mục của hàng không còn thì dọn hết qua nhiều phần nối tiếp.
#[tokio::test]
async fn don_nhieu_muc_qua_nhieu_phan() {
    use autoxide_kernel::db::Queries as _;
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        today_done(&app).await;
        let items: Vec<Uuid> =
            (0..9).map(|n| shelf.put(&tenant, root(&app), &format!("Pod {n}"))).collect();
        ok(&app, "ada", "POST", "/rescans", None).await;
        settle(&app).await;
        assert_eq!(super::flow::rows(&app).await, 9);
        // Chỉ một hàng mất: các mục còn lại vẫn ở đó, nên phần nối tiếp quên chỗ dở thì đi lại từ đầu mãi, không bao giờ xong.
        shelf.remove(&tenant, items[8]);
        ok(&app, "ada", "POST", "/rescans", None).await;
        settle(&app).await;
        assert_eq!(super::flow::rows(&app).await, 8);
        // Một phần làm hai lô, mỗi lô hai mục.
        let read = tenant.db().read_latest();
        let run = read.find::<Rescan>().order_desc(Rescan::ID).limit(1).one().await.unwrap();
        assert!(run.unwrap().part >= 2);
    })
    .await
    .unwrap();
}
