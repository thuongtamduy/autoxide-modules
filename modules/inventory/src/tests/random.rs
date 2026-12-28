//! Lệnh ngẫu nhiên (hạt cố định, không phụ thuộc giờ hay máy) trên ba kho, ba biến thể: sau mỗi nhịp sổ khớp ([`audit`]) và giá vốn không mất giữa kho, phiếu và
//! đơn ([`conserve`]).

use super::races::together;
use super::*;
use crate::entity::{Count, Reservation};

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(n.max(1)).unwrap()).unwrap()
    }
    fn some(&mut self, most: i64) -> i64 {
        1 + i64::try_from(self.below(usize::try_from(most).unwrap())).unwrap()
    }
    fn one<'a, T>(&mut self, all: &'a [T]) -> Option<&'a T> {
        if all.is_empty() { None } else { all.get(self.below(all.len())) }
    }
}

struct World {
    houses: Vec<String>,
    variants: Vec<String>,
    root: Uuid,
}

const LOTS: [(&str, &str); 3] = [("A", "2097-01-01"), ("B", "2098-01-01"), ("C", "2099-01-01")];

/// Vài chiếc đang ở kho, đúng biến thể.
async fn here(app: &TestApp, rng: &mut Rng, house: &str, variant: &str, most: i64) -> Vec<String> {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let find = read.find::<Serial>().filter(Serial::WAREHOUSE_ID.eq(uuid(house)));
    let find = find.filter(Serial::VARIANT_ID.eq(uuid(variant)));
    let rows = find.filter(Serial::STATE.eq("in_stock".to_owned())).all().await.unwrap();
    let count = rng.below(usize::try_from(most + 1).unwrap());
    let start = rng.below(rows.len());
    rows.iter()
        .cycle()
        .skip(start)
        .take(count.min(rows.len()))
        .map(|row| row.code.clone())
        .collect()
}

