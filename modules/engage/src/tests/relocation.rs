//! Tách một nhánh thành khách riêng và gộp hai khách THẬT (`TestApp::split_tenant` / `merge_tenant`): form và bài gửi, bình luận,
//! người nhận bản tin đi đúng website của mình; lời từ chối, dòng không gửi, bằng chứng đồng ý còn nguyên hiệu lực — kể cả của người
//! chỉ còn lại HMAC và qua link trong thư gửi từ trước; không khách nào thấy dữ liệu của khách kia.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AcceptedBy, HasId, InTenant, Queries as _, Record};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::relocation_violations;
use serde_json::{Value, json};
use uuid::Uuid;

use super::comments::{BOSS, LAN, MINH, PROVED, id, ok, published, setting, turn_on};
use super::newsletter::{ADA, API, PUBLIC, token_in};
use super::*;
use crate::comments::entity::{Account, Block, Comment};
use crate::newsletter::entity::{
    Blocked, Campaign, Consent, Delivery, List, Subscriber, Subscription,
};

pub(super) const BOB: &str = "bob@example.com";
pub(super) const EVE: &str = "eve@example.com";
pub(super) const HAN: &str = "han@example.com";
pub(super) const SHARED: &str = "api.example.com";

pub(super) fn boss() -> Principal {
    let own = [super::comments::ALL.as_slice(), &super::newsletter::ALL, &super::forms::ALL];
    let names = own.concat().into_iter().map(str::to_owned);
    Principal::new(Uuid::from_u128(BOSS), names)
}

pub(super) fn reader(user: u128) -> Principal {
    Principal::new(Uuid::from_u128(user), Vec::<String>::new())
}

/// Khách `acme`: gốc → Bắc, Nam. Khách `other` ở database riêng. `boss` / `other` quản trị, `lan` / `minh` là người đọc của `acme`,
/// `lan-other` là chính tài khoản của `lan` ở khách kia (như sau một lần tách).
pub(super) struct World {
    pub(super) app: TestApp,
    pub(super) mailer: Arc<FakeMailer>,
    pub(super) root: OrgId,
    pub(super) north: Uuid,
    pub(super) south: Uuid,
    /// Nút dưới Bắc.
    shop: Uuid,
}

impl World {
    pub(super) async fn new(test: &TestDatabase) -> World {
        World::with(test, |builder| builder).await
    }

