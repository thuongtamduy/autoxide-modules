//! Người viết đã tự xoá bình luận, hay đã xoá tài khoản: quyết định nào của người duyệt sau đó cũng không đăng lại chữ và tên của họ — kể cả khi
//! hai việc chạy cùng lúc. Dấu nằm trên chính bình luận, nên người còn sống không bao giờ bị coi là đã xoá.

use std::sync::Mutex;

use autoxide_kernel::access::PhoneVerification;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde_json::json;
use uuid::Uuid;

use super::comments::*;
use super::*;
use crate::comments::entity::{Account, Block, Comment};
use crate::comments::privacy::CommentPerson;
use crate::people::PersonPart as _;

const ME: &str = "/engage/public/comments/me";

async fn account(app: &TestApp, user: u128) -> Account {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let find = read.find::<Account>();
    find.filter(Account::USER_ID.eq(Uuid::from_u128(user))).one().await.unwrap().unwrap()
}

/// Xoá lúc đang bị báo, rồi bị gỡ vì vi phạm, rồi được khôi phục vì gỡ nhầm: về "đã xoá", không về "đang hiện".
#[tokio::test]
async fn khoi_phuc_khong_dang_lai_ban_nguoi_viet_da_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        trusted(&app, "lan", LAN, "Lan", &entry).await;
        let comment = write(&app, "lan", &entry, "Rút lại").await;
        let kept = write(&app, "lan", &entry, "Để nguyên").await;
        assert_eq!(report(&app, "minh", "192.0.2.1", &comment).await, StatusCode::ACCEPTED);
        ok(&app, "DELETE", &format!("/engage/public/comments/{comment}"), "lan", None).await;
        let withdrawn = row(&app, &comment).await.unwrap().withdrawn_at;
        assert!(withdrawn.is_some());
        for id in [&comment, &kept] {
            assert_eq!(moderate(&app, id, "take_down").await["status"], "removed");
        }
        assert_eq!(moderate(&app, &comment, "approve").await["status"], "deleted");
        // Đối chứng: bản người viết không xoá thì hiện lại.
        assert_eq!(moderate(&app, &kept, "approve").await["status"], "published");
        let after = row(&app, &comment).await.unwrap();
        // Bản gốc vẫn giữ đủ hạn luật định, thôi tính là vi phạm.
        assert_eq!((after.body.as_str(), after.removed_at), ("Rút lại", None));
        assert_eq!((after.withdrawn_at, after.purge_at), (withdrawn, after.kept_until));
        let bodies: Vec<_> = shown(&app, &entry).await.iter().map(|c| c["body"].clone()).collect();
        assert_eq!(bodies.len(), 2);
        assert!(!bodies.contains(&json!("Rút lại")));
        assert_counts(&app).await;
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá cùng lúc người duyệt khôi phục từng bản đã gỡ: xen kẽ kiểu gì thì cuối cùng cũng không bản nào hiện, bản nào cũng mang dấu.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn xoa_tai_khoan_dong_thoi_voi_khoi_phuc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        trusted(&app, "lan", LAN, "Lan", &entry).await;
        let mut taken = Vec::new();
        for n in 0..8 {
            let comment = write(&app, "lan", &entry, &format!("Bản {n}")).await;
            moderate(&app, &comment, "take_down").await;
            taken.push(comment);
        }
        let restore = async |ids: Vec<&String>| {
            for id in ids {
                moderate(&app, id, "approve").await;
            }
        };
        // Một người khôi phục từ đầu, một người từ cuối: vòng xoá đi từ đầu gặp cả bản chưa khôi phục lẫn bản vừa hiện.
        let (first, last) = taken.split_at(4);
        let tenant = app.default_tenant();
        let (_, _, gone) = tokio::join!(
            restore(first.iter().collect()),
            restore(last.iter().rev().collect()),
            CommentPerson.forget(&tenant, Uuid::from_u128(LAN)),
        );
        gone.unwrap();
        assert!(shown(&app, &entry).await.is_empty());
        for id in &taken {
            let comment = row(&app, id).await.unwrap();
            assert_eq!(comment.status, "deleted", "{comment:?}");
            assert!(comment.author_gone() && comment.author_forgotten_at.is_some(), "{comment:?}");
        }
        assert_counts(&app).await;
        // Không còn gì để nêu cho lượt rà mỗi đêm.
        let people = crate::people::People { parts: vec![Arc::new(CommentPerson)] };
        let listed = modules_common::people_check::listed(&people, &tenant).await.unwrap();
        assert_eq!(listed, Vec::<Uuid>::new());
    })
    .await
    .unwrap();
}

