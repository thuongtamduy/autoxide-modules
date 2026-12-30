//! Xoá dữ liệu ngay sau khi gộp hồ sơ.
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::privacy::Subject;

use super::*;

async fn named(app: &TestApp) -> Vec<String> {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let mut all = Vec::new();
    for row in read.find::<UsedOrder>().all().await.unwrap() {
        all.push(format!("order {:?} {:?}", row.customer_id, row.user_id));
    }
    for row in read.find::<Use>().all().await.unwrap() {
        all.push(format!("use {:?} {:?}", row.customer_id, row.user_id));
    }
    all.retain(|one| one.contains("Some"));
    all
}

/// `late`: event gộp hồ sơ tới lần nữa (hay lúc đó mới tới) sau khi đã xoá.
async fn erased_after_merge(test: &TestDatabase, late: bool) -> Vec<String> {
    let store = store(test).await;
    let pan = store.goods("CHAO", 100_000).await;
    let root = root(&store).as_uuid();
    store.runs(json!({})).await;
    let customer = async |name: &str| {
        let body = json!({"org_id": root, "name": name, "email": format!("{name}@example.com")});
        id(&ok(&store, "boss", "POST", "/customers", Some(body)).await)
    };
    let (one, two) = (customer("mot").await, customer("hai").await);
    let body = json!({"key": "k", "org_id": root, "customer_id": one, "phone": "0912345678", "shipping_method": store.pickup,
        "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": pan, "quantity": 1}], "payment_method": "cod"});
    let order = ok(&store, "boss", "POST", "/orders", Some(body)).await;
    drain(&store).await;
    store.step(&order, "cancel").await;
    assert!(!named(&store).await.is_empty());
    let merge = json!({"source_id": one, "source_version": "*"});
    ok(&store, "boss", "POST", &format!("/customers/{two}/merge"), Some(merge)).await;
    let tenant = store.default_tenant();
    let subjects = store.modules().personal_data();
    subjects.subjects().erase(&tenant, &Subject::Contact(uuid(&two))).await.unwrap();
    drain(&store).await;
    if late {
        let payload = json!({"org_id": root, "customer_id": two, "merged_id": one});
        let handler = crate::people::Customers(service(&store));
        handler
            .handle(&Delivered::new(tenant, "customers", crate::people::CUSTOMER_MERGED, payload))
            .await
            .unwrap();
    }
    named(&store).await
}

#[tokio::test]
async fn erased_right_after_merge() {
    TestDatabase::run(async |test| {
        assert_eq!(erased_after_merge(test, false).await, Vec::<String>::new())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn erased_after_merge_told_again() {
    TestDatabase::run(async |test| {
        assert_eq!(erased_after_merge(test, true).await, Vec::<String>::new())
    })
    .await
    .unwrap();
}