    /// Như [`Self::new`]; `more` thêm thứ mà bài test cần vào app.
    pub(super) async fn with<'t>(
        test: &'t TestDatabase,
        more: impl FnOnce(TestAppBuilder<'t>) -> TestAppBuilder<'t>,
    ) -> World {
        let mailer = Arc::new(FakeMailer::new());
        let app = more(with_mail(test, mailer.clone()))
            .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
            .setting("AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT", "1")
            .user("ops", 9, &["kernel.tenants.read", "kernel.tenants.manage"])
            .tenant("acme")
            .tenant_dedicated("other")
            .tenant("beta")
            .placement("spare")
            .placement("spare2")
            .domain("acme", "acme.example.com")
            .principal_in("acme", "boss", boss())
            .principal_in("other", "other", boss())
            .principal_in("acme", "lan", reader(LAN))
            .principal_in("acme", "minh", reader(MINH))
            .principal_in("other", "lan-other", reader(LAN))
            .principal_in("beta", "lan-beta", reader(LAN))
            .publish_users()
            .build()
            .await
            .unwrap();
        let units = [OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7())];
        let acme = app.tenant("acme").await.unwrap();
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, acme.id()).await.unwrap();
        for unit in units {
            OrgTree::insert(&write, acme.id(), unit, root, 8).await.unwrap();
        }
        let shop = OrgId::from_uuid(Uuid::now_v7());
        OrgTree::insert(&write, acme.id(), shop, units[0], 8).await.unwrap();
        write.commit().await.unwrap();
        let other = app.tenant("other").await.unwrap();
        let write = autoxide_testkit::all_tenants(other.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, other.id()).await.unwrap();
        write.commit().await.unwrap();
        let [north, south] = units.map(|unit| unit.as_uuid());
        let world = World { app, mailer, root, north, south, shop: shop.as_uuid() };
        for who in ["boss", "other"] {
            turn_on(&world.app, who).await;
            world.sender(who).await;
        }
        world
    }

    /// Mọi cài đặt bản tin cần có của khách `who`; cài đặt không đi theo khi tách / gộp.
    pub(super) async fn sender(&self, who: &str) {
        for (name, value) in [
            ("engage.link.newsletter_confirm", "https://api.example.com/ok?token={token}"),
            ("engage.link.newsletter_preferences", "https://api.example.com/me?token={token}"),
            ("engage.newsletter_sender_name", "Cửa hàng Ví Dụ"),
            ("engage.newsletter_sender_phone", "1900 0000"),
            ("engage.newsletter_sender_email", "tin@example.com"),
            ("engage.newsletter_sender_address", "1 Đường Ví Dụ"),
        ] {
            setting(&self.app, who, name, value).await;
        }
    }

    pub(super) async fn tenant(&self, slug: &str) -> TenantContext {
        self.app.tenant(slug).await.unwrap()
    }

    pub(super) async fn split(&self) -> TenantContext {
        let north = OrgId::from_uuid(self.north);
        let moved = self.app.split_tenant("acme", north, "acme-north", "spare").await.unwrap();
        self.app.users().set("north", boss().in_tenant(moved.id()));
        self.app.users().set("lan-north", reader(LAN).in_tenant(moved.id()));
        moved
    }

    pub(super) async fn work(&self) {
        while self.app.run_jobs().await.unwrap() > 0 {}
    }

    pub(super) async fn post(&self, who: &str, uri: &str, body: Value) -> Value {
        ok(&self.app, "POST", uri.strip_prefix("/api/v1").unwrap(), who, Some(body)).await
    }

    pub(super) async fn list(&self, who: &str, org: Option<Uuid>, key: &str) -> Uuid {
        let body = json!({"key": key, "name": key, "locale": "vi", "public": true, "consent_text": "Đồng ý.", "org_id": org});
        self.post(who, &format!("{API}/lists"), body).await["id"].as_str().unwrap().parse().unwrap()
    }

    /// Đăng ký `email` vào `key` ở khách của `who`; trả token trong thư xác nhận.
    pub(super) async fn ask(&self, who: &str, email: &str, key: &str) -> String {
        self.mailer.clear();
        let lists = json!([{"key": key, "consent": true, "consent_version": 1}]);
        self.post(who, &format!("{PUBLIC}/subscribe"), json!({"email": email, "lists": lists}))
            .await;
        self.work().await;
        token_in(&self.mailer.last().unwrap())
    }

    pub(super) async fn join(&self, who: &str, email: &str, key: &str) {
        let token = self.ask(who, email, key).await;
        assert_eq!(self.open(SHARED, "confirm", &token).await, StatusCode::OK);
    }

    /// Mở link `what` trong thư ở địa chỉ `host`, không đăng nhập.
    pub(super) async fn open(&self, host: &str, what: &str, token: &str) -> StatusCode {
        self.request(what, token).host(host).send().await.unwrap().status_code()
    }

    /// Như [`Self::open`], do trình duyệt đang ở trang web `https://<site>` gọi tới địa chỉ chung của API.
    pub(super) async fn open_on(&self, site: &str, what: &str, token: &str) -> StatusCode {
        let request = self.request(what, token).host(SHARED);
        let origin = format!("https://{site}");
        request.header("origin", &origin).send().await.unwrap().status_code()
    }

    pub(super) fn request(&self, what: &str, token: &str) -> autoxide_testkit::TestRequest<'_> {
        match what {
            "confirm" => self.app.post(&format!("{PUBLIC}/confirm")).json(json!({"token": token})),
            "preferences" => self.app.get(&format!("{PUBLIC}/preferences?token={token}")),
            _ => self.app.post(&format!("{PUBLIC}/unsubscribe?token={token}")),
        }
    }

    /// Gửi một đợt tới `list`; trả token huỷ một chạm trong thư tới `email`.
    pub(super) async fn campaign(&self, who: &str, list: Uuid, email: &str) -> String {
        self.mailer.clear();
        let draft = self.draft(who, list).await;
        self.post(who, &format!("{API}/campaigns/{draft}/send"), json!({})).await;
        self.work().await;
        let mail = self.mailer.to(email).pop().unwrap();
        let (_, link) = mail.headers.iter().find(|(name, _)| name == "List-Unsubscribe").unwrap();
        link.split_once("token=").unwrap().1.trim_end_matches('>').to_owned()
    }

    pub(super) async fn draft(&self, who: &str, list: Uuid) -> String {
        let body = json!({"list_id": list, "subject": "Tin", "body_text": "Hàng mới."});
        id(&self.post(who, &format!("{API}/campaigns"), body).await)
    }

    /// Nhập `emails` vào `list`; trả (thêm, đang nhận sẵn, bị từ chối).
    pub(super) async fn import(&self, who: &str, list: Uuid, emails: &[&str]) -> (i64, i64, i64) {
        let people: Vec<Value> = emails.iter().map(|email| json!({"email": email})).collect();
        let body = json!({"consent_source": "Phiếu giấy", "consent_text": "Đồng ý.", "consented_at": "2026-12-01T00:00:00Z", "subscribers": people});
        let done = self.post(who, &format!("{API}/lists/{list}/import"), body).await;
        let number = |name: &str| done[name].as_i64().unwrap();
        (number("added"), number("already_subscribed"), number("refused"))
    }

    pub(super) async fn status(&self, slug: &str, email: &str, list: Uuid) -> Option<String> {
        let tenant = self.tenant(slug).await;
        let person =
            rows::<Subscriber>(&tenant).await.into_iter().find(|row| row.email == email)?;
        let mut all = rows::<Subscription>(&tenant).await;
        all.retain(|row| row.list_id == list && row.subscriber_id == person.id);
        all.pop().map(|row| row.status)
    }

    pub(super) async fn refuse_all(&self, who: &str, email: &str) {
        let body = json!({"email": email, "channel": "phone"});
        self.post(who, &format!("{API}/refusals"), body).await;
    }

    pub(super) async fn erase(&self, who: &str, email: &str) {
        self.post(who, &format!("{API}/data/erase"), json!({"email": email})).await;
    }
}