/// Người quản trị chặn đúng lúc tài khoản đang được quên, khi còn bình luận chưa mang dấu: lệnh đặt được, nhưng không ở lại vô hạn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chan_dong_thoi_voi_xoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        trusted(&app, "lan", LAN, "Lan", &entry).await;
        for n in 0..12 {
            write(&app, "lan", &entry, &format!("Bản {n}")).await;
        }
        let tenant = app.default_tenant();
        let uri = format!("/engage/commenters/{}/blocks", Uuid::from_u128(LAN));
        let late = async {
            while account(&app, LAN).await.forgotten_at.is_none() {
                tokio::task::yield_now().await;
            }
            call(&app, "POST", &uri, "boss", Some(json!({"reason": "Thử"}))).await.0
        };
        let (gone, answer) =
            tokio::join!(CommentPerson.forget(&tenant, Uuid::from_u128(LAN)), late);
        gone.unwrap();
        assert!([StatusCode::CREATED, StatusCode::NOT_FOUND].contains(&answer), "{answer}");
        let blocks: Vec<Block> = tenant.db().read_latest().find().all().await.unwrap();
        assert!(blocks.iter().all(|block| block.ended_at.is_some()), "{blocks:?}");
    })
    .await
    .unwrap();
}

/// Người viết báo chính bình luận của mình rồi xoá tài khoản, đúng lúc người duyệt quyết các báo cáo đó: hai bên khoá cùng thứ tự, không ai kẹt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn xoa_tai_khoan_dong_thoi_voi_quyet_bao_cao_cua_chinh_ho() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        let people = [("lan", LAN, "Lan"), ("minh", MINH, "Minh"), ("hoa", HOA, "Hoa")];
        let mut reported = Vec::new();
        for (who, user, name) in people {
            trusted(&app, who, user, name, &entry).await;
            for n in 0..3 {
                let comment = write(&app, who, &entry, &format!("Bản {n} của {name}")).await;
                let ip = format!("192.0.2.{n}");
                assert_eq!(report(&app, who, &ip, &comment).await, StatusCode::ACCEPTED);
                reported.push(comment);
            }
        }
        let tenant = app.default_tenant();
        let forget = async |user: u128| {
            CommentPerson.forget(&tenant, Uuid::from_u128(user)).await.unwrap();
        };
        let decide = async |ids: &[String]| {
            for id in ids {
                let body = json!({"verdict": "approve", "reason": "Đã xem."});
                let uri = format!("/engage/comments/{id}/moderate");
                let (status, answer) = call(&app, "POST", &uri, "boss", Some(body)).await;
                // Xoá xong trước: chữ đã mất, hay người viết đã xoá và không còn việc nào.
                assert!([StatusCode::OK, StatusCode::CONFLICT].contains(&status), "{answer}");
            }
        };
        tokio::join!(
            forget(LAN),
            forget(MINH),
            forget(HOA),
            decide(&reported[..3]),
            decide(&reported[3..6]),
            decide(&reported[6..]),
        );
        assert!(shown(&app, &entry).await.is_empty());
        assert_counts(&app).await;
    })
    .await
    .unwrap();
}

/// Tên mới đã được duyệt; duyệt thêm một bình luận cũ còn mang tên cũ không bắt tên mới chờ lại từ đầu.
#[tokio::test]
async fn duyet_binh_luan_cu_giu_long_tin_voi_ten_dang_dung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        ready(&app, &app.default_tenant(), "lan", LAN, "Tên cũ").await;
        let old = write(&app, "lan", &entry, "Dưới tên cũ").await;
        ok(&app, "PUT", ME, "lan", Some(json!({"display_name": "Tên mới"}))).await;
        let new = write(&app, "lan", &entry, "Dưới tên mới").await;
        moderate(&app, &new, "approve").await;
        moderate(&app, &old, "approve").await;
        assert_eq!(account(&app, LAN).await.approved_name.as_deref(), Some("Tên mới"));
        let next = write(&app, "lan", &entry, "Hiện ngay").await;
        assert_eq!(row(&app, &next).await.unwrap().status, "published");
        // Bình luận dưới tên cũ được duyệt TRƯỚC thì tên mới vẫn phải qua duyệt; bị đánh dấu spam thì chờ lại, dù là bản cũ.
        moderate(&app, &old, "spam").await;
        let held = write(&app, "lan", &entry, "Chờ lại").await;
        assert_eq!(row(&app, &held).await.unwrap().status, "pending");
        moderate(&app, &old, "approve").await;
        assert_eq!(account(&app, LAN).await.approved_name.as_deref(), Some("Tên cũ"));
        let held = write(&app, "lan", &entry, "Vẫn chờ").await;
        assert_eq!(row(&app, &held).await.unwrap().status, "pending");
    })
    .await
    .unwrap();
}

