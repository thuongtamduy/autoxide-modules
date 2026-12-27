//! Giá đã hiện thì đặt được, dù hồ sơ gộp, xoá, nhánh tách, gộp, event tới chậm. Đi tuần tự nên không ai giành lượt của ai: `offer_changed` là lỗi.
use autoxide_kernel::access::Principal;
use autoxide_kernel::privacy::Subject;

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

/// Người mua đăng nhập: xem giá rồi đặt đúng tổng đó.
async fn buys(
    app: &TestApp,
    who: &str,
    goods: &str,
    key: &str,
    codes: &[String],
    log: &[String],
) -> Option<String> {
    let line = json!({"variant_id": goods, "quantity": 1});
    ok(app, who, "POST", "/orders/cart/lines", Some(line)).await;
    let quote =
        ok(app, who, "POST", "/orders/checkout/quote", Some(json!({"discount_codes": codes})))
            .await;
    let refused: Vec<String> =
        quote["refused_codes"].as_array().unwrap().iter().map(|one| text(&one["code"])).collect();
    let codes: Vec<&String> = codes.iter().filter(|code| !refused.contains(code)).collect();
    let quote =
        ok(app, who, "POST", "/orders/checkout/quote", Some(json!({"discount_codes": codes})))
            .await;
    assert_eq!(quote["refused_codes"], json!([]));
    let order = json!({"checkout_key": key, "expected_total_minor": quote["total_minor"], "name": "Ada Example", "email": "ada@example.com",
        "phone": "0912 345 678", "payment_method": "cod", "discount_codes": codes});
    let (status, answer) = call(app, who, "POST", "/orders/checkout", Some(order)).await;
    assert!(
        status.is_success(),
        "{who} thấy {} mà đặt thì {answer}\n{}",
        quote["discounts"],
        log.join("\n")
    );
    Some(id(&answer["data"]["order"]))
}

/// Số đếm khớp với lượt; không tài khoản nào, và không hồ sơ nào chưa từng nhận hồ sơ khác, quá giới hạn mỗi người hay quá một "đơn đầu tiên".
async fn checked(tenant: &TenantContext, grown: &[Uuid]) {
    let read = tenant.db().read_latest();
    let uses = read.find::<Use>().order_asc(Use::ID).all().await.unwrap();
    let uses: Vec<Use> =
        uses.into_iter().filter(|one| one.status != use_status::RELEASED).collect();
    let programs = read.find::<Program>().all().await.unwrap();
    let mut firsts: BTreeMap<Uuid, std::collections::BTreeSet<Uuid>> = BTreeMap::new();
    for program in &programs {
        let own: Vec<&Use> = uses.iter().filter(|one| one.program_id == program.id).collect();
        assert_eq!(program.used_count, i64::try_from(own.len()).unwrap());
        assert_eq!(program.used_minor, own.iter().map(|one| one.amount_minor).sum::<i64>());
        assert!(program.max_uses.is_none_or(|most| program.used_count <= most));
        assert!(program.budget_minor.is_none_or(|most| program.used_minor <= most));
        let mut each: BTreeMap<Uuid, i64> = BTreeMap::new();
        for one in own {
            let customer = one.customer_id.filter(|id| !grown.contains(id));
            for who in [customer, one.user_id].into_iter().flatten() {
                *each.entry(who).or_default() += 1;
                if program.first_order {
                    firsts.entry(who).or_default().insert(one.order_id);
                }
            }
        }
        let most = crate::offers::load::per_buyer(program);
        assert!(
            most.is_none_or(|most| each.values().all(|count| *count <= most)),
            "{} {each:?}",
            program.title
        );
    }
    assert!(firsts.values().all(|orders| orders.len() <= 1), "{firsts:?}");
    for code in read.find::<Code>().all().await.unwrap() {
        let own = uses.iter().filter(|one| one.code_id == Some(code.id)).count();
        assert_eq!(code.used_count, i64::try_from(own).unwrap());
        assert!(code.max_uses.is_none_or(|most| code.used_count <= most));
    }
}

