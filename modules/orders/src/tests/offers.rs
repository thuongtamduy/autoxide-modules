//! Hợp đồng `api::Discounts`: khuyến mại chia sẵn theo dòng, giảm phí giao, bản chép trong đơn, mã bị từ chối, và những gì `orders` nói cho bên giảm giá biết.

use std::sync::Mutex;

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use modules_money::Discount;

use super::*;
use crate::api::{
    AppliedDiscount, DiscountAnswer, DiscountLine, DiscountOffer, DiscountQuery, DiscountUse,
    Discounts, Orders, Reduction, RefusedCode,
};

/// Thứ bên giảm giá nghe được ở lần hỏi sau cùng.
#[derive(Debug, Clone, Default, PartialEq)]
struct Heard {
    lines: Vec<DiscountLine>,
    first_order: Option<bool>,
    people: (Option<Uuid>, Option<Uuid>),
    guesser: String,
    applied: Vec<AppliedDiscount>,
    fee: i64,
}

/// `DONG`: trừ 1.001 đ ở dòng đầu, 2.000 đ ở dòng thứ hai; `SHIP`: nửa phí giao; mã khác: từ chối.
#[derive(Default)]
struct Shelf {
    heard: Mutex<Heard>,
    uses: Mutex<Vec<(Uuid, i64, Vec<AppliedDiscount>)>>,
}

fn unusable() -> Error {
    Error::conflict("orders.no_discount_codes", "This shop has no discount codes.")
}

#[autoxide_kernel::async_trait]
impl Discounts for Shelf {
    async fn offers(
        &self,
        _: &TenantContext,
        query: DiscountQuery<'_>,
    ) -> Result<DiscountAnswer, Error> {
        *self.heard.lock().unwrap() = Heard {
            lines: query.lines.to_vec(),
            first_order: query.first_order,
            people: (query.customer_id, query.user_id),
            guesser: query.guesser.key.to_owned(),
            ..Heard::default()
        };
        let (mut offers, mut refused) = (Vec::new(), Vec::new());
        for code in query.codes {
            match code.as_str() {
                "DONG" => {
                    let cut = Reduction::Lines(vec![(0, 1_001), (1, 2_000)]);
                    let offer = DiscountOffer::reducing("Giảm theo dòng", cut).with_code(code);
                    offers.push(offer.with_reference("ct-1").explained("1.001 + 2.000", 300_000));
                }
                "SHIP" => {}
                _ if query.preview => refused.push(RefusedCode::new(code, "not_usable")),
                _ => return Err(unusable()),
            }
        }
        Ok(DiscountAnswer::new(offers).refusing(refused))
    }

    async fn shipping(
        &self,
        _: &TenantContext,
        query: DiscountQuery<'_>,
        applied: &[AppliedDiscount],
        fee_minor: i64,
    ) -> Result<DiscountAnswer, Error> {
        {
            let mut heard = self.heard.lock().unwrap();
            (heard.applied, heard.fee) = (applied.to_vec(), fee_minor);
        }
        if !query.codes.iter().any(|code| code == "SHIP") {
            return Ok(DiscountAnswer::default());
        }
        if fee_minor == 0 {
            if query.preview {
                let refused = vec![RefusedCode::new("SHIP", "no_delivery_fee")];
                return Ok(DiscountAnswer::default().refusing(refused));
            }
            return Err(unusable());
        }
        let half = Discount::percent("50%".parse().unwrap()).unwrap();
        let offer = DiscountOffer::new("Nửa phí giao", half).with_code("SHIP");
        Ok(DiscountAnswer::new(vec![offer.with_reference("ct-2").explained("50%", fee_minor)]))
    }

    async fn take(
        &self,
        _: &TenantContext,
        order_id: Uuid,
        uses: DiscountUse<'_>,
    ) -> Result<(), Error> {
        let mut known = self.uses.lock().unwrap();
        if !known.iter().any(|(id, ..)| *id == order_id) {
            known.push((order_id, uses.total_minor, uses.discounts.to_vec()));
        }
        Ok(())
    }

