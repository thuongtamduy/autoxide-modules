//! Bình luận sau khi tách / gộp khách thật: người duyệt ở khách mới quyết và chặn được như ở khách cũ, dù sổ tên người bình luận ở lại; người đã xoá
//! tài khoản ở một bên không làm mất chữ của người còn sống ở bên kia; lệnh chặn chép sang hai nhánh vẫn còn khi cả hai gộp vào khách thứ ba.

use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::module::Module as _;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use serde_json::{Value, json};
use uuid::Uuid;

use super::comments::{LAN, MINH, PROVED, call, id, ok, published, refused, set_phone, turn_on};
use super::newsletter::API;
use super::relocation::{HAN, World, reader, rows};
use super::*;
use crate::comments::entity::{Account, Block, Comment};
use crate::comments::privacy::{CLEANUP, Cleanup, CommentPerson};
use crate::people::PersonPart as _;

const ME: &str = "/engage/public/comments/me";

async fn write(world: &World, who: &str, entry: &str, body: &str) -> String {
    let uri = format!("/engage/public/entries/{entry}/comments");
    id(&ok(&world.app, "POST", &uri, who, Some(json!({"body": body}))).await)
}

/// `who` quyết bình luận; trả (trạng thái, chữ, tên) sau đó.
async fn decide(world: &World, who: &str, comment: &str, verdict: &str) -> [String; 3] {
    let body = json!({"verdict": verdict, "reason": "Đã xem.", "basis": "Luật 116/2025/QH15"});
    let uri = format!("/engage/comments/{comment}/moderate");
    let after = ok(&world.app, "POST", &uri, who, Some(body)).await;
    ["status", "body", "author_name"].map(|name| after[name].as_str().unwrap_or("").to_owned())
}

async fn ask_down(world: &World, who: &str, comment: &str) {
    let body = json!({"source": "self_found", "reason": "other", "note": "Xem lại"});
    let uri = format!("/engage/comments/{comment}/takedown-requests");
    ok(&world.app, "POST", &uri, who, Some(body)).await;
}

async fn name(world: &World, tenant: &TenantContext, who: &str, user: u128) {
    set_phone(&world.app, tenant, user, PROVED);
    ok(&world.app, "PUT", ME, who, Some(json!({"display_name": "Lan"}))).await;
}

fn blocks_of(user: u128) -> String {
    format!("/engage/commenters/{}/blocks", Uuid::from_u128(user))
}

/// Ở khách mới: cho hiện bản đang chờ, bác yêu cầu gỡ, khôi phục bản đã gỡ đều giữ nguyên chữ và tên người viết. Đối chứng: người viết đã xoá tài
/// khoản TRƯỚC khi tách thì khôi phục không đăng lại.
#[tokio::test]
async fn duyet_o_khach_moi_giu_chu_cua_nguoi_viet() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let acme = world.tenant("acme").await;
        name(&world, &acme, "lan", LAN).await;
        name(&world, &acme, "minh", MINH).await;
        let entry = published(&world.app, "boss", "bac", Some(world.north)).await;
        let waiting = write(&world, "lan", &entry, "Đang chờ").await;
        let asked = write(&world, "lan", &entry, "Bị yêu cầu gỡ").await;
        let taken = write(&world, "lan", &entry, "Gỡ nhầm").await;
        let gone = write(&world, "minh", &entry, "Của người đã đi").await;
        decide(&world, "boss", &asked, "approve").await;
        ask_down(&world, "boss", &asked).await;
        for comment in [&taken, &gone] {
            decide(&world, "boss", comment, "take_down").await;
        }
        CommentPerson.forget(&acme, Uuid::from_u128(MINH)).await.unwrap();

        let moved = world.split().await;
        turn_on(&world.app, "north").await;
        assert!(rows::<Account>(&moved).await.is_empty(), "sổ tên ở lại khách cũ");
        for (comment, text) in
            [(&waiting, "Đang chờ"), (&asked, "Bị yêu cầu gỡ"), (&taken, "Gỡ nhầm")]
        {
            let after = decide(&world, "north", comment, "approve").await;
            assert_eq!(after, ["published", text, "Lan"]);
        }
        assert_eq!(decide(&world, "north", &gone, "approve").await[0], "deleted");
        let uri = format!("/engage/public/entries/{entry}/comments");
        let public = ok(&world.app, "GET", &uri, "north", None).await;
        assert_eq!(public.as_array().unwrap().len(), 3, "{public}");
    })
    .await
    .unwrap();
}