/// Sổ xác thực mà ngay sau khi trả lời "đã xác thực" thì tài khoản bị xoá, như khi hai request chạy sát nhau.
struct GoneAfterAnswer {
    armed: Mutex<bool>,
}

#[autoxide_kernel::async_trait]
impl AccountVerification for GoneAfterAnswer {
    async fn phone(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<Option<PhoneVerification>, Error> {
        let armed = std::mem::take(&mut *self.armed.lock().unwrap());
        if armed {
            CommentPerson.forget(tenant, user).await?;
        }
        Ok(PROVED)
    }
}

#[tokio::test]
async fn tai_khoan_bi_xoa_sau_khi_da_kiem_so() {
    TestDatabase::run(async |test| {
        let accounts = Arc::new(GoneAfterAnswer { armed: Mutex::new(false) });
        let app = TestApp::builder(test)
            .provide::<dyn Mailer>(Arc::new(FakeMailer::new()))
            .provide::<dyn AccountVerification>(accounts.clone())
            .module(content::module())
            .module(crate::module())
            .user("boss", BOSS, &ALL)
            .user("lan", LAN, &[])
            .build()
            .await
            .unwrap();
        turn_on(&app, "boss").await;
        let entry = published(&app, "boss", "bai", None).await;
        ok(&app, "PUT", ME, "lan", Some(json!({"display_name": "Lan"}))).await;
        *accounts.armed.lock().unwrap() = true;
        let uri = format!("/engage/public/entries/{entry}/comments");
        let required = (StatusCode::FORBIDDEN, "engage.comments_verification_required");
        refused(&app, "POST", &uri, "lan", Some(json!({"body": "Muộn"})), required).await;
        let tenant = app.default_tenant();
        assert_eq!(tenant.db().read_latest().find::<Comment>().count().await.unwrap(), 0);
        assert!(account(&app, LAN).await.display_name.is_none());
    })
    .await
    .unwrap();
}

/// Dấu "đã xoá" là của một tài khoản cùng ID ở khách khác, còn người này vẫn có số đã xác thực: chọn lại tên là viết tiếp được, và lệnh chặn vô
/// thời hạn vẫn chặn.
#[tokio::test]
async fn nguoi_con_song_go_duoc_dau_da_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        trusted(&app, "lan", LAN, "Lan", &entry).await;
        let blocks = format!("/engage/commenters/{}/blocks", Uuid::from_u128(LAN));
        ok(&app, "POST", &blocks, "boss", Some(json!({"reason": "Quấy rối"}))).await;
        let tenant = app.default_tenant();
        CommentPerson.forget(&tenant, Uuid::from_u128(LAN)).await.unwrap();
        let uri = format!("/engage/public/entries/{entry}/comments");
        let nameless = (StatusCode::CONFLICT, "engage.comments_name_required");
        refused(&app, "POST", &uri, "lan", Some(json!({"body": "Còn đây"})), nameless).await;
        ok(&app, "PUT", ME, "lan", Some(json!({"display_name": "Lan"}))).await;
        let account = account(&app, LAN).await;
        assert_eq!((account.forgotten_at, account.approved_name), (None, None));
        let read = tenant.db().read_latest();
        let block = read.find::<Block>().one().await.unwrap().unwrap();
        assert!(block.active(Timestamp::now()), "{block:?}");
        let blocked = (StatusCode::FORBIDDEN, "engage.commenter_blocked");
        refused(&app, "POST", &uri, "lan", Some(json!({"body": "Còn đây"})), blocked).await;
    })
    .await
    .unwrap();
}