/// Một lệnh bất kỳ; trả (tên, mã HTTP, câu trả lời).
async fn step(app: &TestApp, world: &World, rng: &mut Rng, tag: &str) -> (String, u16, Value) {
    let tenant = app.default_tenant();
    let house = rng.one(&world.houses).unwrap().clone();
    let at = rng.below(world.variants.len());
    let variant = world.variants[at].clone();
    let lotted = at == 2;
    let quantity = rng.some(4);
    let lot = LOTS[rng.below(3)];
    let holds = async |status: &str| {
        let read = tenant.db().read_latest();
        let find = read.find::<Reservation>().filter(Reservation::STATUS.eq(status.to_owned()));
        find.all().await.unwrap()
    };
    let (name, method, uri, body) = match rng.below(34) {
        24..=26 => {
            let counts = {
                let read = tenant.db().read_latest();
                read.find::<Count>()
                    .filter(Count::STATUS.eq("open".to_owned()))
                    .all()
                    .await
                    .unwrap()
            };
            match (rng.one(&counts), rng.below(4)) {
                (None, _) | (_, 0) => {
                    ("mo kiem", "POST", "/counts".to_owned(), json!({"warehouse_id": house}))
                }
                (Some(row), 1) => (
                    "chot kiem",
                    "POST",
                    format!("/counts/{}/post", row.id),
                    json!({"take_held": rng.below(2) == 0}),
                ),
                (Some(row), _) => {
                    let mut line = json!({"variant_id": variant, "counted": rng.below(9)});
                    if lotted {
                        line["lot"] = json!({"code": lot.0, "expires_on": lot.1});
                    }
                    ("dem", "PUT", format!("/counts/{}/lines", row.id), json!({"lines": [line]}))
                }
            }
        }
        27 | 28 => {
            let codes: Vec<String> =
                (0..1 + rng.below(2)).map(|n| format!("T{}{n}", rng.below(30))).collect();
            let mut body = json!({"warehouse_id": house, "variant_id": variant, "serials": codes});
            if lotted {
                body["lot"] = json!({"code": lot.0});
            }
            ("ghi so", "POST", "/serials".to_owned(), body)
        }
        29 => {
            let codes = here(app, rng, &house, &variant, 2).await;
            (
                "go so",
                "POST",
                "/serials/remove".to_owned(),
                json!({"warehouse_id": house, "variant_id": variant, "serials": codes}),
            )
        }
        30 => {
            let (method, uri) = ("PUT", format!("/warehouses/{house}/stock/{variant}/settings"));
            (
                "dat nguong",
                method,
                uri,
                json!({"min_days_left": rng.below(20), "low_threshold": rng.below(5), "allow_backorder": rng.below(3) == 0}),
            )
        }
        31..=33 => {
            let held = holds("held").await;
            let Some(row) = rng.one(&held) else { return ("-".to_owned(), 0, Value::Null) };
            ("giao", "POST", format!("/holds/{}/commit", row.id), Value::Null)
        }
        20..=23 => {
            let (papers, lines) = {
                let read = tenant.db().read_latest();
                let papers = read.find::<Purchase>().all().await.unwrap();
                (papers, read.find::<PurchaseLine>().all().await.unwrap())
            };
            let open: Vec<_> = papers.iter().filter(|paper| paper.status == "open").collect();
            let other = world.variants[(at + 1) % 3].clone();
            let wanted = json!([{"variant_id": variant, "quantity": quantity, "unit_cost_minor": rng.below(500)}, {"variant_id": other, "quantity": rng.some(5), "unit_cost_minor": 7}]);
            match (rng.one(&open), rng.below(8)) {
                (None, _) | (_, 0) => (
                    "dat mua",
                    "POST",
                    "/purchases".to_owned(),
                    json!({"warehouse_id": house, "lines": wanted}),
                ),
                (Some(paper), 1) => (
                    "sua don mua",
                    "PUT",
                    format!("/purchases/{}", paper.id),
                    json!({"lines": wanted}),
                ),
                (Some(paper), 2) => {
                    ("dong don mua", "POST", format!("/purchases/{}/close", paper.id), Value::Null)
                }
                (Some(paper), _) => {
                    let own: Vec<_> =
                        lines.iter().filter(|line| line.purchase_id == paper.id).collect();
                    let mut come = Vec::new();
                    for line in own.iter().take(1 + rng.below(2)) {
                        let mut one = json!({"line_id": line.id, "quantity": rng.some(3), "serials": [format!("S{}", rng.below(30))]});
                        if line.variant_id == uuid(&world.variants[2]) {
                            one["lot"] = json!({"code": lot.0, "expires_on": lot.1});
                        }
                        come.push(one);
                    }
                    let body = json!({"accept_more": rng.below(4) == 0, "extra_cost_minor": rng.below(50), "lines": come});
                    let uri = format!("/inventory/purchases/{}/receive", paper.id);
                    let version = crate::http::version(paper.updated_at);
                    let what = format!("ve hang POST {uri} {body}");
                    let (status, answer) =
                        call(app, "ada", "POST", &uri, &version, Some(body)).await;
                    return (what, status.as_u16(), answer);
                }
            }
        }
        0..=3 => {
            let mut line = json!({"variant_id": variant, "quantity": quantity});
            if rng.below(3) > 0 {
                line["unit_cost"] = json!({"amount_minor": rng.below(1000), "currency": "VND"});
            }
            if lotted {
                line["lot"] = json!({"code": lot.0, "expires_on": lot.1});
            }
            let mut codes: Vec<String> =
                (0..rng.below(3)).map(|_| format!("S{}", rng.below(30))).collect();
            codes.truncate(usize::try_from(quantity).unwrap());
            line["serials"] = json!(codes);
            let body = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase", "lines": [line]});
            ("nhap", "POST", "/movements".to_owned(), body)
        }
        4 => {
            let codes = here(app, rng, &house, &variant, quantity).await;
            let mut line = json!({"variant_id": variant, "quantity": quantity, "serials": codes});
            if lotted && rng.below(2) == 0 {
                line["lot"] = json!({"code": lot.0});
            }
            let body = json!({"warehouse_id": house, "kind": "issue", "reason": "internal_use",
                "take_held": rng.below(3) == 0, "lines": [line]});
            ("xuat", "POST", "/movements".to_owned(), body)
        }
        5 => {
            let sign = if rng.below(2) == 0 { -1 } else { 1 };
            let codes = if sign < 0 {
                here(app, rng, &house, &variant, quantity).await
            } else {
                Vec::new()
            };
            let mut line =
                json!({"variant_id": variant, "quantity": sign * quantity, "serials": codes});
            if lotted {
                line["lot"] = json!({"code": lot.0, "expires_on": lot.1});
            }
            let body = json!({"warehouse_id": house, "reason": "correction", "take_held": rng.below(3) == 0, "lines": [line]});
            ("dieu chinh", "POST", "/adjustments".to_owned(), body)
        }
        6 | 7 => {
            let to = rng.one(&world.houses).unwrap().clone();
            let codes = here(app, rng, &house, &variant, quantity).await;
            let other = world.variants[(at + 1) % world.variants.len()].clone();
            let body = json!({"from_warehouse_id": house, "to_warehouse_id": to, "lines": [
                {"variant_id": variant, "quantity": quantity, "serials": codes}, {"variant_id": other, "quantity": 1}]});
            ("gui", "POST", "/transfers".to_owned(), body)
        }
        8..=10 => {
            let (papers, lines) = {
                let read = tenant.db().read_latest();
                let papers = read.find::<Transfer>().all().await.unwrap();
                (papers, read.find::<TransferLine>().all().await.unwrap())
            };
            let waiting: Vec<_> = papers
                .iter()
                .filter(|paper| paper.status == transfer_status::IN_TRANSIT || paper.discrepancy)
                .collect();
            let Some(paper) = rng.one(&waiting) else { return ("-".to_owned(), 0, Value::Null) };
            let own: Vec<_> = lines.iter().filter(|line| line.transfer_id == paper.id).collect();
            let line = rng.one(&own).unwrap();
            let some =
                i64::try_from(rng.below(usize::try_from(line.missing() + 1).unwrap())).unwrap();
            let codes: Vec<String> = {
                let read = tenant.db().read_latest();
                let find = read.find::<Serial>().filter(Serial::TRANSFER_LINE_ID.eq(Some(line.id)));
                let rows =
                    find.filter(Serial::STATE.eq("in_transit".to_owned())).all().await.unwrap();
                rows.iter()
                    .take(usize::try_from(some).unwrap())
                    .map(|row| row.code.clone())
                    .collect()
            };
            let own = format!("/transfers/{}", paper.id);
            if paper.discrepancy {
                let body = json!({"deduct_extra": false, "despite_correction": rng.below(2) == 0, "returned": [{"line_id": line.id, "quantity": some, "serials": codes}]});
                ("giai quyet", "POST", format!("{own}/settle"), body)
            } else if rng.below(5) == 0 {
                (
                    "huy phieu",
                    "POST",
                    format!("{own}/cancel"),
                    json!({"despite_correction": rng.below(2) == 0}),
                )
            } else {
                let body = json!({"more_coming": rng.below(3) > 0, "lines": [{"line_id": line.id, "received": some, "serials": codes}]});
                let version = crate::http::version(paper.updated_at);
                let uri = format!("/inventory{own}/receive");
                let what = format!("nhan POST {uri} {body}");
                let (status, answer) = call(app, "ada", "POST", &uri, &version, Some(body)).await;
                return (what, status.as_u16(), answer);
            }
        }
        11 | 12 => {
            let other = world.variants[(at + 1) % world.variants.len()].clone();
            let mut lines = json!([{"variant_id": variant, "quantity": quantity}, {"variant_id": other, "quantity": 1}]);
            if rng.below(2) == 0 {
                lines.as_array_mut().unwrap().reverse();
            }
            let body = json!({"key": format!("h{tag}"), "org_id": world.root, "lines": lines});
            ("giu", "POST", "/holds".to_owned(), body)
        }
        13..=17 => {
            let held = holds("held").await;
            let Some(row) = rng.one(&held) else { return ("-".to_owned(), 0, Value::Null) };
            let own = format!("/holds/{}", row.id);
            match rng.below(6) {
                0 => ("giao", "POST", format!("{own}/commit"), Value::Null),
                1 => {
                    let body = json!({"key": format!("p{tag}"), "lines": [{"variant_id": variant, "quantity": 1}]});
                    ("giao phan", "POST", format!("{own}/commit-part"), body)
                }
                2 => {
                    let body = json!({"lines": [{"variant_id": variant, "quantity": quantity}, {"variant_id": world.variants[(at + 1) % 3], "quantity": 2}]});
                    ("doi", "PUT", format!("{own}/lines"), body)
                }
                3 => ("nha", "POST", format!("{own}/release"), Value::Null),
                _ => {
                    let codes = here(app, rng, &house, &variant, 2).await;
                    let body = json!({"warehouse_id": house, "lines": [{"variant_id": variant, "serials": codes}]});
                    ("chon", "PUT", format!("{own}/serials"), body)
                }
            }
        }
        18 => {
            let mut gone = holds("committed").await;
            gone.extend(holds("held").await);
            let Some(row) = rng.one(&gone) else { return ("-".to_owned(), 0, Value::Null) };
            let codes: Vec<String> = {
                let read = tenant.db().read_latest();
                let find = read.find::<Serial>().filter(Serial::HOLD_ID.eq(Some(row.id)));
                let find = find.filter(Serial::VARIANT_ID.eq(uuid(&variant)));
                let rows = find.filter(Serial::STATE.eq("sold".to_owned())).all().await.unwrap();
                rows.iter().take(rng.below(2)).map(|row| row.code.clone()).collect()
            };
            let mut body = json!({"key": format!("r{tag}"), "lines": [{"variant_id": variant, "quantity": 1}],
                "serials": [{"variant_id": variant, "serials": codes}]});
            if rng.below(2) == 0 {
                body["warehouse_id"] = json!(house);
            }
            ("hoan", "POST", format!("/holds/{}/returns", row.id), body)
        }
        _ => {
            let mut line = json!({"variant_id": variant});
            if rng.below(2) == 0 {
                line["unit_cost_minor"] = json!(rng.below(1000));
            } else {
                line["add_minor"] = json!(rng.below(1000));
            }
            if lotted {
                line["lot"] = json!({"code": lot.0});
            }
            let body = json!({"warehouse_id": house, "currency": "VND", "lines": [line]});
            ("gia", "POST", "/costs".to_owned(), body)
        }
    };
    let what = format!("{name} {method} {uri} {body}");
    let body = if body.is_null() { None } else { Some(body) };
    let (status, answer) = call(app, "ada", method, &format!("/inventory{uri}"), "*", body).await;
    (what, status.as_u16(), answer)
}

