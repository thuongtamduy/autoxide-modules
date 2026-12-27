//! cài đặt của các nút dưới một chuỗi ngẫu nhiên đặt, tách, gộp, dời; đối chiếu với một mô hình viết lại từ hợp đồng.
use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;

use super::*;

type Pair = (Option<i64>, Option<i64>);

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

#[derive(Clone, Debug, Default)]
struct Model {
    /// nút → nút cha (trong khách của nó)
    parent: BTreeMap<usize, Option<usize>>,
    own: BTreeMap<usize, Pair>,
    /// khách (nút gốc) → bản chép, gần trước
    copies: BTreeMap<usize, Vec<Pair>>,
}

impl Model {
    fn path(&self, unit: usize) -> Vec<usize> {
        let mut all = vec![unit];
        while let Some(up) = self.parent[all.last().unwrap()] {
            all.push(up);
        }
        all
    }
    fn root(&self, unit: usize) -> usize {
        *self.path(unit).last().unwrap()
    }
    fn chain(&self, unit: usize) -> Vec<Pair> {
        let path = self.path(unit);
        let mut all: Vec<Pair> =
            path.iter().map(|one| self.own.get(one).copied().unwrap_or_default()).collect();
        all.extend(self.copies.get(path.last().unwrap()).into_iter().flatten());
        all
    }
    fn says(&self, unit: usize) -> Pair {
        let chain = self.chain(unit);
        (chain.iter().find_map(|one| one.0), chain.iter().find_map(|one| one.1))
    }
    fn split(&mut self, unit: usize) {
        let above = self.chain(unit)[1..].to_vec();
        self.parent.insert(unit, None);
        self.copies.insert(unit, above);
    }
    fn merge(&mut self, root: usize, under: usize) {
        let above = self.says(under);
        let kept = self.copies.remove(&root).unwrap_or_default();
        let own = self.own.entry(root).or_default();
        if own.0.is_none() && above.0.is_none() {
            own.0 = kept.iter().find_map(|one| one.0);
        }
        if own.1.is_none() && above.1.is_none() {
            own.1 = kept.iter().find_map(|one| one.1);
        }
        self.parent.insert(root, Some(under));
    }
}

