//! Test của quy tắc bán hàng, trên cả SQLite và PostgreSQL, với gói luật Việt Nam BẬT. Đồng hồ của test đứng yên ở giờ test đặt.

mod agents;
mod pack;
mod review;
mod shown;
mod units;

use autoxide_kernel::access::{ActorKind, Principal, Scope};
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::tests::categories::category;
use crate::tests::{ALL, Tree, id, ok, ok_as, problems, refused, send, simple};

/// Mọi quyền của module, cả quyền giấy tờ.
pub(crate) fn every() -> Vec<&'static str> {
    ALL.to_vec()
}

/// 0 giờ 24/12/2026 ở Việt Nam: hệ thống bắt đầu chặn bán và trưng bày thuốc lá trên mạng.
pub(crate) fn tobacco_banned() -> Timestamp {
    Timestamp::from_utc(2026, 12, 23, 17, 0, 0).unwrap()
}

/// 9 giờ sáng ở Việt Nam ngày `day`/`month`/2027.
pub(crate) fn morning(day: i8, month: i8) -> Timestamp {
    Timestamp::from_utc(2027, month, day, 2, 0, 0).unwrap()
}

/// `ada`: người, mọi quyền; `bob`: chỉ đọc hàng; `bot`: agent, mọi quyền; `key`: API key loại người, mọi quyền; `boss`: người, mọi quyền của `catalog`,
/// không có quyền gì ở `files`; `north`, `south`: người,
/// mọi quyền ở A, ở B.
pub(crate) struct World {
    pub app: TestApp,
    pub tree: Tree,
}

impl World {
    /// Đồng hồ đứng ở sáng 01/02/2027; hàng đang bán mà thiếu thì ngừng ngay (mặc định của máy chủ).
    pub(crate) async fn new(test: &TestDatabase) -> World {
        World::start(test, morning(1, 2), None, |builder| builder).await
    }

    /// Như [`new`](Self::new), hàng đang bán mà thiếu được bán tiếp 30 ngày.
    pub(crate) async fn with_grace(test: &TestDatabase) -> World {
        World::start(test, morning(1, 2), Some("30"), |builder| builder).await
    }

    /// Như [`new`](Self::new), `extend` thêm thứ đứng trước `catalog` (module `notifications`, bộ gửi giả).
    pub(crate) async fn extended<'a>(
        test: &'a TestDatabase,
        extend: impl FnOnce(TestAppBuilder<'a>) -> TestAppBuilder<'a>,
    ) -> World {
        World::start(test, morning(1, 2), None, extend).await
    }

    /// Như [`new`](Self::new), đồng hồ đứng ở sáng 22/12/2026: thuốc lá còn bán được tới hết 23/12/2026.
    pub(crate) async fn before_tobacco_ban(test: &TestDatabase) -> World {
        let now = Timestamp::from_utc(2026, 12, 22, 2, 0, 0).unwrap();
        World::start(test, now, None, |builder| builder).await
    }

    /// Như [`before_tobacco_ban`](Self::before_tobacco_ban), `last` thêm module đứng sau `catalog`.
    pub(crate) async fn before_tobacco_ban_with<'a>(
        test: &'a TestDatabase,
        last: impl FnOnce(TestAppBuilder<'a>) -> TestAppBuilder<'a>,
    ) -> World {
        let now = Timestamp::from_utc(2026, 12, 22, 2, 0, 0).unwrap();
        World::start_with(test, now, None, |builder| builder, last).await
    }

    async fn start<'a>(
        test: &'a TestDatabase,
        now: Timestamp,
        grace_days: Option<&str>,
        extend: impl FnOnce(TestAppBuilder<'a>) -> TestAppBuilder<'a>,
    ) -> World {
        World::start_with(test, now, grace_days, extend, |builder| builder).await
    }

