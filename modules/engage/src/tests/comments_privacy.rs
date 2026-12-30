//! Test dữ liệu cá nhân của phần bình luận: xuất, xoá theo tài khoản, dọn theo hạn lưu.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::module::Module as _;
use autoxide_kernel::time::Duration;
use serde_json::{Value, json};
use uuid::Uuid;

use super::comments::*;
use super::comments_orgs::service;
use super::*;
use crate::comments::entity::{Account, Action, Block, Comment, Report};
use crate::comments::privacy::{CLEANUP, Cleanup, CommentPerson};
use crate::people::PersonPart as _;

async fn clean(app: &TestApp) {
    let job = JobContext::for_database(app.database().clone(), CLEANUP, Value::Null, 1)
        .declared_by(&crate::module().manifest());
    Cleanup.run(&job).await.unwrap();
}

/// Xoá tài khoản: chữ, tên, cờ xác thực mất; bản đã gỡ vì vi phạm và bản đang bị báo ở lại đúng tới lúc luật cho phép.
#[tokio::test]
async fn xoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        let fine = trusted(&app, "lan", LAN, "Lan", &entry).await;
        let minh = trusted(&app, "minh", MINH, "Minh", &entry).await;
        let taken = write(&app, "lan", &entry, "Vi phạm").await;
        let reported = write(&app, "lan", &entry, "Bị báo").await;
        let uri = format!("/engage/public/comments/{reported}/reports");
        ok(&app, "POST", &uri, "hoa", Some(json!({"reason": "abuse"}))).await;
        // Lan cũng là người báo một bình luận khác.
        let other = format!("/engage/public/comments/{minh}/reports");
        ok(&app, "POST", &other, "lan", Some(json!({"reason": "spam", "note": "Ghi chú của Lan"})))
            .await;
        moderate(&app, &taken, "take_down").await;

        let user = Uuid::from_u128(LAN);
        let tenant = app.default_tenant();
        let data = CommentPerson.export(&tenant, user).await.unwrap();
        assert_eq!(data["account"]["display_name"], "Lan");
        assert_eq!(data["comments"].as_array().unwrap().len(), 3);
        assert_eq!(data["reports"][0]["note"], "Ghi chú của Lan");
        let text = data.to_string();
        assert!(!text.contains("reporter_key") && !text.contains("Minh"), "{text}");

        // Gọi lại vô hại.
        for _ in 0..2 {
            CommentPerson.forget(&tenant, user).await.unwrap();
        }
        let gone = row(&app, &fine).await.unwrap();
        assert_eq!((gone.body.as_str(), gone.author_name.as_str(), gone.author_id), ("", "", None));
        let kept = row(&app, &taken).await.unwrap();
        assert_eq!((kept.status.as_str(), kept.body.as_str()), ("removed", "Vi phạm"));
        let waiting = row(&app, &reported).await.unwrap();
        assert_eq!((waiting.status.as_str(), waiting.body.as_str()), ("deleted", "Bị báo"));
        assert_eq!(shown(&app, &entry).await.len(), 1, "only the comment of Minh shows");
        assert_counts(&app).await;
        let read = autoxide_testkit::all_tenants(app.database()).read();
        let trace =
            async || read.find::<Account>().filter(Account::USER_ID.eq(user)).one().await.unwrap();
        let left = trace().await.unwrap();
        assert!(left.forgotten_at.is_some());
        assert_eq!((left.display_name, left.approved_name), (None, None));
        // Request còn dở của phiên cũ không ghi lại tên hay bình luận nào: `auth` xoá số cùng lúc với tài khoản.
        set_phone(&app, &tenant, LAN, None);
        let required = (StatusCode::FORBIDDEN, "engage.comments_verification_required");
        let name = Some(json!({"display_name": "Lan"}));
        super::comments::refused(&app, "PUT", "/engage/public/comments/me", "lan", name, required)
            .await;
        let uri = format!("/engage/public/entries/{entry}/comments");
        let body = Some(json!({"body": "Muộn"}));
        super::comments::refused(&app, "POST", &uri, "lan", body, required).await;
        assert!(trace().await.unwrap().display_name.is_none());
        assert_eq!(
            read.find::<Report>().filter(Report::REPORTER_ID.eq(Some(user))).count().await.unwrap(),
            0
        );
        // Quyết xong thì chữ của bản đang chờ cũng mất, và không ghi lại tên vào dòng tài khoản.
        moderate(&app, &reported, "approve").await;
        assert_eq!(row(&app, &reported).await.unwrap().body, "");
        assert_eq!(trace().await.unwrap().approved_name, None);
        // Không chặn được người đã xoá tài khoản, và thử chặn không dựng lại dòng tài khoản — cả sau khi dấu đã dọn.
        let blocks = format!("/engage/commenters/{user}/blocks");
        let block = Some(json!({"reason": "Muộn rồi"}));
        let gone = (StatusCode::NOT_FOUND, "engage.commenter_not_found");
        super::comments::refused(&app, "POST", &blocks, "boss", block.clone(), gone).await;
        app.clock().advance(Duration::from_days(31));
        clean(&app).await;
        assert!(trace().await.is_none(), "the trace goes after a month");
        super::comments::refused(&app, "POST", &blocks, "boss", block, gone).await;
        assert!(trace().await.is_none());
        // Khôi phục bản đã gỡ: thôi tính vi phạm, nhưng tên và chữ của người đã xoá tài khoản không trở lại website.
        assert_eq!(moderate(&app, &taken, "approve").await["status"], "deleted");
        assert_eq!(shown(&app, &entry).await.len(), 1);
        assert!(row(&app, &taken).await.unwrap().purge_at.is_some());
        // Người khác không bị đụng.
        assert_eq!(row(&app, &minh).await.unwrap().author_name, "Minh");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn don_theo_han_luu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(app.clock().now());
        let entry = published(&app, "boss", "bai", None).await;
        let live = trusted(&app, "lan", LAN, "Lan", &entry).await;
        let refused = write(&app, "lan", &entry, "Lạc đề").await;
        moderate(&app, &refused, "reject").await;
        let taken = write(&app, "lan", &entry, "Vi phạm").await;
        let parent = write(&app, "lan", &entry, "Gốc sẽ bị xoá").await;
        let child = reply(&app, "lan", &entry, &parent, "Trả lời ở lại").await;
        let busy = write(&app, "lan", &entry, "Bị báo rồi bài bị từ chối").await;
        ok(&app, "DELETE", &format!("/engage/public/comments/{parent}"), "lan", None).await;
        moderate(&app, &taken, "take_down").await;
        let uri = format!("/engage/public/comments/{busy}/reports");
        ok(&app, "POST", &uri, "hoa", Some(json!({"reason": "abuse"}))).await;
        ok(&app, "DELETE", &format!("/engage/public/comments/{busy}"), "lan", None).await;
        let blocks = format!("/engage/commenters/{}/blocks", Uuid::from_u128(LAN));
        ok(&app, "POST", &blocks, "boss", Some(json!({"days": 1, "reason": "Một ngày"}))).await;

        let left = async || {
            let mut left = Vec::new();
            for (name, id) in [
                ("live", &live),
                ("refused", &refused),
                ("taken", &taken),
                ("parent", &parent),
                ("child", &child),
                ("busy", &busy),
            ] {
                if row(&app, id).await.is_some() {
                    left.push(name);
                }
            }
            left
        };
        app.clock().advance(Duration::from_days(89));
        clean(&app).await;
        assert_eq!(left().await, ["live", "refused", "taken", "parent", "child", "busy"]);
        app.clock().advance(Duration::from_days(2));
        clean(&app).await;
        clean(&app).await;
        // Từ chối quá 90 ngày: mất. Việc chưa xử lý, bản đã gỡ, gốc còn trả lời: còn.
        assert_eq!(left().await, ["live", "taken", "parent", "child", "busy"]);
        app.clock().advance(Duration::from_days(600));
        clean(&app).await;
        assert_eq!(row(&app, &taken).await.unwrap().body, "Vi phạm", "kept for 24 months");
        app.clock().advance(Duration::from_days(60));
        clean(&app).await;
        assert_eq!(left().await, ["live", "parent", "child", "busy"]);
        let read = autoxide_testkit::all_tenants(app.database()).read();
        assert_eq!(read.find::<Block>().count().await.unwrap(), 0);
        assert_eq!(read.find::<Action>().count().await.unwrap(), 0);
        assert_eq!(read.find::<Report>().count().await.unwrap(), 1, "the open one stays");
        assert_eq!(read.find::<Comment>().count().await.unwrap(), 4);
        assert_counts(&app).await;
    })
    .await
    .unwrap();
}