async fn run(seed: u64, moves: bool) {
    TestDatabase::run(async |test| {
        let mut dice = Dice(seed);
        let mut builder = builder(test)
            .tenant("acme")
            .tenant_dedicated("other")
            .principal_in("acme", "acme", boss())
            .principal_in("other", "other", boss())
            .publish_users();
        for place in ["s0", "s1", "s2", "s3"] {
            builder = builder.placement(place);
        }
        let app = builder.build().await.unwrap();
        app.clock().set(at(OPENING));
        let mut model = Model::default();
        let mut units: Vec<OrgId> = Vec::new();
        // 0: acme; 1..=7 dưới nó; 8: other; 9 dưới 8.
        let plan =
            [None, Some(0), Some(1), Some(2), Some(3), Some(0), Some(5), Some(1), None, Some(8)];
        let mut names: BTreeMap<usize, String> = BTreeMap::new();
        for (n, up) in plan.iter().enumerate() {
            let slug = if n < 8 { "acme" } else { "other" };
            let tenant = app.tenant(slug).await.unwrap();
            let write =
                autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
            let unit = match up {
                None => {
                    names.insert(n, slug.to_owned());
                    OrgTree::insert_root(&write, tenant.id()).await.unwrap()
                }
                Some(up) => {
                    let unit = OrgId::from_uuid(Uuid::now_v7());
                    OrgTree::insert(&write, tenant.id(), unit, units[*up], 12).await.unwrap();
                    unit
                }
            };
            write.commit().await.unwrap();
            units.push(unit);
            model.parent.insert(n, *up);
        }
        let mut log = Vec::new();
        let (mut made, mut used) = (0, Vec::new());
        for step in 0..16 {
            app.clock().advance(Duration::from_mins(3));
            match dice.roll(if moves { 9 } else { 8 }) {
                0..=3 => {
                    let unit = dice.roll(units.len());
                    let who = names[&model.root(unit)].clone();
                    let one = (dice.roll(3) > 0).then(|| 1 + dice.roll(99) as i64);
                    let two = (dice.roll(3) > 0).then(|| dice.roll(11) as i64);
                    let body = json!({"max_percent": one.map(|n| n.to_string()), "max_codes": two});
                    ok(
                        &app,
                        &who,
                        "PUT",
                        &format!("/promotions/settings/{}", units[unit].as_uuid()),
                        Some(body),
                    )
                    .await;
                    model.own.insert(unit, (one, two));
                    if model.parent[&unit].is_none() {
                        model.copies.remove(&unit);
                    }
                    log.push(format!("{step} set {unit} {one:?} {two:?}"));
                }
                4 | 5 => {
                    let unit = dice.roll(units.len());
                    if model.parent[&unit].is_none() || used.contains(&unit) {
                        continue;
                    }
                    let from = names[&model.root(unit)].clone();
                    let name: &'static str = Box::leak(format!("t{made}").into_boxed_str());
                    made += 1;
                    let place = format!("s{}", dice.roll(4));
                    let before: Vec<Pair> = (0..units.len()).map(|one| model.says(one)).collect();
                    match app.split_tenant(&from, units[unit], name, &place).await {
                        Ok(tenant) => {
                            app.users().set(name, boss().in_tenant(tenant.id()));
                            names.insert(unit, name.to_owned());
                            used.push(unit);
                            model.split(unit);
                            let after: Vec<Pair> =
                                (0..units.len()).map(|one| model.says(one)).collect();
                            assert_eq!(before, after, "mô hình");
                            log.push(format!("{step} split {unit} -> {place}"));
                        }
                        Err(why) => log.push(format!("{step} split {unit} -> {place}: {why}")),
                    }
                }
                6 | 7 => {
                    let roots: Vec<usize> =
                        names.keys().copied().filter(|one| *one != 0 && *one != 8).collect();
                    if roots.is_empty() {
                        continue;
                    }
                    let one = roots[dice.roll(roots.len())];
                    let under = dice.roll(units.len());
                    if model.root(under) == one {
                        continue;
                    }
                    let to = names[&model.root(under)].clone();
                    match app.merge_tenant(&names[&one].clone(), &to, units[under]).await {
                        Ok(_) => {
                            names.remove(&one);
                            model.merge(one, under);
                            log.push(format!("{step} merge {one} under {under}"));
                        }
                        Err(why) => log.push(format!("{step} merge {one} under {under}: {why}")),
                    }
                }
                _ => {
                    let (unit, under) = (dice.roll(units.len()), dice.roll(units.len()));
                    if model.parent[&unit].is_none()
                        || model.root(unit) != model.root(under)
                        || model.path(under).contains(&unit)
                    {
                        continue;
                    }
                    let tenant = app.tenant(&names[&model.root(unit)]).await.unwrap();
                    let write = autoxide_testkit::all_tenants(tenant.database())
                        .begin_write()
                        .await
                        .unwrap();
                    OrgTree::move_subtree(&write, tenant.id(), units[unit], units[under], 12)
                        .await
                        .unwrap();
                    write.commit().await.unwrap();
                    model.parent.insert(unit, Some(under));
                    pass(&app, Duration::from_days(1)).await;
                    log.push(format!("{step} move {unit} under {under}"));
                }
            }
            drain(&app).await;
            for unit in 0..units.len() {
                let who = &names[&model.root(unit)];
                let uri = format!("/promotions/settings/{}", units[unit].as_uuid());
                let seen = ok(&app, who, "GET", &uri, None).await["effective"].clone();
                let (percent, codes) = model.says(unit);
                let expected = (json!(percent.map(|n| n.to_string())), json!(codes.unwrap_or(1)));
                assert_eq!(
                    (seen["max_percent"].clone(), seen["max_codes"].clone()),
                    expected,
                    "seed {seed} nút {unit}\n{}\n{model:?}",
                    log.join("\n")
                );
            }
        }
        eprintln!("seed {seed}\n{}", log.join("\n"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ngau_nhien_1() {
    for seed in 0..2 {
        run(seed, false).await;
    }
}
#[tokio::test]
async fn ngau_nhien_2() {
    for seed in 100..102 {
        run(seed, true).await;
    }
}
#[tokio::test]
async fn ngau_nhien_3() {
    for seed in 300..302 {
        run(seed, false).await;
    }
}
