//! Nhiều lệnh cùng lúc trên cùng vài dòng, và máy chủ dừng ở bất cứ bước nào. Lần nào xong sổ cũng phải khớp.
use autoxide_kernel::currency::Currency;
use autoxide_kernel::privacy::Subject;
use orders::api::{AppliedDiscount, DiscountUse, Discounts};

use super::*;
use crate::offers::plug::Plug;
use crate::uses::reference;

async fn try_call(
    store: &Store,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = store
        .request(method, &format!("/api/v1{uri}"))
        .header("if-match", "*")
        .without_idempotency_key();
    if who.is_empty() {
    } else {
        request = request.token(who);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    (
        answer.status_code().as_u16(),
        if answer.body().is_empty() { Value::Null } else { answer.json() },
    )
}

/// Xoá bản nháp trong lúc job đang sinh mã cho nó: không mã nào được ở lại.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn xoa_ban_nhap_dang_sinh_ma() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let mut left = Vec::new();
        for round in 0..12u64 {
            let body = json!({"org_id": root(&store).as_uuid(), "program": plan(json!({"trigger": "code"}))});
            let draft = id(&ok(&store, "boss", "POST", "/promotions/programs", Some(body)).await);
            ok(&store, "boss", "POST", "/promotions/code-batches", Some(json!({"program_id": draft, "key": "k", "quantity": 8000}))).await;
            let (own, clock) = (store.clone(), store.clock().clone());
            let jobs = tokio::spawn(async move { clock.run(own.run_jobs()).await });
            tokio::time::sleep(std::time::Duration::from_millis(60 + round * 13)).await;
            let answer = call(&store, "boss", "DELETE", &format!("/promotions/programs/{draft}"), None).await;
            jobs.await.unwrap().unwrap();
            drain(&store).await;
            assert!(answer.0.is_success(), "{answer:?}");
            let read = store.default_tenant();
            let read = read.db().read_latest();
            let find = read.find::<Code>().filter(Code::PROGRAM_ID.eq(uuid(&draft)));
            left.push(find.count().await.unwrap());
        }
        assert!(left.iter().all(|one| *one == 0), "{left:?}");
    }).await.unwrap();
}

/// Máy chủ dừng ở bất cứ bước nào của lần đặt: huỷ future ở một lúc bất kỳ, có khi gửi lại, rồi mọi job chạy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dung_giua_chung_o_bat_cu_dau() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000).await;
        let auto = store.runs(json!({"max_uses": 25})).await;
        let (coded, _) = store.runs_with_code("CRASH", json!({"title": "Bớt", "benefit": {"kind": "amount", "percent": null, "amount_minor": 5_000}}), json!({"max_uses": 20})).await;
        let mut statuses: BTreeMap<String, usize> = BTreeMap::new();
        for round in 0..60u64 {
            let cart = store.guest_cart(&[(&pan, 1)]).await;
            let quote = store.quote("", Some(&cart), typed(&["CRASH"])).await;
            let codes = if quote["refused_codes"].as_array().unwrap().is_empty() { json!(["CRASH"]) } else { json!([]) };
            let quote = store.quote("", Some(&cart), json!({"discount_codes": codes})).await;
            let mut order = store.order(&format!("c{round}"), minor(&quote, "total_minor"));
            merge(&mut order, json!({"discount_codes": codes, "cart_key": cart}));
            let (own, clock, body) = (store.clone(), store.clock().clone(), order.clone());
            let task = tokio::spawn(async move { clock.run(try_call(&own, "", "POST", "/orders/checkout", Some(body))).await });
            tokio::time::sleep(std::time::Duration::from_micros(2000 + round * 1700 % 60_000)).await;
            task.abort();
            let first = match task.await { Ok(answer) => format!("done {}", answer.0), Err(_) => "cut".to_owned() };
            *statuses.entry(first).or_default() += 1;
            match round % 4 {
                0 => {}
                1 => {
                    let again = try_call(&store, "", "POST", "/orders/checkout", Some(order)).await;
                    *statuses.entry(format!("again {} {}", again.0, again.1["code"].as_str().unwrap_or(""))).or_default() += 1;
                    assert!(again.0 < 500, "{again:?}");
                }
                2 => {
                    // Gửi lại sau hai tiếng, trước khi job nào chạy.
                    store.clock().advance(Duration::from_hours(2));
                    let again = try_call(&store, "", "POST", "/orders/checkout", Some(order)).await;
                    *statuses.entry(format!("late {} {}", again.0, again.1["code"].as_str().unwrap_or(""))).or_default() += 1;
                    assert!(again.0 < 500, "{again:?}");
                }
                _ => {
                    // Lượt đối soát của promotions chạy TRƯỚC của orders, rồi mới gửi lại.
                    store.clock().advance(Duration::from_hours(2));
                    store.clock().run(service(&store).check_orders(&store.default_tenant(), false)).await.unwrap();
                    let again = try_call(&store, "", "POST", "/orders/checkout", Some(order)).await;
                    *statuses.entry(format!("reconciled {} {}", again.0, again.1["code"].as_str().unwrap_or(""))).or_default() += 1;
                    assert!(again.0 < 500, "{again:?}");
                }
            }
        }
        pass(&store, Duration::from_hours(3)).await;
        audit(&store).await;
        assert!(counted(&store, &auto).await.0 <= 25 && counted(&store, &coded).await.0 <= 20);
        assert!(statuses.contains_key("cut"), "không lần nào bị cắt giữa chừng: {statuses:?}");
    }).await.unwrap();
}

