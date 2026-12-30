//! Test phần chạy lịch đăng / gỡ (`schedules_run.rs`): thứ tự khi trễ, chạy đồng thời (hai worker, huỷ lúc chạy, đăng tay
//! lúc chạy), trang cha con cùng giờ, hết lượt thử, và kiểm lại quyền người hẹn đúng lúc chạy. Chạy trên cả SQLite và
//! PostgreSQL.

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::time::Duration;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::publish::Action;
use crate::schedules::{self, Schedule};
use crate::schedules_run::RunScheduleJob;
use crate::schedules_tests::{
    ADA, PUBLISHER, ada, app, at, entry, later, new_post, publications, schedule, schedule_ok,
    service, stored, uuid,
};
use crate::tests::create;

/// Lịch đăng và gỡ cùng trễ: job nào được lấy trước cũng chạy theo đúng thứ tự giờ hẹn (đăng rồi gỡ).
#[tokio::test]
async fn tre_van_dung_thu_tu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Trễ").await;
        let publish = schedule_ok(&app, &id, &etag, "publish", 30).await;
        let unpublish = schedule_ok(&app, &id, &etag, "unpublish", 60).await;
        app.clock().advance(Duration::from_mins(70));
        // Job của lịch gỡ tới trước.
        service(&app).run_schedule(&tenant, uuid(&unpublish)).await.unwrap();
        assert_eq!(stored(&tenant, &publish).await.status, "done");
        assert_eq!(stored(&tenant, &unpublish).await.status, "done");
        assert_eq!(entry(&tenant, &id).await.status, "draft");
        assert_eq!(publications(&tenant, &id).await, 1);
    })
    .await
    .unwrap();
}

/// Hai worker chạy cùng một job cùng lúc: bài đăng đúng một lần.
#[tokio::test]
async fn hai_worker_cung_luc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        for round in 0..3 {
            let (id, etag) = new_post(&app, "ada", &format!("Đồng thời {round}")).await;
            let publish = schedule_ok(&app, &id, &etag, "publish", -1).await;
            let (one, two) = (service(&app), service(&app));
            let (a, b) = tokio::join!(
                one.run_schedule(&tenant, uuid(&publish)),
                two.run_schedule(&tenant, uuid(&publish)),
            );
            a.unwrap();
            b.unwrap();
            assert_eq!(stored(&tenant, &publish).await.status, "done");
            assert_eq!(entry(&tenant, &id).await.status, "published");
            assert_eq!(publications(&tenant, &id).await, 1, "đăng đúng một lần");
        }
    })
    .await
    .unwrap();
}

/// Huỷ đúng lúc job chạy: hoặc huỷ thắng (bài không đăng), hoặc job thắng (huỷ 409, bài đã đăng) — không lẫn.
#[tokio::test]
async fn huy_dung_luc_job_chay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let ada = ada();
        for round in 0..3 {
            let (id, etag) = new_post(&app, "ada", &format!("Huỷ {round}")).await;
            let publish = schedule_ok(&app, &id, &etag, "publish", -1).await;
            let (runner, canceler) = (service(&app), service(&app));
            let (ran, canceled) = tokio::join!(
                runner.run_schedule(&tenant, uuid(&publish)),
                canceler.cancel_schedule(&tenant, &ada, uuid(&id), uuid(&publish)),
            );
            ran.unwrap();
            let row = stored(&tenant, &publish).await;
            let status = entry(&tenant, &id).await.status;
            match canceled {
                Ok(_) => {
                    assert_eq!(row.status, "canceled");
                    assert_eq!(status, "draft");
                    assert_eq!(publications(&tenant, &id).await, 0);
                }
                Err(error) => {
                    assert_eq!(error.code(), "content.schedule_not_pending");
                    assert_eq!(row.status, "done");
                    assert_eq!(status, "published");
                    assert_eq!(publications(&tenant, &id).await, 1);
                }
            }
        }
    })
    .await
    .unwrap();
}