/// Mọi dòng của khách `tenant`, theo ID.
pub(super) async fn rows<R>(tenant: &TenantContext) -> Vec<R>
where
    R: HasId + Record,
    R::Scope: AcceptedBy<InTenant>,
{
    let mut all = tenant.db().read_latest().find::<R>().all().await.unwrap();
    all.sort_by_key(HasId::id);
    all
}

#[tokio::test]
async fn khai_du_moi_bang() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        assert_eq!(relocation_violations(&world.app).await.unwrap(), Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Bản tin của nhánh sang khách mới: ai đang nhận vẫn nhận, ai đã từ chối (kể cả đã xoá dữ liệu) không nhận lại được, link trong thư
/// cũ còn dùng được; đợt gửi hẹn trước dừng chờ người của khách mới; người của nhánh kia không sang.
#[tokio::test]
async fn tach_giu_dong_y_va_tu_choi() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let bac = world.list("boss", Some(world.north), "bac").await;
        let nam = world.list("boss", Some(world.south), "nam").await;
        for email in [ADA, BOB, EVE, "kim@example.com"] {
            world.join("boss", email, "bac").await;
        }
        world.join("boss", "nam@example.com", "nam").await;
        let click = world.campaign("boss", bac, ADA).await;
        let late = world.ask("boss", "moi@example.com", "bac").await;
        world.refuse_all("boss", BOB).await;
        world.refuse_all("boss", EVE).await;
        world.erase("boss", EVE).await;
        let planned = world.draft("boss", bac).await;
        let at = Timestamp::now() + Duration::from_hours(5);
        world.post("boss", &format!("{API}/campaigns/{planned}/schedule"), json!({"at": at})).await;
        let acme = world.tenant("acme").await;
        let consents = rows::<Consent>(&acme).await.len();
        // Người quản trị chặn tay một địa chỉ ở nút gốc: chặn cả nhánh.
        let by_hand = json!({"email": HAN, "note": "Gọi điện", "org_id": world.root.as_uuid()});
        world.post("boss", &format!("{API}/blocked"), by_hand).await;

        let moved = world.split().await;
        world.work().await;
        let there = "acme-north";
        assert_eq!(world.status(there, ADA, bac).await.as_deref(), Some("subscribed"));
        assert_eq!(world.status(there, BOB, bac).await.as_deref(), Some("unsubscribed"));
        assert_eq!(world.status(there, "nam@example.com", nam).await, None);
        assert_eq!(
            world.status("acme", "nam@example.com", nam).await.as_deref(),
            Some("subscribed")
        );
        assert_eq!(world.status("acme", ADA, bac).await, None);
        assert!(rows::<Subscriber>(&moved).await.iter().all(|row| row.org_id == world.north));
        assert!(rows::<List>(&moved).await.iter().all(|row| row.key == "bac"));
        assert!(
            rows::<Delivery>(&acme).await.is_empty() && !rows::<Delivery>(&moved).await.is_empty()
        );
        // Dòng của nhánh đi (hai người từ chối), dòng ở nút gốc được chép (hai lời từ chối đó và địa chỉ chặn tay), chỉ còn HMAC.
        let blocked: Vec<Blocked> = rows(&moved).await;
        let (own, copied): (Vec<_>, Vec<_>) =
            blocked.iter().partition(|row| row.set_at_org_id == world.north);
        assert_eq!((own.len(), copied.len()), (2, 3), "{blocked:?}");
        assert!(copied.iter().all(|row| {
            row.org_id == world.north
                && row.email.is_none()
                && row.note.is_none()
                && row.created_by.is_none()
        }));
        let split = (rows::<Consent>(&acme).await.len(), rows::<Consent>(&moved).await.len());
        assert_eq!(split.0 + split.1, consents, "không mất bằng chứng nào");

        // Khách mới nhập danh sách: người từ chối và người chỉ còn HMAC bị loại như trước khi tách.
        world.sender("north").await;
        assert_eq!(
            world.import("north", bac, &[BOB, EVE, ADA, "new@example.com", HAN]).await,
            (1, 1, 3)
        );
        let export = format!("{API}/data/export");
        let kept = world.post("north", &export, json!({"email": EVE})).await;
        assert!(!kept["consents"].as_array().unwrap().is_empty(), "{kept}");

        // Lời từ chối là với cả `acme` lúc đó: khách còn lại vẫn nhớ, dù người đó chỉ đăng ký ở nhánh đã đi, và không giữ email của họ.
        assert_eq!(world.import("boss", nam, &[BOB, EVE]).await, (0, 0, 2));
        let named: Vec<_> =
            rows::<Blocked>(&acme).await.into_iter().filter_map(|row| row.email).collect();
        assert_eq!(named, [HAN], "chỉ dòng khách cũ tự ghi ở gốc");

        // Đợt hẹn trước: job không theo sang, nên phải dừng và nói vì sao chứ không treo.
        let campaign: Vec<Campaign> = rows(&moved).await;
        let planned = campaign.iter().find(|row| row.id.to_string() == planned).unwrap();
        assert_eq!(
            (planned.status.as_str(), planned.error_code.as_deref()),
            ("failed", Some("engage.newsletter_tenant_changed"))
        );
        world.mailer.clear();
        world.app.clock().advance(Duration::from_hours(6));
        world.work().await;
        assert!(world.mailer.sent().is_empty(), "không thư nào tự đi sau khi đổi khách");

        // Link trong thư gửi trước khi tách, mở ở địa chỉ chung: tới đúng dữ liệu ở khách mới.
        assert_eq!(world.open(SHARED, "preferences", &click).await, StatusCode::OK);
        // Trang lựa chọn trong thư cũ nằm ở website của khách cũ.
        let site = "acme.example.com";
        assert_eq!(world.open_on(site, "preferences", &click).await, StatusCode::OK);
        assert_eq!(world.open(SHARED, "unsubscribe", &click).await, StatusCode::NO_CONTENT);
        assert_eq!(world.status(there, ADA, bac).await.as_deref(), Some("unsubscribed"));
        assert_eq!(world.open_on(site, "confirm", &late).await, StatusCode::OK);
        assert_eq!(
            world.status(there, "moi@example.com", bac).await.as_deref(),
            Some("subscribed")
        );
        // Sai đúng một ký tự (token là số hex ngẫu nhiên: ký tự thay phải khác ký tự đang có).
        let other = if click.ends_with('0') { '1' } else { '0' };
        let wrong = format!("{}{other}", &click[..click.len() - 1]);
        assert_ne!(world.open(SHARED, "unsubscribe", &wrong).await, StatusCode::NO_CONTENT);

        // Đợt gửi mới ở khách mới chỉ tới người còn đồng ý.
        world.mailer.clear();
        let draft = world.draft("north", bac).await;
        world.post("north", &format!("{API}/campaigns/{draft}/send"), json!({})).await;
        world.work().await;
        let mut to: Vec<String> = world.mailer.sent().into_iter().map(|mail| mail.to).collect();
        to.sort();
        assert_eq!(to, ["kim@example.com", "moi@example.com", "new@example.com"]);

        // Gộp về: lời từ chối ghi ở khách mới, bằng khoá của khách mới, vẫn có hiệu lực ở khách nhận.
        world.refuse_all("north", "new@example.com").await;
        world.erase("north", "new@example.com").await;
        world.app.merge_tenant("acme-north", "acme", world.root).await.unwrap();
        assert_eq!(world.status("acme", ADA, bac).await.as_deref(), Some("unsubscribed"));
        assert_eq!(world.import("boss", nam, &["new@example.com", EVE, BOB]).await, (0, 0, 3));
    })
    .await
    .unwrap();
}

