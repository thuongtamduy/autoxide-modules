//! Cài đặt của các nút dưới một chuỗi ngẫu nhiên đặt, dời nút; đối chiếu với một mô hình viết lại từ hợp đồng.
use super::*;

type Pair = (Option<i64>, Option<i64>);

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
    /// nút → nút cha
    parent: Vec<Option<usize>>,
    own: BTreeMap<usize, Pair>,
}

impl Model {
    fn path(&self, unit: usize) -> Vec<usize> {
        let mut all = vec![unit];
        while let Some(up) = self.parent[*all.last().unwrap()] {
            all.push(up);
        }
        all
    }
    /// Mỗi mục: nút gần nhất có đặt thì thắng.
    fn says(&self, unit: usize) -> Pair {
        let path = self.path(unit);
        let own = || path.iter().filter_map(|one| self.own.get(one));
        (own().find_map(|one| one.0), own().find_map(|one| one.1))
    }
}

async fn run(seed: u64) {
    TestDatabase::run(async |test| {
        let mut dice = Dice(seed);
        let app = people(builder(test)).build().await.unwrap();
        app.clock().set(at(OPENING));
        let tenant = app.default_tenant();
        let mut model = Model {
            parent: vec![None, Some(0), Some(1), Some(2), Some(3), Some(0), Some(5), Some(1)],
            own: BTreeMap::new(),
        };
        let mut units: Vec<OrgId> = Vec::new();
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        for up in &model.parent {
            units.push(match up {
                None => OrgTree::insert_root(&write, tenant.id()).await.unwrap(),
                Some(up) => {
                    let unit = OrgId::from_uuid(Uuid::now_v7());
                    OrgTree::insert(&write, tenant.id(), unit, units[*up], 12).await.unwrap();
                    unit
                }
            });
        }
        write.commit().await.unwrap();
        let mut log = Vec::new();
        for step in 0..24 {
            app.clock().advance(Duration::from_mins(3));
            let unit = dice.roll(units.len());
            if dice.roll(3) > 0 {
                let one = (dice.roll(3) > 0).then(|| 1 + dice.roll(99) as i64);
                let two = (dice.roll(3) > 0).then(|| dice.roll(11) as i64);
                let body = json!({"max_percent": one.map(|n| n.to_string()), "max_codes": two});
                let uri = format!("/promotions/settings/{}", units[unit].as_uuid());
                ok(&app, "boss", "PUT", &uri, Some(body)).await;
                model.own.insert(unit, (one, two));
                log.push(format!("{step} set {unit} {one:?} {two:?}"));
            } else {
                let under = dice.roll(units.len());
                if unit == 0 || model.path(under).contains(&unit) {
                    continue;
                }
                let write =
                    autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
                OrgTree::move_subtree(&write, tenant.id(), units[unit], units[under], 12)
                    .await
                    .unwrap();
                write.commit().await.unwrap();
                model.parent[unit] = Some(under);
                log.push(format!("{step} move {unit} under {under}"));
            }
            for (unit, org) in units.iter().enumerate() {
                let seen = get(&app, &format!("/promotions/settings/{}", org.as_uuid())).await;
                let seen = &seen["effective"];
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
        assert!(log.iter().any(|one| one.contains("move")), "seed {seed}: không dời nút nào");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ngau_nhien() {
    for seed in 0..4 {
        run(seed).await;
    }
}
