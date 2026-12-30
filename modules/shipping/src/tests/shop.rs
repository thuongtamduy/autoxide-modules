//! Đồ nghề chung của các bài về tin của hãng: một khách `acme` có cây đơn vị, cửa hàng dựng sẵn ở một nút, tin mẫu, sổ tin.

use autoxide_kernel::access::Principal;

use self::outside::SqlQueries as _;
use super::carrier::FakeCarrier;
use super::*;
use crate::api::ParcelStatus as Status;
use crate::entity::{Parcel, Update};
use crate::moves::Step;

#[cfg(test)]
mod outside {
    pub(super) use autoxide_kernel::unstable::db::SqlQueries;
}

pub(super) fn news(id: &str, code: &str, status: &str, at: &str, collected: Option<i64>) -> Value {
    json!([{"id": id, "code": code, "status": status, "at": at, "collected": collected}])
}

pub(super) fn delivered() -> Value {
    news("1", "X1", "delivered", "2026-12-20T08:00:00Z", Some(125_000))
}

pub(super) fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

/// (trạng thái, kiện, mã lỗi) của mọi tin ở khách.
pub(super) async fn rows(tenant: &TenantContext) -> Vec<(String, Option<Uuid>, Option<String>)> {
    let read = tenant.db().read_latest();
    let rows = read.find::<Update>().order_asc(Update::ID).all().await.unwrap();
    rows.into_iter().map(|row| (row.state, row.parcel_id, row.problem)).collect()
}

/// Ý định `step` đã ghi vào kiện, chưa xong (đang gọi `orders`, hay máy chủ vừa dừng).
pub(super) async fn doing(
    app: &TestApp,
    tenant: &TenantContext,
    parcel: &Value,
    step: &Step,
    kind: &str,
) {
    app.clock()
        .run(async {
            let write = tenant.db().begin_write().await.unwrap();
            let update = write.update::<Parcel>().filter(Parcel::ID.eq(uuid(&id(parcel))));
            let who = (kind == "user").then(|| Uuid::from_u128(BOSS));
            let update = update
                .set(Parcel::DOING, Some(serde_json::to_string(step).unwrap()))
                .set(Parcel::DOING_BY, who)
                .set(Parcel::DOING_BY_KIND, Some(kind.to_owned()))
                .set(Parcel::DOING_AT, Some(Timestamp::now()));
            assert_eq!(update.exec().await.unwrap(), 1);
            // Tin của hãng gắn vào kiện trong chính transaction ghi ý định của nó.
            if kind == "carrier" {
                let update = write.update::<Update>();
                let update = update.set(Update::PARCEL_ID, Some(uuid(&id(parcel))));
                let update = update.filter(Update::STATE.eq("waiting".to_owned()));
                assert_eq!(update.exec().await.unwrap(), 1);
            }
            write.commit().await.unwrap();
        })
        .await;
}

/// Nhân viên vừa bấm "đã lấy".
pub(super) async fn busy(app: &TestApp, tenant: &TenantContext, parcel: &Value) {
    let step = Step::new(Status::PickedUp, at("2026-12-20T07:00:00Z"));
    doing(app, tenant, parcel, &step, "user").await;
}

pub(super) async fn see(app: &TestApp, who: &str, parcel: &Value) -> Value {
    ok(app, who, "GET", &format!("/shipping/parcels/{}", id(parcel)), None).await
}

pub(super) async fn paid(app: &TestApp, who: &str, order: &Value) -> i64 {
    let seen = ok(app, who, "GET", &format!("/orders/{}", id(order)), None).await;
    minor(&seen["amounts"], "paid_minor")
}

pub(super) struct Shop {
    pub org: Uuid,
    pub fake: String,
    pub pan: String,
}

async fn goods_as(
    app: &TestApp,
    who: &str,
    sku: &str,
    price: i64,
    grams: Option<i64>,
    org: Option<Uuid>,
) -> String {
    let body = json!({
        "kind": "physical",
        "org_id": org,
        "tax_category": "vat.standard_reducible",
        "translations": [{"locale": "vi", "name": format!("Hàng {sku}"), "unit": "cái"}],
        "variants": [{"sku": sku, "price": {"amount_minor": price}, "weight_grams": grams}],
    });
    let made = ok(app, who, "POST", "/catalog/products", Some(body)).await;
    ok(app, who, "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
    id(&made["variants"][0])
}

async fn receive_as(app: &TestApp, who: &str, house: &str, variant: &str, count: i64) {
    let body = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase",
        "lines": [{"variant_id": variant, "quantity": count}]});
    ok(app, who, "POST", "/inventory/movements", Some(body)).await;
}

