//! Đơn đang giữ mà hàng của nó mất ở một chỗ và còn ở chỗ khác: bớt đơn, giao từng phần, chọn chiếc phải dùng phần đang có hàng. Và đơn rất nhiều chiếc.

use super::serials_and_lots::{at, broken, commit_of as commit, lot_serials, pick};
use super::*;

async fn part(app: &TestApp, hold: &str, key: &str, lines: &[Quantity]) -> Result<(), String> {
    let tenant = app.default_tenant();
    let gone = orders(app).commit_part(&tenant, Actor::system(), named(hold), key, lines).await;
    gone.map(drop).map_err(|error| error.code().to_owned())
}

async fn change(app: &TestApp, key: &str, lines: &[Quantity]) -> Result<bool, String> {
    let request = HoldRequest::new(named(key), root(app), lines);
    let got = orders(app).change(&app.default_tenant(), Actor::system(), request).await;
    got.map(|held| matches!(held, Held::Held(_))).map_err(|error| error.code().to_owned())
}

/// Một cái của `variant` vỡ, kể cả đang giữ cho đơn.
fn adjustment_of(house: &str, variant: &str) -> Value {
    let mut body = adjustment(house, variant, -1);
    (body["reason"], body["take_held"]) = (json!("damage"), json!(true));
    body
}

