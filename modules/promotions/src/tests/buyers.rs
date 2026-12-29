//! Hồ sơ khách bị gộp, bị xoá quanh lúc mua: giới hạn mỗi người vẫn đúng, đường nào báo tin cũng thế.
use autoxide_kernel::error::Error;

use super::*;

/// Cửa hàng xoá HỒ SƠ của một tài khoản còn sống. Qua event thì tài khoản vẫn bị đếm; qua `CatchUp` (module vừa bật lại) thì sao?
async fn deleted(test: &TestDatabase, caught_up: bool) {
    let store = store(test).await;
    let pan = store.goods("CHAO", 100_000).await;
    store.runs(json!({"max_uses_per_buyer": 1})).await;
    let me = ok(&store, "lan", "PATCH", "/customers/me", Some(json!({"name": "Lan"}))).await;
    let first = store.buys("lan", &[(&pan, 1)], json!({})).await;
    assert_eq!(minor(&store.seen(&first).await["amounts"], "discount_minor"), 10_000);
    drain(&store).await;
    ok(&store, "boss", "DELETE", &format!("/customers/{}", id(&me)), None).await;
    if caught_up {
        // Event không tới module (đang tắt); bật lại thì `CatchUp` chạy.
        catch_up(&store, &store.default_tenant()).await;
    }
    drain(&store).await;
    let again = store.buys("lan", &[(&pan, 1)], json!({})).await;
    assert_eq!(
        minor(&store.seen(&again).await["amounts"], "discount_minor"),
        0,
        "caught_up {caught_up}"
    );
}

#[tokio::test]
async fn xoa_ho_so_qua_event() {
    TestDatabase::run(async |test| deleted(test, false).await).await.unwrap();
}

#[tokio::test]
async fn xoa_ho_so_qua_catch_up() {
    TestDatabase::run(async |test| deleted(test, true).await).await.unwrap();
}

/// Đơn dựng trước lúc gộp hồ sơ, lấy lượt ngay sau khi event gộp đã xử lý xong.
#[tokio::test]
async fn lay_luot_bang_ho_so_vua_gop() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let program = store.runs(json!({"max_uses_per_buyer": 1})).await;
        let root = root(&store);
        let customer = async |name: &str| {
            let body = json!({"org_id": root.as_uuid(), "name": name, "email": format!("{name}@example.com")});
            id(&ok(&store, "boss", "POST", "/customers", Some(body)).await)
        };
        let (one, two) = (customer("mot").await, customer("hai").await);
        let merge = json!({"source_id": one, "source_version": "*"});
        ok(&store, "boss", "POST", &format!("/customers/{two}/merge"), Some(merge)).await;
        drain(&store).await;
        let applied = [::orders::api::AppliedDiscount::new(Some(program.clone()), 10_000, None)];
        let mut uses = ::orders::api::DiscountUse::new(root, autoxide_kernel::currency::Currency::VND, 90_000, &applied);
        uses.customer_id = Some(uuid(&one));
        let tenant = store.default_tenant();
        service(&store).take_uses(&tenant, Uuid::now_v7(), uses).await.unwrap();
        let body = json!({"key": "2", "org_id": root.as_uuid(), "customer_id": two, "phone": "0912345678", "shipping_method": store.pickup,
            "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": pan, "quantity": 1}], "payment_method": "cod"});
        let again = store.seen(&ok(&store, "boss", "POST", "/orders", Some(body)).await).await;
        assert_eq!(minor(&again["amounts"], "discount_minor"), 0);
    })
    .await
    .unwrap();
}

async fn customer(store: &Store, name: &str) -> String {
    let body = json!({"org_id": root(store).as_uuid(), "name": name, "email": format!("{name}@example.com")});
    id(&ok(store, "boss", "POST", "/customers", Some(body)).await)
}

async fn merged(store: &Store, from: &str, into: &str) {
    let merge = json!({"source_id": from, "source_version": "*"});
    ok(store, "boss", "POST", &format!("/customers/{into}/merge"), Some(merge)).await;
}

/// Hồ sơ mà lượt và đơn trong sổ đang nêu.
async fn named(store: &Store) -> Vec<Option<Uuid>> {
    let tenant = store.default_tenant();
    let read = tenant.db().read_latest();
    let orders = read.find::<UsedOrder>().order_asc(UsedOrder::ID).all().await.unwrap();
    let uses = read.find::<Use>().order_asc(Use::ID).all().await.unwrap();
    orders.iter().map(|one| one.customer_id).chain(uses.iter().map(|one| one.customer_id)).collect()
}

/// `customer` lấy một lượt của `program` cho một đơn mới.
async fn takes(store: &Store, program: &str, customer: &str) {
    takes_by(&service(store), store, program, customer).await;
}