/// Đăng tay đúng lúc job chạy: bài đăng đúng một lần, lịch `done` (job thắng; đăng tay cầm phiên bản cũ thì 412) hay
/// `canceled` (đăng tay thắng).
#[tokio::test]
async fn dang_tay_dung_luc_job_chay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let ada = ada();
        for round in 0..3 {
            let (id, etag) = new_post(&app, "ada", &format!("Tay {round}")).await;
            let publish = schedule_ok(&app, &id, &etag, "publish", -1).await;
            let version = entry(&tenant, &id).await.updated_at;
            let (runner, manual) = (service(&app), service(&app));
            let (ran, published) = tokio::join!(
                runner.run_schedule(&tenant, uuid(&publish)),
                manual.change_status(&tenant, &ada, uuid(&id), Action::Publish, Some(version)),
            );
            ran.unwrap();
            let row = stored(&tenant, &publish).await;
            match published {
                Ok(_) => assert_eq!(row.status, "canceled"),
                Err(error) => {
                    assert_eq!(error.code(), "precondition_failed");
                    assert_eq!(row.status, "done");
                }
            }
            assert_eq!(entry(&tenant, &id).await.status, "published");
            assert_eq!(publications(&tenant, &id).await, 1, "đăng đúng một lần");
        }
    })
    .await
    .unwrap();
}

/// Job của khách B mang id lịch của khách A: không thấy, không đổi gì ở A.
#[tokio::test]
async fn job_khach_khac_khong_cham_lich() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant("own")
            .user_in("shared", "token-shared", ADA, &PUBLISHER)
            .user_in("own", "token-own", ADA, &PUBLISHER)
            .publish_users()
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (id, etag) = new_post(&app, "token-shared", "Khách A").await;
        let (status, created) = schedule(
            &app,
            "token-shared",
            &id,
            Some(&etag),
            json!({"action": "publish", "run_at": at(30)}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let schedule_id = uuid(created["data"]["id"].as_str().unwrap());
        let shared = app.tenant("shared").await.unwrap();
        let own = app.tenant("own").await.unwrap();
        app.clock().advance(Duration::from_mins(31));
        service(&app).run_schedule(&own, schedule_id).await.unwrap();
        service(&app).fail(&own, schedule_id, "content.schedule_run_failed").await.unwrap();
        assert_eq!(stored(&shared, &schedule_id.to_string()).await.status, "pending");
        assert_eq!(entry(&shared, &id).await.status, "draft");
    })
    .await
    .unwrap();
}

/// Mọi lượt thử của job đều hỏng (lỗi máy chủ): lịch thành `failed` với `content.schedule_run_failed`; trước đó thì lịch
/// vẫn chờ để thử lại.
#[tokio::test]
async fn het_luot_thu_thi_lich_hong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Hết lượt").await;
        let pending = schedule_ok(&app, &id, &etag, "publish", -1).await;
        // Ảnh chụp quyền hỏng: lỗi nội bộ (500), không phải lỗi nghiệp vụ — job phải thử lại.
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<Schedule>()
            .set(Schedule::REQUESTED_BY, Some("{".to_owned()))
            .filter(Schedule::ID.eq(uuid(&pending)))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        // Qua hàng đợi thật: lượt đầu hỏng thì lịch vẫn chờ; core lùi giờ thử lại nên vặn đồng hồ tới khi hết lượt.
        assert_eq!(later(&app, 1).await, 1);
        assert_eq!(stored(&tenant, &pending).await.status, "pending");
        let mut ran = 1;
        for _ in 0..schedules::MAX_ATTEMPTS {
            ran += later(&app, 5).await;
        }
        assert_eq!(ran, usize::try_from(schedules::MAX_ATTEMPTS).unwrap(), "số lượt thử");
        let failed = stored(&tenant, &pending).await;
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.error_code.as_deref(), Some("content.schedule_run_failed"));
        assert_eq!(entry(&tenant, &id).await.status, "draft");
        // Lịch đã hỏng: job dự phòng chạy qua, không thử lại. Job kia là lượt báo lịch hỏng (`notice.rs`).
        assert_eq!(later(&app, 60).await, 2);
        assert_eq!(stored(&tenant, &pending).await, failed);
    })
    .await
    .unwrap();
}