/// Đơn 2 cái ở hai kho; hàng ở K1 vỡ, khách bớt còn 1 cái. K2 còn đúng chiếc đã giữ cho đơn: đơn phải giao được.
#[tokio::test]
async fn bot_don_nha_phan_da_mat() {
    TestDatabase::run(async |test| {
        let mut answers = Vec::new();
        for (n, bad) in [(1, 0), (2, 1)] {
            let app = app(test).await;
            let houses = [
                warehouse(&app, &format!("A{n}"), json!({"priority": 1})).await,
                warehouse(&app, &format!("B{n}"), json!({"priority": 2})).await,
            ];
            let pan = goods(&app, &format!("CHAO{n}")).await;
            for house in &houses {
                post(&app, receipt(house, &pan, 1)).await;
            }
            let key = format!("orders:{n}");
            hold(&app, &key, &[of(&pan, 2)]).await;
            post(&app, adjustment_of(&houses[bad], &pan)).await;
            let less = change(&app, &key, &[of(&pan, 1)]).await;
            let gone = commit(&app, &key).await;
            audit(&app).await;
            answers.push((bad, less, gone));
        }
        assert!(answers.iter().all(|one| one.2.is_ok()), "{answers:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn giao_phan_hang_thay_o_kho_hai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = warehouse(&app, "K1", json!({"priority": 1})).await;
        let b = warehouse(&app, "K2", json!({"priority": 2})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_receipt(&a, &milk, 1, "A", "2098-01-01")).await;
        post(&app, lot_receipt(&b, &milk, 1, "A", "2098-01-01")).await;
        // Dòng sổ của K2 dài hơn, để số thứ tự của nó lớn hơn.
        hold(&app, "orders:1", &[of(&milk, 2)]).await;
        post(&app, broken(&a, &milk, 1, "A", &[])).await;
        post(&app, broken(&b, &milk, 1, "A", &[])).await;
        post(&app, lot_receipt(&b, &milk, 5, "B", "2098-02-01")).await;
        let own = part(&app, "orders:1", "p1", &[of(&milk, 1)]).await;
        audit(&app).await;
        assert_eq!(own, Ok(()));
    })
    .await
    .unwrap();
}

/// Một đơn vừa có phần giữ thật (lô hết hạn), vừa có phần đặt trước; hàng về ở lô dài ngày L rồi lô ngắn ngày S. Chọn đúng hai chiếc S1, L1 (thứ duy nhất có).
#[tokio::test]
async fn giu_that_va_dat_truoc_chon_lo_ngan_va_dai() {
    TestDatabase::run(async |test| {
        let mut answers = Vec::new();
        for long_first in [true, false] {
            let app = app(test).await;
            app.clock().set(at("2027-06-01T03:00:00Z"));
            let tag = if long_first { "1" } else { "2" };
            let house = warehouse(&app, &format!("K{tag}"), json!({"allow_backorder": true})).await;
            let milk = milk(&app, &format!("SUA{tag}")).await;
            let uri = format!("/warehouses/{house}/stock/{milk}/settings");
            ok(&app, "ada", "PUT", &uri, Some(json!({"min_days_left": 5}))).await;
            post(&app, lot_receipt(&house, &milk, 1, "A", "2027-06-07")).await;
            let key = format!("orders:{tag}");
            let lines = [of(&milk, 2)];
            let request =
                HoldRequest::new(named(&key), root(&app), &lines).from_warehouse(uuid(&house));
            let Held::Held(held) =
                orders(&app).hold(&app.default_tenant(), Actor::system(), request).await.unwrap()
            else {
                panic!()
            };
            app.clock().set(at("2027-06-08T03:00:00Z"));
            let long = lot_serials(&house, &milk, "L", "2027-12-01", &["L1"]);
            let short = lot_serials(&house, &milk, "S", "2027-06-10", &["S1"]);
            let both = if long_first { [long, short] } else { [short, long] };
            for body in both {
                post(&app, body).await;
            }
            let first = commit(&app, &key).await;
            let chosen = pick(&app, held.id, &house, &milk, &["S1", "L1"]).await;
            let gone = commit(&app, &key).await;
            answers.push((long_first, first, chosen, gone));
        }
        assert!(answers.iter().all(|a| a.2.0 == 200 && a.3.is_ok()), "{answers:#?}");
    })
    .await
    .unwrap();
}

/// Đơn của `orders` 201 máy cùng loại, máy nào cũng ghi số: phải chọn đủ và giao được.
#[tokio::test]
async fn don_201_may() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K", json!({})).await;
        let phone = goods(&app, "MAY").await;
        let codes: Vec<String> = (0..201).map(|n| format!("S{n}")).collect();
        let codes: Vec<&str> = codes.iter().map(String::as_str).collect();
        post(&app, with_serials(receipt(&house, &phone, 201), &codes)).await;
        let held = hold(&app, "orders:1", &[of(&phone, 201)]).await;
        assert_eq!(pick(&app, held.id, &house, &phone, &codes).await.0, 200);
        assert_eq!(commit(&app, "orders:1").await, Ok(()));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Đơn 3: 1 thật + 1 đặt trước ở K1, 1 thật ở K2 (hàng theo lô). Hai cái thật vỡ, K1 nhập lại 2 ở lô mới: K1 có đủ 2 cho chính đơn này.
async fn no_cua_minh(test: &TestDatabase) -> (TestApp, String, String, String) {
    let app = app(test).await;
    let a = warehouse(&app, "A", json!({"priority": 1, "allow_backorder": true})).await;
    let b = warehouse(&app, "B", json!({"priority": 2})).await;
    let milk = milk(&app, "SUA").await;
    post(&app, lot_receipt(&a, &milk, 1, "L1", "2098-01-01")).await;
    post(&app, lot_receipt(&b, &milk, 1, "L1", "2098-01-01")).await;
    hold(&app, "orders:1", &[of(&milk, 3)]).await;
    post(&app, broken(&a, &milk, 1, "L1", &[])).await;
    post(&app, broken(&b, &milk, 1, "L1", &[])).await;
    post(&app, lot_receipt(&a, &milk, 2, "L2", "2098-02-01")).await;
    (app, a, b, milk)
}

/// Kho đủ hàng thay cho cả phần giữ thật lẫn phần đặt trước của đơn: bớt đơn thì giữ lại hai phần đó, không giữ phần đã mất ở kho kia.
#[tokio::test]
async fn no_cua_chinh_don_khi_bot() {
    TestDatabase::run(async |test| {
        let (app, a, b, milk) = no_cua_minh(test).await;
        let less = change(&app, "orders:1", &[of(&milk, 2)]).await;
        let gone = commit(&app, "orders:1").await;
        audit(&app).await;
        assert_eq!(
            (less, gone),
            (Ok(true), Ok(())),
            "K1 (có, giữ, bán được) {:?}, K2 {:?}",
            numbers(&app, &a, &milk).await,
            numbers(&app, &b, &milk).await
        );
    })
    .await
    .unwrap();
}

/// Cũng cảnh đó: giao hai cái một lần được như giao từng cái.
#[tokio::test]
async fn no_cua_chinh_don_khi_giao_phan() {
    TestDatabase::run(async |test| {
        let (app, _, _, milk) = no_cua_minh(test).await;
        let once = part(&app, "orders:1", "p", &[of(&milk, 2)]).await;
        let one = (
            part(&app, "orders:1", "o1", &[of(&milk, 1)]).await,
            part(&app, "orders:1", "o2", &[of(&milk, 1)]).await,
        );
        assert_eq!((once.clone(), one.clone()), (Ok(()), one), "một lần 2 cái; rồi từng cái một");
    })
    .await
    .unwrap();
}

/// Phần giữ thật lấy được lô ít ngày, phần đặt trước thì phải lô dài ngày.
#[tokio::test]
async fn lo_it_ngay_va_dai_ngay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(super::serials_and_lots::at("2027-06-01T03:00:00Z"));
        let a = warehouse(&app, "A", json!({"priority": 1, "allow_backorder": true})).await;
        let b = warehouse(&app, "B", json!({"priority": 2})).await;
        let milk = milk(&app, "SUA").await;
        ok(
            &app,
            "ada",
            "PUT",
            &format!("/warehouses/{a}/stock/{milk}/settings"),
            Some(json!({"min_days_left": 5})),
        )
        .await;
        for one in [&a, &b] {
            post(&app, lot_receipt(one, &milk, 1, "L1", "2027-09-01")).await;
        }
        hold(&app, "orders:1", &[of(&milk, 3)]).await;
        for one in [&a, &b] {
            post(&app, broken(one, &milk, 1, "L1", &[])).await;
        }
        post(&app, lot_receipt(&a, &milk, 1, "S", "2027-06-03")).await;
        post(&app, lot_receipt(&a, &milk, 1, "L", "2027-12-01")).await;
        let less = change(&app, "orders:1", &[of(&milk, 2)]).await;
        assert_eq!((less, commit(&app, "orders:1").await), (Ok(true), Ok(())));
    })
    .await
    .unwrap();
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> i64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        i64::try_from((self.0 >> 11) % n.max(1)).unwrap()
    }
}