/// Lệnh chặn vô thời hạn: người còn tài khoản thì ở lại mãi, người đã xoá tài khoản thì mất sau 24 tháng.
#[tokio::test]
async fn lenh_chan_vo_thoi_han_chi_don_khi_het_nguoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(app.clock().now());
        let entry = published(&app, "boss", "bai", None).await;
        for (who, user, name) in [("lan", LAN, "Lan"), ("minh", MINH, "Minh")] {
            trusted(&app, who, user, name, &entry).await;
            let blocks = format!("/engage/commenters/{}/blocks", Uuid::from_u128(user));
            ok(&app, "POST", &blocks, "boss", Some(json!({"reason": "Quấy rối"}))).await;
        }
        let tenant = app.default_tenant();
        CommentPerson.forget(&tenant, Uuid::from_u128(MINH)).await.unwrap();
        let left = async || {
            clean(&app).await;
            let blocks: Vec<Block> = tenant.db().read_latest().find().all().await.unwrap();
            blocks.into_iter().map(|block| block.user_id.as_u128()).collect::<Vec<_>>()
        };
        app.clock().advance(Duration::from_days(700));
        assert_eq!(left().await.len(), 2);
        app.clock().advance(Duration::from_days(60));
        assert_eq!(left().await, [LAN]);
    })
    .await
    .unwrap();
}

