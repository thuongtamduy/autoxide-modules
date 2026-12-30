//! Sổ lượt dùng dưới một chuỗi ngẫu nhiên bán, huỷ, giao, dời nút; đối chiếu với đơn thật.
use super::*;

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
    buyer: Option<usize>,
    titles: Vec<String>,
    live: bool,
    done: bool,
}

async fn run(seed: u64) {
    TestDatabase::run(async |test| {
        let mut dice = Dice(seed);
        let app = people(builder(test)).build().await.unwrap();
        app.clock().set(at(OPENING));
        let tenant = app.default_tenant();
        // 0 gốc → 1 → 2 → 3; 0 → 4 → 5.
        let plan = [None, Some(0), Some(1), Some(2), Some(0), Some(4)];
        let mut parent: Vec<Option<usize>> = plan.to_vec();
        let mut units: Vec<OrgId> = Vec::new();
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        for up in plan {
            units.push(match up {
                None => OrgTree::insert_root(&write, tenant.id()).await.unwrap(),
                Some(up) => {
                    let unit = OrgId::from_uuid(Uuid::now_v7());
                    OrgTree::insert(&write, tenant.id(), unit, units[up], 12).await.unwrap();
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
        let path = |parent: &[Option<usize>], unit: usize| {
            let mut all = vec![unit];
            while let Some(up) = parent[*all.last().unwrap()] {
                all.push(up);
            }
            all
        };
        let mut sold: Vec<Sold> = Vec::new();
        let mut log = Vec::new();
        for step in 0..45 {
            app.clock().advance(Duration::from_mins(1));
            match dice.roll(10) {
                0..=4 => {
                    let unit = dice.roll(units.len());
                    let path = path(&parent, unit);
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
                    let (status, answer) = call(&app, "boss", "POST", "/orders", Some(body)).await;
                    log.push(format!("{step} sell at {unit} to {buyer:?} code {code}: {status} {}", answer["code"]));
                    if !status.is_success() {
                        assert!(["\"promotions.code_not_usable\"", "\"promotions.offer_changed\""].contains(&answer["code"].to_string().as_str()), "{answer}");
                        continue;
                    }
                    let order = id(&answer["data"]);
                    let seen = get(&app, &format!("/orders/{order}")).await;
                    let titles = seen["discounts"].as_array().unwrap().iter().map(|one| text(&one["label"])).collect();
                    sold.push(Sold { id: order, buyer, titles, live: true, done: false });
                }
                5..=7 => {
                    let open: Vec<usize> = (0..sold.len()).filter(|n| sold[*n].live && !sold[*n].done).collect();
                    if open.is_empty() {
                        continue;
                    }
                    let one = open[dice.roll(open.len())];
                    let uri = format!("/orders/{}", sold[one].id);
                    if dice.roll(3) == 0 {
                        for (what, body) in [("confirm", None), ("ship", Some(json!({}))), ("deliver", Some(json!({})))] {
                            ok(&app, "boss", "POST", &format!("{uri}/{what}"), body).await;
                        }
                        sold[one].done = true;
                        log.push(format!("{step} deliver {one}"));
                    } else {
                        ok(&app, "boss", "POST", &format!("{uri}/cancel"), Some(json!({"reason": "other"}))).await;
                        sold[one].live = false;
                        log.push(format!("{step} cancel {one}"));
                    }
                }
                _ => {
                    let (unit, under) = (1 + dice.roll(units.len() - 1), dice.roll(units.len()));
                    if path(&parent, under).contains(&unit) {
                        continue;
                    }
                    let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
                    OrgTree::move_subtree(&write, tenant.id(), units[unit], units[under], 12).await.unwrap();
                    write.commit().await.unwrap();
                    parent[unit] = Some(under);
                    log.push(format!("{step} move {unit} under {under}"));
                }
            }
            if dice.roll(4) == 0 {
                pass(&app, Duration::from_hours(2)).await;
            }
            drain(&app).await;
            // Mọi chương trình đếm đúng số đơn sống, và không ai quá giới hạn của mình.
            audit_tenant(&tenant).await;
            for (n, (title, program)) in programs.iter().enumerate() {
                let mine: Vec<&Sold> = sold.iter().filter(|one| one.live && one.titles.contains(title)).collect();
                let count = i64::try_from(mine.len()).unwrap();
                let used = counted(&app, program).await.0;
                assert_eq!(used, count, "seed {seed} {title}\n{}", log.join("\n"));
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
        let promoted = sold.iter().filter(|one| !one.titles.is_empty()).count();
        assert!(promoted > 0, "seed {seed}: không đơn nào có khuyến mại");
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