/// Dựng một cảnh theo hạt; trả (biến thể, số của đơn).
async fn canh(
    app: &TestApp,
    houses: &[String],
    seed: u64,
    tag: &str,
) -> (String, i64, Vec<String>) {
    let heavy = seed > 1000;
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    for _ in 0..5 {
        rng.below(3);
    }
    let milk = milk(app, &format!("S{tag}")).await;
    let mut log = Vec::new();
    let lots = [("A", "2097-01-01"), ("B", "2098-01-01"), ("C", "2099-01-01")];
    for (h, house) in houses.iter().enumerate() {
        for (l, (lot, day)) in lots.iter().enumerate() {
            let n = rng.below(3);
            if n > 0 && l < 2 {
                log.push(format!("K{h} nhập {lot} {n}"));
                post(app, lot_receipt(house, &milk, n, lot, day)).await;
            }
        }
    }
    // Đơn khác xen vào trước / sau.
    let try_hold = async |key: String, n: i64| {
        let lines = [of(&milk, n)];
        let request = HoldRequest::new(named(&key), root(app), &lines);
        matches!(
            orders(app).hold(&app.default_tenant(), Actor::system(), request).await.unwrap(),
            Held::Held(_)
        )
    };
    if rng.below(2) == 0 {
        let n = 1 + rng.below(3);
        log.push(format!("đơn khác giữ {n}: {}", try_hold(format!("orders:x{tag}"), n).await));
    }
    let n = 2 + rng.below(6);
    let ok = try_hold(format!("orders:{tag}"), n).await;
    log.push(format!("ĐƠN giữ {n}: {ok}"));
    if !ok {
        return (milk, 0, log);
    }
    if rng.below(2) == 0 {
        let n = 1 + rng.below(3);
        log.push(format!("đơn sau giữ {n}: {}", try_hold(format!("orders:y{tag}"), n).await));
    }
    let mut total = n;
    if rng.below(3) == 0 {
        total = n + 1 + rng.below(3);
        let ok = change(app, &format!("orders:{tag}"), &[of(&milk, total)]).await;
        log.push(format!("ĐƠN đổi thành {total}: {ok:?}"));
        if ok != Ok(true) {
            total = n;
        }
    }
    for (h, house) in houses.iter().enumerate() {
        for (lot, _) in lots {
            if rng.below(if heavy { 5 } else { 2 }) != 1 {
                let n = 1 + rng.below(2);
                let (status, _) = call(
                    app,
                    "ada",
                    "POST",
                    "/inventory/movements",
                    "*",
                    Some(broken(house, &milk, n, lot, &[])),
                )
                .await;
                if status.is_success() {
                    log.push(format!("K{h} vỡ {lot} {n}"));
                }
            }
        }
        for (lot, day) in lots {
            if rng.below(3) == 0 {
                let n = 1 + rng.below(3);
                log.push(format!("K{h} nhập thêm {lot} {n}"));
                post(app, lot_receipt(house, &milk, n, lot, day)).await;
            }
        }
    }
    (milk, total, log)
}

