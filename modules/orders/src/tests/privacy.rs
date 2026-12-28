//! Dữ liệu cá nhân trong đơn: xuất, xoá theo tài khoản, email, số điện thoại, hồ sơ; phần luật buộc giữ thì giữ tới hạn rồi tự bỏ; con số của đơn không bao giờ đổi.

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{Subject, USER_DELETED};

use super::splitting::{self, entered, world};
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

/// Đơn nhân viên nhập cho một hồ sơ chưa nối với tài khoản chỉ mang ID hồ sơ. Người đó đòi xoá dữ liệu (hay xoá tài khoản nối sau này) thì `customers` nói hồ sơ nào đã mất, và liên hệ trên đơn đã đóng mất theo; cửa hàng tự xoá hồ sơ thì đơn còn nguyên.
#[tokio::test]
async fn ho_so_mat_thi_don_nhap_ho_an_danh() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 20).await;
        let mut sold = Vec::new();
        for name in ["ada", "minh"] {
            let customer = json!({"name": "Ada Example", "email": format!("{name}@example.com"), "org_id": root(&store).as_uuid()});
            let customer = id(&ok(&store, "boss", "POST", "/customers", Some(customer)).await);
            let own = json!({"key": name, "org_id": root(&store).as_uuid(), "customer_id": customer, "phone": "0912345678", "note": NOTE,
                "lines": [{"variant_id": pan, "quantity": 1}], "shipping_method": store.pickup, "payment_method": "cod"});
            let order = ok(&store, "boss", "POST", "/orders", Some(own)).await;
            store.step(&order, "cancel").await;
            assert_eq!(row(&store, &order).await.user_id, None);
            sold.push((customer, order));
        }
        let [(erased, order), (dropped, kept)] = sold.try_into().unwrap();
        // Email trên hồ sơ đã đổi: đơn cũ không còn nối với người đó bằng email nữa.
        let renamed = json!({"email": "ada.moi@example.com"});
        ok(&store, "boss", "PATCH", &format!("/customers/{erased}"), Some(renamed)).await;
        ok(&store, "boss", "DELETE", &format!("/customers/{dropped}"), None).await;
        erase(&store, &Subject::Email("ada.moi@example.com".to_owned())).await;
        let before = store.seen(&order).await["amounts"].clone();
        drain(&store).await;
        let after = row(&store, &order).await;
        assert_eq!((after.buyer_email, after.buyer_phone, after.note), (None, None, None));
        assert_eq!(after.buyer_name, "Ada Example", "tên ở lại theo hạn giữ chứng từ");
        assert_eq!(store.seen(&order).await["amounts"], before);
        let after = row(&store, &kept).await;
        assert_eq!(after.buyer_email.as_deref(), Some("minh@example.com"), "cửa hàng dọn hồ sơ");
        assert_eq!((after.buyer_phone.is_some(), after.note.as_deref()), (true, Some(NOTE)));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Đổi tên một bảng: từ lúc này mọi lệnh đọc nó đều hỏng.
async fn rename(app: &TestApp, from: &str, to: &str) {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write.sql(&format!("ALTER TABLE {from} RENAME TO {to}")).execute().await.unwrap();
    write.commit().await.unwrap();
}

/// Hai hồ sơ gộp làm một, `orders` chưa nhận được tin gộp (database trục trặc một lần) thì người đó đòi xoá dữ liệu. Lúc tin xoá tới, đơn còn mang ID của hồ sơ đã gộp; tin gộp tới sau phải bỏ liên hệ trên nó.
#[tokio::test]
async fn tin_gop_toi_sau_tin_xoa() {
    TestDatabase::run(async |test| {
        let mut all = everything();
        all.push("customers.merge");
        let app = people(builder(test)).user("chief", 0xc41ef, &all).build().await.unwrap();
        let store = stock_up(app).await;
        let pan = store.goods("CHAO", 108_000, 20).await;
        let mut both = Vec::new();
        for email in ["cu@example.com", "moi@example.com"] {
            let body = json!({"org_id": root(&store).as_uuid(), "name": "Ada Example", "email": email});
            both.push(id(&ok(&store, "boss", "POST", "/customers", Some(body)).await));
        }
        let [gone, stays] = both.try_into().unwrap();
        let own = json!({"key": "1", "org_id": root(&store).as_uuid(), "customer_id": gone, "phone": "0912345678",
            "lines": [{"variant_id": pan, "quantity": 1}], "shipping_method": store.pickup, "payment_method": "cod"});
        let order = ok(&store, "boss", "POST", "/orders", Some(own)).await;
        store.step(&order, "cancel").await;
        drain(&store).await;
        let body = json!({"source_id": gone, "source_version": "*"});
        ok(&store, "chief", "POST", &format!("/customers/{stays}/merge"), Some(body)).await;
        // Tin gộp tới `orders` đúng lúc không đọc được hồ sơ: lần giao đó hỏng, core giao lại sau.
        rename(&store, "customers_merged", "customers_merged_x").await;
        store.deliver_events().await.unwrap();
        rename(&store, "customers_merged_x", "customers_merged").await;
        assert_eq!(row(&store, &order).await.customer_id, Some(uuid(&gone)));
        erase(&store, &Subject::Email("moi@example.com".to_owned())).await;
        store.deliver_events().await.unwrap();
        pass(&store, Duration::from_days(1)).await;
        let after = row(&store, &order).await;
        assert_eq!((after.customer_id, after.buyer_email, after.buyer_phone), (None, None, None));
    })
    .await
    .unwrap();
}