    async fn release(&self, _: &TenantContext, order_id: Uuid) -> Result<(), Error> {
        self.uses.lock().unwrap().retain(|(id, ..)| *id != order_id);
        Ok(())
    }
}

struct ShelfModule(Arc<Shelf>);

impl Module for ShelfModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("fakeshelf", "Discounts of another module, for tests.").depends_on(["orders"])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.require::<dyn Orders>()?.plug_discounts(self.0.clone())
    }
}

async fn shelved(test: &TestDatabase) -> (Store, Arc<Shelf>) {
    let shelf = Arc::new(Shelf::default());
    let app = people(builder(test).module(ShelfModule(shelf.clone()))).build().await.unwrap();
    (stock_up(app).await, shelf)
}

fn codes(all: &[&str]) -> Value {
    json!({"discount_codes": all})
}

/// Trừ đúng số của từng dòng, trừ phí giao ở phần phí giao, đơn giữ bản chép; bên giảm giá nhận lại đúng những con số đó để tính lượt.
#[tokio::test]
async fn giam_theo_dong_va_giam_phi_giao() {
    TestDatabase::run(async |test| {
        let (store, shelf) = shelved(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let tea = store.taxed_goods("TRA", 52_500, Some("vat.reduced"), 9).await;
        let (order, _) = store.guest_buys(&[(&pan, 2), (&tea, 1)], codes(&["DONG", "SHIP"])).await;
        let amounts = &order["amounts"];
        assert_eq!((minor(amounts, "goods_minor"), minor(amounts, "discount_minor")), (268_500, 3_001));
        // Phí giao ghi sau khi giảm: 30.000 còn 15.000, và không nằm trong tiền giảm của hàng.
        assert_eq!((minor(amounts, "shipping_minor"), minor(amounts, "total_minor")), (15_000, 280_499));
        let line = |at: usize| minor(&order["lines"][at], "discount_minor");
        assert_eq!((line(0), line(1)), (1_001, 2_000));
        assert_eq!(order["discounts"], json!([
            {"source": "offer", "code": "DONG", "with_code": true, "label": "Giảm theo dòng", "amount_minor": 3_001, "on_shipping": false, "explanation": "1.001 + 2.000", "points": null},
            {"source": "offer", "code": "SHIP", "with_code": true, "label": "Nửa phí giao", "amount_minor": 15_000, "on_shipping": true, "explanation": "50%", "points": null},
        ]));
        // Nhân viên không đọc được mã: đơn huỷ thì mã lại dùng được.
        let seen = store.seen(&order).await;
        assert_eq!((&seen["discounts"][0]["code"], &seen["discounts"][0]["with_code"]), (&Value::Null, &json!(true)));
        let heard = shelf.heard.lock().unwrap().clone();
        assert_eq!(heard.fee, 30_000);
        assert_eq!(heard.applied.iter().map(|one| one.amount_minor).collect::<Vec<_>>(), [3_001]);
        assert_eq!(heard.lines.iter().map(|one| one.amount_minor).collect::<Vec<_>>(), [216_000, 52_500]);
        assert_eq!(heard.lines[1].tax_category.as_deref(), Some("vat.reduced"));
        assert_eq!((heard.first_order, heard.people), (None, (None, None)));
        let uses = shelf.uses.lock().unwrap().clone();
        assert_eq!((uses.len(), uses[0].0, uses[0].1), (1, uuid(&id(&order)), 280_499));
        let told: Vec<_> = uses[0].2.iter().map(|one| (one.reference.as_deref(), one.amount_minor, one.base_minor, one.on_shipping)).collect();
        assert_eq!(told, [(Some("ct-1"), 3_001, Some(300_000), false), (Some("ct-2"), 15_000, Some(30_000), true)]);
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Hạ phí giao của đơn đã được giảm phí: phí mới là số người mua trả, không bao giờ cao hơn số cũ; trả hàng hoàn đúng phí đã trả.
#[tokio::test]
async fn ha_phi_giao_da_giam_roi_tra_hang() {
    TestDatabase::run(async |test| {
        let (store, _) = shelved(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) = store.guest_buys(&[(&pan, 2)], codes(&["SHIP"])).await;
        let uri = format!("/orders/{}", id(&order));
        let lower = |fee: i64| Some(json!({"shipping_fee_minor": fee}));
        let price = format!("{uri}/lower-price");
        let (status, answer) = call(&store, "boss", "POST", &price, lower(15_001)).await;
        assert_eq!((status.as_u16(), problems(&answer)), (422, vec!["shipping_fee_minor:range".to_owned()]));
        ok(&store, "boss", "POST", &price, lower(4_000)).await;
        let seen = store.seen(&order).await;
        assert_eq!(minor(&seen["amounts"], "shipping_minor"), 4_000);
        assert_eq!(minor(&seen["amounts"], "total_minor"), 220_000);
        audit(&store).await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        let paid = json!({"key": "1", "method": "cod", "amount_minor": 220_000});
        ok(&store, "boss", "POST", &format!("{uri}/payments"), Some(paid)).await;
        let part = seen["lines"][0]["parts"][0]["id"].clone();
        let back = json!({"order_id": order["id"], "key": "1", "reason": "defective", "lines": [{"part_id": part, "quantity": 2}]});
        let back = ok(&store, "boss", "POST", "/orders/returns", Some(back)).await;
        let receive = format!("/orders/returns/{}/receive", id(&back));
        let received = ok(&store, "boss", "POST", &receive, Some(json!({"refund_shipping": true}))).await;
        assert_eq!(minor(&received, "total_minor"), 220_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Mã không dùng được: xem trước thì nêu tên mã, đặt thật thì từ chối và không tính lượt nào. Mã chỉ giảm phí giao mà nhận tại cửa hàng cũng vậy.
#[tokio::test]
async fn ma_khong_dung_duoc() {
    TestDatabase::run(async |test| {
        let (store, shelf) = shelved(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let quote = async |change: Value| {
            let mut body = json!({"cart_key": cart});
            merge(&mut body, change);
            ok(&store, "", "POST", "/orders/checkout/quote", Some(body)).await
        };
        let seen = quote(codes(&["LA", "SHIP"])).await;
        // Chưa chọn cách giao: chưa biết mã phí giao có ích hay không.
        assert_eq!(seen["refused_codes"], json!([{"code": "LA", "reason": "not_usable"}]));
        let mut fetched = codes(&["SHIP"]);
        fetched["shipping_method"] = json!(store.pickup);
        let seen = quote(fetched.clone()).await;
        assert_eq!(seen["refused_codes"], json!([{"code": "SHIP", "reason": "no_delivery_fee"}]));
        assert_eq!(minor(&seen, "total_minor"), 108_000);
        for change in [codes(&["LA"]), fetched] {
            let mut body = store.order(&Uuid::now_v7().to_string(), 108_000);
            body["cart_key"] = json!(cart);
            merge(&mut body, change);
            let expected = (409, "orders.no_discount_codes");
            refused(&store, "", "POST", "/orders/checkout", Some(body), expected).await;
        }
        assert!(shelf.uses.lock().unwrap().is_empty());
        assert_eq!(audit(&store).await, 0);
    })
    .await
    .unwrap();
}

/// Đơn đầu tiên: đếm theo tài khoản hay hồ sơ khách, đơn đã huỷ không tính; giá trước đợt giảm của `catalog` cũng được nói ra.
#[tokio::test]
async fn don_dau_tien_va_gia_truoc_dot_giam() {
    TestDatabase::run(async |test| {
        let (store, shelf) = shelved(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let heard = || shelf.heard.lock().unwrap().clone();
        store.buys("lan", &[(&pan, 1)], json!({})).await;
        assert_eq!((heard().first_order, heard().people.1), (Some(true), Some(Uuid::from_u128(LAN))));
        assert!(heard().guesser.contains(&Uuid::from_u128(LAN).to_string()));
        assert_eq!(heard().lines[0].before_minor, None);
        store.buys("lan", &[(&pan, 1)], json!({})).await;
        assert_eq!(heard().first_order, Some(false));
        store.buys("minh", &[(&pan, 1)], json!({})).await;
        assert_eq!(heard().first_order, Some(true));
        // Huỷ hết thì lại là đơn đầu.
        let (_, page) = call(&store, "lan", "GET", "/orders/me", None).await;
        for order in page["data"].as_array().unwrap() {
            store.step(order, "cancel").await;
        }
        let root = root(&store).as_uuid();
        let plan = json!({"org_id": root, "ends_at": "2026-12-25T03:00:00Z", "items": [{"variant_id": pan, "amount_minor": 80_000}]});
        // Giá cũ phải đã áp dụng TRƯỚC lúc đợt giảm bắt đầu thì mới là "giá trước".
        store.app.clock().advance(Duration::from_mins(5));
        ok(&store, "boss", "POST", "/catalog/price-changes", Some(plan)).await;
        // `catalog` chốt giá trước đợt giảm bằng job ghi sổ của nó.
        drain(&store).await;
        store.buys("lan", &[(&pan, 2)], json!({})).await;
        assert_eq!(heard().first_order, Some(true));
        assert_eq!((heard().lines[0].amount_minor, heard().lines[0].before_minor), (160_000, Some(200_000)));
        audit(&store).await;
    })
    .await
    .unwrap();
}

#[cfg(test)]
mod steps_of_m0004 {
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_testkit::TestApp;

    fn migrator() -> Migrator {
        Migrator::new(vec![ModuleMigrations::new("orders", crate::migration::all())]).unwrap()
    }
    pub(super) async fn down(app: &TestApp) {
        // Lùi cả các bản xếp sau nó: số bước không được phụ thuộc bản nào đang ở cuối.
        let all = crate::migration::all();
        let after = all.iter().skip_while(|one| one.name() != "m0004_discount_copy").count();
        assert!(after > 0, "không thấy m0004");
        let steps = after.try_into().unwrap();
        let reverted = migrator().down(app.database(), "orders", steps).await.unwrap();
        assert_eq!(reverted.len(), after);
    }
    pub(super) async fn up(app: &TestApp) {
        migrator().up(app.database()).await.unwrap();
    }
}

/// Lùi m0004 một bước khi đang có đơn giảm cả hàng lẫn phí giao, rồi nâng lại: khoản của hàng còn, của phí giao mất dòng mà tiền đơn không đổi, đơn vẫn giao, huỷ được.
#[tokio::test]
async fn lui_nang_m0004_co_du_lieu() {
    TestDatabase::run(async |test| {
        let (store, _) = shelved(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (one, _) = store.guest_buys(&[(&pan, 2)], codes(&["DONG", "SHIP"])).await;
        let (two, _) = store.guest_buys(&[(&pan, 2)], codes(&["DONG", "SHIP"])).await;
        let before = store.seen(&one).await;
        steps_of_m0004::down(&store).await;
        steps_of_m0004::up(&store).await;
        let after = store.seen(&one).await;
        assert_eq!(before["amounts"], after["amounts"]);
        assert_eq!(after["discounts"].as_array().unwrap().len(), 1, "{after}");
        assert_eq!(
            (&after["discounts"][0]["on_shipping"], &after["discounts"][0]["label"]),
            (&json!(false), &json!("Giảm theo dòng"))
        );
        store.steps(&one, &["confirm", "ship", "deliver"]).await;
        store.steps(&two, &["cancel"]).await;
    })
    .await
    .unwrap();
}
