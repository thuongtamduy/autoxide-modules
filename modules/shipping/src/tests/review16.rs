//! Phản ví dụ của lượt kiểm độc lập thứ mười một, phần `shipping`, `promotions`, `orders` chạy cùng nhau; và chuỗi ngẫu nhiên của cả ba.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantAccess, TenantEntitlements,
};

use super::carrier::FakeCarrier;
use super::*;

const PROMOTE: [&str; 6] = [
    "promotions.read",
    "promotions.write",
    "promotions.publish",
    "promotions.codes.read",
    "promotions.codes.manage",
    "promotions.manage",
];

fn rights() -> Vec<&'static str> {
    everything().into_iter().chain(PROMOTE).chain(["orders.returns.manage"]).collect()
}

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), rights().into_iter().map(str::to_owned))
}

async fn store(test: &TestDatabase) -> Store {
    let app = builder(test).module(promotions::module()).user("boss", BOSS, &rights());
    let store = stock_up(app.build().await.unwrap()).await;
    settle_in(&store, root(&store).as_uuid()).await;
    store
}

async fn settle_in(app: &TestApp, org: Uuid) {
    let own = json!({"seller_name": "Cửa hàng Ví Dụ", "seller_address": "1 Đường Ví Dụ", "seller_phone": "+842800000000", "area": "Toàn quốc"});
    ok(app, "boss", "PUT", &format!("/promotions/settings/{org}"), Some(own)).await;
}

/// Chương trình đang chạy, `more` thêm vào phần khai.
async fn runs(
    app: &TestApp,
    org: Uuid,
    name: &str,
    benefit: Value,
    code: Option<&str>,
    more: Value,
) -> String {
    let trigger = if code.is_some() { "code" } else { "automatic" };
    let mut program = json!({"name": name, "title": name, "benefit": benefit, "trigger": trigger,
        "starts_at": "2026-12-20T03:00:00Z", "ends_at": "2026-12-31T17:00:00Z"});
    for (key, value) in more.as_object().unwrap() {
        program[key] = value.clone();
    }
    let body = json!({"org_id": org, "program": program});
    let made = id(&ok(app, "boss", "POST", "/promotions/programs", Some(body)).await);
    ok(app, "boss", "POST", &format!("/promotions/programs/{made}/activate"), None).await;
    if let Some(code) = code {
        let body = json!({"program_id": made, "code": code, "terms": {}});
        ok(app, "boss", "POST", "/promotions/codes", Some(body)).await;
    }
    made
}

async fn counted(app: &TestApp, who: &str, program: &str) -> (i64, i64) {
    let seen = ok(app, who, "GET", &format!("/promotions/programs/{program}"), None).await;
    (minor(&seen, "used_count"), minor(&seen, "used_minor"))
}