/// Mọi thứ cùng lúc trên cùng vài dòng.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn moi_thu_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000).await;
        let root = root(&store).as_uuid();
        settle_in(&store, root, json!({"max_codes": 3})).await;
        let small = |title: &str, off: i64, more: Value| { let mut own = json!({"title": title, "benefit": {"kind": "amount", "percent": null, "amount_minor": off}}); merge(&mut own, more); own };
        let (first, code1) = store.runs_with_code("AAA", small("A", 1_000, json!({"max_uses": 12})), json!({"max_uses": 9})).await;
        let (second, code2) = store.runs_with_code("BBB", small("B", 2_000, json!({"budget_minor": 21_000})), json!({})).await;
        store.runs(small("C", 500, json!({"max_uses": 30}))).await;
        let mut customers = Vec::new();
        for n in 0..3 {
            let body = json!({"org_id": root, "name": "Ada Example", "email": format!("ada{n}@example.com")});
            customers.push(id(&ok(&store, "boss", "POST", "/customers", Some(body)).await));
        }
        store.runs_with_code("MINE", small("M", 700, json!({"max_uses_per_buyer": 6})), json!({})).await;
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        let mut placed: Vec<String> = Vec::new();
        for round in 0..8usize {
            let mut tasks = Vec::new();
            let mut spawn = |who: &'static str, method: &'static str, uri: String, body: Option<Value>| {
                let (own, clock) = (store.clone(), store.clock().clone());
                let wait = if uri == "/orders" { 0 } else { tasks.len() as u64 * 7 % 160 };
                tasks.push(tokio::spawn(async move { tokio::time::sleep(std::time::Duration::from_millis(wait)).await; let label = format!("{method} {}", uri.split('/').filter(|one| one.len() < 30).collect::<Vec<_>>().join("/")); (label, clock.run(call(&own, who, method, &uri, body)).await) }));
            };
            for n in 0..14usize {
                let codes = match n % 4 { 3 => json!(["MINE"]), 0 => json!(["AAA", "BBB", "MINE"]), 1 => json!(["MINE", "BBB", "AAA"]), _ => json!(["BBB", "MINE"]) };
                let total = 100_000 - 500 - 700 - match n % 4 { 3 => 0, 2 => 2_000, _ => 3_000 };
                let body = json!({"key": format!("k{round}-{n}"), "org_id": root, "customer_id": customers[n % 3], "phone": "0912345678",
                    "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "shipping_method": store.pickup,
                    "lines": [{"variant_id": pan, "quantity": 1}], "payment_method": "cod", "expected_total_minor": total, "discount_codes": codes});
                spawn("boss", "POST", "/orders".to_owned(), Some(body));
            }
            for order in placed.drain(..).take(8) { spawn("boss", "POST", format!("/orders/{order}/cancel"), Some(json!({"reason": "buyer_asked"}))); }
            for program in [&first, &second] {
                if round % 2 == 1 { spawn("boss", "POST", format!("/promotions/programs/{program}/pause"), Some(json!({"reason": "mistake"}))); }
                spawn("boss", "POST", format!("/promotions/programs/{program}/activate"), None);
                spawn("boss", "POST", "/promotions/code-batches".to_owned(), Some(json!({"program_id": program, "key": format!("b{round}"), "quantity": 600})));
                spawn("boss", "PUT", format!("/promotions/units/{root}/programs/{program}"), Some(json!({"enabled": round % 3 != 2, "reason": "other"})));
                spawn("boss", "PUT", format!("/promotions/units/{root}/programs/{program}"), Some(json!({"enabled": true})));
            }
            for code in [&code1, &code2] { spawn("boss", "PUT", format!("/promotions/codes/{code}"), Some(json!({"terms": {"max_uses": 9}}))); }
            drop(spawn);
            let own = store.clone();
            let (gone, tenant) = (uuid(&customers[round % 3]), store.default_tenant());
            let erase = tokio::spawn({ let clock = store.clock().clone(); async move { clock.run(async {
                if round == 3 { own.modules().personal_data().subjects().erase(&tenant, &Subject::Contact(gone)).await.unwrap(); }
                for _ in 0..3 { let service = service(&own); service.check_orders(&tenant, true).await.unwrap(); service.align_uses(&tenant).await.unwrap(); own.run_jobs().await.unwrap(); own.deliver_events().await.unwrap(); }
            }).await } });
            for task in tasks {
                let (label, (status, answer)) = task.await.unwrap();
                *seen.entry(format!("{label} {} {}", status.as_u16(), answer["code"].as_str().unwrap_or(""))).or_default() += 1;
                assert!(status.as_u16() < 500, "{label} {status} {answer}");
                if label == "POST /orders" && status.is_success() { placed.push(id(&answer["data"])); }
            }
            erase.await.unwrap();
            drain(&store).await;
            for program in [&first, &second] {
                call(&store, "boss", "POST", &format!("/promotions/programs/{program}/activate"), None).await;
                call(&store, "boss", "PUT", &format!("/promotions/units/{root}/programs/{program}"), Some(json!({"enabled": true}))).await;
            }
            audit(&store).await;
        }
        assert!(seen.keys().any(|one| one.starts_with("POST /orders 200")), "{seen:?}");
    }).await.unwrap();
}