/// Khách mới chặn được người viết đã sang cùng bình luận của họ, hai người cùng bấm thì chỉ một lệnh; người đã xoá tài khoản thì không, kể cả khi
/// khách mới chỉ biết điều đó qua dấu trên bình luận.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn khach_moi_chan_duoc_nguoi_viet_da_sang() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let acme = world.tenant("acme").await;
        let entry = published(&world.app, "boss", "bac", Some(world.north)).await;
        for (who, user) in [("lan", LAN), ("minh", MINH)] {
            name(&world, &acme, who, user).await;
            let bad = write(&world, who, &entry, "Vi phạm").await;
            decide(&world, "boss", &bad, "take_down").await;
        }
        CommentPerson.forget(&acme, Uuid::from_u128(MINH)).await.unwrap();
        let moved = world.split().await;
        turn_on(&world.app, "north").await;

        let block = || Some(json!({"reason": "Vi phạm nhiều lần", "days": 60}));
        let uri = blocks_of(LAN);
        let answers = tokio::join!(
            call(&world.app, "POST", &uri, "north", block()),
            call(&world.app, "POST", &uri, "north", block()),
        );
        let mut codes = [answers.0, answers.1].map(|(status, _)| status.as_u16());
        codes.sort_unstable();
        assert_eq!(codes, [201, 409]);
        set_phone(&world.app, &moved, LAN, PROVED);
        ok(&world.app, "PUT", ME, "lan-north", Some(json!({"display_name": "Lan"}))).await;
        let blocked = (StatusCode::FORBIDDEN, "engage.commenter_blocked");
        let post = format!("/engage/public/entries/{entry}/comments");
        let body = Some(json!({"body": "Chào"}));
        refused(&world.app, "POST", &post, "lan-north", body, blocked).await;

        let missing = (StatusCode::NOT_FOUND, "engage.commenter_not_found");
        refused(&world.app, "POST", &blocks_of(MINH), "north", block(), missing).await;
        let left = rows::<Account>(&moved).await;
        assert_eq!(left.len(), 1, "từ chối thì không dựng dòng nào: {left:?}");
    })
    .await
    .unwrap();
}

/// Lan xoá tài khoản ở khách cũ nhưng còn tài khoản ở khách mới (core chép sang khi tách). Gộp về, dấu "đã xoá" ở khách nhận không nói về người còn
/// sống: bình luận của họ khôi phục được, chặn được, và họ viết tiếp được sau khi chọn lại tên. Bản cũ ở khách nhận thì vẫn không hiện lại.
#[tokio::test]
async fn dau_da_xoa_cua_khach_nhan_khong_dung_nguoi_con_song() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let acme = world.tenant("acme").await;
        name(&world, &acme, "lan", LAN).await;
        let north = published(&world.app, "boss", "bac", Some(world.north)).await;
        let south = published(&world.app, "boss", "nam", Some(world.south)).await;
        let alive = write(&world, "lan", &north, "Còn sống").await;
        let gone = write(&world, "lan", &south, "Đã xoá").await;
        for comment in [&alive, &gone] {
            decide(&world, "boss", comment, "take_down").await;
        }
        let moved = world.split().await;
        turn_on(&world.app, "north").await;
        name(&world, &moved, "lan-north", LAN).await;
        set_phone(&world.app, &acme, LAN, None);
        CommentPerson.forget(&acme, Uuid::from_u128(LAN)).await.unwrap();

        world.app.merge_tenant("acme-north", "acme", world.root).await.unwrap();
        assert_eq!(decide(&world, "boss", &alive, "approve").await[0], "published");
        assert_eq!(decide(&world, "boss", &gone, "approve").await[0], "deleted");
        set_phone(&world.app, &acme, LAN, PROVED);
        name(&world, &acme, "lan", LAN).await;
        write(&world, "lan", &north, "Viết tiếp").await;
        ok(&world.app, "POST", &blocks_of(LAN), "boss", Some(json!({"reason": "Thử"}))).await;
        let kept: Vec<Comment> = rows(&acme).await;
        assert_eq!(kept.iter().filter(|row| row.author_forgotten_at.is_some()).count(), 1);
    })
    .await
    .unwrap();
}