/// Hãng đổi giá giữa lúc xem và lúc đặt: khuyến mại tính lại trên phí mới, tổng khác thì không đặt gì, không giữ lượt nào; xem lại rồi đặt thì được.
#[tokio::test]
async fn hang_doi_gia_giua_xem_va_dat() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let org = root(&store).as_uuid();
        let pan = store.goods("CHAO", 200_000, 9).await;
        let live = json!({"org_id": org, "service": {"kind": "carrier", "name": "Hãng báo giá", "carrier": "fake", "live_fee": true}});
        let live = id(&ok(&store, "boss", "POST", "/shipping/services", Some(live)).await);
        let ship = runs(&store, org, "Nửa phí", json!({"kind": "shipping_percent", "percent": "50"}), Some("NUAPHI"), json!({"max_uses": 1})).await;
        let line = json!({"variant_id": pan, "quantity": 1});
        let cart = text(&ok(&store, "", "POST", "/orders/cart/lines", Some(line)).await["cart_key"]);
        let to = json!({"province_code": "01", "commune_code": "00004", "line": "12 Trang Tien"});
        let quote = async || {
            let body = json!({"cart_key": cart, "shipping_method": chosen(&live), "address": to, "discount_codes": ["NUAPHI"]});
            let seen = ok(&store, "", "POST", "/orders/checkout/quote", Some(body)).await;
            (minor(&seen, "shipping_minor"), minor(&seen, "total_minor"))
        };
        let buys = |key: &str, total: i64| {
            json!({"cart_key": cart, "checkout_key": key, "expected_total_minor": total, "name": "Ada Example", "email": "ada@example.com",
            "phone": "0912345678", "address": to, "shipping_method": chosen(&live), "payment_method": "cod", "discount_codes": ["NUAPHI"]})
        };
        assert_eq!(quote().await, (10_000, 210_000));
        store.carrier().0.lock().unwrap().fee = Some(30_000);
        let (status, answer) = call(&store, "", "POST", "/orders/checkout", Some(buys("k", 210_000))).await;
        assert_eq!(status.as_u16(), 409, "{answer}");
        assert_eq!(counted(&store, "boss", &ship).await, (0, 0));
        assert_eq!(store.stock_of(&pan).await, (9, 0));
        assert_eq!(quote().await, (15_000, 215_000));
        let order = ok(&store, "", "POST", "/orders/checkout", Some(buys("k", 215_000))).await["order"].clone();
        assert_eq!(counted(&store, "boss", &ship).await, (1, 15_000));
        // Gửi lại đúng lệnh khi hãng đã đổi giá và mã đã hết lượt: vẫn là đơn cũ.
        store.carrier().0.lock().unwrap().fee = Some(99_000);
        let again = ok(&store, "", "POST", "/orders/checkout", Some(buys("k", 215_000))).await["order"].clone();
        assert_eq!(id(&order), id(&again));
        assert_eq!(counted(&store, "boss", &ship).await, (1, 15_000));
    })
    .await
    .unwrap();
}