fn chief() -> Principal {
    let all = everything().into_iter().chain([
        "customers.merge",
        "kernel.jobs.read",
        "kernel.jobs.manage",
    ]);
    Principal::new(Uuid::from_u128(BOSS), all.map(str::to_owned))
}

async fn person(app: &TestApp, org: Uuid, name: &str) -> String {
    let body =
        json!({"org_id": org, "name": "Ada Example", "email": format!("{name}@example.com")});
    id(&ok(app, "chief", "POST", "/customers", Some(body)).await)
}

async fn merge_people(app: &TestApp, gone: &str, stays: &str) {
    let body = json!({"source_id": gone, "source_version": "*"});
    ok(app, "chief", "POST", &format!("/customers/{stays}/merge"), Some(body)).await;
}

/// Tin gộp hỏng hẳn (hết lượt thử). Sau đó nhánh giữ hồ sơ tách ra; hồ sơ vẫn sống, không ai đòi xoá gì. Người vận hành bấm giao lại tin hỏng.
#[tokio::test]
async fn tin_hong_giao_lai_sau_khi_tach() {
    TestDatabase::run(async |test| {
        let world = world(test, true).await;
        world.users().set("chief", chief().in_tenant(world.acme.id()));
        let (a, b) = (world.tree.a.as_uuid(), world.tree.b.as_uuid());
        let (gone, stays) = (person(&world, a, "cu").await, person(&world, a, "moi").await);
        let own = json!({"customer_id": gone, "note": "GHICHU"});
        let order =
            ok(&world, "chief", "POST", "/orders", Some(entered("1", b, &world.pan, own))).await;
        ok(
            &world,
            "chief",
            "POST",
            &format!("/orders/{}/cancel", id(&order)),
            Some(json!({"reason": "buyer_asked"})),
        )
        .await;
        drain(&world).await;
        merge_people(&world, &gone, &stays).await;
        rename(&world, "customers_merged", "customers_merged_x").await;
        for _ in 0..14 {
            world.deliver_events().await.unwrap();
            world.clock().advance(Duration::from_hours(12));
        }
        rename(&world, "customers_merged_x", "customers_merged").await;
        let (_, dead) = call(&world, "chief", "GET", "/kernel/dead-letter/events", None).await;
        assert_eq!(dead["data"].as_array().unwrap().len(), 1, "{dead}");
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", chief().in_tenant(north.id()));
        drain(&world).await;
        ok(&world, "north", "GET", &format!("/customers/{stays}"), None).await;
        let before = splitting::row(&world.acme, &order).await.unwrap();
        assert!(before.buyer_email.is_some() && before.buyer_phone.is_some());
        let uri = format!("/kernel/dead-letter/events/{}/retry", id(&dead["data"][0]));
        ok(&world, "chief", "POST", &uri, None).await;
        drain(&world).await;
        let after = splitting::row(&world.acme, &order).await.unwrap();
        assert_eq!(
            (after.buyer_email, after.buyer_phone, after.note, after.erased_at.is_some()),
            (before.buyer_email, before.buyer_phone, before.note, false),
            "hồ sơ còn sống ở nhánh mà liên hệ trên đơn mất"
        );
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

/// Từng cột giữ ID tài khoản đều được nêu cho lượt quét mỗi đêm của `privacy`, và thôi nêu khi đã bỏ dấu. Hồ sơ khách không phải là tài khoản nên không bao giờ được nêu.
#[tokio::test]
async fn neu_moi_nguoi_con_dau() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 20).await;
        let customer = json!({"name": "Ada", "email": "ada@example.com", "org_id": root(&store).as_uuid()});
        let customer = id(&ok(&store, "boss", "POST", "/customers", Some(customer)).await);
        let order = store.buys("lan", &[(&pan, 1)], json!({})).await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let money = json!({"key": "1", "method": "cod", "amount_minor": 1_000});
        ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(money)).await;
        let part = &store.seen(&order).await["lines"][0]["parts"][0]["id"];
        let back = json!({"order_id": order["id"], "key": "2", "reason": "damaged", "lines": [{"part_id": part, "quantity": 1}]});
        ok(&store, "boss", "POST", "/orders/returns", Some(back)).await;
        let own = json!({"key": "3", "org_id": root(&store).as_uuid(), "customer_id": customer, "phone": "0912345678",
            "lines": [{"variant_id": pan, "quantity": 1}], "shipping_method": store.pickup, "payment_method": "cod"});
        ok(&store, "boss", "POST", "/orders", Some(own)).await;
        let cart = json!({"variant_id": pan, "quantity": 2});
        ok(&store, "minh", "POST", "/orders/cart/lines", Some(cart)).await;
        let tenant = store.default_tenant();
        let mut known = [LAN, MINH, BOSS].map(Uuid::from_u128);
        known.sort_unstable();
        assert_eq!(modules_common::people_check::listed(&People, &tenant).await.unwrap(), known);
        // Giỏ của người bị xoá thì mất hẳn, nên cột của giỏ thử riêng, trước khi soát các cột kia.
        modules_common::people_check::deleted(&People, &tenant, Uuid::from_u128(MINH)).await.unwrap();
        modules_common::person_marks!(People, tenant, [
            Order[ID] USER_ID,
            Order[ID] CREATED_BY,
            Return[ID] CREATED_BY,
            Payment[ID] CREATED_BY,
            History[ID] CREATED_BY,
        ]);
    })
    .await
    .unwrap();
}