/// Lệnh chặn ở nút gốc được chép sang hai nhánh vừa tách, hai bản cùng ID. Trước khi gộp nhánh thứ hai vào một khách THỨ BA, người vận hành gỡ rồi đặt
/// lại lệnh đó ở nhánh (`docs/DECISIONS.md`, "GỘP: trước"): người đó vẫn bị chặn ở website của từng nhánh.
#[tokio::test]
async fn hai_nhanh_gop_vao_khach_thu_ba_van_con_lenh_chan() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let acme = world.tenant("acme").await;
        name(&world, &acme, "minh", MINH).await;
        // Không bình luận nào ở Bắc: khách mới chỉ biết người này qua lệnh chặn được chép sang.
        let (bac, nam) = (
            published(app, "boss", "bac", Some(world.north)).await,
            published(app, "boss", "nam", Some(world.south)).await,
        );
        write(&world, "minh", &nam, "Quấy rối").await;
        let block = json!({"org_id": world.root.as_uuid(), "reason": "Quấy rối"});
        ok(app, "POST", &blocks_of(MINH), "boss", Some(block)).await;
        // Danh sách không gửi thì có hiệu lực trong cả khách: không phải đặt lại gì.
        let nam_list = world.list("boss", Some(world.south), "nam").await;
        let bac_list = world.list("boss", Some(world.north), "bac").await;
        let hand = json!({"email": HAN, "org_id": world.root.as_uuid()});
        world.post("boss", &format!("{API}/blocked"), hand).await;
        let south = OrgId::from_uuid(world.south);
        app.split_tenant("acme", south, "acme-south", "spare2").await.unwrap();
        world.split().await;
        let other = world.tenant("other").await;
        let top = OrgId::from_uuid(other.id().as_uuid());
        app.merge_tenant("acme-south", "other", top).await.unwrap();

        let standing = ok(app, "GET", "/engage/comment-blocks", "north", None).await;
        let lift = format!("/engage/comment-blocks/{}/lift", id(&standing[0]));
        ok(app, "POST", &lift, "north", Some(json!({"reason": "Đặt lại trước khi gộp"}))).await;
        let again = Some(json!({"reason": "Quấy rối"}));
        ok(app, "POST", &blocks_of(MINH), "north", again).await;
        app.merge_tenant("acme-north", "other", top).await.unwrap();

        app.users().set("minh-other", reader(MINH).in_tenant(other.id()));
        name(&world, &other, "minh-other", MINH).await;
        let blocked = (StatusCode::FORBIDDEN, "engage.commenter_blocked");
        for entry in [&bac, &nam] {
            let uri = format!("/engage/public/entries/{entry}/comments");
            let body = Some(json!({"body": "Chào"}));
            refused(app, "POST", &uri, "minh-other", body, blocked).await;
        }
        world.work().await;
        for list in [bac_list, nam_list] {
            assert_eq!(world.import("other", list, &[HAN]).await, (0, 0, 1));
        }
        let standing: Vec<Block> = rows(&other).await;
        let units: Vec<_> =
            standing.iter().filter(|b| b.lifted_at.is_none()).map(|b| b.org_id).collect();
        assert_eq!(units, [world.south, world.north]);
    })
    .await
    .unwrap();
}