    async fn start_with<'a>(
        test: &'a TestDatabase,
        now: Timestamp,
        grace_days: Option<&str>,
        extend: impl FnOnce(TestAppBuilder<'a>) -> TestAppBuilder<'a>,
        last: impl FnOnce(TestAppBuilder<'a>) -> TestAppBuilder<'a>,
    ) -> World {
        test.clock().set(now);
        let tree = Tree::planned(autoxide_kernel::tenancy::OrgId::from_uuid(Uuid::nil()));
        let all: Vec<(&str, Scope)> = every()
            .into_iter()
            .chain(["files.upload"])
            .map(|name| (name, Scope::Subtree))
            .collect();
        let bot = Principal::new(Uuid::from_u128(0xb07), every().into_iter().map(str::to_owned))
            .via_api_key(Uuid::from_u128(9))
            .with_actor_kind(ActorKind::Agent);
        let key = Principal::new(Uuid::from_u128(0xada), every().into_iter().map(str::to_owned))
            .via_api_key(Uuid::from_u128(8));
        let mut ada = every();
        ada.extend(["files.upload", "files.share", "files.share_permanent"]);
        let builder = TestApp::builder(test)
            .user("ada", 0xada, &ada)
            .user("bob", 0xb0b, &["catalog.read", "files.upload"])
            .user("dan", 0xda2, &["catalog.read", "catalog.documents.read"])
            .user("boss", 0xb055, &every())
            .user("web", 0x3eb, &["kernel.settings.manage"])
            .principal("bot", bot)
            .principal("key", key)
            .member("north", 1, tree.a, &all)
            .member("south", 2, tree.b, &all)
            .publish_users()
            .module(autoxide_files::module());
        let builder = match grace_days {
            Some(days) => builder.setting("APP_CATALOG_RULES_GRACE_DAYS", days),
            None => builder,
        };
        // Module thêm vào là của core (`notifications`): đứng trước `content`, như ở chương trình thật.
        let app = last(extend(builder).module(content::module()).module(crate::module()))
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app, None).await;
        World { app, tree }
    }

    pub(crate) fn go(&self, to: Timestamp) {
        self.app.clock().set(to);
    }

    /// Danh mục cấp một `name` trong các nhóm `groups` của gói luật.
    pub(crate) async fn grouped(&self, name: &str, groups: &[&str]) -> String {
        let made = category(&self.app, name, None).await;
        self.group(&made, groups).await;
        made
    }

    pub(crate) async fn group(&self, category: &str, groups: &[&str]) {
        let uri = format!("/categories/{category}/rule-groups");
        ok(&self.app, "PUT", &uri, Some(json!({"groups": groups}))).await;
        ok(&self.app, "POST", "/rules/attributes", Some(json!({"groups": groups}))).await;
    }

    /// Bản nháp `name` (SKU cùng tên) trong các danh mục, có đủ ba nội dung nhãn chung.
    pub(crate) async fn draft(&self, name: &str, categories: &[&str]) -> Value {
        let sku = crate::text::slug_from(name).unwrap();
        let mut body = simple(name, &sku);
        body["category_ids"] = json!(categories);
        let made = ok(&self.app, "POST", "/products", Some(body)).await;
        ok(&self.app, "POST", "/rules/attributes", Some(json!({}))).await;
        self.fill(&made, &["xuat-xu", "don-vi-chiu-trach-nhiem", "dia-chi-chiu-trach-nhiem"]).await
    }

    /// Điền các thuộc tính `codes` của sản phẩm bằng chữ tiếng Việt.
    pub(crate) async fn fill(&self, product: &Value, codes: &[&str]) -> Value {
        let values: serde_json::Map<String, Value> = codes
            .iter()
            .map(|code| ((*code).to_owned(), json!({"vi": format!("Về {code}")})))
            .collect();
        let uri = format!("/products/{}/attributes", id(product));
        ok(&self.app, "PATCH", &uri, Some(json!({"values": values}))).await
    }

    /// Đặt một ảnh công khai cho sản phẩm.
    pub(crate) async fn picture(&self, product: &Value) {
        use crate::tests::images::{PNG, set_public, upload};
        let file = upload(&self.app, "ada", "image/png", PNG).await;
        set_public(&self.app, &file, true).await;
        let uri = format!("/products/{}/images", id(product));
        ok(&self.app, "PUT", &uri, Some(json!({"file_ids": [file]}))).await;
    }

    pub(crate) async fn open(&self, product: &Value) -> Value {
        ok(&self.app, "POST", &format!("/products/{}/put-on-sale", id(product)), None).await
    }

    /// Hàng đang bán ngoài mọi nhóm của phụ lục, đủ nội dung nhãn.
    pub(crate) async fn selling(&self, name: &str, categories: &[&str]) -> Value {
        let draft = self.draft(name, categories).await;
        self.open(&draft).await
    }

    /// Mở bán bị từ chối; trả `trường:mã` của mọi thứ còn thiếu.
    pub(crate) async fn blocked(&self, product: &Value) -> Vec<String> {
        let uri = format!("/products/{}/put-on-sale", id(product));
        let answer = refused(&self.app, "POST", &uri, None, (409, "catalog.not_ready")).await;
        let mut found = problems(&answer);
        found.sort();
        found
    }