/// Tách hai lần: `acme` → Bắc → cửa hàng. Link trong thư `acme` đã gửi đi qua khách ở giữa mà tới; tách khỏi sổ đồng ý của `privacy`
/// thì người từng đồng ý qua sổ đó phải xác nhận lại mới nhận thư.
#[tokio::test]
async fn tach_hai_lan_va_mat_so_dong_y_chung() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let list = world.list("boss", Some(world.shop), "tiem").await;
        let bac = world.list("boss", Some(world.north), "bac").await;
        for email in [ADA, BOB, EVE] {
            world.join("boss", email, "tiem").await;
        }
        world.refuse_all("boss", EVE).await;
        // Như người đăng ký khi `acme` còn nối bản tin với một mục đích của `privacy`, đang ở thông báo phiên bản 1.
        let acme = world.tenant("acme").await;
        let write = acme.db().begin_write().await.unwrap();
        write
            .update::<Subscription>()
            .set(Subscription::NOTICE_VERSION, Some(1))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        // Đợt gửi thử link cần người nhận được thư: ADA xác nhận không qua mục đích nào.
        let again = world.ask("boss", ADA, "tiem").await;
        assert_eq!(world.open(SHARED, "confirm", &again).await, StatusCode::OK);
        let click = world.campaign("boss", list, ADA).await;
        world.split().await;
        let shop = OrgId::from_uuid(world.shop);
        let moved = world.app.split_tenant("acme-north", shop, "shop", "spare2").await.unwrap();
        world.app.users().set("shop", boss().in_tenant(moved.id()));
        assert_eq!(world.status("shop", ADA, list).await.as_deref(), Some("subscribed"));
        assert_eq!(world.open(SHARED, "unsubscribe", &click).await, StatusCode::NO_CONTENT);
        assert_eq!(world.status("shop", ADA, list).await.as_deref(), Some("unsubscribed"));

        // Khách ở giữa vẫn nhớ người đã từ chối, dù họ chỉ đăng ký ở cửa hàng.
        assert_eq!(world.import("north", bac, &[EVE]).await, (0, 0, 1));

        // BOB đồng ý qua sổ mà khách mới không có: số phiên bản cũ không được khớp nhầm với thông báo của khách mới.
        let kept: Vec<_> = rows::<Subscription>(&moved).await;
        assert!(kept.iter().any(|row| row.notice_version == Some(0)), "{kept:?}");
        assert!(kept.iter().all(|row| row.notice_version != Some(1)), "{kept:?}");
        world.sender("shop").await;
        let send = async || {
            world.mailer.clear();
            let draft = world.draft("shop", list).await;
            world.post("shop", &format!("{API}/campaigns/{draft}/send"), json!({})).await;
            world.work().await;
            world.mailer.sent().into_iter().map(|mail| mail.to).collect::<Vec<_>>()
        };
        assert_eq!(send().await, Vec::<String>::new());
        let again = world.ask("shop", BOB, "tiem").await;
        assert_eq!(send().await, Vec::<String>::new(), "chưa bấm link thì chưa đồng ý lại");
        assert_eq!(world.open(SHARED, "confirm", &again).await, StatusCode::OK);
        assert_eq!(send().await, [BOB]);
    })
    .await
    .unwrap();
}

