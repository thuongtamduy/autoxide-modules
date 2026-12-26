//! Dữ liệu cá nhân trong đơn: xuất, xoá theo tài khoản, email, số điện thoại, hồ sơ; phần luật buộc giữ thì giữ tới hạn rồi tự bỏ; con số của đơn không bao giờ đổi.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{Subject, USER_DELETED};

use super::*;
use crate::entity::{Cart, History};
use crate::people::People;

const NOTE: &str = "GHICHURIENG";

async fn of_account(app: &TestApp, user: u128) -> Value {
    let tenant = app.default_tenant();
    let all = app.modules().personal_data().export(&tenant, Uuid::from_u128(user)).await.unwrap();
    all["orders"].clone()
}

async fn of_subject(app: &TestApp, subject: &Subject) -> Value {
    let tenant = app.default_tenant();
    let all = app.modules().personal_data().subjects().export(&tenant, subject).await.unwrap();
    all["orders"].clone()
}

async fn erase(app: &TestApp, subject: &Subject) {
    let tenant = app.default_tenant();
    // Hai lần: lần sau không còn gì vẫn phải xong.
    for _ in 0..2 {
        app.modules().personal_data().subjects().erase(&tenant, subject).await.unwrap();
    }
}

/// Tài khoản bị xoá. Event có thể tới hai lần.
async fn user_deleted(app: &TestApp, user: u128) {
    let payload = json!({"before": {"id": Uuid::from_u128(user)}, "after": null});
    let event = Delivered::new(app.default_tenant(), "auth", USER_DELETED, payload);
    for _ in 0..2 {
        People.handle(&event).await.unwrap();
    }
}

async fn row(app: &TestApp, order: &Value) -> Order {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    read.find::<Order>().filter(Order::ID.eq(uuid(&id(order)))).one().await.unwrap().unwrap()
}

/// Chuỗi riêng tư nào của người mua còn ở bất kỳ cột nào của đơn, lịch sử, trả hàng.
async fn traces(store: &Store, order: &Value) -> Vec<&'static str> {
    let seen = store.seen(order).await;
    let uri = format!("/orders/{}/history?limit=200", id(order));
    let (_, history) = call(store, "boss", "GET", &uri, None).await;
    let all = format!("{seen}{history}");
    let known =
        ["Ada Example", "ada@example.com", "+84912345678", "12 Trang Tien", "Phuong Ba Dinh", NOTE];
    known.into_iter().filter(|one| all.contains(one)).collect()
}