    pub(crate) async fn readiness(&self, product: &Value) -> Value {
        ok(&self.app, "GET", &format!("/products/{}/sale-readiness", id(product)), None).await
    }

    pub(crate) async fn status(&self, product: &Value) -> String {
        let found = ok(&self.app, "GET", &format!("/products/{}", id(product)), None).await;
        found["status"].as_str().unwrap().to_owned()
    }

    /// Chạy hết job đã tới giờ.
    pub(crate) async fn work(&self) {
        while self.app.run_jobs().await.unwrap() > 0 {}
    }

    pub(crate) async fn rule(&self, body: Value) -> Value {
        ok(&self.app, "POST", "/rules", Some(body)).await
    }
}

/// `what:code` của một danh sách trong câu trả lời `sale-readiness`.
pub(crate) fn lacks(list: &Value) -> Vec<String> {
    let mut found: Vec<String> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|one| format!("{}:{}", one["what"].as_str().unwrap(), one["code"].as_str().unwrap()))
        .collect();
    found.sort();
    found
}

/// (mã HTTP, mã lỗi).
pub(crate) async fn code(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (u16, String) {
    let (status, answer) = send(app, who, method, uri, "*", body).await;
    (status.as_u16(), answer["code"].as_str().unwrap_or_default().to_owned())
}

pub(crate) fn refusal(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

/// Báo hết mọi thứ còn thiếu một lần, REST, MCP và lệnh mở bán nói như nhau; đủ rồi thì bán được.
#[tokio::test]
async fn thieu_gi_bao_het_mot_lan() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let mut body = simple("Bánh quy", "BQ");
        body["variants"][0]["price"] = Value::Null;
        let made = ok(app, "POST", "/products", Some(body)).await;
        let expected = [
            "attributes.dia-chi-chiu-trach-nhiem:required",
            "attributes.don-vi-chiu-trach-nhiem:required",
            "attributes.xuat-xu:required",
            "category_ids:label_group",
            "variants.price:required",
        ];
        assert_eq!(world.blocked(&made).await, expected);
        let report = world.readiness(&made).await;
        assert_eq!(lacks(&report["missing"]), expected);
        assert_eq!((&report["ready"], &report["status"]), (&json!(false), &json!("draft")));
        let origin = report["missing"].as_array().unwrap().iter();
        let origin = origin.clone().find(|one| one["what"] == "attributes.xuat-xu").unwrap();
        let basis = &origin["rules"][0]["basis"];
        assert_eq!((&basis["kind"], &basis["verified"]), (&json!("law"), &json!(true)));
        assert!(basis["article"].as_str().unwrap().contains("Điều 47"), "{basis}");
        assert!(basis["url"].as_str().unwrap().starts_with("https://"), "{basis}");
        for part in ["problem", "fix"] {
            assert!(origin[part]["vi"].is_string() && origin[part]["en"].is_string(), "{origin}");
        }
        let ada = app.mcp("ada").await.unwrap();
        let tool = crate::tests::tools::done(&ada, "check_product_sale", json!({"id": id(&made)}));
        assert_eq!(tool.await, report);
        ada.cancel().await.unwrap();

        // Xếp nhóm thực phẩm ở danh mục CHA: áp cho sản phẩm ở danh mục con, và đòi thêm nội dung của nhóm.
        let food = world.grouped("Thực phẩm", &["label-02"]).await;
        let cookies = category(app, "Bánh", Some(&food)).await;
        let uri = format!("/products/{}", id(&made));
        ok(app, "PATCH", &uri, Some(json!({"category_ids": [cookies]}))).await;
        let variant = id(&made["variants"][0]);
        let price = Some(json!({"amount_minor": 30_000}));
        ok(app, "PUT", &format!("{uri}/variants/{variant}/price"), price).await;
        let general = ["xuat-xu", "don-vi-chiu-trach-nhiem", "dia-chi-chiu-trach-nhiem"];
        world.fill(&made, &general).await;
        let of_food = ["bao-quan", "canh-bao", "dinh-luong", "huong-dan-su-dung", "thanh-phan"];
        let wanted: Vec<String> =
            of_food.iter().map(|code| format!("attributes.{code}:required")).collect();
        assert_eq!(world.blocked(&made).await, wanted);
        // Ngày sản xuất, hạn dùng là của từng lô: không đòi ở trang bán.
        world.fill(&made, &of_food).await;
        let report = world.readiness(&made).await;
        assert_eq!((&report["ready"], &report["missing"]), (&json!(true), &json!([])));
        assert_eq!(report["groups"], json!(["label-02"]));
        assert_eq!(world.open(&made).await["status"], "active");
    })
    .await
    .unwrap();
}

