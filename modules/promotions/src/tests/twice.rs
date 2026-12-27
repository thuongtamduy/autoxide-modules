//! Câu trả lời cho mã sai không nói ra mã nào có thật: số dòng, thứ tự, mã lỗi, số câu hỏi database.
use super::*;

async fn told(store: &Store, who: &str, cart: Option<&str>, codes: &[&str]) -> Vec<String> {
    let quote = store.quote(who, cart, typed(codes)).await;
    let refused = quote["refused_codes"].as_array().unwrap().iter();
    refused.map(|one| text(&one["reason"])).collect()
}

/// Two spellings of the same code, in one quote with a way to deliver.
#[tokio::test]
async fn two_spellings() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let nothing = json!({});
        store.runs_with_code("HETLUOT", json!({"max_uses": 1}), nothing.clone()).await;
        store.guest_buys(&[(&pan, 1)], typed(&["HETLUOT"])).await;
        store.runs_with_code("DANGNHAP", json!({"max_uses_per_buyer": 1}), nothing.clone()).await;
        store.runs_with_code("DONLON", json!({"min_amount_minor": 9_000_000}), nothing.clone()).await;
        let ship = json!({"min_amount_minor": 9_000_000, "benefit": {"kind": "shipping_percent", "percent": "100"}});
        store.runs_with_code("PHILON", ship, nothing.clone()).await;
        let mut all = Vec::new();
        for (one, two) in [
            ("KHONGCO", "khong-co"),
            ("HETLUOT", "het-luot"),
            ("DANGNHAP", "dang-nhap"),
            ("DONLON", "don-lon"),
            ("PHILON", "phi-lon"),
        ] {
            let cart = store.guest_cart(&[(&pan, 1)]).await;
            all.push((one, told(&store, "", Some(&cart), &[one, two]).await));
        }
        let missing = all[0].1.clone();
        assert!(all.iter().all(|(_, one)| *one == missing), "{all:?}");
    })
    .await
    .unwrap();
}

/// How many codes one address can sort into "exists" and "does not" in an hour that way.
#[tokio::test]
async fn two_spellings_count() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.fills("lan", &[(&pan, 1)]).await;
        let mut answered = 0;
        for part in 0..6 {
            let codes: Vec<String> = (0..5)
                .flat_map(|n| [format!("SAI{part}X{n}"), format!("sai-{part}-x-{n}")])
                .collect();
            let codes: Vec<&str> = codes.iter().map(String::as_str).collect();
            let seen = told(&store, "lan", None, &codes).await;
            answered += seen.iter().filter(|one| *one == "not_usable").count();
        }
        assert!(answered <= 40, "{answered}");
    })
    .await
    .unwrap();
}

/// The whole answer and the number of SQL statements, for a code that does not exist and for real ones that this buyer cannot use, typed alone, beside a code that works on
/// the goods, and beside one that works on the delivery fee.
#[tokio::test]
async fn whole_answer() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let nothing = json!({});
        let root = root(&store).as_uuid();
        settle_in(&store, root, json!({"max_codes": 2})).await;
        store.runs_with_code("TOTHANG", nothing.clone(), nothing.clone()).await;
        let ship = json!({"benefit": {"kind": "shipping_percent", "percent": "50"}});
        store.runs_with_code("TOTPHI", ship.clone(), nothing.clone()).await;
        store.runs_with_code("HETLUOT", json!({"max_uses": 1}), nothing.clone()).await;
        store.guest_buys(&[(&pan, 1)], typed(&["HETLUOT"])).await;
        store
            .runs_with_code("DONLON", json!({"min_amount_minor": 9_000_000}), nothing.clone())
            .await;
        let mut large = ship.clone();
        merge(&mut large, json!({"min_amount_minor": 9_000_000}));
        store.runs_with_code("PHILON", large, nothing.clone()).await;
        let mut done = ship;
        merge(&mut done, json!({"max_uses": 1}));
        store.runs_with_code("PHIHET", done, nothing.clone()).await;
        store.guest_buys(&[(&pan, 1)], typed(&["PHIHET"])).await;
        ok(&store, "lan", "PATCH", "/customers/me", Some(json!({"name": "Lan"}))).await;
        store.fills("lan", &[(&pan, 1)]).await;
        told(&store, "lan", None, &["WARM"]).await;
        for beside in [&[][..], &["TOTHANG"], &["TOTPHI"], &["TOTHANG", "TOTPHI"]] {
            let mut all = Vec::new();
            for code in ["KHONGCO", "HETLUOT", "DONLON", "PHILON", "PHIHET"] {
                let mut codes = beside.to_vec();
                codes.push(code);
                // Twice, so that the counters of the code are there already.
                store.quote("lan", None, typed(&codes)).await;
                let (quote, statements) =
                    store.statements(store.quote("lan", None, typed(&codes))).await;
                all.push((code, quote.to_string().replace(code, "X"), statements.len()));
            }
            let (_, first, count) = all[0].clone();
            for (code, answer, statements) in &all {
                assert_eq!((answer, *statements), (&first, count), "{beside:?} {code}");
            }
        }
    })
    .await
    .unwrap();
}