/// Trên một đơn: lấy, trả, khớp, event, tất cả cùng lúc, nhiều lần.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn mot_don_nhieu_lenh() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let one = store.runs(json!({"max_uses": 40})).await;
        let two = store.runs(json!({"budget_minor": 400_000})).await;
        for _ in 0..12 {
            let order = Uuid::now_v7();
            let tasks: Vec<_> = (0..8)
                .map(|n| {
                    let (store, clock, one, two) =
                        (store.clone(), store.clock().clone(), one.clone(), two.clone());
                    tokio::spawn(async move {
                        clock
                            .run(async {
                                let (plug, tenant) =
                                    (Plug(service(&store)), store.default_tenant());
                                if n % 2 == 0 {
                                    let names =
                                        if n % 4 == 0 { [&one, &two] } else { [&two, &one] };
                                    let applied: Vec<_> = names
                                        .iter()
                                        .map(|id| {
                                            AppliedDiscount::new(
                                                Some(reference(uuid(id), None)),
                                                10_000,
                                                Some(100_000),
                                            )
                                        })
                                        .collect();
                                    let uses = DiscountUse::new(
                                        root(&store),
                                        Currency::VND,
                                        90_000,
                                        &applied,
                                    );
                                    plug.take(&tenant, order, uses)
                                        .await
                                        .map_err(|error| error.code().to_owned())
                                } else {
                                    plug.release(&tenant, order)
                                        .await
                                        .map_err(|error| error.code().to_owned())
                                }
                            })
                            .await
                    })
                })
                .collect();
            for task in tasks {
                let done = task.await.unwrap();
                assert!(
                    done.as_ref().err().is_none_or(|code| code == "promotions.offer_changed"),
                    "{done:?}"
                );
            }
            assert_eq!(
                (counted(&store, &one).await, counted(&store, &two).await),
                ((0, 0), (0, 0))
            );
        }
        audit_tenant(&store.default_tenant()).await;
    })
    .await
    .unwrap();
}

