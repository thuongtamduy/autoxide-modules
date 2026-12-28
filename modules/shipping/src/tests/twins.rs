//! Mô hình của các tài khoản trùng mã: tách, gộp, nghỉ, chỉ đọc, bảo trì, huỷ, gửi đôi, gửi lại, theo hạt giống. Mỗi tin được dựng từ MỘT kiện thật, nên biết chắc nó phải ở đâu: không vào kiện khác, không làm hai lần, không mất im lặng, và không
//! mập mờ thì phải làm xong. (`review15.rs`, `review17.rs` có mô hình của mã sửa qua lại.)

use super::review14::{Shop, acme, next_code, packed, rows, shop, split, turn};
use super::*;
use crate::entity::{History, Update};

struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 =
            self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }
}

/// Một kiện, đúng là vận đơn `code` của tài khoản `home`.
struct Real {
    id: Uuid,
    home: usize,
    code: String,
    /// Những tài khoản mà máy biết nó có thể thuộc về: mã người gõ sau khi gộp thì là mọi tài khoản khách đó nắm.
    maybe: Vec<usize>,
}

struct Said {
    name: String,
    /// Mã tin: hai tài khoản có thể dùng chung một mã, với cùng nội dung.
    event: String,
    body: Value,
    real: usize,
    /// Có lần nào chữ ký nói được về tài khoản khác cũng có mã này không.
    vague: bool,
}

/// Một tài khoản: khách đã mở nó, địa chỉ nhận tin của nó, và khách nay nắm nó.
struct Home {
    hook: String,
    held: usize,
}

struct Shopkeeper {
    who: String,
    slug: String,
    tenant: TenantContext,
    open: &'static str,
    place: &'static str,
    gone: bool,
}

struct World {
    app: TestApp,
    tree: Tree,
    shops: Vec<Shop>,
    /// Khách thứ mấy đang giữ A1, A, B.
    at: [usize; 3],
    was: [bool; 3],
    tenants: Vec<Shopkeeper>,
    homes: Vec<Home>,
    reals: Vec<Real>,
    said: Vec<Said>,
    log: Vec<String>,
}