/// Người đã tự xoá hết bình luận rồi xoá tài khoản thì không còn ai để chặn, ở khách mới cũng như ở khách cũ khi sổ tài khoản đã hết dấu.
#[tokio::test]
async fn khong_chan_nguoi_da_xoa_tai_khoan_khong_con_binh_luan() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let acme = world.tenant("acme").await;
        name(&world, &acme, "minh", MINH).await;
        let entry = published(&world.app, "boss", "bac", Some(world.north)).await;
        let comment = write(&world, "minh", &entry, "Rút lại").await;
        ok(&world.app, "DELETE", &format!("/engage/public/comments/{comment}"), "minh", None).await;
        let minh = Uuid::from_u128(MINH);
        CommentPerson.forget(&acme, minh).await.unwrap();
        set_phone(&world.app, &acme, MINH, None);
        // Như job dọn sau 30 ngày.
        let write = acme.db().begin_write().await.unwrap();
        write.delete::<Account>().filter(Account::USER_ID.eq(minh)).exec().await.unwrap();
        write.commit().await.unwrap();
        let gone = (StatusCode::NOT_FOUND, "engage.commenter_not_found");
        let body = || Some(json!({"reason": "Thử", "org_id": world.north}));
        refused(&world.app, "POST", &blocks_of(MINH), "boss", body(), gone).await;
        let moved = world.split().await;
        refused(&world.app, "POST", &blocks_of(MINH), "north", body(), gone).await;
        for tenant in [&acme, &moved] {
            assert!(rows::<Account>(tenant).await.iter().all(|row| row.user_id != minh));
        }
    })
    .await
    .unwrap();
}

/// LAN bị chặn vô thời hạn ở nhánh Bắc, xoá tài khoản ở đó, còn tài khoản ở khách cũ. Gộp về thì lệnh chặn lại có hiệu lực với LAN: job dọn không xoá nó dù
/// ngày kết thúc của tài khoản kia đã qua hạn lưu. Đối chứng: lệnh chặn của MINH, không còn tài khoản ở đâu, thì xoá.
#[tokio::test]
async fn lenh_chan_con_hieu_luc_khong_bi_don_sau_khi_gop() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let acme = world.tenant("acme").await;
        let entry = published(&world.app, "boss", "bac", Some(world.north)).await;
        for (who, user) in [("lan", LAN), ("minh", MINH)] {
            name(&world, &acme, who, user).await;
            write(&world, who, &entry, "Vi phạm").await;
        }
        let moved = world.split().await;
        for user in [LAN, MINH] {
            ok(&world.app, "POST", &blocks_of(user), "north", Some(json!({"reason": "Quấy rối"})))
                .await;
            CommentPerson.forget(&moved, Uuid::from_u128(user)).await.unwrap();
        }
        world.app.merge_tenant("acme-north", "acme", world.root).await.unwrap();
        CommentPerson.forget(&acme, Uuid::from_u128(MINH)).await.unwrap();
        let old = acme.db().begin_write().await.unwrap();
        let long_ago = Timestamp::now() - Duration::from_days(3 * 365);
        old.update::<Block>().set(Block::ENDED_AT, Some(long_ago)).exec().await.unwrap();
        old.commit().await.unwrap();
        let job = JobContext::for_database(acme.database().clone(), CLEANUP, Value::Null, 1)
            .declared_by(&crate::module().manifest());
        Cleanup.run(&job).await.unwrap();
        let left: Vec<Block> = rows(&acme).await;
        assert_eq!(left.len(), 1, "{left:?}");
        assert_eq!((left[0].user_id, left[0].ended_at), (Uuid::from_u128(LAN), None));
    })
    .await
    .unwrap();
}
