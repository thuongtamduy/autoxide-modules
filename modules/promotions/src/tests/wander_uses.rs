//! sổ lượt dùng dưới một chuỗi ngẫu nhiên bán, huỷ, giao, tách, gộp; đối chiếu với đơn thật.
use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;

use super::*;

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % sides as u64) as usize
    }
}

struct Sold {
    id: String,
    unit: usize,
    buyer: Option<usize>,
    titles: Vec<String>,
    live: bool,
    done: bool,
}

async fn run(seed: u64) {
    TestDatabase::run(async |test| {
        let mut dice = Dice(seed);
        let mut builder = builder(test).tenant("acme").principal_in("acme", "boss", boss()).publish_users();
        for place in ["s0", "s1", "s2"] {
            builder = builder.placement(place);
        }
        let app = builder.build().await.unwrap();
        app.clock().set(at(OPENING));
        let acme = app.tenant("acme").await.unwrap();
        // 0 gốc → 1 → 2 → 3; 0 → 4 → 5.
        let plan = [None, Some(0), Some(1), Some(2), Some(0), Some(4)];
        let mut parent: Vec<Option<usize>> = plan.to_vec();
        let mut units: Vec<OrgId> = Vec::new();
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        for up in plan {
            units.push(match up {
                None => OrgTree::insert_root(&write, acme.id()).await.unwrap(),
                Some(up) => {
                    let unit = OrgId::from_uuid(Uuid::now_v7());
                    OrgTree::insert(&write, acme.id(), unit, units[up], 12).await.unwrap();
                    unit
                }
            });
        }
        write.commit().await.unwrap();
        settle_in(&app, units[0].as_uuid(), json!({"max_codes": 10})).await;
        let (mut goods, mut buyers, mut programs) = (Vec::new(), Vec::new(), Vec::new());
        for (n, unit) in units.iter().enumerate() {
            goods.push(goods_at(&app, &format!("DV{n}"), 100_000, Some(*unit), json!({"kind": "service"})).await.1);
            let body = json!({"org_id": unit.as_uuid(), "name": "mot", "email": format!("m{n}@example.com")});
            buyers.push(id(&ok(&app, "boss", "POST", "/customers", Some(body)).await));
            let off = json!({"kind": "amount", "percent": null, "amount_minor": 1_000 + n});
            programs.push((format!("T{n}"), runs_at(&app, unit.as_uuid(), json!({"title": format!("T{n}"), "benefit": off, "max_uses": 4, "max_uses_per_buyer": if n % 2 == 0 { json!(2) } else { json!(null) }})).await));
            let code = runs_at(&app, unit.as_uuid(), json!({"title": format!("C{n}"), "benefit": off, "trigger": "code", "first_order": n % 3 == 0})).await;
            let body = json!({"program_id": code, "code": format!("MA{n}"), "terms": {"max_uses": 3}});
            ok(&app, "boss", "POST", "/promotions/codes", Some(body)).await;
            programs.push((format!("C{n}"), code));
        }
        let mut names: BTreeMap<usize, String> = BTreeMap::from([(0, "boss".to_owned())]);
        let path = |parent: &[Option<usize>], unit: usize| {
            let mut all = vec![unit];
            while let Some(up) = parent[*all.last().unwrap()] {
                all.push(up);
            }
            all
        };
        let mut sold: Vec<Sold> = Vec::new();
        let (mut used, mut log, mut made) = (Vec::new(), Vec::new(), 0);
        for step in 0..45 {
            app.clock().advance(Duration::from_mins(1));
            let last = step >= 40;
            match if last { 9 } else { dice.roll(10) } {
                0..=4 => {
                    let unit = dice.roll(units.len());
                    let path = path(&parent, unit);
                    let who = &names[path.last().unwrap()];
                    let buyer = (dice.roll(3) > 0).then(|| path[dice.roll(path.len())]);
                    let code = path[dice.roll(path.len())];
                    let mut body = json!({"key": format!("k{step}"), "org_id": units[unit].as_uuid(), "name": "Ada Example", "phone": "0912345678",
                        "lines": [{"variant_id": goods[unit], "quantity": 1}], "payment_method": "cod"});
                    if let Some(buyer) = buyer {
                        body["customer_id"] = json!(buyers[buyer]);
                    }
                    if dice.roll(2) == 0 {
                        body["discount_codes"] = json!([format!("MA{code}")]);
                    }
                    let (status, answer) = call(&app, who, "POST", "/orders", Some(body)).await;
                    log.push(format!("{step} sell at {unit} to {buyer:?} code {code}: {status} {}", answer["code"]));
                    if !status.is_success() {
                        assert!(["\"promotions.code_not_usable\"", "\"promotions.offer_changed\""].contains(&answer["code"].to_string().as_str()), "{answer}");
                        continue;
                    }
                    let order = id(&answer["data"]);
                    let seen = ok(&app, who, "GET", &format!("/orders/{order}"), None).await;
                    let titles = seen["discounts"].as_array().unwrap().iter().map(|one| text(&one["label"])).collect();
                    sold.push(Sold { id: order, unit, buyer, titles, live: true, done: false });
                }
                5 | 6 => {
                    let open: Vec<usize> = (0..sold.len()).filter(|n| sold[*n].live && !sold[*n].done).collect();
                    if open.is_empty() {
                        continue;
                    }
                    let one = open[dice.roll(open.len())];
                    let who = &names[path(&parent, sold[one].unit).last().unwrap()];
                    let uri = format!("/orders/{}", sold[one].id);
                    if dice.roll(3) == 0 {
                        for (what, body) in [("confirm", None), ("ship", Some(json!({}))), ("deliver", Some(json!({})))] {
                            ok(&app, who, "POST", &format!("{uri}/{what}"), body).await;
                        }
                        sold[one].done = true;
                        log.push(format!("{step} deliver {one}"));
                    } else {
                        ok(&app, who, "POST", &format!("{uri}/cancel"), Some(json!({"reason": "other"}))).await;
                        sold[one].live = false;
                        log.push(format!("{step} cancel {one}"));
                    }
                }
                7 | 8 => {
                    let unit = 1 + dice.roll(units.len() - 1);
                    if parent[unit].is_none() || used.contains(&unit) {
                        continue;
                    }
                    let from = path(&parent, unit);
                    let from = names[from.last().unwrap()].clone();
                    let from = if from == "boss" { "acme".to_owned() } else { from };
                    let name: &'static str = Box::leak(format!("t{made}").into_boxed_str());
                    made += 1;
                    let place = format!("s{}", dice.roll(3));
                    match app.split_tenant(&from, units[unit], name, &place).await {
                        Ok(tenant) => {
                            app.users().set(name, boss().in_tenant(tenant.id()));
                            names.insert(unit, name.to_owned());
                            used.push(unit);
                            parent[unit] = None;
                            log.push(format!("{step} split {unit}"));
                        }
                        Err(why) => log.push(format!("{step} split {unit}: {why}")),
                    }
                }
                _ => {
                    let roots: Vec<usize> = names.keys().copied().filter(|one| *one != 0).collect();
                    if roots.is_empty() {
                        continue;
                    }
                    let one = roots[dice.roll(roots.len())];
                    let under = if last { 0 } else { dice.roll(units.len()) };
                    let to = *path(&parent, under).last().unwrap();
                    if to == one {
                        continue;
                    }
                    let to = if to == 0 { "acme".to_owned() } else { names[&to].clone() };
                    match app.merge_tenant(&names[&one].clone(), &to, units[under]).await {
                        Ok(_) => {
                            names.remove(&one);
                            parent[one] = Some(under);
                            log.push(format!("{step} merge {one} under {under}"));
                        }
                        Err(why) => {
                            assert!(!last, "{why}");
                            log.push(format!("{step} merge {one} under {under}: {why}"));
                        }
                    }
                }
            }
            if dice.roll(4) == 0 {
                pass(&app, Duration::from_hours(2)).await;
            }
            drain(&app).await;
            // Từng khách khớp trong sổ của nó, và không chương trình nào đếm thiếu một đơn sống.
            for (unit, who) in &names {
                let slug = if who == "boss" { "acme" } else { who };
                audit_tenant(&app.tenant(slug).await.unwrap()).await;
                for (n, (title, program)) in programs.iter().enumerate() {
                    if path(&parent, n / 2).last() != Some(unit) {
                        continue;
                    }
                    let seen = ok(&app, who, "GET", &format!("/promotions/programs/{program}"), None).await;
                    let mine: Vec<&Sold> = sold.iter().filter(|one| one.live && one.titles.contains(title)).collect();
                    let count = i64::try_from(mine.len()).unwrap();
                    let counted = minor(&seen, "used_count");
                    let whole = names.len() == 1;
                    assert!(counted == count || (!whole && counted > count), "seed {seed} {title}: đếm {counted}, đơn sống {count}\n{}", log.join("\n"));
                    let mut each: BTreeMap<usize, usize> = BTreeMap::new();
                    for one in &mine {
                        if let Some(buyer) = one.buyer {
                            *each.entry(buyer).or_default() += 1;
                        }
                    }
                    let most = if title.starts_with('C') { if n / 2 % 3 == 0 { 1 } else { 3 } } else if n / 2 % 2 == 0 { 2 } else { 4 };
                    assert!(each.values().all(|count| *count <= most), "seed {seed} {title}: {each:?}\n{}", log.join("\n"));
                }
            }
        }
        assert_eq!(names.len(), 1, "gộp hết về");
        let promoted = sold.iter().filter(|one| !one.titles.is_empty()).count();
        eprintln!("seed {seed}: {} đơn, {promoted} có khuyến mại\n{}", sold.len(), log.join("\n"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ngau_nhien_1() {
    for seed in 30..32 {
        run(seed).await;
    }
}
#[tokio::test]
async fn ngau_nhien_2() {
    for seed in 40..42 {
        run(seed).await;
    }
}
#[tokio::test]
async fn ngau_nhien_3() {
    for seed in 50..52 {
        run(seed).await;
    }
}
