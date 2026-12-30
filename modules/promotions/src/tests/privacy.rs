//! Dữ liệu cá nhân: xuất, xoá theo tài khoản và hồ sơ khách, gộp hồ sơ; con số của chương trình không bao giờ đổi. Chạy cả khi module bị tắt.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{Subject, USER_DELETED};

use super::*;
use crate::people::People;

async fn of_account(app: &TestApp, user: u128) -> Value {
    let tenant = app.default_tenant();
    let all = app.modules().personal_data().export(&tenant, Uuid::from_u128(user)).await.unwrap();
    all["promotions"].clone()
}

async fn of_customer(app: &TestApp, customer: &str) -> Value {
    let (tenant, subject) = (app.default_tenant(), Subject::Contact(uuid(customer)));
    let all = app.modules().personal_data().subjects().export(&tenant, &subject).await.unwrap();
    all["promotions"].clone()
}

/// Tài khoản bị xoá. Event có thể tới hai lần.
async fn user_deleted(app: &TestApp, user: u128) {
    let payload = json!({"before": {"id": Uuid::from_u128(user)}, "after": null});
    let event = Delivered::new(app.default_tenant(), "auth", USER_DELETED, payload);
    for _ in 0..2 {
        People.handle(&event).await.unwrap();
    }
}

async fn people_left(app: &TestApp) -> usize {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let uses = read.find::<Use>().all().await.unwrap();
    let orders = read.find::<UsedOrder>().all().await.unwrap();
    uses.iter().filter(|one| one.user_id.is_some() || one.customer_id.is_some()).count()
        + orders.iter().filter(|one| one.user_id.is_some() || one.customer_id.is_some()).count()
}

#[tokio::test]
async fn xoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let (program, _) = store.runs_with_code("MOT", json!({}), json!({})).await;
        let order = store.buys("lan", &[(&pan, 1)], typed(&["MOT"])).await;
        let data = of_account(&store, LAN).await;
        let one = &data["promotions_used"][0];
        assert_eq!((&one["order_id"], &one["discount_minor"]), (&order["id"], &json!(10_000)));
        let staff = of_account(&store, BOSS).await;
        assert_eq!(
            (&staff["promotions_drafted"], &staff["codes_added"], &staff["promotions_used"]),
            (&json!(1), &json!(1), &json!([]))
        );
        user_deleted(&store, LAN).await;
        user_deleted(&store, BOSS).await;
        assert_eq!(people_left(&store).await, 0);
        assert_eq!(of_account(&store, LAN).await["promotions_used"], json!([]));
        assert_eq!(of_account(&store, BOSS).await["codes_added"], json!(0));
        assert_eq!(counted(&store, &program).await, (1, 10_000));
        // Đơn đó huỷ sau này vẫn trả được lượt.
        store.step(&order, "cancel").await;
        assert_eq!(counted(&store, &program).await, (0, 0));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Gộp hai hồ sơ khách: lượt của cả hai thành của hồ sơ ở lại, nên gộp không cho thêm lượt; xoá hồ sơ thì gỡ dấu.
#[tokio::test]
async fn ho_so_khach() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs(json!({"max_uses_per_buyer": 1})).await;
        let root = root(&store).as_uuid();
        let customer = async |name: &str| {
            let body = json!({"org_id": root, "name": name, "email": format!("{name}@example.com")});
            id(&ok(&store, "boss", "POST", "/customers", Some(body)).await)
        };
        let (one, two) = (customer("mot").await, customer("hai").await);
        let sell = async |key: &str, customer: &str| {
            let body = json!({"key": key, "org_id": root, "customer_id": customer, "phone": "0912345678", "shipping_method": store.pickup,
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": pan, "quantity": 1}], "payment_method": "cod"});
            minor(&store.seen(&ok(&store, "boss", "POST", "/orders", Some(body)).await).await["amounts"], "discount_minor")
        };
        assert_eq!(sell("1", &one).await, 10_000);
        assert_eq!(of_customer(&store, &one).await["promotions_used"].as_array().unwrap().len(), 1);
        drain(&store).await;
        let merge = json!({"source_id": one, "source_version": "*"});
        ok(&store, "boss", "POST", &format!("/customers/{two}/merge"), Some(merge)).await;
        drain(&store).await;
        assert!(of_customer(&store, &one).await.is_null());
        assert_eq!(sell("2", &two).await, 0, "lượt của hồ sơ cũ nay tính cho hồ sơ này");
        let (tenant, subject) = (store.default_tenant(), Subject::Contact(uuid(&two)));
        for _ in 0..2 {
            store.modules().personal_data().subjects().erase(&tenant, &subject).await.unwrap();
        }
        assert_eq!(people_left(&store).await, 0);
        // Cửa hàng tự xoá một hồ sơ thì cũng vậy.
        let three = customer("ba").await;
        assert_eq!(sell("3", &three).await, 10_000);
        assert!(people_left(&store).await > 0);
        ok(&store, "boss", "DELETE", &format!("/customers/{three}"), None).await;
        drain(&store).await;
        assert_eq!(people_left(&store).await, 0);
        audit_tenant(&store.default_tenant()).await;
    })
    .await
    .unwrap();
}

