//! Khớp người mua: không đụng đơn đang đặt, đi hết mọi trang, và xoá đúng một người sau khi tách rồi gộp.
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

fn boss() -> autoxide_kernel::access::Principal {
    let all = everything().into_iter().map(str::to_owned);
    autoxide_kernel::access::Principal::new(Uuid::from_u128(BOSS), all)
}

/// The branch splits off with an order whose promotion stays; there the buyer has the data erased; back together, the use left behind must forget them too, and one of a buyer who asked nothing must not.
#[tokio::test]
async fn erased_while_apart() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "boss", boss())
            .publish_users()
            .build()
            .await
            .unwrap();
        app.clock().set(at(OPENING));
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned().plant(&acme).await;
        settle_in(&app, tree.root.as_uuid(), json!({})).await;
        let (_, good) = goods_at(&app, "DVA", 100_000, Some(tree.a), json!({"kind": "service"})).await;
        let program = runs_at(&app, tree.root.as_uuid(), json!({"max_uses_per_buyer": 1})).await;
        let mut buyers = Vec::new();
        for name in ["mot", "hai"] {
            let body = json!({"org_id": tree.a.as_uuid(), "name": name, "email": format!("{name}@example.com")});
            buyers.push(id(&ok(&app, "boss", "POST", "/customers", Some(body)).await));
        }
        let sells = async |who: &str, key: &str, buyer: &str| {
            let body = json!({"key": key, "org_id": tree.a.as_uuid(), "customer_id": buyer, "phone": "0912345678",
                "lines": [{"variant_id": good, "quantity": 1}], "payment_method": "cod"});
            let made = ok(&app, who, "POST", "/orders", Some(body)).await;
            let seen = ok(&app, who, "GET", &format!("/orders/{}", id(&made)), None).await;
            (id(&made), minor(&seen["amounts"], "discount_minor"))
        };
        let one = sells("boss", "1", &buyers[0]).await;
        let two = sells("boss", "2", &buyers[1]).await;
        assert_eq!((one.1, two.1), (10_000, 10_000));
        drain(&app).await;
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        drain(&app).await;
        // The old side matches its buyers while the orders are away: nothing is lost.
        catch_up(&app, &acme).await;
        let left = async |tenant: &TenantContext| {
            let rows = tenant.db().read_latest().find::<Use>().order_asc(Use::ID).all().await.unwrap();
            rows.into_iter().map(|row| row.customer_id).collect::<Vec<_>>()
        };
        assert_eq!(left(&acme).await, [Some(uuid(&buyers[0])), Some(uuid(&buyers[1]))]);
        // Delivered, so that `orders` may forget at once.
        for step in ["confirm", "deliver"] {
            let body = (step == "deliver").then(|| json!({}));
            let (status, answer) = call(&app, "north", "POST", &format!("/orders/{}/{step}", one.0), body).await;
            assert!(status.is_success() || step == "deliver", "{answer}");
        }
        let subject = autoxide_kernel::privacy::Subject::Contact(uuid(&buyers[0]));
        app.modules().personal_data().subjects().erase(&north, &subject).await.unwrap();
        ok(&app, "north", "POST", &format!("/orders/{}/cancel", one.0), Some(json!({"reason": "other"}))).await;
        drain(&app).await;
        pass(&app, Duration::from_days(1)).await;
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        drain(&app).await;
        pass(&app, Duration::from_days(1)).await;
        assert_eq!(left(&acme).await, [None, Some(uuid(&buyers[1]))]);
        assert_eq!(sells("boss", "3", &buyers[1]).await.1, 0);
        assert_eq!(counted(&app, &program).await.0, 1);
    })
    .await
    .unwrap();
}
