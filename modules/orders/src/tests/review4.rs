//! Phản ví dụ của lượt kiểm độc lập thứ ba, phần nhiều lệnh cùng lúc: bấm đúp, hai người ghi hai kết quả, job chen vào.

use std::sync::atomic::Ordering;

use super::plugs::plugged;
use super::review3::{online, paid_by_gateway, pay, refund_told, row};
use super::*;
use crate::api::RefundOutcome;

macro_rules! force {
    ($store:expr, $order:expr, $($column:ident = $value:expr),+ $(,)?) => {{
        let tenant = $store.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        let update = write.update::<Order>().filter(Order::ID.eq(uuid(&id($order))));
        let update = update$(.set(Order::$column, $value))+;
        assert_eq!(update.exec().await.unwrap(), 1);
        write.commit().await.unwrap();
    }};
}

pub(super) type Command = (&'static str, &'static str, String, Option<Value>);

pub(super) async fn at_once(store: &Arc<Store>, commands: Vec<Command>) -> Vec<(u16, Value)> {
    let tasks: Vec<_> = commands
        .into_iter()
        .map(|(who, method, uri, body)| {
            let (store, clock) = (store.clone(), store.clock().clone());
            tokio::spawn(async move { clock.run(call(&store, who, method, &uri, body)).await })
        })
        .collect();
    let mut answers = Vec::new();
    for task in tasks {
        let (status, answer) = task.await.unwrap();
        assert!(status.as_u16() < 500, "{status}: {answer}");
        answers.push((status.as_u16(), answer));
    }
    answers
}

/// Hai người ghi hai ngày khác nhau cùng lúc, xen với "không giao được": một người thắng, thuế khớp ngày đã lưu.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_nguoi_ghi_hai_ngay() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 90).await;
        store.clock().set(at("2026-12-30T03:00:00Z"));
        let mut orders = Vec::new();
        for n in 0..24 {
            let order =
                store.buys(if n % 2 == 0 { "lan" } else { "minh" }, &[(&pan, 1)], json!({})).await;
            store.steps(&order, &["confirm", "ship"]).await;
            orders.push(order);
        }
        store.clock().set(at("2027-01-02T02:00:00Z"));
        for (n, order) in orders.iter().enumerate() {
            let uri = format!("/orders/{}/deliver", id(order));
            let on = |day: &str| ("boss", "POST", uri.clone(), Some(json!({"delivered_at": day})));
            let mut commands = vec![
                on("2026-12-31T08:00:00Z"),
                on("2027-01-01T08:00:00Z"),
                on("2026-12-31T08:00:00Z"),
                ("boss", "POST", uri.clone(), Some(json!({}))),
            ];
            if n % 3 == 0 {
                commands.push((
                    "boss",
                    "POST",
                    format!("/orders/{}/undeliver", id(order)),
                    Some(json!({"restock": true})),
                ));
            }
            let answers = at_once(&store, commands).await;
            let row = row(&store, order).await;
            let won = answers.iter().filter(|(status, _)| *status == 200).count();
            assert!(won >= 1);
            if row.status == "delivered" {
                let day = crate::law::today(row.delivered_at.unwrap());
                assert_eq!(row.taxed_on, day);
                let tax = if day.to_string().starts_with("2026") { 10_222 } else { 12_545 };
                assert_eq!((row.tax_minor, row.total_minor), (tax, 138_000));
                let read = store.default_tenant();
                let read = read.db().read_latest();
                let find = read
                    .find::<crate::entity::History>()
                    .filter(crate::entity::History::ORDER_ID.eq(row.id));
                let steps = find
                    .filter(crate::entity::History::ACTION.eq("delivered".to_owned()))
                    .count()
                    .await
                    .unwrap();
                assert_eq!(steps, 1);
            } else {
                assert_eq!(
                    (row.status.as_str(), row.tax_final, row.delivered_at),
                    ("cancelled", false, None)
                );
            }
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Lần giữ đã mất (đơn từng `short`, hàng vừa về), hai người cùng bấm giao: kho trừ đúng một lần, không sót hàng giữ.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn giao_hai_lan_khi_lan_giu_da_mat() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 500).await;
        let inventory = store.api::<dyn Inventory>().unwrap();
        let mut wrong = Vec::new();
        for round in 0..20 {
            let (order, _) = {
                store.clock().advance(Duration::from_mins(10));
                store.guest_buys(&[(&pan, 1)], json!({})).await
            };
            store.step(&order, "confirm").await;
            let key = format!("{}:1", id(&order));
            inventory.release(&store.default_tenant(), Actor::system(), HoldKey::new("orders", &key)).await.unwrap();
            let before = store.stock_of(&pan).await;
            let uri = format!("/orders/{}/ship", id(&order));
            let commands = (0..4).map(|_| ("boss", "POST", uri.clone(), Some(json!({})))).collect();
            let answers = at_once(&store, commands).await;
            let after = store.stock_of(&pan).await;
            let row = row(&store, &order).await;
            let codes: Vec<_> = answers.iter().map(|(s, a)| (*s, a["code"].clone())).collect();
            if (after.0, after.1) != (before.0 - 1, 0) || row.status != "shipped" {
                wrong.push(format!("lần {round}: kho {before:?} -> {after:?}; đơn {} stock {} attempt {}; {codes:?}", row.status, row.stock, row.hold_attempt));
            }
            // Nhả phần thừa để lần sau đo đúng.
            for attempt in 1..=row.hold_attempt + 1 {
                let key = format!("{}:{attempt}", id(&order));
                let _ = inventory.release(&store.default_tenant(), Actor::system(), HoldKey::new("orders", &key)).await;
            }
        }
        assert!(wrong.is_empty(), "{} lần sai trên 20", wrong.len());
    }).await.unwrap();
}