/// Job bị cắt ở lượt cuối (quá giờ, worker chết): `run` không kịp trả lỗi, core chỉ gọi `gave_up` — lịch vẫn thôi chờ. Lịch
/// đã xong thì `gave_up` không đụng.
#[tokio::test]
async fn job_bi_cat_o_luot_cuoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let handler = RunScheduleJob::new(service(&app));
        let gave_up = async |schedule: &str| {
            let payload = json!({"schedule_id": schedule});
            let kind = "content.run_schedule";
            let job =
                JobContext::for_tenant(tenant.clone(), kind, payload, schedules::MAX_ATTEMPTS);
            handler.gave_up(&job, "timed out").await;
        };
        let (id, etag) = new_post(&app, "ada", "Bị cắt").await;
        let cut = schedule_ok(&app, &id, &etag, "publish", 30).await;
        gave_up(&cut).await;
        let failed = stored(&tenant, &cut).await;
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.error_code.as_deref(), Some("content.schedule_run_failed"));
        // Hẹn lại được ngay.
        let again = schedule_ok(&app, &id, &etag, "publish", 30).await;
        later(&app, 31).await;
        gave_up(&again).await;
        assert_eq!(stored(&tenant, &again).await.status, "done");
    })
    .await
    .unwrap();
}

/// Trang cha và trang con hẹn đăng cùng giờ: job của trang con chạy trước thì chờ (thử lại), không hỏng vĩnh viễn; sau
/// khi trang cha đăng thì trang con đăng được.
#[tokio::test]
async fn trang_cha_con_cung_gio() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (status, parent) =
            create(&app, "ada", json!({"kind": "page", "locale": "vi", "title": "Cha"})).await;
        assert_eq!(status, StatusCode::CREATED, "{parent}");
        let parent_id = parent["data"]["id"].as_str().unwrap().to_owned();
        let parent_etag = format!("\"{}\"", parent["data"]["version"].as_str().unwrap());
        let body = json!({"kind": "page", "locale": "vi", "title": "Con", "parent_id": parent_id});
        let (status, child) = create(&app, "ada", body).await;
        assert_eq!(status, StatusCode::CREATED, "{child}");
        let child_id = child["data"]["id"].as_str().unwrap().to_owned();
        let child_etag = format!("\"{}\"", child["data"]["version"].as_str().unwrap());
        let parent_publish = schedule_ok(&app, &parent_id, &parent_etag, "publish", 30).await;
        let child_publish = schedule_ok(&app, &child_id, &child_etag, "publish", 30).await;
        app.clock().advance(Duration::from_mins(31));

        assert!(
            service(&app).run_schedule(&tenant, uuid(&child_publish)).await.is_err(),
            "chờ, thử lại"
        );
        assert_eq!(stored(&tenant, &child_publish).await.status, "pending");
        service(&app).run_schedule(&tenant, uuid(&parent_publish)).await.unwrap();
        service(&app).run_schedule(&tenant, uuid(&child_publish)).await.unwrap();
        assert_eq!(stored(&tenant, &child_publish).await.status, "done");
        assert_eq!(entry(&tenant, &child_id).await.status, "published");

        // Trang cha không có lịch: lỗi thật, ghi vào lịch.
        let (status, orphan) =
            create(&app, "ada", json!({"kind": "page", "locale": "vi", "title": "Cha nháp"})).await;
        assert_eq!(status, StatusCode::CREATED);
        let orphan_id = orphan["data"]["id"].as_str().unwrap().to_owned();
        let body =
            json!({"kind": "page", "locale": "vi", "title": "Con 2", "parent_id": orphan_id});
        let (_, lone) = create(&app, "ada", body).await;
        let lone_id = lone["data"]["id"].as_str().unwrap().to_owned();
        let lone_etag = format!("\"{}\"", lone["data"]["version"].as_str().unwrap());
        let lone_publish = schedule_ok(&app, &lone_id, &lone_etag, "publish", -1).await;
        service(&app).run_schedule(&tenant, uuid(&lone_publish)).await.unwrap();
        let failed = stored(&tenant, &lone_publish).await;
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.error_code.as_deref(), Some("content.parent_not_published"));
    })
    .await
    .unwrap();
}