/// Chỗ đứng của một module mà module này khai là cần: có tên, không làm gì.
pub(super) struct Stub(pub(super) &'static str);

impl Module for Stub {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.0, "Stand-in for another module.")
    }

    fn start(&mut self, _: &mut StartContext<'_>) -> Result<(), Error> {
        Ok(())
    }
}

#[tokio::test]
async fn module_tat_van_xuat_va_xoa() {
    TestDatabase::run(async |test| {
        {
            let store = store(test).await;
            let pan = store.goods("CHAO", 100_000).await;
            store.runs(json!({})).await;
            store.buys("lan", &[(&pan, 1)], json!({})).await;
        }
        // Có module đang TẮT thì kernel kiểm đủ phụ thuộc: module của core chỉ cần có tên.
        let core = TestApp::builder(test);
        let core = core.module(Stub("auth")).module(Stub("address")).module(Stub("mail"));
        let app = depended(core).module_turned_off(crate::module()).build().await.unwrap();
        assert!(app.personal_data_modules().unwrap().contains(&"promotions"));
        assert!(app.subject_data_modules().unwrap().contains(&"promotions"));
        assert_eq!(of_account(&app, LAN).await["promotions_used"].as_array().unwrap().len(), 1);
        user_deleted(&app, LAN).await;
        assert_eq!(people_left(&app).await, 0);
    })
    .await
    .unwrap();
}

/// (đơn, lượt) còn nêu một tài khoản hay hồ sơ.
async fn left(app: &TestApp) -> Vec<String> {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let uses = read.find::<Use>().all().await.unwrap();
    let orders = read.find::<UsedOrder>().all().await.unwrap();
    let mut all: Vec<String> = uses
        .iter()
        .filter(|one| one.user_id.is_some() || one.customer_id.is_some())
        .map(|one| format!("use c{:?} u{:?}", one.customer_id, one.user_id))
        .collect();
    all.extend(
        orders
            .iter()
            .filter(|one| one.user_id.is_some() || one.customer_id.is_some())
            .map(|one| format!("order c{:?} u{:?}", one.customer_id, one.user_id)),
    );
    all
}

/// Lan có tài khoản và hồ sơ khách, mua một đơn có khuyến mại, đơn đã đóng. Cửa hàng xoá dữ liệu của Lan theo yêu cầu (theo hồ sơ). `orders` bỏ cả tài khoản khỏi đơn; sổ này có bỏ không.
#[tokio::test]
async fn xoa_theo_ho_so_con_tai_khoan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs(json!({})).await;
        ok(&store, "lan", "PATCH", "/customers/me", Some(json!({"name": "Lan"}))).await;
        let me = ok(&store, "lan", "GET", "/customers/me", None).await;
        let order = store.buys("lan", &[(&pan, 1)], json!({})).await;
        drain(&store).await;
        store.step(&order, "cancel").await;
        let tenant = store.default_tenant();
        let read = tenant.db().read_latest();
        let row = read.find::<UsedOrder>().one().await.unwrap().unwrap();
        let contact = row.customer_id.expect("đơn có hồ sơ khách");
        assert!(row.user_id.is_some(), "{me}");
        let subjects = store.modules().personal_data();
        subjects.subjects().erase(&tenant, &Subject::Contact(contact)).await.unwrap();
        drain(&store).await;
        // `orders` không còn nói đơn này của ai.
        let seen = store.seen(&order).await;
        assert!(seen["customer_id"].is_null(), "{seen}");
        let now = left(&store).await;
        for _ in 0..9 {
            pass(&store, Duration::from_hours(23)).await;
        }
        assert_eq!((now, left(&store).await), (vec![], vec![]));
    })
    .await
    .unwrap();
}