impl World {
    async fn read_only(&self, which: usize, yes: bool) {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let tenant = &self.tenants[which].tenant;
        let write = autoxide_testkit::all_tenants(self.app.database()).begin_write().await.unwrap();
        let sql = write.sql("UPDATE kernel_tenants SET read_only = :yes WHERE id = :id");
        sql.bind("yes", yes).bind("id", tenant.id().as_uuid()).execute().await.unwrap();
        write.commit().await.unwrap();
        self.app.registry().invalidate(tenant.id());
    }
    async fn mode(&mut self, which: usize, mode: &'static str) {
        let was = self.tenants[which].open;
        let tenant = self.tenants[which].tenant.clone();
        if was == mode {
            return;
        }
        match was {
            "ro" => self.read_only(which, false).await,
            "active" => {}
            _ => turn(&self.app, &tenant, "active").await,
        }
        match mode {
            "ro" => self.read_only(which, true).await,
            "active" => {}
            _ => turn(&self.app, &tenant, mode).await,
        }
        self.tenants[which].open = mode;
        self.log.push(format!("{} {mode}", self.tenants[which].slug));
    }
    async fn separate(&mut self, place: usize) {
        let from = self.at[place];
        if self.tenants[from].open != "active" || self.tenants.len() > 5 {
            return;
        }
        // A1 nằm trong A: tách A khi A1 còn ở cùng khách thì A1 đi theo. Gốc của một khách thì không tách được.
        let org = [self.tree.a1, self.tree.a, self.tree.b][place];
        if self.is_top(place) || std::mem::replace(&mut self.was[place], true) {
            return;
        }
        let name = format!("t{}", self.tenants.len());
        let spare = if self.tenants[from].place == "spare" { "spare2" } else { "spare" };
        let slug = self.tenants[from].slug.clone();
        let tenant = split(&self.app, &slug, org, &name, spare).await;
        drain(&self.app).await;
        let new = self.tenants.len();
        self.tenants.push(Shopkeeper {
            who: name.clone(),
            slug: name.clone(),
            tenant,
            open: "active",
            place: spare,
            gone: false,
        });
        let hook = hook_of(&self.app, &name).await;
        self.homes.push(Home { hook, held: new });
        if place == 1 && self.at[0] == from && !self.was[0] {
            self.at[0] = new;
        }
        self.at[place] = new;
        self.log.push(format!("tách {} khỏi {slug} thành {name}", ["A1", "A", "B"][place]));
    }
    fn is_top(&self, place: usize) -> bool {
        // A1 đứng đầu khách của nó khi A ở khách khác; A, B đứng đầu khi không ở acme. Core chỉ cho mỗi nút tách một lần.
        match place {
            0 => self.at[0] != self.at[1] && self.at[0] != 0,
            _ => self.at[place] != 0,
        }
    }
    async fn join(&mut self, place: usize) {
        let from = self.at[place];
        if from == 0 || !self.is_top(place) || self.tenants[from].open != "active" {
            return;
        }
        let slug = self.tenants[from].slug.clone();
        self.app.merge_tenant(&slug, "acme", self.tree.root).await.unwrap();
        drain(&self.app).await;
        self.tenants[from].gone = true;
        for at in &mut self.at {
            if *at == from {
                *at = 0;
            }
        }
        for home in &mut self.homes {
            if home.held == from {
                home.held = 0;
            }
        }
        self.log.push(format!("gộp {slug}"));
    }
    /// Mọi tài khoản mà khách `holder` đang nắm.
    fn spoken(&self, holder: usize) -> Vec<usize> {
        let held = |home: &usize| self.homes[*home].held == holder;
        (0..self.homes.len()).filter(held).collect()
    }
    async fn pack(&mut self, place: usize, code: &str, given: bool) {
        let holder = self.at[place];
        if self.tenants[holder].open != "active"
            || self.reals.iter().any(|real| real.home == holder && real.code == code)
        {
            return;
        }
        if given {
            next_code(&self.app, code);
        }
        let who = self.tenants[holder].who.clone();
        let (_, parcel) =
            packed(&self.app, &who, &self.shops[place], (!given).then_some(code)).await;
        assert_eq!(parcel["tracking_code"], code);
        self.log.push(format!("P{} {code} hãng={given} tk={holder} nơi={place}", self.reals.len()));
        let maybe = if given { vec![holder] } else { self.spoken(holder) };
        let id = uuid(&id(&parcel));
        self.reals.push(Real { id, home: holder, code: code.to_owned(), maybe });
    }
    /// Huỷ kiện có mã hãng trả; hãng vẫn có thể nói về nó sau đó, và nó vẫn là kiện của mã đó.
    async fn cancel(&mut self, which: usize) {
        for keeper in self.tenants.iter().filter(|one| !one.gone && one.open == "active") {
            let uri = format!("/shipping/parcels/{}/cancel", self.reals[which].id);
            let body = json!({"note": "thôi"});
            let (status, _) = call(&self.app, &keeper.who, "POST", &uri, Some(body)).await;
            if status.is_success() {
                self.log.push(format!("huỷ P{which}"));
            }
        }
    }
    async fn send(&mut self, which: usize, twice: bool) -> Result<(), String> {
        let (real, body) = (self.said[which].real, self.said[which].body.clone());
        let (home, code) = (self.reals[real].home, self.reals[real].code.clone());
        let held = self.homes[home].held;
        if self.tenants[held].open != "active" {
            return Ok(());
        }
        // Địa chỉ của một khách đã gộp nói rõ tài khoản; địa chỉ của khách đang nắm thì có thể là của mọi tài khoản nó nắm.
        let spoken = if home == held { self.spoken(held) } else { vec![home] };
        let vague = self.reals.iter().enumerate().any(|(index, other)| {
            index != real
                && other.code == code
                && other.maybe.iter().any(|one| spoken.contains(one))
        });
        self.said[which].vague |= vague;
        let (hook, signer) = (self.homes[home].hook.clone(), self.tenants[held].tenant.id());
        let one = send(&self.app, &hook, signer, &body);
        let (status, answer) = if twice {
            let (one, _) = tokio::join!(one, send(&self.app, &hook, signer, &body));
            one
        } else {
            one.await
        };
        if status.as_u16() != 200 {
            return Err(format!("{status} {answer}"));
        }
        self.log.push(format!(
            "gửi {} {} (P{real}) mơ hồ={vague} đôi={twice}",
            self.said[which].name, self.said[which].event
        ));
        Ok(())
    }
    /// Tin chỉ ở đúng kiện của nó, nhiều nhất một lần. Trả số lần của từng tin.
    async fn look(&self) -> Result<Vec<usize>, String> {
        let mut counts = vec![0; self.said.len()];
        for keeper in self.tenants.iter().filter(|one| !one.gone) {
            let read = keeper.tenant.db().read_latest();
            let find = read.find::<History>();
            let find = find.filter(History::CREATED_BY_KIND.eq("carrier".to_owned()));
            for row in find.all().await.unwrap() {
                let name = row.place.unwrap_or_default();
                let which = self.said.iter().position(|said| said.name == name).unwrap();
                counts[which] += 1;
                if self.reals[self.said[which].real].id != row.parcel_id {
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
    let (app, acme, tree) = acme(test).await;
    let mut shops = Vec::new();
    for (org, name) in [(tree.a1, "A1"), (tree.a, "A"), (tree.b, "B")] {
        shops.push(shop(&app, org.as_uuid(), name).await);
    }
    let hook = hook_of(&app, "boss").await;
    let first = Shopkeeper {
        who: "boss".to_owned(),
        slug: "acme".to_owned(),
        tenant: acme,
        open: "active",
        place: "",
        gone: false,
    };
    let mut world = World {
        app,
        tree,
        shops,
        at: [0; 3],
        was: [false; 3],
        tenants: vec![first],
        homes: vec![Home { hook, held: 0 }],
        reals: Vec::new(),
        said: Vec::new(),
        log: Vec::new(),
    };
    let done = steps(&mut world, seed).await;
    let mut left = Vec::new();
    for keeper in world.tenants.iter().filter(|one| !one.gone) {
        left.push((keeper.slug.clone(), rows(&keeper.tenant).await));
    }
    done.map_err(|what| format!("hạt {seed}: {what}\n  {}\n  {left:?}", world.log.join("; ")))
}

async fn steps(world: &mut World, seed: u64) -> Result<(), String> {
    let mut dice = Dice(seed * 7919 + 17);
    // Hạt chẵn: dựng sẵn vài tài khoản trùng mã, để phần mơ hồ được đi qua nhiều.
    if seed.is_multiple_of(2) {
        for place in [0, 1, 2] {
            if dice.roll(3) > 0 {
                world.separate(place).await;
            }
            world.pack(place, "X1", dice.roll(2) == 0).await;
        }
    }
    for turn_no in 0..36_u64 {
        world.app.clock().advance(Duration::from_mins(12));
        match dice.roll(20) {
            0..=4 => {
                let code = ["X1", "X1", "X2", "X3"][dice.roll(4) as usize];
                let place = dice.roll(3) as usize;
                let given = dice.roll(2) == 0;
                world.pack(place, code, given).await;
            }
            5..=9 if !world.reals.is_empty() => {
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
                let body = json!([{"id": event, "code": world.reals[real].code, "status": "in_transit", "at": now, "place": name, "collected": cash}]);
                world.said.push(Said { name, event, body, real, vague: false });
                let twice = dice.roll(4) == 0;
                world.send(world.said.len() - 1, twice).await?;
            }
            18 if !world.reals.is_empty() => {
                let real = dice.roll(world.reals.len() as u64) as usize;
                world.cancel(real).await;
            }
            10 | 11 if !world.said.is_empty() => {
                let which = dice.roll(world.said.len() as u64) as usize;
                world.send(which, false).await?;
            }
            12 | 13 => world.separate(dice.roll(3) as usize).await,
            14 | 15 => world.join(dice.roll(3) as usize).await,
            16 | 17 if world.tenants.len() > 1 => {
                let which = 1 + dice.roll(world.tenants.len() as u64 - 1) as usize;
                if !world.tenants[which].gone {
                    let mode = ["suspended", "ro", "maintenance", "active"][dice.roll(4) as usize];
                    world.mode(which, mode).await;
                }
            }
            _ => {
                world.app.clock().advance(Duration::from_mins(16));
                drain(&world.app).await;
                world.log.push("job".to_owned());
            }
        }
        world.look().await?;
    }
    for which in 0..world.tenants.len() {
        if !world.tenants[which].gone {
            world.mode(which, "active").await;
        }
    }
    for which in 0..world.said.len() {
        world.send(which, false).await?;
    }
    for _ in 0..3 {
        pass(&world.app, Duration::from_mins(20)).await;
    }
    let counts = world.look().await?;
    let mut loud = Vec::new();
    for keeper in world.tenants.iter().filter(|one| !one.gone) {
        let read = keeper.tenant.db().read_latest();
        let find = read.find::<Update>().filter(Update::PROBLEM.is_not_null());
        loud.extend(find.all().await.unwrap().into_iter().map(|row| row.event_key));
    }
    for (said, count) in world.said.iter().zip(counts) {
        if count == 1 {
            continue;
        }
        if !said.vague {
            return Err(format!("{} không mơ hồ mà chưa làm", said.name));
        }
        if !loud.contains(&said.event) {
            return Err(format!("{} mất im lặng", said.name));
        }
    }
    Ok(())
}

/// Mỗi hạt vài giây; tìm lỗi mới thì mở rộng ra.
const SEEDS: [u64; 6] = [400, 402, 506, 618, 624, 629];

#[tokio::test]
async fn mo_hinh_tai_khoan_trung() {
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
