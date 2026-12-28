//! Kịch bản ngắn ngẫu nhiên (hạt cố định) có sê-ri, lô hết hạn dần, hàng vỡ, đặt trước, đổi đơn, giao từng phần. Cuối mỗi kịch bản, đơn nào còn đủ hàng thì PHẢI có
//! cách giao: hoặc giao ngay, hoặc chọn được một bộ chiếc rồi giao. Đi tìm đơn kẹt.

use autoxide_kernel::time::Timestamp;

use super::*;

async fn pick(
    app: &TestApp,
    hold: Uuid,
    house: &str,
    variant: &str,
    codes: &[&str],
) -> (u16, String) {
    let body = json!({"warehouse_id": house, "lines": [{"variant_id": variant, "serials": codes}]});
    let (status, answer) =
        call(app, "ada", "PUT", &format!("/inventory/holds/{hold}/serials"), "*", Some(body)).await;
    (status.as_u16(), answer["code"].as_str().unwrap_or_default().to_owned())
}

async fn commit(app: &TestApp, key: &str) -> Result<(), String> {
    let gone = orders(app).commit(&app.default_tenant(), Actor::system(), named(key)).await;
    gone.map(drop).map_err(|error| error.code().to_owned())
}

async fn part(app: &TestApp, hold: &str, key: &str, lines: &[Quantity]) -> Result<(), String> {
    let tenant = app.default_tenant();
    let gone = orders(app).commit_part(&tenant, Actor::system(), named(hold), key, lines).await;
    gone.map(drop).map_err(|error| error.code().to_owned())
}

fn at(text: &str) -> Timestamp {
    Timestamp::parse_rfc3339(text).unwrap()
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(n.max(1)).unwrap()).unwrap()
    }
}

async fn in_stock(app: &TestApp, house: &str, variant: &str) -> Vec<(String, Uuid, Option<Uuid>)> {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let find = read.find::<Serial>().filter(Serial::WAREHOUSE_ID.eq(uuid(house)));
    let find = find.filter(Serial::VARIANT_ID.eq(uuid(variant)));
    let rows = find
        .filter(Serial::STATE.eq("in_stock".to_owned()))
        .order_asc(Serial::ID)
        .all()
        .await
        .unwrap();
    rows.into_iter().map(|row| (row.code, row.lot_id, row.hold_id)).collect()
}

async fn held_lines(app: &TestApp) -> Vec<ReservationLine> {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let find = read.find::<ReservationLine>().filter(ReservationLine::STATUS.eq("held".to_owned()));
    find.order_asc(ReservationLine::ID).all().await.unwrap()
}