async fn takes_by(service: &PromotionService, store: &Store, program: &str, customer: &str) {
    takes_as(service, store, program, customer, None).await;
}

async fn takes_as(
    service: &PromotionService,
    store: &Store,
    program: &str,
    customer: &str,
    account: Option<Uuid>,
) {
    let applied = [::orders::api::AppliedDiscount::new(Some(program.to_owned()), 10_000, None)];
    let vnd = autoxide_kernel::currency::Currency::VND;
    let mut uses = ::orders::api::DiscountUse::new(root(store), vnd, 90_000, &applied);
    (uses.customer_id, uses.user_id) = (Some(uuid(customer)), account);
    service.take_uses(&store.default_tenant(), Uuid::now_v7(), uses).await.unwrap();
}

/// Sổ còn nêu một hồ sơ đã gộp (module lỡ tin gộp), rồi hồ sơ ở lại bị xoá: lượt của mọi hồ sơ đã gộp vào nó cũng bỏ tên NGAY, không chờ lượt khớp hằng tuần. Lượt của người khác giữ nguyên.
#[tokio::test]
async fn xoa_ho_so_thi_bo_ca_ho_so_da_gop_vao_no() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let program = store.runs(json!({})).await;
        let (one, two, three) = (
            customer(&store, "mot").await,
            customer(&store, "hai").await,
            customer(&store, "ba").await,
        );
        let other = customer(&store, "khac").await;
        for who in [&one, &two, &three, &other] {
            takes(&store, &program, who).await;
        }
        // Gộp qua hai bậc: một → hai → ba.
        merged(&store, &one, &two).await;
        merged(&store, &two, &three).await;
        drain(&store).await;
        let (stays, kept) = (Some(uuid(&three)), Some(uuid(&other)));
        assert_eq!(named(&store).await, [stays, stays, stays, kept, stays, stays, stays, kept]);
        // Như khi tin gộp không tới: hai lượt đầu vẫn nêu hồ sơ cũ.
        let tenant = store.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        for (row, old) in [(0, &one), (1, &two)] {
            let orders = write.find::<UsedOrder>().order_asc(UsedOrder::ID).all().await.unwrap();
            let order = orders[row].id;
            let old = Some(uuid(old));
            let update = write.update::<UsedOrder>().set(UsedOrder::CUSTOMER_ID, old);
            update.filter(UsedOrder::ID.eq(order)).exec().await.unwrap();
            let update = write.update::<Use>().set(Use::CUSTOMER_ID, old);
            update.filter(Use::ORDER_ID.eq(order)).exec().await.unwrap();
        }
        write.commit().await.unwrap();
        ok(&store, "boss", "DELETE", &format!("/customers/{three}"), None).await;
        drain(&store).await;
        assert_eq!(named(&store).await, [None, None, None, kept, None, None, None, kept]);
    })
    .await
    .unwrap();
}

/// Gộp hồ sơ đúng lúc người đó đang đặt đơn: dù bên nào xong trước, lượt vẫn về hồ sơ ở lại ngay khi event đã giao, nên giới hạn mỗi người không hở lượt nào.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gop_ho_so_dung_luc_dang_lay_luot() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let program = store.runs(json!({"max_uses_per_buyer": 1})).await;
        for round in 0..8 {
            let one = customer(&store, &format!("mot{round}")).await;
            let two = customer(&store, &format!("hai{round}")).await;
            tokio::join!(takes(&store, &program, &one), async {
                merged(&store, &one, &two).await;
                drain(&store).await;
            });
            drain(&store).await;
            let found = named(&store).await;
            assert!(!found.contains(&Some(uuid(&one))), "{round}: {found:?}");
            assert_eq!(found.iter().filter(|id| **id == Some(uuid(&two))).count(), 2);
        }
    })
    .await
    .unwrap();
}

/// `customers` thật, mà câu trả lời đầu tiên vừa ra thì việc `then` xảy ra và mọi event đã giao xong: đúng khe giữa lúc hỏi hồ sơ và lúc ghi lượt.
struct Overtaken {
    real: Arc<dyn ::customers::api::Customers>,
    asked: std::sync::atomic::AtomicBool,
    store: Arc<Store>,
    then: (&'static str, String, Option<Value>),
}

#[autoxide_kernel::async_trait]
impl ::customers::api::Customers for Overtaken {
    async fn customers(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<std::collections::HashMap<Uuid, ::customers::api::Customer>, Error> {
        let found = self.real.customers(tenant, ids).await;
        if !self.asked.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let (method, uri, body) = &self.then;
            ok(&self.store, "boss", method, uri, body.clone()).await;
            drain(&self.store).await;
        }
        found
    }