/// Form, bài gửi (kèm email để tra) và bình luận (kèm luồng, báo vi phạm, sổ duyệt, lệnh chặn) đi theo website; nhánh kia ở lại.
#[tokio::test]
async fn tach_giu_form_va_binh_luan() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let acme = world.tenant("acme").await;
        for (user, who, name) in [(LAN, "lan", "Lan"), (MINH, "minh", "Minh")] {
            super::comments::set_phone(app, &acme, user, PROVED);
            let name = json!({"display_name": name});
            ok(app, "PUT", "/engage/public/comments/me", who, Some(name)).await;
        }
        // Cùng một người ở hai khách chung database: mỗi khách một dòng.
        let name = json!({"display_name": "Lan ở beta"});
        ok(app, "PUT", "/engage/public/comments/me", "lan-beta", Some(name)).await;
        let mut seeded = Vec::new();
        for (org, key) in [(world.north, "bac"), (world.south, "nam")] {
            let mut form = super::forms::contact(key);
            form["org_id"] = json!(org);
            let form = id(&world.post("boss", "/api/v1/engage/forms", form).await);
            let submit = format!("/api/v1/engage/public/forms/{key}/submissions");
            world.post("lan", &submit, super::forms::filled("Ada", ADA)).await;
            let entry = published(app, "boss", key, Some(org)).await;
            let uri = format!("/engage/public/entries/{entry}/comments");
            let comment =
                id(&ok(app, "POST", &uri, "lan", Some(json!({"body": format!("Chào {key}")})))
                    .await);
            let approve = json!({"verdict": "approve", "reason": "Đã xem."});
            ok(app, "POST", &format!("/engage/comments/{comment}/moderate"), "boss", Some(approve))
                .await;
            let reply = json!({"body": "Trả lời", "reply_to_id": comment});
            ok(app, "POST", &uri, "minh", Some(reply)).await;
            let ask = json!({"source": "self_found", "reason": "other", "note": "Xem lại"});
            ok(
                app,
                "POST",
                &format!("/engage/comments/{comment}/takedown-requests"),
                "boss",
                Some(ask),
            )
            .await;
            let block = json!({"org_id": org, "reason": "Quấy rối"});
            let user = Uuid::from_u128(MINH);
            ok(app, "POST", &format!("/engage/commenters/{user}/blocks"), "boss", Some(block))
                .await;
            seeded.push((form, entry, comment));
        }
        world.work().await;
        // Mọi thứ người quản trị đọc được về một website.
        let read = async |who: &str, (form, entry, comment): &(String, String, String)| {
            let mut all = Vec::new();
            for uri in [
                format!("/engage/forms/{form}"),
                format!("/engage/forms/{form}/submissions"),
                format!("/engage/comments/{comment}"),
                format!("/engage/public/entries/{entry}/comments"),
                format!("/engage/public/comments/{comment}/replies"),
                format!("/engage/public/comments/counts?entry_ids={entry}"),
            ] {
                all.push(ok(app, "GET", &uri, who, None).await);
            }
            all
        };
        let before = (read("boss", &seeded[0]).await, read("boss", &seeded[1]).await);
        assert_eq!(before.0[1].as_array().unwrap().len(), 1);
        assert_eq!(before.0[3][0]["author_name"], "Lan", "{}", before.0[3]);

        let moved = world.split().await;
        turn_on(app, "north").await;
        assert_eq!(read("north", &seeded[0]).await, before.0);
        assert_eq!(read("boss", &seeded[1]).await, before.1);
        for (who, (form, _, comment)) in [("boss", &seeded[0]), ("north", &seeded[1])] {
            for uri in [format!("/engage/forms/{form}"), format!("/engage/comments/{comment}")] {
                let (status, body) = super::comments::call(app, "GET", &uri, who, None).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {body}");
            }
        }
        for who in ["north", "boss"] {
            for uri in
                ["/engage/comment-reports", "/engage/comment-blocks", "/engage/comment-threads"]
            {
                let list = ok(app, "GET", uri, who, None).await;
                assert_eq!(list.as_array().unwrap().len(), 1, "{who} {uri}: {list}");
            }
            // Tra theo email của người gửi: mỗi khách chỉ thấy bài gửi cho mình.
            let find = "/engage/form-submissions/by-email/search";
            let found = ok(app, "POST", find, who, Some(json!({"email": ADA}))).await;
            assert_eq!(found.as_array().unwrap().len(), 1, "{who}: {found}");
        }
        // Tên người bình luận của cả khách không sang khách mới, cũng không mất ở khách cũ.
        assert!(rows::<Account>(&moved).await.is_empty());
        assert_eq!(rows::<Account>(&acme).await.len(), 2);

        // Lan viết tiếp ở khách mới (tài khoản được chép sang): có dòng riêng ở đó. Gộp về không vướng vì một người hai dòng.
        super::comments::set_phone(app, &moved, LAN, PROVED);
        let name = json!({"display_name": "Lan ở Bắc"});
        ok(app, "PUT", "/engage/public/comments/me", "lan-north", Some(name)).await;
        // Từng phần của module nêu riêng: người gửi form, người bình luận.
        let parts: [Arc<dyn crate::people::PersonPart>; 2] = [
            Arc::new(crate::forms::FormsPerson),
            Arc::new(crate::comments::privacy::CommentPerson),
        ];
        let parts = parts.map(|part| crate::people::People { parts: vec![part] });
        for (part, user) in parts.iter().zip([BOSS, LAN]) {
            let user = Uuid::from_u128(user);
            for tenant in [&acme, &moved] {
                let listed = modules_common::people_check::listed(part, tenant).await.unwrap();
                assert!(listed.contains(&user));
            }
        }
        app.merge_tenant("acme-north", "acme", world.root).await.unwrap();
        assert_eq!(read("boss", &seeded[0]).await, before.0);
        assert_eq!(read("boss", &seeded[1]).await, before.1);
        let accounts = rows::<Account>(&acme).await;
        let mut names: Vec<_> =
            accounts.iter().filter_map(|row| row.display_name.as_deref()).collect();
        names.sort_unstable();
        assert_eq!(names, ["Lan", "Minh"], "giữ tên ở khách nhận");
        assert_eq!(rows::<Comment>(&acme).await.len(), 4);
        for (part, user) in parts.iter().zip([BOSS, LAN]) {
            let user = Uuid::from_u128(user);
            modules_common::people_check::joined(part, &acme, user).await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Gộp khách khác: người đã từ chối ở bên này không được nhận từ bên kia, đợt gửi đang có của khách nhận không bị dừng, link trong thư
/// của khách bị gộp còn dùng được, ở tên miền của website lẫn địa chỉ chung.
#[tokio::test]
async fn gop_khong_lam_song_lai_loi_tu_choi() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let own = world.list("boss", None, "nha").await;
        let theirs = world.list("other", None, "khach").await;
        // BOB nhận ở `acme`, từ chối ở `other`; EVE ngược lại, và chỉ còn HMAC.
        world.join("boss", BOB, "nha").await;
        world.join("other", BOB, "khach").await;
        world.refuse_all("other", BOB).await;
        world.join("boss", EVE, "nha").await;
        world.refuse_all("boss", EVE).await;
        world.erase("boss", EVE).await;
        world.join("other", EVE, "khach").await;
        world.join("other", ADA, "khach").await;
        let click = world.campaign("other", theirs, ADA).await;
        let mut waiting = Vec::new();
        for (who, list) in [("boss", own), ("other", theirs)] {
            let draft = world.draft(who, list).await;
            let at = Timestamp::now() + Duration::from_hours(5);
            world.post(who, &format!("{API}/campaigns/{draft}/schedule"), json!({"at": at})).await;
            waiting.push(draft);
        }
        for (who, user, slug) in [("lan", LAN, "acme"), ("lan-other", LAN, "other")] {
            super::comments::set_phone(app, &world.tenant(slug).await, user, PROVED);
            let name = json!({"display_name": format!("Tên {slug}")});
            ok(app, "PUT", "/engage/public/comments/me", who, Some(name)).await;
        }

        let under = OrgId::from_uuid(world.south);
        app.merge_tenant("other", "acme", under).await.unwrap();
        let acme = world.tenant("acme").await;
        assert_eq!(world.status("acme", ADA, theirs).await.as_deref(), Some("subscribed"));
        let state = |all: &[Campaign], id: &str| {
            let row = all.iter().find(|row| row.id.to_string() == id).unwrap();
            (row.status.clone(), row.error_code.clone())
        };
        let campaigns: Vec<Campaign> = rows(&acme).await;
        assert_eq!(state(&campaigns, &waiting[0]).0, "scheduled", "đợt của khách nhận chạy tiếp");
        let stopped = Some("engage.newsletter_tenant_changed".to_owned());
        assert_eq!(state(&campaigns, &waiting[1]), ("failed".to_owned(), stopped));
        assert_eq!(rows::<Account>(&acme).await.len(), 1);

        // Gửi cho cả hai danh sách: chỉ người không từ chối ở đâu nhận.
        world.mailer.clear();
        for list in [own, theirs] {
            let draft = world.draft("boss", list).await;
            world.post("boss", &format!("{API}/campaigns/{draft}/send"), json!({})).await;
        }
        world.work().await;
        let to: Vec<String> = world.mailer.sent().into_iter().map(|mail| mail.to).collect();
        assert_eq!(to, [ADA]);
        assert_eq!(world.import("boss", own, &[BOB, EVE]).await.0, 0);
        // EVE muốn nhận lại: dòng từ chối của khách nhận còn chặn, nên điền form thì được hỏi lại và bấm link là gỡ được.
        let again = world.ask("boss", EVE, "khach").await;
        assert_eq!(world.open(SHARED, "confirm", &again).await, StatusCode::OK);
        assert!(!rows::<Blocked>(&acme).await.iter().any(|row| row.email.as_deref() == Some(EVE)));
        world.campaign("boss", theirs, EVE).await;
        // Thư của khách đã gộp: trang lựa chọn ở website (tên miền nay thuộc khách nhận) mở được, và nút huỷ một chạm của hộp thư, gọi
        // địa chỉ chung của máy chủ, huỷ được.
        assert_eq!(world.open("acme.example.com", "preferences", &click).await, StatusCode::OK);
        assert_eq!(world.open(SHARED, "unsubscribe", &click).await, StatusCode::NO_CONTENT);
        assert_eq!(world.status("acme", ADA, theirs).await.as_deref(), Some("unsubscribed"));
    })
    .await
    .unwrap();
}