/// A right code pasted with characters nobody sees: the quote takes it, so must the order.
#[tokio::test]
async fn hidden_characters_order() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("TETMOI", json!({}), json!({})).await;
        for raw in ["TET\u{200b}MOI", "TET\tMOI", "TET\u{7}MOI"] {
            let cart = store.guest_cart(&[(&pan, 1)]).await;
            let quote = store.quote("", Some(&cart), typed(&[raw])).await;
            assert_eq!(minor(&quote, "discount_minor"), 10_000, "{raw:?} {quote}");
            let mut order =
                store.order(&format!("k{}", Uuid::now_v7()), minor(&quote, "total_minor"));
            merge(&mut order, json!({"cart_key": cart, "discount_codes": [raw]}));
            let (status, answer) = call(&store, "", "POST", "/orders/checkout", Some(order)).await;
            assert!(status.is_success(), "{raw:?}: {status} {answer}");
        }
    })
    .await
    .unwrap();
}

/// Two codes: the order in which the answer lists them must not tell which of them exists.
#[tokio::test]
async fn order_of_refusals() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        store.runs_with_code("HETLUOT", json!({"max_uses": 1}), json!({})).await;
        store.guest_buys(&[(&pan, 1)], typed(&["HETLUOT"])).await;
        store.runs_with_code("DANGNHAP", json!({"max_uses_per_buyer": 1}), json!({})).await;
        let mut all = Vec::new();
        for code in ["KHONGCO", "HETLUOT", "DANGNHAP"] {
            let cart = store.guest_cart(&[(&pan, 1)]).await;
            let change = json!({"discount_codes": [code, "SAIHAN"], "shipping_method": null});
            let quote = store.quote("", Some(&cart), change).await;
            let refused = quote["refused_codes"].as_array().unwrap().iter();
            all.push(refused.map(|one| text(&one["code"]).replace(code, "X")).collect::<Vec<_>>());
        }
        assert!(all.iter().all(|one| *one == all[0]), "{all:?}");
    })
    .await
    .unwrap();
}

/// Ordering with a right code that loses, and a second one: the error must be the same whether the second exists or not.
#[tokio::test]
async fn error_at_checkout() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        // Applies by itself and stands alone, so that the code of the weaker one loses.
        let best = json!({"benefit": {"kind": "percent", "percent": "30"}, "exclusive": true});
        store.runs(best).await;
        store.runs_with_code("THUA", json!({}), json!({})).await;
        store.runs_with_code("DANGNHAP", json!({"max_uses_per_buyer": 1}), json!({})).await;
        let mut all = Vec::new();
        for code in ["KHONGCO", "DANGNHAP"] {
            let cart = store.guest_cart(&[(&pan, 1)]).await;
            let mut order = store.order(&format!("k-{code}"), 100_000);
            merge(&mut order, json!({"cart_key": cart, "discount_codes": ["THUA", code]}));
            let (_, answer) = call(&store, "", "POST", "/orders/checkout", Some(order)).await;
            all.push(text(&answer["code"]));
        }
        assert_eq!(all[0], all[1]);
    })
    .await
    .unwrap();
}