    async fn by_account(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<Option<::customers::api::Customer>, Error> {
        self.real.by_account(tenant, user).await
    }

    async fn address(
        &self,
        tenant: &TenantContext,
        customer: Uuid,
        which: ::customers::api::AddressChoice,
    ) -> Result<Option<::customers::api::CustomerAddress>, Error> {
        self.real.address(tenant, customer, which).await
    }
}

/// `real`, hỏi hồ sơ khách ở `customers`.
fn asking(
    real: &PromotionService,
    customers: impl ::customers::api::Customers + 'static,
) -> PromotionService {
    PromotionService {
        catalog: real.catalog.clone(),
        content: real.content.clone(),
        customers: Arc::new(customers),
        orders: real.orders.clone(),
        inventory: real.inventory.clone(),
        outbox: real.outbox.clone(),
        jobs: real.jobs.clone(),
        guesses: crate::guard::Guesses::new().unwrap(),
        config: real.config,
    }
}

/// `customers` thật, mà câu trả lời thứ `misses` không thấy ai: nó hỏi "đã gộp chưa" rồi mới hỏi hồ sơ, nên hồ sơ gộp xong đúng giữa hai câu thì vắng ở cả hai.
struct Blinks {
    real: Arc<dyn ::customers::api::Customers>,
    asked: std::sync::atomic::AtomicUsize,
    misses: usize,
}

#[autoxide_kernel::async_trait]
impl ::customers::api::Customers for Blinks {
    async fn customers(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<std::collections::HashMap<Uuid, ::customers::api::Customer>, Error> {
        match self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == self.misses {
            true => Ok(std::collections::HashMap::new()),
            false => self.real.customers(tenant, ids).await,
        }
    }

    async fn by_account(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<Option<::customers::api::Customer>, Error> {
        self.real.by_account(tenant, user).await
    }

    async fn address(
        &self,
        tenant: &TenantContext,
        customer: Uuid,
        which: ::customers::api::AddressChoice,
    ) -> Result<Option<::customers::api::CustomerAddress>, Error> {
        self.real.address(tenant, customer, which).await
    }
}

/// Một câu trả lời hụt không phải là hồ sơ đã xoá: lượt vẫn mang tên hồ sơ ở lại, không thì người đó được thêm một lượt.
#[tokio::test]
async fn ho_so_vang_trong_mot_cau_tra_loi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let program = store.runs(json!({})).await;
        let (one, two) = (customer(&store, "mot").await, customer(&store, "hai").await);
        merged(&store, &one, &two).await;
        drain(&store).await;
        let real = service(&store);
        for misses in [1, 2] {
            let (customers, asked) = (real.customers.clone(), 0.into());
            let blinks = asking(&real, Blinks { real: customers, asked, misses });
            takes_by(&blinks, &store, &program, &one).await;
        }
        assert_eq!(named(&store).await, [Some(uuid(&two)); 4]);
    })
    .await
    .unwrap();
}

/// Hồ sơ bị gộp, bị xoá đúng khe giữa lúc hỏi hồ sơ và lúc ghi lượt: event đã giao xong trước khi lượt có trong sổ, nên lượt tự hỏi lại.
#[tokio::test]
async fn ho_so_doi_trong_khe_luc_ghi_luot() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let program = store.runs(json!({})).await;
        let (one, two) = (customer(&store, "mot").await, customer(&store, "hai").await);
        let real = service(&store);
        let overtaken = |then| {
            asking(
                &real,
                Overtaken {
                    real: real.customers.clone(),
                    asked: false.into(),
                    store: store.clone(),
                    then,
                },
            )
        };
        let merge = json!({"source_id": one, "source_version": "*"});
        let merge = overtaken(("POST", format!("/customers/{two}/merge"), Some(merge)));
        takes_by(&merge, &store, &program, &one).await;
        let stays = Some(uuid(&two));
        assert_eq!(named(&store).await, [stays, stays]);
        let delete = overtaken(("DELETE", format!("/customers/{two}"), None));
        takes_as(&delete, &store, &program, &two, Some(Uuid::from_u128(LAN))).await;
        assert_eq!(named(&store).await, [None; 4]);
        // Có thể chính người đó đòi xoá: tài khoản cũng không ở lại.
        let tenant = store.default_tenant();
        let read = tenant.db().read_latest();
        assert!(!read.find::<Use>().filter(Use::USER_ID.is_not_null()).exists().await.unwrap());
        let left = read.find::<UsedOrder>().filter(UsedOrder::USER_ID.is_not_null());
        assert!(!left.exists().await.unwrap());
        // ID không ai biết (đơn cũ, module ngoài) thì giữ nguyên như `orders` nói.
        let nobody = Uuid::now_v7();
        takes(&store, &program, &nobody.to_string()).await;
        assert_eq!(named(&store).await.iter().filter(|id| **id == Some(nobody)).count(), 2);
    })
    .await
    .unwrap();
}