/// Miễn cả phí giao, trả hàng và hoàn cả phí giao (0 đồng); mức thuế đổi giữa lúc đặt và lúc giao; đơn trả trước hạ giá khi hãng đang giữ vận đơn.
#[tokio::test]
async fn mien_phi_roi_tra_hang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let org = root(&store).as_uuid();
        let pan = store.goods("CHAO", 100_000, 9).await;
        let ship = runs(&store, org, "Miễn phí", json!({"kind": "shipping_percent", "percent": "100"}), None, json!({})).await;
        let body = json!({"key": "tt", "org_id": org, "name": "Ada Example", "phone": "0912345678", "lines": [{"variant_id": pan, "quantity": 2}],
            "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "shipping_method": chosen(&store.fake), "payment_method": "bank_transfer"});
        let order = ok(&store, "boss", "POST", "/orders", Some(body)).await;
        let uri = format!("/orders/{}", id(&order));
        ok(&store, "boss", "POST", &format!("{uri}/confirm"), None).await;
        let pay = json!({"key": "p", "method": "bank_transfer", "amount_minor": 200_000, "reference": "GD1"});
        ok(&store, "boss", "POST", &format!("{uri}/payments"), Some(pay)).await;
        let parcel = store.pack(&order).await;
        assert_eq!((minor(&parcel, "cash_minor"), minor(&parcel, "goods_minor")), (0, 200_000));
        // Hạ phí giao đang là 0, rồi bớt tiền hàng: phần khuyến mại của phí không động.
        let lower = json!({"shipping_fee_minor": 0, "discount": {"amount_minor": 20_000, "label": "đền"}});
        ok(&store, "boss", "POST", &format!("{uri}/lower-price"), Some(lower)).await;
        drain(&store).await;
        let seen = store.order_seen(&order).await;
        assert_eq!((minor(&seen["amounts"], "total_minor"), minor(&seen["amounts"], "shipping_minor")), (180_000, 0));
        assert_eq!(store.seen(&parcel).await["problem"], Value::Null);
        store.app.clock().set(at("2027-01-02T09:00:00Z"));
        store.say(&parcel, json!({"status": "delivered"})).await;
        drain(&store).await;
        let seen = store.order_seen(&order).await;
        assert_eq!((minor(&seen["amounts"], "total_minor"), minor(&seen["amounts"], "shipping_minor")), (180_000, 0), "{seen}");
        assert_eq!(minor(&seen["amounts"], "net_minor") + minor(&seen["amounts"], "tax_minor"), 180_000);
        let part = &seen["lines"][0]["parts"][0]["id"];
        let mut back = 0;
        for key in ["r1", "r2"] {
            let ask = json!({"order_id": order["id"], "key": key, "reason": "defective", "lines": [{"part_id": part, "quantity": 1}]});
            let ask = id(&ok(&store, "boss", "POST", "/orders/returns", Some(ask)).await);
            let uri = format!("/orders/returns/{ask}/receive");
            let got = ok(&store, "boss", "POST", &uri, Some(json!({"refund_shipping": true}))).await;
            back += minor(&got, "total_minor");
        }
        assert_eq!(back, 180_000);
        assert_eq!(counted(&store, "boss", &ship).await, (1, 25_000));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Không phải lỗi sản phẩm: `kit::audit` báo sai với một chuỗi đúng: huỷ kiện 1, lập kiện 2, giao xong.
#[tokio::test]
async fn audit_chat_qua_voi_kien_da_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, one) = store.packed(&store.own, &pan).await;
        ok(
            &store,
            "boss",
            "POST",
            &format!("/shipping/parcels/{}/cancel", id(&one)),
            Some(json!({})),
        )
        .await;
        let two = store.pack(&order).await;
        store.say(&two, json!({"status": "delivered"})).await;
        assert_eq!(store.order_seen(&order).await["status"], "delivered");
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Gói của khách: `true` thì không có `shipping`.
#[derive(Default)]
struct Without(Mutex<bool>);

#[autoxide_kernel::async_trait]
impl Entitlements for Without {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let mut plan = TenantEntitlements::unrestricted();
        if *self.0.lock().unwrap() {
            plan = TenantEntitlements::limited(
                TenantAccess::Full,
                Default::default(),
                Default::default(),
                Default::default(),
            );
            for name in ["content", "catalog", "customers", "inventory", "orders", "promotions"] {
                plan = plan.enable_module(name);
            }
        }
        Ok(Arc::new(plan))
    }
    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

/// Gói mất `shipping`: cửa hàng không mở được trang nào của module (403) để tắt cách giao hay sửa phí, mà đơn mới vẫn tính phí theo nó; bảng phí đơn giản của `orders` (còn sửa được) thì không
/// dùng tới.
#[tokio::test]
async fn goi_khong_co_shipping() {
    TestDatabase::run(async |test| {
        let plans = Arc::new(Without::default());
        let app = builder(test)
            .module(promotions::module())
            .tenant("acme")
            .user_in("acme", "boss", BOSS, &rights())
            .provide::<dyn Entitlements>(plans.clone())
            .build()
            .await
            .unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let acme = app.tenant("acme").await.unwrap();
        let org = root_of(acme.id()).as_uuid();
        let house = json!({"code": "A", "name": "Kho A", "org_id": org});
        let house = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(house)).await);
        let pan = goods_at(&app, "CHAO", 100_000, Some(500), Some(org)).await;
        receive(&app, &house, &pan, 50).await;
        let body = service_body(org, "Tự giao", "own");
        let own = id(&ok(&app, "boss", "POST", "/shipping/services", Some(body)).await);
        ok(&app, "boss", "POST", &format!("/shipping/services/{own}/tariffs"), Some(flat(25_000))).await;
        let simple = json!({"org_id": org, "method": {"name": "Giao thường", "fee_minor": 12_000}});
        let (status, simple) = call(&app, "boss", "POST", "/orders/shipping-methods", Some(simple)).await;
        assert!(status.is_success(), "{simple}");
        *plans.0.lock().unwrap() = true;
        let (status, answer) = call(&app, "boss", "GET", "/shipping/services", None).await;
        assert_eq!((status.as_u16(), &answer["code"]), (403, &json!("module_not_enabled")));
        let body = json!({"key": "k", "org_id": org, "name": "Ada Example", "phone": "0912345678", "lines": [{"variant_id": pan, "quantity": 1}],
            "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "shipping_method": chosen(&own), "payment_method": "cod"});
        let (status, answer) = call(&app, "boss", "POST", "/orders", Some(body)).await;
        assert!(!status.is_success(), "đơn mới vẫn dùng cách giao không ai tắt được: {answer}");
        // Bảng phí của `orders`, thứ họ còn sửa được, dùng lại.
        let body = json!({"key": "k2", "org_id": org, "name": "Ada Example", "phone": "0912345678", "lines": [{"variant_id": pan, "quantity": 1}],
            "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "shipping_method": simple["data"]["id"], "payment_method": "cod"});
        let made = ok(&app, "boss", "POST", "/orders", Some(body)).await;
        let seen = ok(&app, "boss", "GET", &format!("/orders/{}", id(&made)), None).await;
        assert_eq!(minor(&seen["amounts"], "total_minor"), 112_000);
    })
    .await
    .unwrap();
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) % n
    }
    fn of<T: Clone>(&mut self, all: &[T]) -> T {
        all[usize::try_from(self.below(all.len() as u64)).unwrap()].clone()
    }
}

struct World {
    app: TestApp,
    acme: TenantContext,
    a: Uuid,
    goods: Vec<String>,
    services: Vec<String>,
    /// (tên hiện, ID) của mọi chương trình.
    programs: Vec<(&'static str, String)>,
    hook: String,
    orders: Vec<Value>,
    parcels: BTreeMap<String, Value>,
    rng: Rng,
    count: u64,
    log: Vec<String>,
}

impl World {
    async fn does(&mut self, who: &str, uri: String, body: Value) -> Option<Value> {
        let (status, answer) = call(&self.app, who, "POST", &uri, Some(body.clone())).await;
        self.log.push(format!("{who} {uri} {body} → {status} {}", answer["code"]));
        assert!(status.as_u16() < 500, "{answer}\n{}", self.log.join("\n"));
        status.is_success().then(|| answer["data"].clone())
    }

    async fn order(&mut self, who: &str) {
        self.count += 1;
        let codes: &[&str] =
            self.rng.of(&[&[][..], &["SHIP5"], &["HANG20"], &["SHIP5", "HANG20"], &["GOCSHIP"]]);
        let mut lines = Vec::new();
        for goods in self.goods.clone() {
            let quantity = self.rng.below(3);
            if quantity > 0 {
                lines.push(json!({"variant_id": goods, "quantity": quantity}));
            }
        }
        if lines.is_empty() {
            return;
        }
        let service = self.rng.of(&self.services.clone());
        let pay = self.rng.of(&["cod", "cod", "bank_transfer"]);
        let mut body = json!({"key": format!("k{}", self.count), "org_id": self.a, "name": "Ada Example", "phone": "0912345678", "lines": lines,
            "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "shipping_method": chosen(&service), "payment_method": pay, "discount_codes": codes});
        if self.rng.below(6) == 0 {
            body["shipping_fee_minor"] = json!(17_001);
        }
        let Some(made) = self.does(who, "/orders".to_owned(), body).await else { return };
        let uri = format!("/orders/{}", id(&made));
        self.does(who, format!("{uri}/confirm"), json!({})).await;
        let seen = ok(&self.app, who, "GET", &uri, None).await;
        if pay != "cod" {
            let sum = minor(&seen["amounts"], "total_minor");
            let body = json!({"key": "tt", "method": pay, "amount_minor": sum, "reference": "GD"});
            self.does(who, format!("{uri}/payments"), body).await;
        }
        self.orders.push(seen);
        self.pack(who, &made).await;
    }

    async fn pack(&mut self, who: &str, order: &Value) {
        let mut body = json!({"order_id": order["id"]});
        if self.rng.below(4) == 0 {
            body["service_id"] = json!(self.rng.of(&self.services.clone()));
        }
        if let Some(made) = self.does(who, "/shipping/parcels".to_owned(), body).await {
            self.parcels.insert(id(order), made);
        }
    }

    async fn step(&mut self, who: &str) {
        let order = self.rng.of(&self.orders.clone());
        let sale = format!("/orders/{}", id(&order));
        let now = self.app.clock().run(async { Timestamp::now() }).await;
        let parcel = self.parcels.get(&id(&order)).cloned();
        let seen = ok(&self.app, who, "GET", &sale, None).await;
        let due = minor(&seen["amounts"], "due_minor");
        let post = parcel.as_ref().map(|one| format!("/shipping/parcels/{}", id(one)));
        match (self.rng.below(16), post) {
            (0 | 1, _) => self.order(who).await,
            (2, _) => {
                self.does(who, format!("{sale}/cancel"), json!({"reason": "buyer_asked"})).await;
            }
            (3, _) => {
                let fee = minor(&seen["amounts"], "shipping_minor");
                let fee = self.rng.of(&[0, fee / 2, fee]);
                self.does(who, format!("{sale}/lower-price"), json!({"shipping_fee_minor": fee}))
                    .await;
            }
            (4, _) => {
                let body = json!({"discount": {"percent": "7.5", "label": "bớt tay"}});
                self.does(who, format!("{sale}/lower-price"), body).await;
            }
            (5, _) if due > 1 => {
                self.count += 1;
                let key = format!("p{}", self.count);
                let body = json!({"key": key, "method": "bank_transfer", "amount_minor": due / 2, "reference": key});
                self.does(who, format!("{sale}/payments"), body).await;
            }
            (6 | 7, _) if seen["status"] == "delivered" || seen["status"] == "completed" => {
                self.count += 1;
                let line = self.rng.of(seen["lines"].as_array().unwrap());
                let part = &line["parts"][0];
                let body = json!({"order_id": order["id"], "key": format!("r{}", self.count), "reason": "defective",
                    "lines": [{"part_id": part["id"], "quantity": 1}]});
                if let Some(back) = self.does(who, "/orders/returns".to_owned(), body).await {
                    let all = self.rng.below(2) == 0;
                    let uri = format!("/orders/returns/{}/receive", id(&back));
                    self.does(who, uri, json!({"refund_shipping": all})).await;
                }
            }
            (8, Some(uri)) => {
                let body = self.rng.of(&[json!({}), json!({"cancelled_at_carrier": true})]);
                self.does(who, format!("{uri}/cancel"), body).await;
                self.pack(who, &order).await;
            }
            (9, _) => self.pack(who, &order).await,
            (10, Some(uri)) => {
                let status = self.rng.of(&["returned", "lost"]);
                let restock = status == "returned" && self.rng.below(2) == 0;
                self.does(
                    who,
                    format!("{uri}/status"),
                    json!({"status": status, "restock": restock}),
                )
                .await;
            }
            (11 | 12, Some(uri)) => {
                let status = self.rng.of(&["picked_up", "delivered", "delivered", "returning"]);
                let mut body = json!({"status": status});
                if status == "delivered" && due > 0 && self.rng.below(2) == 0 {
                    body["collected_minor"] = json!(due);
                }
                self.does(who, format!("{uri}/status"), body).await;
            }
            (13 | 14, _) => {
                if let Some(code) =
                    parcel.and_then(|one| one["tracking_code"].as_str().map(str::to_owned))
                {
                    self.count += 1;
                    let said = json!([{"id": format!("e{}", self.count), "code": code, "status": "delivered", "at": now, "collected": (due > 0).then_some(due)}]);
                    let (status, answer) = send(&self.app, &self.hook, self.acme.id(), &said).await;
                    self.log.push(format!("hãng {said} → {status} {}", answer["code"]));
                }
            }
            (15, _) => {
                let fee = i64::try_from(self.rng.below(40_000)).unwrap();
                self.app.api::<FakeCarrier>().unwrap().0.lock().unwrap().fee = Some(fee);
            }
            _ => {
                self.app.clock().advance(Duration::from_mins(7));
                drain(&self.app).await;
            }
        }
    }

    /// Mỗi đơn: các khoản cộng đúng, trả hàng không quá, kiện mở không vướng thì hãng đang được nhờ thu đúng số còn nợ. Trả (tên chương trình → (lượt, tiền)) của các đơn chưa huỷ.
    async fn sums(&self, who: &str) -> BTreeMap<String, (i64, i64)> {
        let mut used: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        for order in &self.orders {
            let seen = ok(&self.app, who, "GET", &format!("/orders/{}", id(order)), None).await;
            let place = format!("{seen}\n{}", self.log.join("\n"));
            let all = &seen["amounts"];
            let get = |name: &str| minor(all, name);
            assert_eq!(
                get("goods_minor") - get("discount_minor") + get("shipping_minor"),
                get("total_minor"),
                "{place}"
            );
            assert_eq!(get("net_minor") + get("tax_minor"), get("total_minor"), "{place}");
            let rows = seen["discounts"].as_array().unwrap();
            let sum = |fee: bool| -> i64 {
                rows.iter()
                    .filter(|row| row["on_shipping"] == fee)
                    .map(|row| minor(row, "amount_minor"))
                    .sum()
            };
            assert_eq!(sum(false), get("discount_minor"), "{place}");
            let first: Vec<&Value> = order["discounts"].as_array().unwrap().iter().collect();
            let kept: Vec<&Value> = rows.iter().take(first.len()).collect();
            assert_eq!(first, kept, "khoản giảm của lúc đặt đổi: {place}");
            let returned: i64 = seen["returns"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|one| one["status"] == "received")
                .map(|one| minor(one, "total_minor"))
                .sum();
            assert!(returned <= get("total_minor"), "{place}");
            if seen["status"] != "cancelled" {
                for row in rows.iter().filter(|row| row["source"] == "offer") {
                    let one = used.entry(text(&row["label"])).or_default();
                    *one = (one.0 + 1, one.1 + minor(row, "amount_minor"));
                }
            }
            if let Some(parcel) = self.parcels.get(&id(order)) {
                let parcel =
                    ok(&self.app, who, "GET", &format!("/shipping/parcels/{}", id(parcel)), None)
                        .await;
                let open = ["waiting", "picked_up", "in_transit"]
                    .contains(&text(&parcel["status"]).as_str());
                if open && parcel["problem"].is_null() {
                    let due = if seen["payment_method"] == "cod" { get("due_minor") } else { 0 };
                    assert_eq!(minor(&parcel, "cash_minor"), due, "{parcel}\n{place}");
                    if parcel["booking"] == "booked" && parcel["status"] == "waiting" {
                        let bookings = &self.app.api::<FakeCarrier>().unwrap().0;
                        let asked = bookings
                            .lock()
                            .unwrap()
                            .bookings
                            .get(&uuid(&id(&parcel)))
                            .map(|one| one.2);
                        assert_eq!(asked, Some(due), "{parcel}\n{place}");
                    }
                }
            }
        }
        used
    }

    async fn check(&self, who: &str) {
        let used = self.sums(who).await;
        for (name, program) in &self.programs {
            let (status, seen) =
                call(&self.app, who, "GET", &format!("/promotions/programs/{program}"), None).await;
            if status.as_u16() == 404 {
                continue;
            }
            let count = (minor(&seen["data"], "used_count"), minor(&seen["data"], "used_minor"));
            let known = used.get(*name).copied().unwrap_or_default();
            assert_eq!(count, known, "{name}\n{}", self.log.join("\n"));
        }
    }
}

async fn chain(seed: u64) {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .module(promotions::module())
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "boss", boss())
            .publish_users()
            .build()
            .await
            .unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        born_earlier(&app).await;
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::plant(&acme).await;
        let (top, a) = (tree.root.as_uuid(), tree.a.as_uuid());
        settle_in(&app, top).await;
        let house = json!({"code": "A", "name": "Kho A", "org_id": a});
        let house = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(house)).await);
        let mut goods = Vec::new();
        for (sku, price) in [("CHAO", 100_000), ("BAT", 33_333)] {
            let one = goods_at(&app, sku, price, Some(500), Some(a)).await;
            receive(&app, &house, &one, 500).await;
            goods.push(one);
        }
        let sender = json!({"sender": {"name": "Kho A", "phone": "0900000001", "province_code": "01", "commune_code": "00004", "line": "1"}});
        ok(&app, "boss", "PUT", &format!("/shipping/senders/{a}"), Some(sender)).await;
        let mut services = Vec::new();
        for (org, name, kind, live) in [(a, "Tự giao", "own", false), (a, "Qua hãng", "carrier", false), (a, "Hãng báo", "carrier", true), (a, "Tới lấy", "pickup", false), (top, "Của nút trên", "carrier", false)] {
            let mut body = service_body(org, name, kind);
            if live {
                body["service"]["live_fee"] = json!(true);
            }
            let one = id(&ok(&app, "boss", "POST", "/shipping/services", Some(body)).await);
            if !live {
                let rates = json!({"rates": [{"fee_minor": 25_001, "free_from_minor": 210_000, "min_days": 1, "max_days": 3}]});
                ok(&app, "boss", "POST", &format!("/shipping/services/{one}/tariffs"), Some(rates)).await;
            }
            services.push(one);
        }
        let mut programs = Vec::new();
        for (org, name, benefit, code, more) in [
            (top, "Gốc bớt 30% phí", json!({"kind": "shipping_percent", "percent": "30"}), None, json!({"max_uses": 6})),
            (a, "A bớt 5.000 phí", json!({"kind": "shipping_amount", "amount_minor": 11_000}), Some("SHIP5"), json!({"budget_minor": 60_000})),
            (top, "Gốc giảm 10%", json!({"kind": "percent", "percent": "10"}), None, json!({})),
            (a, "A giảm 20%", json!({"kind": "percent", "percent": "20"}), Some("HANG20"), json!({"max_uses": 5})),
            (top, "Gốc miễn phí giao", json!({"kind": "shipping_percent", "percent": "100"}), Some("GOCSHIP"), json!({"max_uses": 3})),
        ] {
            programs.push((name, runs(&app, org, name, benefit, code, more).await));
        }
        let hook = hook_of(&app, "boss").await;
        let rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (seed + 1).wrapping_mul(0xA24B_AED4_963E_E407));
        let mut world = World { app, acme, a, goods, services, programs, hook, orders: Vec::new(), parcels: BTreeMap::new(), rng, count: 0, log: Vec::new() };
        while world.orders.len() < 5 {
            world.order("boss").await;
        }
        for _ in 0..40 {
            world.step("boss").await;
        }
        pass(&world.app, Duration::from_mins(20)).await;
        world.check("boss").await;
        for round in 0..1 {
            let north = format!("north{round}");
            world.log.push(format!("TÁCH {north}"));
            let tenant = world.app.split_tenant("acme", tree.a, &north, "spare").await.unwrap();
            world.app.users().set("north", boss().in_tenant(tenant.id()));
            drain(&world.app).await;
            for _ in 0..40 {
                world.step("north").await;
            }
            pass(&world.app, Duration::from_mins(20)).await;
            world.check("north").await;
            world.log.push("GỘP".to_owned());
            world.app.merge_tenant(&north, "acme", tree.root).await.unwrap();
            drain(&world.app).await;
            world.check("boss").await;
            for _ in 0..40 {
                world.step("boss").await;
            }
            pass(&world.app, Duration::from_days(1)).await;
            world.check("boss").await;
        }
        // `audit_tenant` coi mọi đơn đã giao có một kiện đã huỷ trước đó là sai (nhánh `_` của nó gồm cả `cancelled`), nên ở đây không dùng.
    })
    .await
    .unwrap();
}

/// Mỗi hạt vài giây; tìm lỗi mới thì tăng lên.
const SEEDS: u64 = 4;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chuoi_ba_module() {
    let mut bad = Vec::new();
    for seed in 0..SEEDS {
        if tokio::spawn(chain(seed)).await.is_err() {
            bad.push(seed);
        }
    }
    assert!(bad.is_empty(), "hạt giống hỏng: {bad:?}");
}
