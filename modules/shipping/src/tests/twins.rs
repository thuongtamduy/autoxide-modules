//! Mô hình của hai khách trùng mã vận đơn: tạm nghỉ, chỉ đọc, huỷ kiện, gửi đôi, gửi lại, ký nhầm khoá, theo hạt giống. Mỗi tin được dựng từ MỘT kiện thật, nên biết
//! chắc nó phải ở đâu: không vào kiện khác, không sang khách kia, không làm hai lần, và cuối cùng thì phải làm xong.

use super::shop::{Shop, next_code, packed, rows, shop_as, turn};
use super::*;
use crate::entity::History;

struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 =
            self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }
}

/// Một kiện, đúng là vận đơn `code` của khách thứ `keeper`.
struct Real {
    id: Uuid,
    keeper: usize,
    code: String,
}

struct Said {
    name: String,
    /// Mã tin: hai khách có thể dùng chung một mã, với cùng nội dung.
    event: String,
    body: Value,
    real: usize,
}

struct Shopkeeper {
    who: &'static str,
    slug: &'static str,
    tenant: TenantContext,
    hook: String,
    shops: Vec<Shop>,
    open: &'static str,
}

struct World {
    app: TestApp,
    keepers: Vec<Shopkeeper>,
    reals: Vec<Real>,
    said: Vec<Said>,
    log: Vec<String>,
}

impl World {
    async fn mode(&mut self, which: usize, mode: &'static str) {
        let keeper = &mut self.keepers[which];
        if keeper.open == mode {
            return;
        }
        match keeper.open {
            "ro" => self.app.set_read_only(keeper.slug, false).await.unwrap(),
            "active" => {}
            _ => turn(&self.app, &keeper.tenant, "active").await,
        }
        match mode {
            "ro" => self.app.set_read_only(keeper.slug, true).await.unwrap(),
            "active" => {}
            _ => turn(&self.app, &keeper.tenant, mode).await,
        }
        keeper.open = mode;
        self.log.push(format!("{} {mode}", keeper.slug));
    }
    async fn pack(&mut self, which: usize, place: usize, code: &str, given: bool) {
        let keeper = &self.keepers[which];
        if keeper.open != "active"
            || self.reals.iter().any(|real| real.keeper == which && real.code == code)
        {
            return;
        }
        if given {
            next_code(&self.app, code);
        }
        let shop = &keeper.shops[place];
        let (_, parcel) = packed(&self.app, keeper.who, shop, (!given).then_some(code)).await;
        assert_eq!(parcel["tracking_code"], code);
        self.log.push(format!("P{} {code} hãng={given} {}", self.reals.len(), keeper.slug));
        let id = uuid(&id(&parcel));
        self.reals.push(Real { id, keeper: which, code: code.to_owned() });
    }
    /// Huỷ kiện có mã hãng trả; hãng vẫn có thể nói về nó sau đó, và nó vẫn là kiện của mã đó.
    async fn cancel(&mut self, which: usize) {
        let keeper = &self.keepers[self.reals[which].keeper];
        let uri = format!("/shipping/parcels/{}/cancel", self.reals[which].id);
        let body = json!({"note": "thôi"});
        let (status, _) = call(&self.app, keeper.who, "POST", &uri, Some(body)).await;
        if status.is_success() {
            self.log.push(format!("huỷ P{which}"));
        }
    }
    async fn send(&mut self, which: usize, twice: bool) -> Result<(), String> {
        let (real, body) = (self.said[which].real, &self.said[which].body);
        let keeper = &self.keepers[self.reals[real].keeper];
        let one = send(&self.app, &keeper.hook, keeper.tenant.id(), body);
        let (status, answer) = if twice {
            let again = send(&self.app, &keeper.hook, keeper.tenant.id(), body);
            tokio::join!(one, again).0
        } else {
            one.await
        };
        // Khách đang nghỉ hay chỉ đọc thì hãng được bảo là chưa nhận.
        let expected = match keeper.open {
            "suspended" => (403, json!("tenant_suspended")),
            "ro" => (403, json!("tenant_read_only")),
            _ => (200, Value::Null),
        };
        if (status.as_u16(), answer["code"].clone()) != expected {
            return Err(format!("{status} {answer}"));
        }
        self.log.push(format!("gửi {} (P{real}) đôi={twice}", self.said[which].name));
        Ok(())
    }
    /// Tin gửi tới địa chỉ của khách này, ký bằng khoá của khách kia.
    async fn send_wrong(&mut self, which: usize) -> Result<(), String> {
        let owner = self.reals[self.said[which].real].keeper;
        let (keeper, other) = (&self.keepers[owner], &self.keepers[1 - owner]);
        for (hook, signer) in [(&keeper.hook, other), (&other.hook, keeper)] {
            let body = &self.said[which].body;
            let (status, answer) = send(&self.app, hook, signer.tenant.id(), body).await;
            // Khách của địa chỉ đang nghỉ thì chưa ai xem chữ ký.
            if !matches!(status.as_u16(), 401 | 403) {
                return Err(format!("ký nhầm khoá mà {status} {answer}"));
            }
        }
        self.log.push(format!("ký nhầm {}", self.said[which].name));
        Ok(())
    }
    /// Tin chỉ ở đúng khách, đúng kiện của nó, nhiều nhất một lần. Trả số lần của từng tin.
    async fn look(&self) -> Result<Vec<usize>, String> {
        let mut counts = vec![0; self.said.len()];
        for (index, keeper) in self.keepers.iter().enumerate() {
            let read = keeper.tenant.db().read_latest();
            let find = read.find::<History>();
            let find = find.filter(History::CREATED_BY_KIND.eq("carrier".to_owned()));
            for row in find.all().await.unwrap() {
                let name = row.place.unwrap_or_default();
                let which = self.said.iter().position(|said| said.name == name).unwrap();
                counts[which] += 1;
                let real = &self.reals[self.said[which].real];
                if (real.id, real.keeper) != (row.parcel_id, index) {
                    return Err(format!("{name} ghi vào kiện khác"));
                }
                if counts[which] > 1 {
                    return Err(format!("{name} ghi hai lần"));
                }
            }
        }
        Ok(counts)
    }
}