/// Đồng hồ hai máy lệch: giao ngay sau khi rời cửa hàng, không nêu ngày.
#[tokio::test]
async fn dong_ho_lech_khong_neu_ngay() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        store.clock().set(at("2026-12-30T03:00:30.500Z"));
        let (order, _) =
            store.guest_buys(&[(&pan, 1)], json!({"shipping_method": store.pickup})).await;
        store.steps(&order, &["confirm", "ship"]).await;
        store.clock().set(at("2026-12-30T03:00:30.400Z"));
        let (status, answer) = call(
            &store,
            "boss",
            "POST",
            &format!("/orders/{}/deliver", id(&order)),
            Some(json!({})),
        )
        .await;
        assert_eq!(status.as_u16(), 200, "{answer}");
    })
    .await
    .unwrap();
}

/// Ghi muộn sau giảm giá, trả một phần; combo hai mức; hàng chưa nhãn; hai cách làm tròn; nhận tại cửa hàng; chỉ dịch vụ. Thuế tính lại độc lập; trả hàng, hoàn tiền, xuất file, tra cứu khớp.
#[tokio::test]
async fn ghi_muon_moi_kieu_don() {
    TestDatabase::run(async |test| {
        let (store, _) = (store(test).await, ());
        let a = store.goods("A", 33_333, 900).await;
        let b = store.taxed_goods("B", 54_001, Some("vat.standard"), 900).await;
        let d = store.taxed_goods("D", 11_111, None, 900).await;
        let s = goods_at(&store, "S", 77_777, Some("vat.standard_reducible"), None, "service").await;
        let body = json!({"kind": "bundle", "translations": [{"locale": "vi", "name": "Bộ"}], "variants": [{"sku": "BO", "price": {"amount_minor": 120_007}}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        let set = id(&made["variants"][0]);
        let uri = format!("/catalog/products/{}", id(&made));
        ok(&store, "boss", "PUT", &format!("{uri}/variants/{set}/components"), Some(json!({"components": [{"variant_id": a, "quantity": 1}, {"variant_id": b, "quantity": 2}]}))).await;
        ok(&store, "boss", "POST", &format!("{uri}/put-on-sale"), None).await;
        let settings = format!("/orders/settings/{}", root(&store).as_uuid());
        for method in ["per_line", "per_rate"] {
            for (at_day, year) in [("2026-12-31T16:30:00Z", 2026), ("2026-12-31T17:30:00Z", 2027)] {
                for (lines, pickup) in [(vec![(&a, 3), (&set, 2)], false), (vec![(&d, 2), (&a, 7)], true), (vec![(&s, 3)], true), (vec![(&b, 1), (&set, 1), (&d, 1), (&s, 1)], false)] {
                    store.clock().set(at("2026-12-31T10:00:00Z"));
                    store.clock().advance(Duration::from_secs(1));
                    let body = json!({"tax_method": method, "bank_instructions": "X"});
                    ok(&store, "boss", "PUT", &settings, Some(body)).await;
                    let lines: Vec<(&str, i64)> = lines.iter().map(|(v, n)| (v.as_str(), *n)).collect();
                    let change = if pickup { json!({"shipping_method": store.pickup}) } else { json!({}) };
                    let order = store.buys(if method == "per_line" { "lan" } else { "minh" }, &lines, change).await;
                    let less = json!({"discount": {"amount_minor": 12_347, "label": "x"}});
                    ok(&store, "boss", "POST", &format!("/orders/{}/lower-price", id(&order)), Some(less)).await;
                    store.steps(&order, &["confirm", "ship"]).await;
                    let before = store.seen(&order).await;
                    let total = minor(&before["amounts"], "total_minor");
                    store.pays(&order, 10_000).await;
                    store.clock().set(at("2027-01-03T10:00:00Z"));
                    ok(&store, "boss", "POST", &format!("/orders/{}/deliver", id(&order)), Some(json!({"delivered_at": at_day}))).await;
                    let seen = store.seen(&order).await;
                    assert_eq!(minor(&seen["amounts"], "total_minor"), total);
                    let parts: Vec<Value> = seen["lines"].as_array().unwrap().iter().flat_map(|line| line["parts"].as_array().unwrap().clone()).collect();
                    let old: Vec<Value> = before["lines"].as_array().unwrap().iter().flat_map(|line| line["parts"].as_array().unwrap().clone()).collect();
                    let round = |total: i64, rate: i64| (2 * total * 100 + (100 + rate)) / (2 * (100 + rate));
                    let mut by_rate: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
                    for (part, old) in parts.iter().zip(&old) {
                        assert_eq!(part["total_minor"], old["total_minor"]);
                        let rate = match part["tax_rate"].as_str().unwrap() { "" => 0, raw => raw.trim_end_matches('%').parse::<i64>().unwrap() };
                        let wanted = match part["sku"].as_str().unwrap() { "D" => 0, "B" => 10, _ if year == 2027 => 10, _ => 8 };
                        assert_eq!(rate, wanted, "{part}");
                        let (t, x) = (minor(part, "total_minor"), minor(part, "tax_minor"));
                        if method == "per_line" { assert_eq!(x, t - round(t, rate), "{part}"); }
                        let sum = by_rate.entry(rate).or_default();
                        sum.0 += t;
                        sum.1 += x;
                    }
                    if method == "per_rate" {
                        for (rate, (t, x)) in &by_rate { assert_eq!(*x, t - round(*t, *rate), "mức {rate} {by_rate:?}"); }
                    }
                    // Trả hết từng đợt, hoàn đúng số đã nhận.
                    store.pays(&order, total - 10_000).await;
                    let wanted: Vec<Value> = parts.iter().filter(|part| part["kind"] != "shipping").map(|part| json!({"part_id": part["id"], "quantity": part["quantity"]})).collect();
                    let body = json!({"order_id": id(&order), "key": "1", "reason": "defective", "lines": wanted});
                    let back = ok(&store, "boss", "POST", "/orders/returns", Some(body)).await;
                    let got = ok(&store, "boss", "POST", &format!("/orders/returns/{}/receive", id(&back)), Some(json!({"refund_shipping": true}))).await;
                    assert_eq!((minor(&got, "total_minor"), minor(&got, "tax_minor")), (total, minor(&seen["amounts"], "tax_minor")));
                    ok(&store, "boss", "POST", &format!("/orders/{}/refunds", id(&order)), Some(pay("r", "cod", total, None))).await;
                    store.step(&order, "complete").await;
                    // Đơn đã đóng: đổi ngày không được, nói lại ngày cũ hay không nói thì như cũ.
                    let uri = format!("/orders/{}/deliver", id(&order));
                    refused(&store, "boss", "POST", &uri, Some(json!({"delivered_at": "2027-01-02T00:00:00Z"})), (409, "orders.already_delivered")).await;
                    ok(&store, "boss", "POST", &uri, Some(json!({"delivered_at": at_day}))).await;
                    ok(&store, "boss", "POST", &uri, Some(json!({}))).await;
                }
            }
        }
        audit(&store).await;
    }).await.unwrap();
}

/// Khoá mới + số đã ghi, rồi chính khoá đó với thứ khác; ghi lúc khoản đầu đã hoàn; hai khoá cùng lúc.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn khoa_khong_duoc_nho() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 90).await;
        let (order, _) =
            store.guest_buys(&[(&pan, 3)], json!({"payment_method": "bank_transfer"})).await;
        let uri = format!("/orders/{}/payments", id(&order));
        let first = ok(
            &store,
            "boss",
            "POST",
            &uri,
            Some(pay("k1", "bank_transfer", 100_000, Some("FT1"))),
        )
        .await;
        let again = ok(
            &store,
            "boss",
            "POST",
            &uri,
            Some(pay("k2", "bank_transfer", 100_000, Some("FT1"))),
        )
        .await;
        assert_eq!(first["id"], again["id"]);
        refused(
            &store,
            "boss",
            "POST",
            &uri,
            Some(pay("k2", "bank_transfer", 50_000, Some("FT1"))),
            (409, "orders.payment_conflict"),
        )
        .await;
        assert_eq!(row(&store, &order).await.paid_minor, 100_000);
        // Khoá k2 dùng lại không số: đã tính là một khoản mới.
        ok(&store, "boss", "POST", &uri, Some(pay("k2", "cod", 100_000, None))).await;
        // Sau khi huỷ, hoàn một phần: gửi lại không đẻ thêm tiền.
        store.step(&order, "cancel").await;
        ok(
            &store,
            "boss",
            "POST",
            &format!("/orders/{}/refunds", id(&order)),
            Some(pay("r", "cod", 60_000, None)),
        )
        .await;
        for key in ["k1", "k3"] {
            ok(&store, "boss", "POST", &uri, Some(pay(key, "bank_transfer", 100_000, Some("FT1"))))
                .await;
        }
        assert_eq!(row(&store, &order).await.paid_minor, 200_000);
        for round in 0..12 {
            let reference = format!("GD{round}");
            let commands = (0..6)
                .map(|n| {
                    (
                        "boss",
                        "POST",
                        uri.clone(),
                        Some(pay(
                            &format!("m{round}-{n}"),
                            "bank_transfer",
                            1_000,
                            Some(&reference),
                        )),
                    )
                })
                .collect();
            let answers = at_once(&store, commands).await;
            assert!(answers.iter().all(|(status, _)| *status == 200), "{answers:?}");
            assert_eq!(row(&store, &order).await.paid_minor, 201_000 + 1_000 * round);
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Đơn thiếu hàng (kho đã nhả lần giữ), hàng vừa về. Trả đơn.
async fn short_then_stocked(store: &Store, sku: &str) -> (Value, String) {
    let pan = store.goods(sku, 108_000, 1).await;
    store.clock().advance(Duration::from_mins(10));
    let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
    let inventory = store.api::<dyn Inventory>().unwrap();
    let tenant = store.default_tenant();
    let key = format!("{}:1", id(&order));
    inventory.release(&tenant, Actor::system(), HoldKey::new("orders", &key)).await.unwrap();
    let (other, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
    store.step(&order, "confirm").await;
    assert_eq!(store.seen(&order).await["stock"], "short");
    store.steps(&other, &["confirm", "ship"]).await;
    store.receive(&pan, 10).await;
    assert_eq!(store.stock_of(&pan).await, (10, 0, 10));
    (order, pan)
}

/// Đơn `short`, hàng về, bấm đúp "giao": kho trừ một, không giữ thừa; hàng quay về thì nhập lại được.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bam_dup_giao_don_vua_co_hang() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let mut wrong = Vec::new();
        for round in 0..20 {
            let (order, pan) = short_then_stocked(&store, &format!("C{round}")).await;
            let uri = format!("/orders/{}/ship", id(&order));
            let width = 2 + round % 3;
            let commands = (0..width).map(|_| ("boss", "POST", uri.clone(), Some(json!({})))).collect();
            let answers = at_once(&store, commands).await;
            let now = store.stock_of(&pan).await;
            let codes: Vec<_> = answers.iter().map(|(s, a)| format!("{s}{}", a["code"].as_str().unwrap_or_default())).collect();
            // Job đối soát có 3 giờ để tự lành.
            pass(&store, Duration::from_hours(2)).await;
            let healed = store.stock_of(&pan).await;
            let seen = row(&store, &order).await;
            let mut end = String::new();
            if seen.status == "shipped" {
                store.step(&order, "undeliver").await;
                pass(&store, Duration::from_hours(2)).await;
                let last = row(&store, &order).await;
                end = format!("; hàng quay về: {} kho {:?}", last.stock, store.stock_of(&pan).await);
                if last.stock != "taken_back" || store.stock_of(&pan).await != (10, 0, 10) { end.push_str(" SAI"); }
            }
            if now != (9, 0, 9) || healed != (9, 0, 9) || seen.status != "shipped" || end.ends_with("SAI") {
                wrong.push(format!("lần {round}: {codes:?} kho ngay sau {now:?}, 3 giờ sau {healed:?}; đơn {} {} lần giữ {}{end}", seen.status, seen.stock, seen.hold_attempt));
            }
        }
        assert!(wrong.is_empty(), "{} lần sai trên 20", wrong.len());
    }).await.unwrap();
}

/// Đối chứng: bấm một lần.
#[tokio::test]
async fn giao_don_vua_co_hang_mot_lan() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (order, pan) = short_then_stocked(&store, "C").await;
        store.step(&order, "ship").await;
        assert_eq!(store.stock_of(&pan).await, (9, 0, 9));
        store.step(&order, "undeliver").await;
        pass(&store, Duration::from_hours(2)).await;
        assert_eq!(store.stock_of(&pan).await, (10, 0, 10));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Đối chứng: lần giữ còn, bấm đúp.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bam_dup_giao_don_con_giu() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        for round in 0..20 {
            let pan = store.goods(&format!("H{round}"), 108_000, 10).await;
            store.clock().advance(Duration::from_mins(10));
            let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
            store.step(&order, "confirm").await;
            let uri = format!("/orders/{}/ship", id(&order));
            at_once(
                &store,
                (0..3).map(|_| ("boss", "POST", uri.clone(), Some(json!({})))).collect(),
            )
            .await;
            assert_eq!(store.stock_of(&pan).await, (9, 0, 9));
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Bốn chuyện của ngày thuế trên đơn 0 đồng, đơn đã huỷ, đơn chưa rời kho.
#[tokio::test]
async fn ngay_giao_don_la() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        store.clock().set(at("2026-12-31T03:00:00Z"));
        let day = || Some(json!({"delivered_at": "2026-12-31T04:00:00Z"}));
        let (free, _) =
            store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
        let all = json!({"discount": {"percent": "100", "label": "Tặng"}, "shipping_fee_minor": 0});
        ok(&store, "boss", "POST", &format!("/orders/{}/lower-price", id(&free)), Some(all)).await;
        store.steps(&free, &["confirm", "ship"]).await;
        let (gone, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.steps(&gone, &["confirm", "ship", "undeliver"]).await;
        let (waits, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.clock().set(at("2027-01-01T03:00:00Z"));
        for order in [&gone, &waits] {
            refused(
                &store,
                "boss",
                "POST",
                &format!("/orders/{}/deliver", id(order)),
                day(),
                (409, "orders.wrong_status"),
            )
            .await;
        }
        ok(&store, "boss", "POST", &format!("/orders/{}/deliver", id(&free)), day()).await;
        let seen = store.seen(&free).await;
        assert_eq!(
            (minor(&seen["amounts"], "tax_minor"), &seen["amounts"]["taxed_on"]),
            (0, &json!("2026-12-31"))
        );
        store.step(&free, "complete").await;
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Xuất file, event, trait sau khi ghi muộn; tài khoản bị xoá lúc hàng đang đi rồi mới ghi muộn.
#[tokio::test]
async fn ghi_muon_file_va_xoa() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        store.clock().set(at("2026-12-30T03:00:00Z"));
        let order = store.buys("lan", &[(&pan, 1)], json!({"note": "BIMAT"})).await;
        store.steps(&order, &["confirm", "ship"]).await;
        let people = crate::people::People;
        let tenant = store.default_tenant();
        let subject = autoxide_kernel::privacy::Subject::Phone("+84912345678".to_owned());
        autoxide_kernel::privacy::SubjectData::erase(&people, &tenant, &subject).await.unwrap();
        store.clock().set(at("2027-01-02T03:00:00Z"));
        ok(
            &store,
            "boss",
            "POST",
            &format!("/orders/{}/deliver", id(&order)),
            Some(json!({"delivered_at": "2026-12-31T04:00:00Z"})),
        )
        .await;
        let answer = store
            .request(Method::GET, "/api/v1/orders/export/orders")
            .token("boss")
            .send()
            .await
            .unwrap();
        let file = String::from_utf8(answer.body().to_vec()).unwrap();
        assert!(
            file.contains("\"2026-12-31T04:00:00+00:00\"")
                && file.contains("\"10222\",\"138000\",\"true\",\"2026-12-31\"")
        );
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Hoàn bị từ chối, rồi "đã hoàn" tới cùng lúc với hoàn tay: chỉ một đường được ghi.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn doi_y_song_song_voi_hoan_tay() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let store = Arc::new(store);
        let pan = store.goods("CHAO", 108_000, 90).await;
        let mut wins = [0, 0];
        for round in 0..20 {
            let order = online(&store, &pan).await;
            let (payment, amount) =
                paid_by_gateway(&store, &fakes, &order, &format!("P{round}")).await;
            store.step(&order, "cancel").await;
            fakes.gateway.refuses.store(true, Ordering::SeqCst);
            let uri = format!("/orders/{}/refunds", id(&order));
            let refund = id(&ok(
                &store,
                "boss",
                "POST",
                &uri,
                Some(json!({"key": "1", "amount_minor": amount, "payment_id": payment})),
            )
            .await);
            let (one, two) = (store.clone(), store.clone());
            let (c1, c2) = (store.clock().clone(), store.clock().clone());
            let by_hand = tokio::spawn(async move {
                c1.run(call(&one, "boss", "POST", &uri, Some(pay("2", "cod", amount, None)))).await
            });
            let told = tokio::spawn(async move {
                c2.run(refund_told(
                    &two,
                    &refund,
                    RefundOutcome::Refunded { reference: "R".into() },
                ))
                .await
            });
            let (by_hand, told) =
                (by_hand.await.unwrap().0.is_success(), told.await.unwrap().is_ok());
            assert!(by_hand != told, "{by_hand} {told}");
            wins[usize::from(told)] += 1;
            assert_eq!(row(&store, &order).await.refunded_minor, amount);
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Lần đặt dở quá 10 phút: job dọn đúng lúc người mua gửi lại cùng khoá. Hoặc một đơn, một lượt mã; hoặc không gì cả.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn job_don_luc_gui_lai() {
    TestDatabase::run(async |test| {
        let (store, fakes) = plugged(test).await;
        let store = Arc::new(store);
        *fakes.discounts.left.lock().unwrap() = 1_000;
        let pan = store.goods("CHAO", 108_000, 90).await;
        let mut codes: BTreeMap<String, usize> = BTreeMap::new();
        for round in 0..24_u64 {
            store.clock().advance(Duration::from_mins(10));
            let cart = store.guest_cart(&[(&pan, 1)]).await;
            let mut body = store.order(&format!("k{round}"), 105_000);
            merge(&mut body, json!({"cart_key": cart, "discount_codes": ["GIAM10K"], "shipping_method": "nhanh"}));
            let placed = ok(&store, "", "POST", "/orders/checkout", Some(body.clone())).await["order"].clone();
            // Như thể chết trước bước 3.
            force!(store, &placed, STATUS = status::PLACING.to_owned(), STOCK = stock::TO_HOLD.to_owned(), NUMBER = None, PLACED_AT = None);
            ok(&store, "", "POST", "/orders/cart/lines", Some(json!({"cart_key": cart, "variant_id": pan, "quantity": 1}))).await;
            store.clock().advance(Duration::from_mins(16));
            let sends = (0..2).map(|_| ("", "POST", "/orders/checkout".to_owned(), Some(body.clone()))).collect();
            let (jobs, clock) = (store.clone(), store.clock().clone());
            let jobs = tokio::spawn(async move { clock.run(async { for _ in 0..40 { if jobs.run_jobs().await.unwrap() == 0 { break; } } }).await });
            tokio::time::sleep(std::time::Duration::from_millis(round % 12 * 12)).await;
            for (status, answer) in at_once(&store, sends).await { *codes.entry(format!("{status} {}", answer["code"].as_str().unwrap_or_default())).or_default() += 1; }
            jobs.await.unwrap();
            store.clock().advance(Duration::from_mins(16));
            pass(&store, Duration::from_mins(16)).await;
            let tenant = store.default_tenant();
            let orders = tenant.db().read_latest().find::<Order>().filter(Order::CHECKOUT_KEY.eq(format!("k{round}"))).all().await.unwrap();
            assert!(orders.len() <= 1 && orders.iter().all(|one| one.status != status::PLACING), "{orders:?}");
            let all = tenant.db().read_latest().find::<Order>().all().await.unwrap();
            assert_eq!(fakes.discounts.used.lock().unwrap().len(), all.len(), "lượt mã khác số đơn");
        }
        audit(&store).await;
    }).await.unwrap();
}

/// Đúng lúc hết hạn: trả nốt, giảm về đúng số đã trả, gia hạn, job huỷ, cùng lúc.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn het_han_giam_tra_gia_han_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 108_000, 900).await;
        let inventory = store.api::<dyn Inventory>().unwrap();
        for round in 0..32_u64 {
            // Để job đầu ngày (gia hạn giữ hàng) có lượt chạy.
            pass(&store, Duration::from_mins(10)).await;
            let (order, _) = store.guest_buys(&[(&pan, 1)], json!({"payment_method": "bank_transfer"})).await;
            store.pays(&order, 100_000).await;
            if round % 2 == 0 { store.step(&order, "confirm").await; }
            let uri = format!("/orders/{}", id(&order));
            let until = row(&store, &order).await.expires_at.unwrap();
            store.clock().set(until + Duration::from_secs(61));
            let later = json!({"until": until + Duration::from_hours(5)});
            let mut commands = vec![
                ("boss", "POST", format!("{uri}/extend"), Some(later)),
                ("boss", "POST", format!("{uri}/lower-price"), Some(json!({"discount": {"amount_minor": 38_000, "label": "x"}}))),
            ];
            if round % 3 == 0 { commands.push(("boss", "POST", format!("{uri}/payments"), Some(pay("z", "bank_transfer", 38_000, Some("Z"))))); }
            if round % 5 == 0 { commands.push(("boss", "POST", format!("{uri}/lower-price"), Some(json!({"discount": {"percent": "100", "label": "x"}, "shipping_fee_minor": 0})))); }
            let (jobs, clock) = (store.clone(), store.clock().clone());
            let jobs = tokio::spawn(async move { clock.run(async { for _ in 0..40 { if jobs.run_jobs().await.unwrap() == 0 { break; } } }).await });
            tokio::time::sleep(std::time::Duration::from_millis(round % 16 * 10)).await;
            at_once(&store, commands).await;
            jobs.await.unwrap();
            drain(&store).await;
            let now = row(&store, &order).await;
            let balance = crate::balance::of(&now).unwrap();
            let key = format!("{}:{}", now.id, now.hold_attempt);
            let hold = inventory.find_hold(&store.default_tenant(), HoldKey::new("orders", &key)).await.unwrap().unwrap();
            if now.status == "cancelled" {
                assert_eq!((now.stock.as_str(), balance.refundable, now.expires_at), ("released", now.paid_minor, None));
            } else {
                assert_eq!(now.stock, "held");
                assert_eq!(now.expires_at.is_none(), balance.due == 0, "{now:?} {balance:?}");
                // Đơn không có hạn thì kho giữ 30 ngày.
                let open = hold.until.unwrap() > store.clock().now() + Duration::from_days(20);
                assert_eq!(open, now.expires_at.is_none(), "kho {:?} đơn {:?}", hold.until, now.expires_at);
            }
        }
        audit(&store).await;
    }).await.unwrap();
}