/// Quyền `content.publish` bị rút sau khi hẹn: đến giờ không đăng, lịch `failed` với mã của core, có event. Người đó
/// có lại quyền cũng không làm lịch đã hỏng chạy lại. Lịch gỡ theo cùng luật.
#[tokio::test]
async fn quyen_bi_rut_thi_khong_chay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Mất quyền").await;
        let publish = schedule_ok(&app, &id, &etag, "publish", 30).await;
        let (live, live_etag) = new_post(&app, "ada", "Đang đăng").await;
        let answer = app
            .post(&format!("/api/v1/content/entries/{live}/publish"))
            .token("ada")
            .header("if-match", &live_etag)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        let unpublish = schedule_ok(&app, &live, answer.header("etag"), "unpublish", 30).await;

        let writer = ["content.read", "content.write"].map(str::to_owned);
        app.users().set("ada", Principal::new(Uuid::from_u128(ADA), writer));
        later(&app, 31).await;
        for schedule in [&publish, &unpublish] {
            let failed = stored(&tenant, schedule).await;
            assert_eq!(failed.status, "failed");
            assert_eq!(failed.error_code.as_deref(), Some("permission_revoked"));
            assert_eq!(failed.requested_by, None, "bỏ ảnh chụp quyền khi thôi chờ");
        }
        assert_eq!(entry(&tenant, &id).await.status, "draft");
        assert_eq!(entry(&tenant, &live).await.status, "published");
        assert_eq!(publications(&tenant, &id).await, 0);
        assert!(crate::tests::events(&app).await.contains(&"content.schedule_failed".to_owned()));

        app.users().set("ada", ada());
        later(&app, 60).await;
        assert_eq!(stored(&tenant, &publish).await.status, "failed", "không thử lại");
        assert_eq!(entry(&tenant, &id).await.status, "draft");
    })
    .await
    .unwrap();
}

/// Lịch hẹn ở bản 0.9 rồi đổi khách thì bản chụp quyền còn mang khách cũ. Người hẹn còn quyền đăng ở khách này thì lịch chạy, nhất là lịch GỠ; mất
/// quyền thì lịch hỏng và người đăng bài được báo. Không lịch nào nằm chờ mãi.
#[tokio::test]
async fn ban_chup_quyen_mang_khach_cu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let former = Uuid::from_u128(0xF0E).to_string();
        let mut made = Vec::new();
        for (who, action) in
            [("ada", "publish"), ("ada", "unpublish"), ("left", "publish"), ("left", "unpublish")]
        {
            // Người hẹn của hai lịch sau thôi việc trước giờ hẹn.
            let person = if who == "ada" {
                ada()
            } else {
                Principal::new(Uuid::from_u128(0x1EF7), PUBLISHER.map(str::to_owned))
            };
            app.users().set(who, person);
            let (id, mut etag) = new_post(&app, "ada", &format!("Bài {who} {action}")).await;
            if action == "unpublish" {
                let path = format!("/api/v1/content/entries/{id}/publish");
                let sent = app.post(&path).token("ada").header("if-match", &etag).send().await;
                let sent = sent.unwrap();
                assert_eq!(sent.status_code(), StatusCode::OK);
                etag = sent.header("etag").to_owned();
            }
            let body = json!({"action": action, "run_at": at(30)});
            let (status, created) = schedule(&app, who, &id, Some(&etag), body).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            made.push((id, created["data"]["id"].as_str().unwrap().to_owned()));
        }
        let here = tenant.id().as_uuid().to_string();
        let transaction = tenant.db().begin_write().await.unwrap();
        for (_, schedule) in &made {
            let asked = stored(&tenant, schedule).await.requested_by.unwrap();
            assert!(asked.contains(&here), "{asked}");
            transaction
                .update::<Schedule>()
                .set(Schedule::REQUESTED_BY, Some(asked.replace(&here, &former)))
                .filter(Schedule::ID.eq(uuid(schedule)))
                .exec()
                .await
                .unwrap();
        }
        transaction.commit().await.unwrap();
        app.users().remove("left");
        later(&app, 31).await;
        let expected = [
            ("done", None, "published"),
            ("done", None, "draft"),
            ("failed", Some("actor_revoked"), "draft"),
            ("failed", Some("actor_revoked"), "published"),
        ];
        for ((id, schedule), (status, code, shown)) in made.iter().zip(expected) {
            let row = stored(&tenant, schedule).await;
            assert_eq!((row.status.as_str(), row.error_code.as_deref()), (status, code));
            assert_eq!(entry(&tenant, id).await.status, shown);
        }
    })
    .await
    .unwrap();
}