/// Bật đúng lúc nội dung bị đổi thành thứ không được bật; và chỗ cuối cùng trong 200.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tranh_nhau_bat() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let root = root(&store).as_uuid();
        let mut wrong = 0;
        for _ in 0..15 {
            let draft = id(&ok(
                &store,
                "boss",
                "POST",
                "/promotions/programs",
                Some(json!({"org_id": root, "program": plan(json!({}))})),
            )
            .await);
            let run = |method: &'static str, uri: String, body: Option<Value>| {
                let (own, clock) = (store.clone(), store.clock().clone());
                tokio::spawn(async move { clock.run(call(&own, "boss", method, &uri, body)).await })
            };
            let uri = format!("/promotions/programs/{draft}");
            let tasks = [
                run("POST", format!("{uri}/activate"), None),
                run(
                    "PUT",
                    uri.clone(),
                    Some(json!({"program": plan(json!({"benefit": {"percent": "90"}}))})),
                ),
                run("POST", format!("{uri}/activate"), None),
            ];
            for task in tasks {
                let (status, body) = task.await.unwrap();
                assert!([200, 409, 412].contains(&status.as_u16()), "{status} {body}");
            }
            let now = get(&store, &uri).await;
            wrong += usize::from(now["status"] == "active" && now["benefit"]["percent"] == "90");
            ok(&store, "boss", "POST", &format!("{uri}/end"), Some(json!({"reason": "mistake"})))
                .await;
        }
        assert_eq!(wrong, 0);
        let mut drafts = Vec::new();
        for n in 0..204 {
            let made = id(&ok(
                &store,
                "boss",
                "POST",
                "/promotions/programs",
                Some(json!({"org_id": root, "program": plan(json!({}))})),
            )
            .await);
            if n < 198 {
                ok(&store, "boss", "POST", &format!("/promotions/programs/{made}/activate"), None)
                    .await;
            } else {
                drafts.push(made);
            }
        }
        let tasks: Vec<_> = drafts
            .iter()
            .map(|id| {
                let (own, clock, uri) = (
                    store.clone(),
                    store.clock().clone(),
                    format!("/promotions/programs/{id}/activate"),
                );
                tokio::spawn(async move { clock.run(call(&own, "boss", "POST", &uri, None)).await })
            })
            .collect();
        let mut on = 0;
        for task in tasks {
            let (status, body) = task.await.unwrap();
            assert!(status.as_u16() < 500);
            if status.is_success() {
                on += 1
            } else {
                assert_eq!(body["code"], "promotions.too_many_active")
            }
        }
        assert_eq!(on, 2);
        // Một món, 200 chương trình: báo giá vẫn chạy.
        let pan = store.goods("CHAO", 100_000).await;
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let quote = store.quote("", Some(&cart), json!({})).await;
        assert_eq!(minor(&quote, "discount_minor"), 50_000, "hạn mức của luật");
    })
    .await
    .unwrap();
}