async fn run(seed: u64) {
    TestDatabase::run(async |test| {
        let mut dice = Dice(seed);
        let app = builder(test).tenant("acme").placement("spare").principal_in("acme", "boss", boss())
            .user_in("acme", "lan", LAN, &[]).user_in("acme", "minh", MINH, &[]).publish_users().build().await.unwrap();
        app.clock().set(at(OPENING));
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned().plant(&acme).await;
        let root = tree.root.as_uuid();
        settle_in(&app, root, json!({"max_codes": 10})).await;
        let goods = goods_at(&app, "DV", 200_000, None, json!({"kind": "service"})).await.1;
        let mut grown: Vec<Uuid> = Vec::new();
        let mut codes = Vec::new();
        let some = |yes: bool, value: Value| if yes { value } else { Value::Null };
        for n in 0..10 {
            let first = n % 3 == 0;
            let change = json!({"title": format!("T{n}"), "benefit": {"kind": "amount", "percent": null, "amount_minor": 1_000 + n * 137}, "first_order": first,
                "max_uses": some(n % 4 == 1, json!(3)), "max_uses_per_buyer": some(n % 5 == 2, json!(1 + n % 2)), "budget_minor": some(n == 4 || n == 9, json!(7_000)),
                "exclusive": n == 6, "listed": n % 2 == 0, "trigger": if n < 4 { "automatic" } else { "code" }});
            let org = if n == 5 || n == 3 { tree.b } else { tree.root };
            let program = runs_at(&app, org.as_uuid(), change).await;
            if n >= 4 {
                for k in 0..2 {
                    let code = format!("MA{n}K{k}");
                    let terms = json!({"max_uses": some(k == 1, json!(2)), "max_uses_per_buyer": some(n % 2 == 0, json!(1))});
                    let body = json!({"program_id": program, "code": code, "terms": terms});
                    ok(&app, "boss", "POST", "/promotions/codes", Some(body)).await;
                    codes.push(code);
                }
            }
        }
        let mut people: Vec<String> = Vec::new();
        for n in 0..4 {
            let org = if n == 0 { tree.b.as_uuid() } else { root };
            let body = json!({"org_id": org, "name": "mot", "email": format!("m{n}@example.com")});
            people.push(id(&ok(&app, "boss", "POST", "/customers", Some(body)).await));
        }
        let (mut orders, mut log, mut away, mut splits, mut sold, mut offered): (Vec<String>, Vec<String>, bool, usize, usize, usize) = Default::default();
        for step in 0..70 {
            app.clock().advance(Duration::from_mins(3));
            let typed: Vec<String> = (0..dice.roll(4)).map(|_| codes[dice.roll(codes.len())].clone()).collect();
            match dice.roll(14) {
                0..=3 => {
                    let who = ["lan", "minh"][dice.roll(2)];
                    let order = buys(&app, who, &goods, &format!("w{step}"), &typed, &log).await;
                    log.push(format!("{step} {who} mua với {typed:?}: {order:?}"));
                    orders.extend(order);
                    sold += 1;
                }
                4..=7 => {
                    let org = [tree.root, tree.b][dice.roll(2)];
                    let buyer = (dice.roll(5) > 0).then(|| people[dice.roll(people.len())].clone());
                    let mut left = typed.clone();
                    // Nhân viên bỏ mã bị từ chối tới khi đặt được; hết mã mà vẫn không được là lỗi.
                    loop {
                        let body = json!({"key": format!("s{step}x{}", left.len()), "org_id": org.as_uuid(), "customer_id": buyer, "name": "Ada Example", "phone": "0912345678",
                            "lines": [{"variant_id": goods, "quantity": 1}], "payment_method": "cod", "discount_codes": left});
                        let (status, answer) = call(&app, "boss", "POST", "/orders", Some(body)).await;
                        assert!(answer["code"] != "promotions.offer_changed", "{buyer:?} {left:?}\n{}", log.join("\n"));
                        if status.is_success() {
                            orders.push(id(&answer["data"]));
                            log.push(format!("{step} nhân viên bán {buyer:?} với {left:?}"));
                            sold += 1;
                            offered += usize::from(!left.is_empty());
                            break;
                        }
                        // Trần dò mã: nghỉ một giờ.
                        if status.as_u16() == 429 {
                            app.clock().advance(Duration::from_mins(61));
                            continue;
                        }
                        assert!(left.pop().is_some(), "không đặt được: {answer}\n{}", log.join("\n"));
                    }
                }
                8 | 9 if !orders.is_empty() => {
                    let order = orders.swap_remove(dice.roll(orders.len()));
                    let steps: &[&str] = if dice.roll(3) == 0 { &["confirm", "ship", "deliver"] } else { &["cancel"] };
                    for what in steps {
                        let body = match *what { "cancel" => Some(json!({"reason": "other"})), "confirm" => None, _ => Some(json!({})) };
                        let (status, answer) = call(&app, "boss", "POST", &format!("/orders/{order}/{what}"), body).await;
                        assert!(status.is_success() || status.as_u16() == 404 || status.as_u16() == 409, "{answer}");
                    }
                    log.push(format!("{step} {steps:?} {order}"));
                }
                10 if people.len() > 2 => {
                    let gone = people.swap_remove(dice.roll(people.len()));
                    let stays = people[dice.roll(people.len())].clone();
                    let merge = json!({"source_id": gone, "source_version": "*"});
                    let (status, _) = call(&app, "boss", "POST", &format!("/customers/{stays}/merge"), Some(merge)).await;
                    log.push(format!("{step} gộp {gone} vào {stays}: {status}"));
                    grown.push(uuid(&stays));
                }
                11 => {
                    let who = ["lan", "minh"][dice.roll(2)];
                    let me = ok(&app, who, "PATCH", "/customers/me", Some(json!({"name": who}))).await;
                    let me = id(&me);
                    match dice.roll(4) {
                        0 => {
                            ok(&app, "boss", "DELETE", &format!("/customers/{me}"), None).await;
                            people.retain(|one| *one != me);
                            log.push(format!("{step} xoá hồ sơ {who} {me}"));
                        }
                        1 => {
                            app.modules().personal_data().subjects().erase(&acme, &Subject::Contact(uuid(&me))).await.unwrap();
                            people.retain(|one| *one != me);
                            log.push(format!("{step} {who} đòi xoá dữ liệu {me}"));
                        }
                        _ => {
                            if !people.contains(&me) {
                                people.push(me.clone());
                            }
                            log.push(format!("{step} {who} có hồ sơ {me}"));
                        }
                    }
                }
                12 => {
                    let made = id(&ok(&app, "boss", "POST", "/customers", Some(json!({"org_id": root, "name": "moi", "email": format!("n{step}@example.com")}))).await);
                    people.push(made);
                }
                13 if !away && splits == 0 => {
                    drain(&app).await;
                    // Nhánh B tách đi rồi về: đơn đi, lượt ở lại; hồ sơ, chương trình của B đi.
                    app.split_tenant("acme", tree.b, "acme-b", "spare").await.unwrap();
                    away = true;
                    splits += 1;
                    log.push(format!("{step} tách B"));
                    // Lúc B ở ngoài thì bán ở gốc.
                    for n in 0..4 {
                        let who = ["lan", "minh"][n % 2];
                        let order = buys(&app, who, &goods, &format!("a{step}x{n}"), &typed, &log).await;
                        orders.extend(order);
                        sold += 1;
                    }
                    if dice.roll(2) == 0 {
                        drain(&app).await;
                    }
                    app.merge_tenant("acme-b", "acme", tree.root).await.unwrap();
                    log.push(format!("{step} gộp B về"));
                }
                _ => {
                    drain(&app).await;
                    away = false;
                }
            }
        }
        drain(&app).await;
        pass(&app, Duration::from_days(1)).await;
        crate::jobs::check_all(&service(&app), &acme).await.unwrap();
        checked(&acme, &grown).await;
        assert!(sold > 0 && offered > 0, "seed {seed}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ngau_nhien_a() {
    for seed in 100..102 {
        run(seed).await;
    }
}
#[tokio::test]
async fn ngau_nhien_b() {
    for seed in 200..202 {
        run(seed).await;
    }
}
#[tokio::test]
async fn ngau_nhien_c() {
    for seed in 300..302 {
        run(seed).await;
    }
}