/// Link của thư gửi trước khi tách chạy ở cả hai bên: danh sách ở lại thì huỷ ở khách cũ, danh sách đi thì ở khách mới. "Từ chối mọi bản
/// tin" từ một lá thư cũ là với người đã gửi nó, nên có hiệu lực ở cả hai; từ thư khách cũ gửi SAU khi tách thì không chạm khách mới.
#[tokio::test]
async fn link_cu_chay_o_ca_hai_ben() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let bac = world.list("boss", Some(world.north), "bac").await;
        let nam = world.list("boss", Some(world.south), "nam").await;
        for email in [ADA, BOB, EVE] {
            world.join("boss", email, "bac").await;
            world.join("boss", email, "nam").await;
        }
        let from_north = world.campaign("boss", bac, ADA).await;
        let from_south = world.campaign("boss", nam, BOB).await;
        let moved = world.split().await;
        world.work().await;
        world.sender("north").await;
        let state = async |email: &str| {
            [world.status("acme-north", email, bac).await, world.status("acme", email, nam).await]
                .map(Option::unwrap)
        };
        assert_eq!(world.open(SHARED, "unsubscribe", &from_south).await, StatusCode::NO_CONTENT);
        assert_eq!(state(BOB).await, ["subscribed", "unsubscribed"]);
        assert_eq!(world.open(SHARED, "unsubscribe", &from_north).await, StatusCode::NO_CONTENT);
        assert_eq!(state(ADA).await, ["unsubscribed", "subscribed"]);

        let refuse = async |token: &str| {
            let body = json!({"unsubscribe_all": true});
            let uri = format!("{PUBLIC}/preferences?token={token}");
            let answer = world.app.put(&uri).host(SHARED).json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        };
        world.mailer.clear();
        refuse(&from_north).await;
        refuse(&from_north).await;
        world.work().await;
        assert_eq!(state(ADA).await, ["unsubscribed", "unsubscribed"]);
        assert_eq!(world.import("boss", nam, &[ADA]).await, (0, 0, 1));
        assert_eq!(world.import("north", bac, &[ADA]).await, (0, 0, 1));
        assert_eq!(world.mailer.to(ADA).len(), 2, "mỗi người gửi báo đúng một lần");

        // Thư khách cũ gửi sau khi tách: khách mới không phải người gửi nó.
        world.app.clock().advance(Duration::from_hours(25));
        let later = world.campaign("boss", nam, EVE).await;
        refuse(&later).await;
        assert_eq!(state(EVE).await, ["subscribed", "unsubscribed"]);
        assert_eq!(rows::<Blocked>(&moved).await.len(), 1);
    })
    .await
    .unwrap();
}