/// Từng cái một giao được bao nhiêu thì giao một lần cũng phải được; và bớt đơn còn chừng đó thì giao được.
#[tokio::test]
async fn mot_lan_bang_tung_cai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let houses = [
            warehouse(&app, "K1", json!({"priority": 1})).await,
            warehouse(&app, "K2", json!({"priority": 2, "allow_backorder": true})).await,
            warehouse(&app, "K3", json!({"priority": 3})).await,
        ];
        let (mut bad, mut tried, mut partial) = (Vec::new(), 0, 0);
        for seed in (1..=40).chain(1021..=1060) {
            let tag = format!("{seed}a");
            let (milk, total, log) = canh(&app, &houses, seed, &tag).await;
            if total == 0 { continue }
            let mut most = 0;
            while most < total && part(&app, &format!("orders:{tag}"), &format!("p{most}"), &[of(&milk, 1)]).await.is_ok() { most += 1; }
            if most == 0 { continue }
            tried += 1;
            if most < total { partial += 1; }
            let tag = format!("{seed}b");
            let (milk, _, _) = canh(&app, &houses, seed, &tag).await;
            let once = part(&app, &format!("orders:{tag}"), "p", &[of(&milk, most)]).await;
            let tag = format!("{seed}c");
            let (milk, _, _) = canh(&app, &houses, seed, &tag).await;
            let less = change(&app, &format!("orders:{tag}"), &[of(&milk, most)]).await;
            let gone = commit(&app, &format!("orders:{tag}")).await;
            if once.is_err() || gone.is_err() { bad.push(format!("hạt {seed}: từng cái {most}/{total}; một lần {once:?}; bớt {less:?} giao {gone:?}\n   {}", log.join("; "))); }
        }
        audit(&app).await;
        assert!(bad.is_empty(), "{tried} cảnh ({partial} thiếu), sai {}:\n{}", bad.len(), bad.join("\n"));
    }).await.unwrap();
}