/// Xoá theo email: đơn đã đóng bỏ liên hệ và ghi chú ngay; tên, địa chỉ giữ ba năm rồi tự bỏ; đơn đang làm thì làm khi nó đóng.
#[tokio::test]
async fn xoa_theo_email_ba_buoc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 20).await;
        let note = json!({"note": NOTE});
        let (closed, key) = store.guest_buys(&[(&pan, 1)], note.clone()).await;
        store.step(&closed, "cancel").await;
        let (open, _) = store.guest_buys(&[(&pan, 1)], note).await;
        let ada = Subject::Email("ada@example.com".to_owned());
        let data = of_subject(&store, &ada).await;
        assert_eq!(data["orders"].as_array().unwrap().len(), 2);
        assert_eq!(data["orders"][0]["address"], "12 Trang Tien");
        assert!(data["orders"][0]["kept_after_erasure"].is_string());
        let before = store.seen(&closed).await["amounts"].clone();
        erase(&store, &ada).await;
        let kept = ["Ada Example", "12 Trang Tien", "Phuong Ba Dinh"];
        assert_eq!(traces(&store, &closed).await, kept);
        assert_eq!(store.seen(&closed).await["amounts"], before);
        // Mã mở đơn cũng thôi hiệu lực.
        let named = json!({"number": closed["number"], "access_key": key});
        let gone = (404, "orders.order_not_found");
        refused(&store, "", "POST", "/orders/guest/view", Some(named), gone).await;
        // Đơn đang làm còn đủ để giao, rồi tự bỏ sau khi đóng.
        assert_eq!(traces(&store, &open).await.len(), 6);
        store.steps(&open, &["confirm", "ship", "deliver"]).await;
        pass(&store, Duration::from_days(1)).await;
        assert_eq!(traces(&store, &open).await, kept);
        assert!(of_subject(&store, &ada).await.is_null());
        pass(&store, Duration::from_days(3 * 366)).await;
        for order in [&closed, &open] {
            assert_eq!(traces(&store, order).await, Vec::<&str>::new());
        }
        assert_eq!(
            row(&store, &closed).await.province_code.as_deref(),
            Some("01"),
            "tỉnh ở lại cho thống kê"
        );
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Không ai yêu cầu gì: hết hạn giữ chứng từ kế toán thì mọi dữ liệu cá nhân tự bỏ.
#[tokio::test]
async fn het_han_giu_chung_tu_thi_tu_bo() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 20).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({"note": NOTE})).await;
        store.step(&order, "cancel").await;
        pass(&store, Duration::from_days(10 * 366)).await;
        assert_eq!(traces(&store, &order).await.len(), 6);
        pass(&store, Duration::from_days(400)).await;
        assert_eq!(traces(&store, &order).await, Vec::<&str>::new());
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Xoá tài khoản: đơn không còn gắn với ai, giỏ mất, dấu tên của nhân viên trong lịch sử mất mà việc đã làm thì còn.
#[tokio::test]
async fn xoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 20).await;
        let order = store.buys("lan", &[(&pan, 1)], json!({"note": NOTE})).await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        ok(
            &store,
            "lan",
            "POST",
            "/orders/cart/lines",
            Some(json!({"variant_id": pan, "quantity": 2})),
        )
        .await;
        let data = of_account(&store, LAN).await;
        assert_eq!(
            (data["orders"].as_array().unwrap().len(), &data["cart"][0]["quantity"]),
            (1, &json!(2))
        );
        let staff = of_account(&store, BOSS).await;
        assert_eq!((&staff["orders"], &staff["steps_taken"]), (&json!([]), &json!(3)));
        assert!(
            !staff.to_string().contains("Example"),
            "nhân viên không nhận dữ liệu của người mua"
        );
        user_deleted(&store, LAN).await;
        user_deleted(&store, BOSS).await;
        let after = row(&store, &order).await;
        assert_eq!((after.user_id, after.buyer_email, after.note), (None, None, None));
        assert!(!after.checkout_space.contains(&Uuid::from_u128(LAN).to_string()));
        let tenant = store.default_tenant();
        let read = tenant.db().read_latest();
        assert_eq!(read.find::<Cart>().count().await.unwrap(), 0);
        let history = read.find::<History>().all().await.unwrap();
        assert_eq!(history.len(), 4);
        assert!(history.iter().all(|row| row.created_by.is_none()));
        let (_, mine) = call(&store, "lan", "GET", "/orders/me", None).await;
        assert_eq!(mine["data"], json!([]));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Email, số điện thoại trên đơn của một tài khoản do người khác gõ: người nêu địa chỉ không nhận được đơn đó, nhưng địa chỉ của họ được gỡ khi đơn đã đóng.
#[tokio::test]
async fn dia_chi_tren_don_cua_nguoi_khac() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 20).await;
        let gift = store.buys("lan", &[(&pan, 1)], json!({"note": NOTE})).await;
        store.step(&gift, "cancel").await;
        let data = of_subject(&store, &Subject::Phone("+84912345678".to_owned())).await;
        assert_eq!(
            (&data["orders"], &data["named_in_orders_of_accounts"]),
            (&json!([]), &json!(1))
        );
        assert_eq!(data["orders_delivered_to_this_phone"], json!(1));
        assert!(!data.to_string().contains(NOTE));
        erase(&store, &Subject::Phone("+84912345678".to_owned())).await;
        let after = row(&store, &gift).await;
        assert_eq!((after.buyer_phone, after.recipient_phone), (None, None));
        assert_eq!(
            (after.user_id, after.note.as_deref()),
            (Some(Uuid::from_u128(LAN)), Some(NOTE))
        );
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Chỗ đứng của một module mà module này khai là cần: có tên, không làm gì.
struct Stub(&'static str);

impl Module for Stub {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.0, "Stand-in for another module.")
    }

    fn start(&mut self, _: &mut StartContext<'_>) -> Result<(), Error> {
        Ok(())
    }
}

/// Module bị tắt vẫn xuất và xoá được dữ liệu đang giữ.
#[tokio::test]
async fn module_tat_van_xuat_va_xoa() {
    TestDatabase::run(async |test| {
        let order = {
            let store = store(test).await;
            let pan = store.goods("CHAO", 108_000, 20).await;
            let order = store.buys("lan", &[(&pan, 1)], json!({})).await;
            store.step(&order, "cancel").await;
            order
        };
        // Có module đang TẮT thì kernel kiểm đủ phụ thuộc: module của core chỉ cần có tên.
        let core = TestApp::builder(test);
        let core = core.module(Stub("auth")).module(Stub("address")).module(Stub("mail"));
        let app = depended(core);
        let app = app.module_turned_off(crate::module()).build().await.unwrap();
        assert!(app.personal_data_modules().unwrap().contains(&"orders"));
        assert!(app.subject_data_modules().unwrap().contains(&"orders"));
        assert_eq!(of_account(&app, LAN).await["orders"].as_array().unwrap().len(), 1);
        user_deleted(&app, LAN).await;
        assert_eq!(row(&app, &order).await.buyer_email, None);
    })
    .await
    .unwrap();
}