async fn named(app: &TestApp) -> usize {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let user = Some(Uuid::from_u128(LAN));
    let uses = read.find::<Use>().filter(Use::USER_ID.eq(user)).count().await.unwrap();
    let orders =
        read.find::<UsedOrder>().filter(UsedOrder::USER_ID.eq(user)).count().await.unwrap();
    usize::try_from(uses + orders).unwrap()
}

/// Tài khoản chưa có hồ sơ khách: xoá tài khoản trong lúc lệnh lấy lượt còn trên đường. Lượt khớp hằng tuần có dọn không.
#[tokio::test]
async fn xoa_tai_khoan_luc_dang_dat() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let program = store.runs(json!({})).await;
        let root = root(&store);
        let payload = json!({"before": {"id": Uuid::from_u128(LAN)}, "after": null});
        People
            .handle(&Delivered::new(store.default_tenant(), "auth", USER_DELETED, payload))
            .await
            .unwrap();
        let applied = [::orders::api::AppliedDiscount::new(Some(program), 10_000, None)];
        let mut uses = ::orders::api::DiscountUse::new(
            root,
            autoxide_kernel::currency::Currency::VND,
            90_000,
            &applied,
        );
        uses.user_id = Some(Uuid::from_u128(LAN));
        service(&store).take_uses(&store.default_tenant(), Uuid::now_v7(), uses).await.unwrap();
        for _ in 0..9 {
            pass(&store, Duration::from_hours(23)).await;
        }
        assert_eq!(named(&store).await, 0);
    })
    .await
    .unwrap();
}

/// Đơn của tài khoản chưa có hồ sơ khách; `orders` bỏ tên sau hạn giữ chứng từ. Sổ này có theo không.
#[tokio::test]
async fn het_han_giu_chung_tu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs(json!({})).await;
        let order = store.buys("lan", &[(&pan, 1)], json!({})).await;
        for step in ["confirm", "ship", "deliver"] {
            store.step(&order, step).await;
        }
        store.clock().advance(Duration::from_days(366 * 12));
        for _ in 0..9 {
            pass(&store, Duration::from_hours(23)).await;
        }
        let me = call(&store, "lan", "GET", "/orders/me", None).await.1;
        assert_eq!((me["data"].as_array().unwrap().len(), named(&store).await), (0, 0));
    })
    .await
    .unwrap();
}

/// Từng cột giữ ID tài khoản đều được nêu cho lượt quét mỗi đêm của `privacy`, và thôi nêu khi đã bỏ dấu. Hồ sơ khách không phải là tài khoản nên không bao giờ được nêu.
#[tokio::test]
async fn neu_moi_nguoi_con_dau() {
    use crate::entity::Batch;
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let (program, _) = store.runs_with_code("MOT", json!({}), json!({})).await;
        let batch = json!({"program_id": program, "key": "k", "quantity": 1});
        ok(&store, "boss", "POST", "/promotions/code-batches", Some(batch)).await;
        store.buys("lan", &[(&pan, 1)], typed(&["MOT"])).await;
        drain(&store).await;
        let tenant = store.default_tenant();
        let mut known = [LAN, BOSS].map(Uuid::from_u128);
        known.sort_unstable();
        assert_eq!(modules_common::people_check::listed(&People, &tenant).await.unwrap(), known);
        modules_common::person_marks!(People, tenant, [
            UsedOrder[ID] USER_ID,
            Use[ID] USER_ID,
            Program[ID] CREATED_BY,
            Batch[ID] CREATED_BY,
            Code[ID] CREATED_BY,
        ]);
    })
    .await
    .unwrap();
}