/// Lệnh chặn bình luận đặt ở nút trên vẫn chặn ở khách mới; lệnh của nhánh khác không sang. Hai nhánh cùng chịu một lệnh tách được vào
/// CÙNG một database, và gộp về thì mỗi lệnh vẫn một dòng.
#[tokio::test]
async fn lenh_chan_o_nut_tren_theo_sang() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let entry = published(app, "boss", "bac", Some(world.north)).await;
        let acme = world.tenant("acme").await;
        for (org, user, who) in [(world.root.as_uuid(), MINH, "minh"), (world.south, LAN, "lan")] {
            // Chỉ chặn được người đã bình luận ở nút đó.
            super::comments::set_phone(app, &acme, user, PROVED);
            let name = json!({"display_name": "Ai đó"});
            ok(app, "PUT", "/engage/public/comments/me", who, Some(name)).await;
            let post = published(app, "boss", who, Some(world.south)).await;
            let uri = format!("/engage/public/entries/{post}/comments");
            ok(app, "POST", &uri, who, Some(json!({"body": "Chào"}))).await;
            let block = json!({"org_id": org, "reason": "Quấy rối"});
            let uri = format!("/engage/commenters/{}/blocks", Uuid::from_u128(user));
            ok(app, "POST", &uri, "boss", Some(block)).await;
        }
        world.refuse_all("boss", BOB).await;
        let moved = world.split().await;
        turn_on(app, "north").await;
        app.users().set("minh-north", reader(MINH).in_tenant(moved.id()));
        let uri = format!("/engage/public/entries/{entry}/comments");
        for (user, who, status) in
            [(MINH, "minh-north", StatusCode::FORBIDDEN), (LAN, "lan-north", StatusCode::ACCEPTED)]
        {
            super::comments::set_phone(app, &moved, user, PROVED);
            let name = json!({"display_name": "Ai đó"});
            ok(app, "PUT", "/engage/public/comments/me", who, Some(name)).await;
            let body = json!({"body": "Chào"});
            let (found, answer) = super::comments::call(app, "POST", &uri, who, Some(body)).await;
            assert_eq!(found, status, "{who}: {answer}");
        }
        let south = OrgId::from_uuid(world.south);
        let second = app.split_tenant("acme", south, "acme-south", "spare").await.unwrap();
        let blocks = async |tenant: &TenantContext| rows::<Block>(tenant).await.len();
        assert_eq!((blocks(&moved).await, blocks(&second).await), (1, 2));
        assert_eq!(
            (rows::<Blocked>(&moved).await.len(), rows::<Blocked>(&second).await.len()),
            (1, 1)
        );
        // `acme` gỡ dòng chặn BOB ở gốc trong lúc tách. Gộp nhánh thứ nhất về: lệnh chặn trở lại đúng chỗ từ bản chép (thà thiếu một
        // thư), và nhánh thứ hai mang bản chép của cùng dòng đó vẫn gộp được.
        let root_row = &rows::<Blocked>(&acme).await[0];
        let gone = format!("/engage/newsletter/blocked/{}", root_row.id);
        ok(app, "DELETE", &gone, "boss", None).await;
        for slug in ["acme-north", "acme-south"] {
            app.merge_tenant(slug, "acme", world.root).await.unwrap();
            world.work().await;
            let back: Vec<Blocked> = rows(&acme).await;
            let home = world.root.as_uuid();
            assert!(back.len() == 1 && back[0].id == root_row.id, "{slug}: {back:?}");
            assert_eq!((back[0].org_id, back[0].set_at_org_id), (home, home), "{slug}");
        }
        assert_eq!(blocks(&acme).await, 2);
    })
    .await
    .unwrap();
}