/// Tiền không mất qua lại giữa kho, phiếu và đơn; chiếc để dành không nhiều hơn số còn giữ.
async fn conserve(app: &TestApp) {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let entries = read.find::<Entry>().all().await.unwrap();
    let sum = |kinds: &[&str]| {
        let own = entries.iter().filter(|entry| kinds.contains(&entry.kind.as_str()));
        own.fold((0, 0), |all, one| (all.0 + one.costed_delta, all.1 + one.cost_delta_minor))
    };
    let lines = read.find::<ReservationLine>().all().await.unwrap();
    let out = lines.iter().fold((0, 0), |all, one| (all.0 + one.costed, all.1 + one.cost_minor));
    let moved = sum(&[kind::SALE, kind::RETURN]);
    assert_eq!((moved.0 + out.0, moved.1 + out.1), (0, 0), "giá vốn của đơn");
    let away = read.find::<TransferLine>().all().await.unwrap();
    let away = away.iter().fold((0, 0), |all, one| (all.0 + one.costed, all.1 + one.cost_minor));
    let moved = sum(&[kind::TRANSFER_IN, kind::TRANSFER_OUT]);
    assert_eq!((moved.0 + away.0, moved.1 + away.1), (0, 0), "giá vốn của phiếu chuyển");
    let find = read.find::<Serial>().filter(Serial::STATE.eq(serial_state::IN_STOCK.to_owned()));
    let mut chosen: BTreeMap<(Uuid, Uuid, Uuid), i64> = BTreeMap::new();
    for serial in find.all().await.unwrap() {
        if let Some(hold) = serial.hold_id {
            *chosen.entry((hold, serial.warehouse_id, serial.variant_id)).or_default() += 1;
        }
    }
    for ((hold, house, variant), pieces) in chosen {
        let own = lines.iter().filter(|line| {
            (line.reservation_id, line.warehouse_id, line.variant_id) == (hold, house, variant)
                && line.status == hold_status::HELD
        });
        let held: i64 = own.map(|line| line.quantity).sum();
        assert!(pieces <= held, "để dành {pieces} chiếc mà chỉ còn giữ {held}");
    }
}