/// Bài đã xoá: 30 ngày sau bình luận mất hẳn, kể cả cái được duyệt sau khi bài xoá; cái từng bị gỡ thì đủ 24 tháng.
#[tokio::test]
async fn don_binh_luan_cua_bai_da_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(app.clock().now());
        let entry = published(&app, "boss", "bai", None).await;
        let root = trusted(&app, "lan", LAN, "Lan", &entry).await;
        let answer = reply(&app, "lan", &entry, &root, "Trả lời").await;
        let restored = write(&app, "lan", &entry, "Gỡ rồi khôi phục").await;
        moderate(&app, &restored, "take_down").await;
        moderate(&app, &restored, "approve").await;
        let waiting = write(&app, "lan", &entry, "Đang chờ").await;
        ok(&app, "DELETE", &format!("/content/entries/{entry}"), "boss", None).await;
        let service = service(&app);
        let event =
            Delivered::new(app.default_tenant(), "content", "content.entry_deleted", Value::Null)
                .subject(Some(format!("content.entry:{entry}")));
        service.handle(&event).await.unwrap();
        moderate(&app, &waiting, "approve").await;

        app.clock().advance(Duration::from_days(29));
        clean(&app).await;
        assert!(row(&app, &root).await.is_some());
        app.clock().advance(Duration::from_days(2));
        clean(&app).await;
        for gone in [&root, &answer, &waiting] {
            assert!(row(&app, gone).await.is_none());
        }
        assert_eq!(row(&app, &restored).await.unwrap().body, "Gỡ rồi khôi phục");
        app.clock().advance(Duration::from_days(720));
        clean(&app).await;
        assert!(row(&app, &restored).await.is_none());
    })
    .await
    .unwrap();
}

/// Job dọn chạy cùng lúc với yêu cầu gỡ mới: việc nào đã ghi thì bình luận của nó còn, không có việc mồ côi.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn don_dong_thoi_voi_yeu_cau_go() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(app.clock().now());
        let entry = published(&app, "boss", "bai", None).await;
        trusted(&app, "lan", LAN, "Lan", &entry).await;
        let mut refused = Vec::new();
        for n in 0..15 {
            let comment = write(&app, "lan", &entry, &format!("Lạc đề {n}")).await;
            moderate(&app, &comment, "reject").await;
            refused.push(comment);
        }
        app.clock().advance(Duration::from_days(91));
        let ask = async {
            for comment in refused.iter().rev() {
                let uri = format!("/engage/comments/{comment}/takedown-requests");
                let body = json!({"source": "self_found", "reason": "illegal"});
                let (status, answer) = call(&app, "POST", &uri, "boss", Some(body)).await;
                assert!([StatusCode::CREATED, StatusCode::NOT_FOUND].contains(&status), "{answer}");
            }
        };
        tokio::join!(clean(&app), ask);
        let read = autoxide_testkit::all_tenants(app.database()).read();
        for report in read.find::<Report>().all().await.unwrap() {
            let comment = row(&app, &report.comment_id.to_string()).await;
            assert_eq!(comment.unwrap().open_reports, 1);
        }
    })
    .await
    .unwrap();
}

