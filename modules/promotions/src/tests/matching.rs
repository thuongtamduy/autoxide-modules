//! Khớp người mua: không đụng đơn đang đặt, và đi hết mọi trang.
use super::*;
use crate::people::MatchBuyers;

type Named = Vec<(String, Option<Uuid>, Option<Uuid>, String)>;

async fn ledger(app: &TestApp) -> Named {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let mut all: Named = Vec::new();
    for one in read.find::<UsedOrder>().order_asc(UsedOrder::ID).all().await.unwrap() {
        all.push(("order".into(), one.customer_id, one.user_id, one.status));
    }
    for one in read.find::<Use>().order_asc(Use::ID).all().await.unwrap() {
        all.push(("use".into(), one.customer_id, one.user_id, one.status));
    }
    all
}

async fn matched(app: &TestApp) {
    service(app).match_buyers(&app.default_tenant(), MatchBuyers::default()).await.unwrap();
    drain(app).await;
}

/// An order being placed while the match runs, a placed one without a profile, one with both, one closed: nothing changes and nobody gets a second use.
#[tokio::test]
async fn match_keeps_the_living() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let program = store.runs(json!({"max_uses_per_buyer": 1})).await;
        // An account without a profile, and one with.
        store.buys("lan", &[(&pan, 1)], json!({})).await;
        ok(&store, "minh", "PATCH", "/customers/me", Some(json!({"name": "Minh"}))).await;
        let order = store.buys("minh", &[(&pan, 1)], json!({})).await;
        for step in ["confirm", "ship", "deliver"] {
            store.step(&order, step).await;
        }
        // Being placed: `orders` does not name it yet.
        let applied = [::orders::api::AppliedDiscount::new(Some(program.clone()), 10_000, None)];
        let vnd = autoxide_kernel::currency::Currency::VND;
        let mut uses = ::orders::api::DiscountUse::new(root(&store), vnd, 90_000, &applied);
        uses.user_id = Some(Uuid::from_u128(0x77));
        service(&store).take_uses(&store.default_tenant(), Uuid::now_v7(), uses).await.unwrap();
        let before = ledger(&store).await;
        matched(&store).await;
        assert_eq!(before, ledger(&store).await);
        // The profile made later joins the account; still one use.
        ok(&store, "lan", "PATCH", "/customers/me", Some(json!({"name": "Lan"}))).await;
        matched(&store).await;
        assert_eq!(before, ledger(&store).await);
        for who in ["lan", "minh"] {
            store.fills(who, &[(&pan, 1)]).await;
            let quote = store.quote(who, None, json!({})).await;
            assert_eq!(minor(&quote, "discount_minor"), 0, "{who}");
        }
    })
    .await
    .unwrap();
}

/// More rows than one job walks (two pages of 200 in tests): every row is met, the job ends.
#[tokio::test]
async fn match_pages() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let program = store.runs(json!({})).await;
        let vnd = autoxide_kernel::currency::Currency::VND;
        let service = service(&store);
        for n in 0..450_u128 {
            let applied = [::orders::api::AppliedDiscount::new(Some(program.clone()), 10, None)];
            let mut uses = ::orders::api::DiscountUse::new(root(&store), vnd, 90, &applied);
            // One in three names an account alone.
            uses.user_id = Some(Uuid::from_u128(0x1000 + n));
            if n % 3 != 0 {
                uses.customer_id = Some(Uuid::from_u128(0x9000 + n));
            }
            let order = Uuid::now_v7();
            service.take_uses(&store.default_tenant(), order, uses).await.unwrap();
            if n % 2 == 0 {
                service.release_uses(&store.default_tenant(), order).await.unwrap();
            }
        }
        matched(&store).await;
        let all = ledger(&store).await;
        let wrong = all.iter().filter(|(_, customer, user, status)| {
            let named = customer.is_some() || user.is_some();
            named == (status == use_status::RELEASED)
        });
        assert_eq!((all.len(), wrong.count()), (900, 0));
    })
    .await
    .unwrap();
}