async fn world(app: &TestApp) -> World {
    let houses = vec![
        warehouse(app, "K1", json!({"priority": 1})).await,
        warehouse(app, "K2", json!({"priority": 2})).await,
        warehouse(app, "K3", json!({"priority": 3, "allow_backorder": true})).await,
    ];
    let variants = vec![goods(app, "CHAO").await, goods(app, "MAY").await, milk(app, "SUA").await];
    World { houses, variants, root: root(app).as_uuid() }
}

/// Các việc phải có ít nhất một lần làm được trong lượt chạy lần lượt: không thì lượt chạy không thử gì.
const WORKS: [&str; 22] = [
    "nhap",
    "xuat",
    "dieu chinh",
    "gui",
    "nhan",
    "huy phieu",
    "giai quyet",
    "giu",
    "giao",
    "giao phan",
    "doi",
    "nha",
    "chon",
    "hoan",
    "gia",
    "dat mua",
    "ve hang",
    "dem",
    "chot kiem",
    "ghi so",
    "go so",
    "dat nguong",
];

#[tokio::test]
async fn ngau_nhien_lan_luot() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let world = world(&app).await;
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut done: BTreeMap<String, usize> = BTreeMap::new();
        for n in 0..1_200 {
            let (what, status, answer) = step(&app, &world, &mut rng, &n.to_string()).await;
            assert!(status < 500, "{n} {status} {what} {answer}");
            if status > 0 && status < 300 {
                let name = what.split(" P").next().unwrap().to_owned();
                *done.entry(name).or_default() += 1;
            }
            if n % 30 == 29 {
                audit(&app).await;
                conserve(&app).await;
            }
        }
        // Dọn hết: phiếu nào cũng huỷ hay đóng được, lần giữ nào cũng nhả được, rồi hàng nào cũng đưa về 0 được.
        let (papers, held) = {
            let tenant = app.default_tenant();
            let read = tenant.db().read_latest();
            let papers = read.find::<Transfer>().all().await.unwrap();
            let held = read
                .find::<Reservation>()
                .filter(Reservation::STATUS.eq("held".to_owned()))
                .all()
                .await
                .unwrap();
            (papers, held)
        };
        for row in held {
            ok(&app, "ada", "POST", &format!("/holds/{}/release", row.id), None).await;
        }
        for row in papers {
            let own = format!("/transfers/{}", row.id);
            if row.status == "in_transit" {
                // Kho có thể đã được điều chỉnh sau lúc gửi; phiếu này chưa ai tính vào đó.
                let sure = Some(json!({"despite_correction": true}));
                ok(&app, "ada", "POST", &format!("{own}/cancel"), sure).await;
            }
            let now = ok(&app, "ada", "GET", &own, None).await;
            if now["discrepancy"] == true {
                ok(
                    &app,
                    "ada",
                    "POST",
                    &format!("{own}/settle"),
                    Some(json!({"deduct_extra": false})),
                )
                .await;
            }
        }
        let lots = {
            let tenant = app.default_tenant();
            let read = tenant.db().read_latest();
            read.find::<Lot>().filter(Lot::ON_HAND.gt(0)).all().await.unwrap()
        };
        for lot in lots {
            let codes: Vec<String> = {
                let tenant = app.default_tenant();
                let read = tenant.db().read_latest();
                let rows = read
                    .find::<Serial>()
                    .filter(Serial::LOT_ID.eq(lot.id))
                    .filter(Serial::STATE.eq("in_stock".to_owned()))
                    .all()
                    .await
                    .unwrap();
                rows.into_iter().map(|row| row.code).collect()
            };
            let mut line =
                json!({"variant_id": lot.variant_id, "quantity": -lot.on_hand, "serials": codes});
            if !lot.code.is_empty() {
                line["lot"] = json!({"code": lot.code});
            }
            ok(
                &app,
                "ada",
                "POST",
                "/adjustments",
                Some(json!({"warehouse_id": lot.warehouse_id, "reason": "loss", "lines": [line]})),
            )
            .await;
        }
        conserve(&app).await;
        let left: Vec<Lot> = {
            let tenant = app.default_tenant();
            let read = tenant.db().read_latest();
            read.find::<Lot>().all().await.unwrap()
        };
        assert!(
            left.iter().all(|lot| (
                lot.on_hand,
                lot.reserved,
                lot.costed,
                lot.cost_minor,
                lot.serials
            ) == (0, 0, 0, 0, 0)),
            "{left:#?}"
        );
        let never: Vec<_> = WORKS.iter().filter(|work| !done.contains_key(**work)).collect();
        assert!(never.is_empty(), "chưa lần nào làm được: {never:?}; {done:?}");
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ngau_nhien_cung_luc() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let world = Arc::new(world(&app).await);
        for house in &world.houses {
            for variant in &world.variants[..2] {
                post(&app, priced(house, variant, 30, 77)).await;
            }
            let mut body = lot_receipt(house, &world.variants[2], 30, "A", "2097-01-01");
            body["lines"][0]["unit_cost"] = json!({"amount_minor": 13, "currency": "VND"});
            post(&app, body).await;
        }
        for round in 0..6_u64 {
            let works = (0..8_u64).map(|worker| {
                let (app, world) = (app.clone(), world.clone());
                async move {
                    let mut rng = Rng(0x1234_5678_9abc ^ ((round * 1009 + worker * 7919 + 1) << 5));
                    rng.below(3);
                    let mut bad = Vec::new();
                    for n in 0..12 {
                        let tag = format!("{round}-{worker}-{n}");
                        let (what, status, answer) = step(&app, &world, &mut rng, &tag).await;
                        if status >= 500 {
                            bad.push(format!("{status} {what} {answer}"));
                        }
                    }
                    bad
                }
            });
            let bad: Vec<String> = together(works).await.into_iter().flatten().collect();
            audit(&app).await;
            conserve(&app).await;
            assert!(bad.is_empty(), "{bad:#?}");
        }
    })
    .await
    .unwrap();
}