/// Tài khoản bị khoá / xoá (bộ xác thực không còn thấy người đó) hay API key đã hẹn bị thu hồi: không chạy, mỗi loại một
/// mã. Key còn hiệu lực thì chạy.
#[tokio::test]
async fn tai_khoan_bi_khoa_hay_key_bi_thu_hoi() {
    TestDatabase::run(async |test| {
        let key = |n: u128| ada().via_api_key(Uuid::from_u128(n));
        let app = TestApp::builder(test)
            .user("ada", ADA, &PUBLISHER)
            .user("gone", 0x90e, &PUBLISHER)
            .principal("key-kept", key(1))
            .principal("key-revoked", key(2))
            .publish_users()
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let mut made = Vec::new();
        for who in ["gone", "key-kept", "key-revoked"] {
            // `ada` viết, `who` hẹn: bài không mang nhãn AI của key.
            let (id, etag) = new_post(&app, "ada", &format!("Bài {who}")).await;
            let body = json!({"action": "publish", "run_at": at(30)});
            let (status, created) = schedule(&app, who, &id, Some(&etag), body).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            made.push((id, created["data"]["id"].as_str().unwrap().to_owned()));
        }
        app.users().remove("gone");
        app.users().revoke(Uuid::from_u128(2));
        later(&app, 31).await;
        let expected = [
            ("failed", Some("actor_revoked"), "draft"),
            ("done", None, "published"),
            ("failed", Some("credential_revoked"), "draft"),
        ];
        for ((id, schedule), (status, code, shown)) in made.iter().zip(expected) {
            let row = stored(&tenant, schedule).await;
            assert_eq!((row.status.as_str(), row.error_code.as_deref()), (status, code));
            assert_eq!(entry(&tenant, id).await.status, shown);
        }
    })
    .await
    .unwrap();
}

/// Người hẹn vẫn còn `content.publish` nhưng ở nút tổ chức KHÁC nút của bài: cũng là bị rút quyền, không đăng.
#[tokio::test]
async fn con_quyen_o_nut_khac_thi_khong_chay() {
    TestDatabase::run(async |test| {
        let (app, tree) = crate::org_tests::app(test).await;
        let tenant = app.default_tenant();
        let made = crate::org_tests::entry(&app, "north", Some(tree.a), "post", "Bài A", "bai-a");
        let id = crate::org_tests::id(&made.await);
        let body = json!({"action": "publish", "run_at": at(30)});
        let (status, created) = schedule(&app, "north", &id, Some("*"), body).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let schedule = created["data"]["id"].as_str().unwrap().to_owned();
        // `north` chuyển sang nhánh B.
        let grants = PUBLISHER.map(|name| (name.to_owned(), Grant::new(tree.b, Scope::Subtree)));
        app.users().set("north", Principal::with_grants(Uuid::from_u128(1), grants));
        later(&app, 31).await;
        let failed = stored(&tenant, &schedule).await;
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.error_code.as_deref(), Some("permission_revoked"));
        assert_eq!(entry(&tenant, &id).await.status, "draft");
    })
    .await
    .unwrap();
}