async fn model(test: &TestDatabase, seed: u64) -> Result<(), String> {
    let app = builder(test)
        .tenant("acme")
        .tenant("big")
        .user_in("acme", "boss", BOSS, &everything())
        .user_in("big", "chief", BOSS, &everything())
        .build()
        .await
        .unwrap();
    app.clock().set(at("2026-12-20T03:00:00Z"));
    born_earlier(&app).await;
    let mut keepers = Vec::new();
    for (who, slug) in [("boss", "acme"), ("chief", "big")] {
        let tenant = app.tenant(slug).await.unwrap();
        let tree = Tree::plant(&tenant).await;
        let mut shops = Vec::new();
        for (org, name) in [(tree.a, "A"), (tree.b, "B")] {
            shops.push(shop_as(&app, who, org.as_uuid(), name).await);
        }
        let hook = hook_of(&app, who).await;
        keepers.push(Shopkeeper { who, slug, tenant, hook, shops, open: "active" });
    }
    let mut world = World { app, keepers, reals: Vec::new(), said: Vec::new(), log: Vec::new() };
    let done = steps(&mut world, seed).await;
    let mut left = Vec::new();
    for keeper in &world.keepers {
        left.push((keeper.slug, rows(&keeper.tenant).await));
    }
    done.map_err(|what| format!("hạt {seed}: {what}\n  {}\n  {left:?}", world.log.join("; ")))
}

async fn steps(world: &mut World, seed: u64) -> Result<(), String> {
    let mut dice = Dice(seed * 7919 + 17);
    // Hai khách cùng có mã X1 ngay từ đầu.
    for which in [0, 1] {
        world.pack(which, dice.roll(2) as usize, "X1", dice.roll(2) == 0).await;
    }
    for turn_no in 0..36_u64 {
        world.app.clock().advance(Duration::from_mins(12));
        match dice.roll(20) {
            0..=4 => {
                let code = ["X2", "X3", "X4"][dice.roll(3) as usize];
                let (which, place) = (dice.roll(2) as usize, dice.roll(2) as usize);
                let given = dice.roll(2) == 0;
                world.pack(which, place, code, given).await;
            }
            5..=9 => {
                let real = dice.roll(world.reals.len() as u64) as usize;
                let name = format!("m{turn_no}");
                let now = world.app.clock().run(async { Timestamp::now() }).await;
                let now = Timestamp::from_unix_seconds(now.as_unix_micros() / 1_000_000).unwrap();
                let same = dice.roll(3) == 0;
                let code = world.reals[real].code.clone();
                let event = if same { format!("chung-{code}") } else { name.clone() };
                if world.said.iter().any(|said| said.event == event && said.real == real) {
                    continue;
                }
                let cash = if same {
                    Some(77_000)
                } else {
                    (dice.roll(2) == 0).then_some(1_000 * (turn_no as i64 + 1))
                };
                let body = json!([{"id": event, "code": code, "status": "in_transit", "at": now, "place": name, "collected": cash}]);
                world.said.push(Said { name, event, body, real });
                let twice = dice.roll(4) == 0;
                world.send(world.said.len() - 1, twice).await?;
            }
            10 | 11 if !world.said.is_empty() => {
                let which = dice.roll(world.said.len() as u64) as usize;
                world.send(which, false).await?;
            }
            12 | 13 if !world.said.is_empty() => {
                let which = dice.roll(world.said.len() as u64) as usize;
                world.send_wrong(which).await?;
            }
            14 => {
                let real = dice.roll(world.reals.len() as u64) as usize;
                world.cancel(real).await;
            }
            15 | 16 => {
                let mode = ["suspended", "ro", "active"][dice.roll(3) as usize];
                world.mode(dice.roll(2) as usize, mode).await;
            }
            _ => {
                world.app.clock().advance(Duration::from_mins(16));
                drain(&world.app).await;
                world.log.push("job".to_owned());
            }
        }
        world.look().await?;
    }
    for which in [0, 1] {
        world.mode(which, "active").await;
    }
    for which in 0..world.said.len() {
        world.send(which, false).await?;
    }
    for _ in 0..3 {
        pass(&world.app, Duration::from_mins(20)).await;
    }
    let counts = world.look().await?;
    match world.said.iter().zip(counts).find(|(_, count)| *count != 1) {
        Some((said, _)) => Err(format!("{} chưa làm", said.name)),
        None => Ok(()),
    }
}

/// Mỗi hạt vài giây; tìm lỗi mới thì mở rộng ra.
const SEEDS: [u64; 6] = [400, 402, 506, 618, 624, 629];

#[tokio::test]
async fn mo_hinh_hai_khach_trung_ma() {
    let mut wrong = Vec::new();
    for seed in SEEDS {
        let wrong = &mut wrong;
        TestDatabase::run(async |test| {
            if let Err(what) = model(test, seed).await {
                wrong.push(what);
            }
        })
        .await
        .unwrap();
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}