/// Đang bán thì không sửa được thành thiếu; giá trị phải có tiếng Việt; giá trị riêng của biến thể tính được.
#[tokio::test]
async fn dang_ban_khong_sua_thanh_thieu() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        let made = world.draft("Hộp", &[&other]).await;
        let uri = format!("/products/{}", id(&made));
        let attributes = format!("{uri}/attributes");
        let set = |value: Value| Some(json!({"values": {"xuat-xu": value}}));
        // Chỉ có tiếng Anh: luật đòi tiếng Việt.
        ok(app, "PATCH", &attributes, set(json!({"en": "Made in Vietnam"}))).await;
        assert_eq!(world.blocked(&made).await, ["attributes.xuat-xu:required"]);
        // Bỏ giá trị chung, điền ở biến thể duy nhất: đủ.
        ok(app, "PATCH", &attributes, set(Value::Null)).await;
        let own = format!("{uri}/variants/{}/attributes", id(&made["variants"][0]));
        ok(app, "PATCH", &own, set(json!({"vi": "Việt Nam"}))).await;
        world.open(&made).await;
        for (target, body) in
            [(own.as_str(), set(Value::Null)), (uri.as_str(), Some(json!({"category_ids": []})))]
        {
            let answer = refused(app, "PATCH", target, body, (409, "catalog.not_ready")).await;
            assert_eq!(problems(&answer).len(), 1, "{answer}");
        }
        // Sửa thứ khác vẫn được.
        ok(app, "PATCH", &uri, Some(json!({"tax_category": "vat.reduced"}))).await;
        assert_eq!(world.status(&made).await, "active");
    })
    .await
    .unwrap();
}

/// Hàng luật miễn ghi nhãn: một người khai lý do thì không đòi nhãn; người mua thấy lý do; đang bán thì không bỏ lý do được.
#[tokio::test]
async fn mien_ghi_nhan() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        // Miễn nhãn không miễn xếp nhóm: chưa xếp thì không biết hàng có bị cấm bán hay giới hạn tuổi không.
        let used = category(app, "Đồ cũ", None).await;
        let mut body = simple("Máy ảnh cũ", "MAC");
        body["category_ids"] = json!([used]);
        let made = ok(app, "POST", "/products", Some(body)).await;
        let uri = format!("/products/{}/label-exemption", id(&made));
        let reason = |code: Value| Some(json!({"reason": code}));
        let answer =
            refused(app, "PUT", &uri, reason(json!("no-such")), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["reason:not_found"]);
        let bot = code(app, "bot", "PUT", &uri, reason(json!("used-goods"))).await;
        assert_eq!(bot, refusal(403, "catalog.person_required"));
        ok(app, "PUT", &uri, reason(json!("used-goods"))).await;
        // Miễn nhãn không miễn việc cho người mua biết xuất xứ (Luật Bảo vệ quyền lợi người tiêu dùng Điều 37).
        let both = ["attributes.xuat-xu:required", "category_ids:label_group"];
        assert_eq!(world.blocked(&made).await, both);
        world.group(&used, &["label-other"]).await;
        assert_eq!(world.blocked(&made).await, ["attributes.xuat-xu:required"]);
        world.fill(&made, &["xuat-xu"]).await;
        world.open(&made).await;
        let (_, page) = crate::tests::public(app, "/products/may-anh-cu?locale=vi").await;
        let conditions = &page["data"]["conditions"];
        assert_eq!(conditions["label_exemption"], "Hàng hoá đã qua sử dụng");
        assert_eq!(conditions["label"].as_array().unwrap().len(), 1);
        refused(app, "PUT", &uri, reason(Value::Null), (409, "catalog.not_ready")).await;
        // Quy tắc của cửa hàng không phải quy định về nhãn: lý do miễn không bỏ qua nó.
        world
            .rule(json!({"kind": "attribute", "attribute": "bao-hanh", "reason": "Cam kết"}))
            .await;
        ok(app, "POST", &format!("/products/{}/stop-selling", id(&made)), None).await;
        assert_eq!(world.blocked(&made).await, ["attributes.bao-hanh:required"]);
    })
    .await
    .unwrap();
}