/// Một nhánh đã tách mà khách của nó đang bị ngừng: lời từ chối mọi bản tin từ thư cũ vẫn tới các khách còn lại, và câu trả lời nói là
/// chưa trọn.
#[tokio::test]
async fn khach_bi_ngung_khong_chan_loi_tu_choi() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let bac = world.list("boss", Some(world.north), "bac").await;
        let nam = world.list("boss", Some(world.south), "nam").await;
        let goc = world.list("boss", None, "goc").await;
        for key in ["bac", "nam", "goc"] {
            world.join("boss", ADA, key).await;
        }
        let click = world.campaign("boss", bac, ADA).await;
        world.split().await;
        let south = OrgId::from_uuid(world.south);
        world.app.split_tenant("acme", south, "acme-south", "spare2").await.unwrap();
        let tenant = world.app.tenant("acme-south").await.unwrap().id();
        let status = async |to: &str| {
            let uri = format!("/kernel/tenants/{tenant}");
            ok(&world.app, "PATCH", &uri, "ops", Some(json!({"status": to}))).await;
        };
        status("suspended").await;
        let refuse = async || {
            let uri = format!("{PUBLIC}/preferences?token={click}");
            let body = json!({"unsubscribe_all": true});
            world.app.put(&uri).host(SHARED).json(body).send().await.unwrap().status_code()
        };
        assert!(!refuse().await.is_success());
        assert_eq!(world.status("acme-north", ADA, bac).await.as_deref(), Some("unsubscribed"));
        assert_eq!(world.status("acme", ADA, goc).await.as_deref(), Some("unsubscribed"));
        status("active").await;
        assert_eq!(refuse().await, StatusCode::OK);
        assert_eq!(world.status("acme-south", ADA, nam).await.as_deref(), Some("unsubscribed"));
    })
    .await
    .unwrap();
}
