//! Đi bừa: vài khách, mua, trả, huỷ, đảo tiền, rời, vào lại, gộp hồ sơ, đổi quy tắc, sang tháng, theo một dãy số cố định. Sau mỗi vài bước, soát lại từng điểm ([`audit`]) và hỏi lại mọi đơn:
//! báo lại một tin cũ không được đổi gì.

use super::*;

/// xorshift: dãy số chỉ tuỳ vào hạt giống, chạy lại ra đúng lỗi cũ.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }

    fn pick<T: Clone>(&mut self, all: &[T]) -> Option<T> {
        let sides = u64::try_from(all.len()).ok().filter(|sides| *sides > 0)?;
        usize::try_from(self.roll(sides)).ok().and_then(|at| all.get(at).cloned())
    }

    fn money(&mut self) -> i64 {
        i64::try_from(self.roll(300)).unwrap() * 7_333 + 1
    }
}

async fn wander(test: &TestDatabase, seed: u64, steps: usize) {
    let mut dice = Dice(seed);
    let club = club(test).await;
    let mut people = Vec::new();
    for name in ["A", "B", "C", "D"] {
        people.push(club.member(name).await);
    }
    let mut placed: Vec<Uuid> = Vec::new();
    let mut day = club.day();
    let mut versions = 0;
    for step in 0..steps {
        let who = dice.pick(&people).unwrap();
        let order = dice.pick(&placed);
        match (dice.roll(16), order) {
            (0..=4, _) => {
                let lines: Vec<Goods> = (0..=dice.roll(2)).map(|_| goods(dice.money())).collect();
                let most =
                    club.price(who, 0, &lines, true).await.unwrap().map_or(0, |one| one.usable);
                let points = i64::try_from(dice.roll(4)).unwrap() * most / 3;
                let made = club.places(who, &lines, points).await;
                let id = made.unwrap_or_else(|error| panic!("seed {seed}, step {step}: {error:?}"));
                club.told(id).await;
                placed.push(id);
            }
            (5..=7, Some(id)) if is_open(&club.orders.get(id)) => club.completes(id).await,
            (8, Some(id)) if is_open(&club.orders.get(id)) => club.cancels(id).await,
            (9, Some(id)) => {
                let lines = club.orders.get(id).parts.len();
                let line = usize::try_from(dice.roll(u64::try_from(lines).unwrap())).unwrap();
                club.returns(id, line).await;
            }
            (10, Some(id)) => {
                club.turns(id, |mut purchase| {
                    purchase.paid = !purchase.paid;
                    purchase
                })
                .await;
            }
            (11, _) => {
                let points = i64::try_from(dice.roll(90)).unwrap() + 1;
                let balance = club.seen_points(who).await;
                if balance.is_some_and(|there| there > 0) || dice.roll(2) == 0 {
                    let take = dice.roll(2) == 0 && balance.unwrap_or(0) >= points;
                    if balance.is_some() {
                        club.gives(who, if take { -points } else { points }).await;
                    }
                }
            }
            (12, _) => {
                if club.seen_points(who).await.is_some() && dice.roll(3) == 0 {
                    let uri = format!("/{who}/membership");
                    assert_eq!(call(&club, "DELETE", &uri, "boss", None).await.0.as_u16(), 204);
                } else {
                    club.enrol(who).await;
                }
            }
            (13, _) if people.len() > 2 && dice.roll(3) == 0 => {
                let from = people.iter().position(|one| *one != who).unwrap();
                let from = people.remove(from);
                let body = json!({"source_id": from, "source_version": "*"});
                let sent = club.post(&format!("{API}/{who}/merge")).token("boss");
                let sent = sent.header("if-match", "*").json(body).send().await.unwrap();
                assert!(sent.status_code().is_success(), "{}", sent.text());
            }
            (14, _) if versions < 6 => {
                versions += 1;
                let next = day.checked_add_days(1).unwrap().format("%Y-%m-%d").to_string();
                let value = [10, 50, 100, 170][usize::try_from(dice.roll(4)).unwrap()];
                let months = 1 + dice.roll(4);
                let change =
                    json!({"starts_on": next, "point_value_minor": value, "expiry_months": months});
                ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(change))).await;
                day = day.checked_add_days(1).unwrap();
                club.morning_of(&next).await;
            }
            (15, _) => {
                day = day.checked_add_days(i64::try_from(dice.roll(45)).unwrap()).unwrap();
                club.morning_of(&day.format("%Y-%m-%d").to_string()).await;
            }
            _ => {}
        }
        if step % 5 == 4 {
            club.audit().await;
        }
    }
    // Mọi tin tới lại một lượt nữa, thứ tự khác: không số dư nào đổi.
    let before = balances(&club).await;
    for id in placed.iter().rev() {
        club.told(*id).await;
    }
    assert_eq!(balances(&club).await, before, "seed {seed}");
    club.audit().await;
    // Huỷ hay trả hết mọi đơn: không đơn nào còn được hưởng gì, mọi điểm đã đổi đã về.
    for id in &placed {
        club.cancels(*id).await;
    }
    club.audit().await;
    let orders = club.here.db().read_latest().find::<PointsOrder>().all().await.unwrap();
    assert!(orders.iter().all(|order| order.earned == 0 && order.returned == order.spent));
}

async fn balances(club: &Club) -> Vec<(Uuid, i64)> {
    let find = club.here.db().read_latest();
    let all = find.find::<Member>().all().await.unwrap();
    let mut all: Vec<_> = all.iter().map(|one| (one.customer_id, one.points)).collect();
    all.sort_unstable();
    all
}

impl Club {
    /// Số dư; `None`: đang không tham gia.
    async fn seen_points(&self, id: Uuid) -> Option<i64> {
        let (status, answer) = call(self, "GET", &format!("/{id}/membership"), "boss", None).await;
        status.is_success().then(|| answer["data"]["points"].as_i64().unwrap())
    }
}

#[tokio::test]
async fn di_bua_1() {
    TestDatabase::run(async |test| wander(test, 0x9e37_79b9_7f4a_7c15, 140).await).await.unwrap();
}

#[tokio::test]
async fn di_bua_2() {
    TestDatabase::run(async |test| wander(test, 0x2545_f491_4f6c_dd1d, 140).await).await.unwrap();
}

#[tokio::test]
async fn di_bua_3() {
    TestDatabase::run(async |test| wander(test, 0x1357_9bdf_0246_8ace, 140).await).await.unwrap();
}

#[tokio::test]
async fn di_bua_4() {
    TestDatabase::run(async |test| wander(test, 0xdead_beef_cafe_f00d, 140).await).await.unwrap();
}