/// Người viết, người báo, người đang bị chặn được nêu cho lượt quét mỗi đêm của `privacy`. Đã xoá thì thôi nêu, dù bản đã gỡ vì vi phạm, nhật ký duyệt và dấu chặn còn giữ ID theo luật: nêu lại thì mỗi đêm một event.
#[tokio::test]
async fn neu_moi_nguoi_con_dau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        trusted(&app, "lan", LAN, "Lan", &entry).await;
        let minh = trusted(&app, "minh", MINH, "Minh", &entry).await;
        let taken = write(&app, "lan", &entry, "Vi phạm").await;
        moderate(&app, &taken, "take_down").await;
        let uri = format!("/engage/public/comments/{minh}/reports");
        ok(&app, "POST", &uri, "lan", Some(json!({"reason": "spam"}))).await;
        let blocks = format!("/engage/commenters/{}/blocks", Uuid::from_u128(LAN));
        ok(&app, "POST", &blocks, "boss", Some(json!({"reason": "spam"}))).await;
        let people = crate::people::People { parts: vec![std::sync::Arc::new(CommentPerson)] };
        let tenant = app.default_tenant();
        let mut known = [LAN, MINH].map(Uuid::from_u128);
        known.sort_unstable();
        assert_eq!(modules_common::people_check::listed(&people, &tenant).await.unwrap(), known);
        modules_common::person_marks!(people, tenant, [Report[ID] REPORTER_ID]);
        // Người bị xoá thì bình luận của họ đi theo và tài khoản mang dấu đã quên, nên hai cột này thử trên một người mới, mỗi lần chỉ một cột có dấu.
        let nga = trusted(&app, "hoa", HOA, "Hoa", &entry).await;
        let write = tenant.db().begin_write().await.unwrap();
        let gone = write.delete::<Account>().filter(Account::USER_ID.eq(Uuid::from_u128(HOA)));
        gone.exec().await.unwrap();
        write.commit().await.unwrap();
        let listed = modules_common::people_check::listed(&people, &tenant).await.unwrap();
        assert_eq!(listed, [Uuid::from_u128(HOA)], "chỉ còn dấu ở bình luận {nga}");
        modules_common::people_check::deleted(&people, &tenant, listed[0]).await.unwrap();
        assert!(modules_common::people_check::listed(&people, &tenant).await.unwrap().is_empty());
        let write = tenant.db().begin_write().await.unwrap();
        let back = write.update::<Account>().set(Account::FORGOTTEN_AT, None);
        back.filter(Account::USER_ID.eq(Uuid::from_u128(LAN))).exec().await.unwrap();
        write.commit().await.unwrap();
        let listed = modules_common::people_check::listed(&people, &tenant).await.unwrap();
        assert_eq!(listed, [Uuid::from_u128(LAN)], "chỉ còn dấu ở sổ tài khoản viết bình luận");
        modules_common::people_check::deleted(&people, &tenant, listed[0]).await.unwrap();
        assert!(modules_common::people_check::listed(&people, &tenant).await.unwrap().is_empty());
        // Lệnh chặn đã tính hạn giữ thì không nêu; còn hiệu lực thì nêu.
        let write = tenant.db().begin_write().await.unwrap();
        write.update::<Block>().set(Block::ENDED_AT, None).exec().await.unwrap();
        write.commit().await.unwrap();
        modules_common::person_marks!(people, tenant, [Report[ID] REPORTER_ID]);
        let write = tenant.db().begin_write().await.unwrap();
        write.update::<Block>().set(Block::ENDED_AT, None).exec().await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(
            modules_common::people_check::listed(&people, &tenant).await.unwrap(),
            [Uuid::from_u128(LAN)]
        );
    })
    .await
    .unwrap();
}