pub(super) async fn shop_as(app: &TestApp, who: &str, org: Uuid, name: &str) -> Shop {
    let house = json!({"code": name, "name": name, "org_id": org});
    let house = id(&ok(app, who, "POST", "/inventory/warehouses", Some(house)).await);
    let pan = goods_as(app, who, &format!("SP{name}"), 100_000, Some(500), Some(org)).await;
    receive_as(app, who, &house, &pan, 50).await;
    let sender = json!({"sender": {"name": name, "phone": "0900000001", "province_code": "01", "commune_code": "00004", "line": "1"}});
    ok(app, who, "PUT", &format!("/shipping/senders/{org}"), Some(sender)).await;
    let body = service_body(org, "Qua hãng", "carrier");
    let fake = id(&ok(app, who, "POST", "/shipping/services", Some(body)).await);
    let uri = format!("/shipping/services/{fake}/tariffs");
    ok(app, who, "POST", &uri, Some(flat(25_000))).await;
    Shop { org, fake, pan }
}

pub(super) async fn shop(app: &TestApp, org: Uuid, name: &str) -> Shop {
    shop_as(app, "boss", org, name).await
}

pub(super) async fn packed(
    app: &TestApp,
    who: &str,
    shop: &Shop,
    code: Option<&str>,
) -> (Value, Value) {
    let key = Uuid::now_v7().to_string();
    let order = order_at(app, who, &key, shop.org, &shop.fake, &[(&shop.pan, 1)]).await;
    let mut body = json!({"order_id": order["id"]});
    if let Some(code) = code {
        body["tracking_code"] = json!(code);
    }
    let parcel = ok(app, who, "POST", "/shipping/parcels", Some(body)).await;
    (order, parcel)
}

pub(super) async fn acme(test: &TestDatabase) -> (TestApp, TenantContext, Tree) {
    let app = builder(test)
        .tenant("acme")
        .principal_in("acme", "boss", boss())
        .publish_users()
        .build()
        .await
        .unwrap();
    app.clock().set(at("2026-12-20T03:00:00Z"));
    born_earlier(&app).await;
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::plant(&acme).await;
    (app, acme, tree)
}

pub(super) async fn turn(app: &TestApp, tenant: &TenantContext, status: &str) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let sql = write
        .sql("UPDATE kernel_tenants SET status = :status WHERE id = :id")
        .bind("status", status.to_owned())
        .bind("id", tenant.id().as_uuid());
    assert_eq!(sql.execute().await.unwrap(), 1);
    write.commit().await.unwrap();
    app.registry().invalidate(tenant.id());
}

pub(super) fn cash_only() -> Value {
    json!([{"id": "1", "code": "X1", "status": null, "at": "2026-12-20T08:00:00Z", "collected": 125_000}])
}

pub(super) async fn fix(app: &TestApp, who: &str, parcel: &Value, code: &str) {
    let uri = format!("/shipping/parcels/{}", id(parcel));
    ok(app, who, "PATCH", &uri, Some(json!({"tracking_code": code}))).await;
}

pub(super) fn next_code(app: &TestApp, code: &str) {
    app.api::<FakeCarrier>().unwrap().0.lock().unwrap().next_code = Some(code.to_owned());
}

/// Kiện gõ tay `code` dù một kiện khác đã mang nó. Lệnh thì từ chối (409); database cũ có thể đã có hai kiện như vậy, nên ở đây đặt thẳng vào bảng.
pub(super) async fn twin(
    app: &TestApp,
    tenant: &TenantContext,
    shop: &Shop,
    code: &str,
) -> (Value, Value) {
    let (order, parcel) = packed(app, "boss", shop, Some(&format!("{code}-TAM"))).await;
    let write = tenant.db().begin_write().await.unwrap();
    let update = write.update::<Parcel>().filter(Parcel::ID.eq(uuid(&id(&parcel))));
    let update = update.set(Parcel::TRACKING_CODE, Some(code.to_owned()));
    let update = update.set(Parcel::TRACKING_KEY, Some(code.to_owned()));
    assert_eq!(update.exec().await.unwrap(), 1);
    write.commit().await.unwrap();
    (order, parcel)
}