/// Kịch bản ngắn ngẫu nhiên có lô hết hạn dần, sê-ri, đặt trước, hàng vỡ. Cuối kịch bản, chiếc đã chọn cho đơn nào vẫn để đó; đơn nào còn đủ hàng thì PHẢI có cách giao.
async fn song_con(from: u64, to: u64) {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut stuck = Vec::new();
        let mut delivered = 0;
        for seed in from..to {
            app.clock().set(at("2027-06-01T03:00:00Z"));
            let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ (seed.wrapping_mul(0x1234_5679) << 3) ^ 1);
            for _ in 0..5 { rng.below(3); }
            let house = warehouse(&app, &format!("K{seed}"), json!({"allow_backorder": seed % 3 == 0})).await;
            let milk = milk(&app, &format!("SUA{seed}")).await;
            if seed % 4 == 1 {
                let uri = format!("/warehouses/{house}/stock/{milk}/settings");
                ok(&app, "ada", "PUT", &uri, Some(json!({"min_days_left": 3}))).await;
            }
            let lots = [("A", "2027-06-03"), ("B", "2027-06-06"), ("C", "2027-06-30")];
            let mut log: Vec<String> = Vec::new();
            let mut holds: Vec<(String, Uuid)> = Vec::new();
            let mut made = 0;
            for n in 0..16 {
                let lot = lots[rng.below(3)];
                let what = match rng.below(12) {
                    0..=3 => {
                        let quantity = 1 + rng.below(3);
                        let named = rng.below(quantity + 1);
                        let codes: Vec<String> = (0..named).map(|_| { made += 1; format!("{}{made}", lot.0) }).collect();
                        let codes: Vec<&str> = codes.iter().map(String::as_str).collect();
                        let body = with_serials(lot_receipt(&house, &milk, i64::try_from(quantity).unwrap(), lot.0, lot.1), &codes);
                        let (status, _) = call(&app, "ada", "POST", "/inventory/movements", "*", Some(body)).await;
                        format!("nhập {quantity} lô {} {codes:?}: {status}", lot.0)
                    }
                    4 | 5 => {
                        let key = format!("orders:{seed}-{n}");
                        let quantity = i64::try_from(1 + rng.below(3)).unwrap();
                        let lines = [of(&milk, quantity)];
                        let mut request = HoldRequest::new(named(&key), root(&app), &lines);
                        request.warehouse_id = Some(uuid(&house));
                        match orders(&app).hold(&app.default_tenant(), Actor::system(), request).await.unwrap() {
                            Held::Held(hold) => { holds.push((key.clone(), hold.id)); format!("giữ {key} {quantity}") }
                            Held::Short(_) => format!("giữ {key} {quantity}: thiếu"),
                        }
                    }
                    6 | 7 => {
                        let pieces = in_stock(&app, &house, &milk).await;
                        let named: Vec<String> = pieces.iter().filter(|_| rng.below(3) == 0).map(|one| one.0.clone()).collect();
                        let quantity = named.len().max(1 + rng.below(2));
                        let mut line = json!({"variant_id": milk, "quantity": quantity, "serials": named});
                        if rng.below(2) == 0 { line["lot"] = json!({"code": lot.0}); }
                        let body = json!({"warehouse_id": house, "kind": "issue", "reason": "damage", "take_held": true, "lines": [line]});
                        let (status, answer) = call(&app, "ada", "POST", "/inventory/movements", "*", Some(body.clone())).await;
                        format!("vỡ {}: {status} {}", body["lines"][0], answer["code"])
                    }
                    8 | 9 => {
                        if holds.is_empty() { continue }
                        let (key, own) = holds[rng.below(holds.len())].clone();
                        let pieces = in_stock(&app, &house, &milk).await;
                        let named: Vec<&str> = pieces.iter().filter(|_| rng.below(3) == 0).map(|one| one.0.as_str()).collect();
                        let got = pick(&app, own, &house, &milk, &named).await;
                        if got.0 == 200 && rng.below(2) == 0 {
                            let quantity = i64::try_from(named.len().max(1)).unwrap();
                            let gone = part(&app, &key, &format!("p{n}"), &[of(&milk, quantity)]).await;
                            format!("chọn {key} {named:?}: {got:?}; giao phần {quantity}: {gone:?}")
                        } else {
                            format!("chọn {key} {named:?}: {got:?}")
                        }
                    }
                    10 => {
                        if holds.is_empty() { continue }
                        let (key, _) = holds[rng.below(holds.len())].clone();
                        let quantity = i64::try_from(1 + rng.below(4)).unwrap();
                        let lines = [of(&milk, quantity)];
                        let mut request = HoldRequest::new(named(&key), root(&app), &lines);
                        request.warehouse_id = Some(uuid(&house));
                        let got = orders(&app).change(&app.default_tenant(), Actor::system(), request).await;
                        format!("đổi {key} {quantity}: {:?}", got.map(|held| matches!(held, Held::Held(_))).map_err(|error| error.code().to_owned()))
                    }
                    _ => {
                        let day = 1 + rng.below(8);
                        let now = at(&format!("2027-06-0{day}T03:00:00Z"));
                        app.clock().set(now.max(Timestamp::now()));
                        format!("ngày {}", now.max(Timestamp::now()))
                    }
                };
                log.push(what);
            }
            if !holds_adrift(&app.default_tenant()).await.unwrap().is_empty() { panic!("{log:#?}"); }
            while !holds.is_empty() {
                let (key, own) = holds.remove(rng.below(holds.len()));
                let tenant = app.default_tenant();
                let lots: Vec<Lot> = {
                    let read = tenant.db().read_latest();
                    read.find::<Lot>().filter(Lot::WAREHOUSE_ID.eq(uuid(&house))).order_asc(Lot::ID).all().await.unwrap()
                };
                let day = sellable::today(Timestamp::now());
                let good: i64 = lots.iter().filter(|lot| !sellable::is_expired(lot.sell_until, day)).map(|lot| lot.on_hand).sum();
                let lines = held_lines(&app).await;
                let mine: i64 = lines.iter().filter(|line| line.reservation_id == own).map(|line| line.quantity).sum();
                let others: i64 = lines.iter().filter(|line| line.reservation_id != own && line.warehouse_id == uuid(&house)).map(|line| line.quantity).sum();
                if mine == 0 || good < mine + others { continue }
                let mut answers = vec![commit(&app, &key).await];
                let pieces = in_stock(&app, &house, &milk).await;
                let mut sets: Vec<u32> = (0..1_u32 << pieces.len().min(12)).filter(|set| i64::from(set.count_ones()) <= mine).collect();
                sets.sort_by_key(|set| std::cmp::Reverse(set.count_ones()));
                for set in sets {
                    if answers.last().unwrap().is_ok() { break }
                    let named: Vec<&str> = pieces.iter().enumerate().filter(|(at, _)| set >> at & 1 == 1).map(|(_, one)| one.0.as_str()).collect();
                    let got = pick(&app, own, &house, &milk, &named).await;
                    if got.0 == 200 {
                        let gone = commit(&app, &key).await;
                        if gone.is_err() && named.len() == usize::try_from(mine).unwrap() {
                            stuck.push(format!("{seed}: {key} chọn đủ {named:?} mà {gone:?}\n{log:#?}\n{lots:#?}"));
                        }
                        answers.push(gone);
                    }
                }
                if answers.last().unwrap().is_ok() { delivered += 1; continue }
                let brief: Vec<_> = lots.iter().map(|lot| (lot.code.clone(), lot.promise, lot.expires_on, lot.on_hand, lot.reserved, lot.serials)).collect();
                stuck.push(format!("KẸT {seed}: {key} cần {mine}, kho {brief:?}, {answers:?}\n{log:#?}"));
            }
            if stuck.len() > 3 { break }
        }
        audit(&app).await;
        assert!(stuck.is_empty(), "giao được {delivered}; {}", stuck.join("\n=====\n"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn don_du_hang_thi_giao_duoc() {
    song_con(0, 120).await;
}