/// Hẹn gỡ rồi hẹn đăng lại một bài đang đăng: lịch gỡ không đổi nội dung nên lịch đăng vẫn chạy đúng bản đã duyệt. Bài bị sửa
/// ở giữa (trước hay sau khi gỡ) thì lịch đăng không chạy, như mọi bài đổi sau khi hẹn.
#[tokio::test]
async fn hen_go_roi_dang_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let edit = async |id: &str| {
            let answer = app
                .patch(&format!("/api/v1/content/entries/{id}"))
                .token("cam")
                .header("if-match", "*")
                .json(json!({"title": "Chưa duyệt"}))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        };
        for (name, edited) in [("Không sửa", None), ("Sửa trước", Some(0)), ("Sửa sau", Some(1))]
        {
            let (id, _) = new_post(&app, "ada", name).await;
            service(&app)
                .change_status(&tenant, &ada(), uuid(&id), Action::Publish, None)
                .await
                .unwrap();
            let down = schedule_ok(&app, &id, "*", "unpublish", 10).await;
            let up = schedule_ok(&app, &id, "*", "publish", 20).await;
            if edited == Some(0) {
                edit(&id).await;
            }
            app.clock().advance(Duration::from_mins(11));
            service(&app).run_schedule(&tenant, uuid(&down)).await.unwrap();
            assert_eq!(stored(&tenant, &down).await.status, "done", "{name}");
            assert_eq!(entry(&tenant, &id).await.status, "draft", "{name}");
            if edited == Some(1) {
                edit(&id).await;
            }
            app.clock().advance(Duration::from_mins(10));
            service(&app).run_schedule(&tenant, uuid(&up)).await.unwrap();
            let up = stored(&tenant, &up).await;
            if edited.is_none() {
                assert_eq!((up.status.as_str(), up.error_code), ("done", None), "{name}");
                assert_eq!(entry(&tenant, &id).await.status, "published");
            } else {
                assert_eq!(up.error_code.as_deref(), Some("content.schedule_entry_changed"));
                assert_eq!(entry(&tenant, &id).await.status, "draft", "{name}");
            }
        }
    })
    .await
    .unwrap();
}

/// Trang cha và trang con hẹn cùng giờ, hai worker chạy cùng lúc: lịch của trang con xong hay còn chờ để thử lại, không bao
/// giờ hỏng oan vì cha vừa đăng xong đúng lúc con báo lỗi.
#[tokio::test]
async fn trang_cha_con_chay_cung_luc_khong_hong_oan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        for round in 0..6 {
            let mut body = json!({"kind": "page", "locale": "vi", "title": format!("Cha {round}")});
            let (_, parent) = create(&app, "ada", body.clone()).await;
            let parent = parent["data"]["id"].as_str().unwrap().to_owned();
            body["title"] = json!(format!("Con {round}"));
            body["parent_id"] = json!(parent);
            let (_, child) = create(&app, "ada", body).await;
            let child = child["data"]["id"].as_str().unwrap().to_owned();
            let first = schedule_ok(&app, &parent, "*", "publish", -1).await;
            let second = schedule_ok(&app, &child, "*", "publish", -1).await;
            let (one, two) = (service(&app), service(&app));
            let (of_child, of_parent) = tokio::join!(
                one.run_schedule(&tenant, uuid(&second)),
                two.run_schedule(&tenant, uuid(&first)),
            );
            of_parent.unwrap();
            let after = stored(&tenant, &second).await;
            let expected = if of_child.is_ok() { "done" } else { "pending" };
            assert_eq!((after.status.as_str(), &after.error_code), (expected, &None));
            service(&app).run_schedule(&tenant, uuid(&second)).await.unwrap();
            assert_eq!(entry(&tenant, &child).await.status, "published");
        }
    })
    .await
    .unwrap();
}
