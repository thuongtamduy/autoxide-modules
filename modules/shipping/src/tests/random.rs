//! Chuỗi lệnh ngẫu nhiên, hạt giống cố định: nhân viên, hãng, màn hình đơn, job, hãng chập chờn, máy chủ đứt giữa chừng. Cuối chuỗi mọi thứ phải khớp.
//! Hỏng thì in mọi lệnh đã chạy. Đang tìm lỗi thì đổi tạm [`SEEDS`], [`ONE`].
//! Hai chế độ: lần lượt ([`chuoi_lan_luot`]) và bốn lệnh một lúc trên nhiều luồng ([`chuoi_cung_luc`]).

use std::collections::BTreeMap;
use std::sync::Arc;

use inventory::api::{HoldKey, HoldStatus, Inventory};

use super::carrier::Mood;
use super::*;
use crate::api::ParcelStatus as Status;
use crate::entity::{Cash, Parcel, Update, booking, cash_state};
use crate::moves::Step;

/// Số cái đã rời kho theo mọi lần giữ của đơn, trừ phần đã nhập lại.
async fn gone_from_house(store: &Store, order: Uuid) -> i64 {
    let inventory = store.api::<dyn Inventory>().unwrap();
    let mut out = 0;
    for attempt in 0..25 {
        let key = format!("{order}:{attempt}");
        if let Some(hold) = inventory
            .find_hold(&store.default_tenant(), HoldKey::new("orders", &key))
            .await
            .unwrap()
        {
            let lines = hold.lines.iter().filter(|line| line.status == HoldStatus::Committed);
            out += lines.map(|line| line.quantity - line.returned).sum::<i64>();
        }
    }
    out
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn of<T: Clone>(&mut self, all: &[T]) -> T {
        all[usize::try_from(self.below(all.len() as u64)).unwrap()].clone()
    }
}

type Command = (String, String, String, Option<Value>);

struct Chain {
    store: Arc<Store>,
    hook: String,
    pan: String,
    /// (đơn, kiện mới nhất)
    all: Vec<(Value, Value)>,
    rng: Rng,
    events: u64,
    log: Vec<String>,
}

const START: i64 = 40;
/// Số chuỗi mỗi chế độ.
const SEEDS: u64 = 6;
/// Chỉ chạy chuỗi này.
const ONE: Option<u64> = None;

impl Chain {
    async fn now(&self) -> Timestamp {
        self.store.clock().run(async { Timestamp::now() }).await
    }

    async fn new_order(&mut self) {
        let service = self.rng.of(&[
            self.store.own.clone(),
            self.store.fake.clone(),
            self.store.fake.clone(),
            self.store.pickup.clone(),
        ]);
        let prepaid = self.rng.below(5) == 0;
        let body = json!({"key": format!("k{}", self.all.len()), "org_id": root(&self.store).as_uuid(), "name": "Ada Example", "phone": "0912345678",
            "lines": [{"variant_id": self.pan, "quantity": 1}], "address": {"province_code": "01", "commune_code": "00004", "line": "1"},
            "shipping_method": chosen(&service), "payment_method": if prepaid { "bank_transfer" } else { "cod" }});
        let order = ok(&self.store, "boss", "POST", "/orders", Some(body)).await;
        ok(&self.store, "boss", "POST", &format!("/orders/{}/confirm", id(&order)), None).await;
        let pay = format!("/orders/{}/payments", id(&order));
        if prepaid {
            let sum = minor(&self.store.order_seen(&order).await["amounts"], "total_minor");
            let paid = json!({"key": "tra-truoc", "method": "bank_transfer", "amount_minor": sum, "reference": "GD"});
            ok(&self.store, "boss", "POST", &pay, Some(paid)).await;
        }
        let order = self.store.order_seen(&order).await;
        let parcel = self.store.pack(&order).await;
        // Tiền trả trước bị đòi lại sau khi đã gói: từ đây đơn không cho hàng đi.
        if prepaid && self.rng.below(2) == 0 {
            let back = format!("{pay}/{}/reverse", text(&order["payments"][0]["id"]));
            ok(&self.store, "boss", "POST", &back, Some(json!({"note": "đòi lại"}))).await;
        }
        self.all.push((order, parcel));
    }

    /// Một lệnh ngẫu nhiên; `None`: tự làm xong rồi.
    async fn command(&mut self) -> Command {
        let (order, parcel) = self.rng.of(&self.all);
        let now = self.now().await;
        let minutes = i64::try_from(self.rng.below(600)).unwrap();
        let when = now - Duration::from_mins(minutes);
        let (sale, uri) =
            (format!("/orders/{}", id(&order)), format!("/shipping/parcels/{}", id(&parcel)));
        let total = minor(&order["amounts"], "total_minor");
        let sum = self.rng.of(&[total, total, total, total - 25_000, total + 10_000]);
        let post =
            |uri: String, body: Value| ("boss".to_owned(), "POST".to_owned(), uri, Some(body));
        match self.rng.below(20) {
            0..=4 => {
                let status = self.rng.of(&[
                    "ready",
                    "picked_up",
                    "picked_up",
                    "in_transit",
                    "delivered",
                    "delivered",
                    "failed",
                    "returning",
                    "returned",
                    "lost",
                ]);
                let mut body = json!({"status": status});
                if self.rng.below(3) == 0 {
                    body["at"] = json!(when);
                }
                match status {
                    "delivered" if self.rng.below(2) == 0 => body["collected_minor"] = json!(sum),
                    "failed" => body["reason"] = json!("other"),
                    "returned" => body["restock"] = json!(self.rng.below(2) == 0),
                    "lost" => body["restock"] = json!(false),
                    _ => {}
                }
                post(format!("{uri}/status"), body)
            }
            5..=10 => {
                let status = self.rng.of(&[
                    "picked_up",
                    "in_transit",
                    "in_transit",
                    "failed",
                    "delivered",
                    "delivered",
                    "returning",
                    "returned",
                    "lost",
                    "",
                ]);
                // Có lúc gửi lại một tin cũ.
                if self.rng.below(5) > 0 {
                    self.events += 1;
                }
                let paid = status.is_empty() || (status == "delivered" && self.rng.below(2) == 0);
                let code = parcel["tracking_code"].as_str().unwrap_or("FK999999");
                post(
                    self.hook.clone(),
                    json!([{"id": format!("e{}", self.events), "code": code, "status": status, "at": when,
                    "collected": paid.then_some(sum), "reason": (status == "failed").then_some("recipient_absent")}]),
                )
            }
            11 => post(format!("{sale}/ship"), json!({})),
            12 => post(
                format!("{sale}/deliver"),
                if self.rng.below(2) == 0 { json!({}) } else { json!({"delivered_at": when}) },
            ),
            13 => post(format!("{sale}/undeliver"), json!({"restock": self.rng.below(2) == 0})),
            14 => post(format!("{sale}/cancel"), json!({"reason": "buyer_asked"})),
            15 => {
                self.events += 1;
                let (key, sum) = (format!("p{}", self.events), self.rng.of(&[total, 25_000]));
                let kind = self.rng.of(&["cod", "bank_transfer"]);
                post(
                    format!("{sale}/payments"),
                    json!({"key": key, "method": kind, "amount_minor": sum, "reference": (kind != "cod").then_some(&key)}),
                )
            }
            16 => post(
                format!("{sale}/lower-price"),
                json!({"discount": {"amount_minor": 10_000, "label": "x"}}),
            ),
            17 => post(
                format!("{uri}/cancel"),
                if self.rng.below(3) == 0 {
                    json!({"cancelled_at_carrier": true})
                } else {
                    json!({})
                },
            ),
            18 => post("/shipping/parcels".to_owned(), json!({"order_id": order["id"]})),
            _ => (
                "boss".to_owned(),
                "POST".to_owned(),
                format!("{uri}/{}", self.rng.of(&["retry", "book"])),
                None,
            ),
        }
    }

    /// Máy chủ chết giữa một bước: chỉ để lại ý định mà code có thể đã ghi.
    async fn crash(&mut self) {
        let (_, parcel) = self.rng.of(&self.all);
        let now = self.now().await;
        let tenant = self.store.default_tenant();
        let (strict, deliver, cash) =
            (self.rng.below(2) == 0, self.rng.below(2) == 0, self.rng.below(2) == 0);
        let done = self
            .store
            .clock()
            .run(async {
                let write = tenant.db().begin_write().await.unwrap();
                let row = write
                    .find::<Parcel>()
                    .filter(Parcel::ID.eq(uuid(&id(&parcel))))
                    .one()
                    .await
                    .unwrap()
                    .unwrap();
                let to = if deliver || row.kind == "pickup" {
                    Status::Delivered
                } else {
                    Status::PickedUp
                };
                let can = crate::steps::judge(&row, to, now, false) == crate::steps::Verdict::Move;
                let with_order = row.picked_up_at.is_none() || to == Status::Delivered;
                if row.doing.is_some() || !can || !with_order {
                    return String::new();
                }
                let mut step = Step::new(to, now);
                step.strict = strict;
                step.collected_minor = (to == Status::Delivered && cash && row.cash_minor > 0)
                    .then_some(row.cash_minor);
                let update = write
                    .update::<Parcel>()
                    .set(Parcel::DOING, Some(serde_json::to_string(&step).unwrap()));
                let update = update
                    .set(Parcel::DOING_BY_KIND, Some("user".to_owned()))
                    .set(Parcel::DOING_AT, Some(now));
                update
                    .set(Parcel::UPDATED_AT, crate::service::next_version(row.updated_at))
                    .filter(Parcel::ID.eq(row.id))
                    .exec()
                    .await
                    .unwrap();
                // Tiền đã vào đơn mà chưa kịp ghi là đã vào.
                let update = write
                    .update::<Cash>()
                    .set(Cash::STATE, cash_state::TO_RECORD.to_owned())
                    .set(Cash::PAYMENT_ID, None);
                update
                    .filter(Cash::PARCEL_ID.eq(row.id))
                    .filter(Cash::STATE.eq("recorded".to_owned()))
                    .filter(Cash::PAYMENT_ID.is_not_null())
                    .exec()
                    .await
                    .unwrap();
                write.commit().await.unwrap();
                format!("chết giữa {} {:?} {strict}", row.number, to)
            })
            .await;
        self.log.push(done);
    }

    async fn run(&mut self, commands: Vec<Command>) {
        let tenant = self.store.default_tenant().id();
        let tasks: Vec<_> = commands
            .into_iter()
            .map(|(who, method, uri, body)| {
                let (store, hook, clock) =
                    (self.store.clone(), self.hook.clone(), self.store.clock().clone());
                tokio::spawn(async move {
                    clock
                        .run(async move {
                            let (status, answer) = if uri == hook {
                                send(&store, &hook, tenant, body.as_ref().unwrap()).await
                            } else {
                                call(&store, &who, &method, &uri, body.clone()).await
                            };
                            let body = body.map(|body| body.to_string()).unwrap_or_default();
                            (
                                status.as_u16(),
                                format!("{uri} {body} → {status} {}", answer["code"]),
                                answer,
                            )
                        })
                        .await
                })
            })
            .collect();
        // Event và job chạy song song với lệnh của người.
        let (store, clock) = (self.store.clone(), self.store.clock().clone());
        let several = tasks.len() > 1;
        let jobs = tokio::spawn(async move {
            clock
                .run(async move {
                    for _ in 0..if several { 4 } else { 0 } {
                        store.deliver_events().await.unwrap();
                        store.run_jobs().await.unwrap();
                    }
                })
                .await;
        });
        jobs.await.unwrap();
        for task in tasks {
            let (status, line, answer) = task.await.unwrap();
            assert!(status < 500, "{line}\n{answer}\n{}", self.log.join("\n"));
            self.log.push(line);
            // Kiện mới thay kiện đã huỷ.
            if status == 201 && !answer["data"]["order_number"].is_null() {
                for (order, parcel) in &mut self.all {
                    if order["id"] == answer["data"]["order_id"] {
                        *parcel = answer["data"].clone();
                    }
                }
            }
        }
    }
}

/// Mọi điều sai, theo loại.
async fn check(chain: &Chain) -> BTreeMap<&'static str, Vec<String>> {
    let store = &chain.store;
    let tenant = store.default_tenant();
    let read = tenant.db().read_latest();
    let mut wrong: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let mut out = 0;
    let parcels = read.find::<Parcel>().order_asc(Parcel::ID).all().await.unwrap();
    for (order, _) in &chain.all {
        let seen = store.order_seen(order).await;
        let (order_id, status) = (uuid(&id(order)), text(&seen["status"]));
        let left = gone_from_house(store, order_id).await;
        let gone = ["shipped", "delivered", "completed"].contains(&status.as_str());
        out += left;
        let place = format!("{} đơn {status} đã xuất {left}", text(&seen["number"]));
        let may = seen["delivery_status"] == "undelivered";
        if !(left == i64::from(gone) || (may && left == 1)) {
            wrong.entry("kho và đơn lệch").or_default().push(place.clone());
        }
        let own: Vec<&Parcel> = parcels.iter().filter(|one| one.order_id == order_id).collect();
        if own.iter().filter(|one| one.status != "cancelled").count() > 1 {
            wrong.entry("hai kiện sống").or_default().push(place.clone());
        }
        let rows = seen["payments"].as_array().unwrap();
        let back = |one: &Value| {
            rows.iter().any(|other| other["kind"] == "reversal" && other["payment_id"] == one["id"])
        };
        let payments: Vec<&Value> =
            rows.iter().filter(|one| one["kind"] == "payment" && !back(one)).collect();
        let total: i64 = payments.iter().map(|one| minor(one, "amount_minor")).sum();
        if total != minor(&seen["amounts"], "paid_minor") {
            wrong.entry("tiền đơn không khớp").or_default().push(place.clone());
        }
        for parcel in own {
            let place = format!(
                "{place} | {} {} booking {} settled {} problem {:?}",
                parcel.number, parcel.status, parcel.booking, parcel.settled, parcel.problem
            );
            let mut bad = |kind: &'static str| wrong.entry(kind).or_default().push(place.clone());
            if parcel.doing.is_some() {
                bad("kiện dở bước");
            }
            if parcel.booking == booking::TO_BOOK || parcel.booking == booking::TO_CANCEL {
                bad("vận đơn dở mãi");
            }
            let closed =
                parcel.settled || ["delivered", "cancelled"].contains(&parcel.status.as_str());
            if closed != parcel.closed_at.is_some() {
                bad("lúc đóng sai");
            }
            let done = ["delivered", "completed"].contains(&status.as_str());
            match &parcel.problem {
                // Hai chỗ vướng chỉ người gỡ được; cuối chuỗi họ đóng ([`close_all`]).
                Some(code)
                    if code == "shipping.carrier_disagrees"
                        && (parcel.settled || parcel.status == "cancelled") => {}
                Some(code)
                    if code == "shipping.order_cancelled"
                        && parcel.status == "delivered"
                        && status == "cancelled" => {}
                Some(_) if closed => bad("kiện đã đóng còn vướng"),
                Some(code) if code == "shipping.order_cancelled" && status != "cancelled" => {
                    bad("vướng sai")
                }
                Some(_) => {}
                None => {
                    let fine = match parcel.status.as_str() {
                        "delivered" => {
                            done && Some(json!(parcel.delivered_at))
                                == Some(seen["delivered_at"].clone())
                        }
                        "picked_up" | "in_transit" | "failed" | "returning" => status == "shipped",
                        "returned" | "lost" if parcel.settled => status == "cancelled",
                        "returned" | "lost" => status == "shipped",
                        "cancelled" => true,
                        _ => {
                            !done
                                && status != "cancelled"
                                && (status != "shipped" || parcel.kind == "pickup")
                        }
                    };
                    if !fine {
                        bad("kiện và đơn lệch mà không vướng");
                    }
                }
            }
            let cash =
                read.find::<Cash>().filter(Cash::PARCEL_ID.eq(parcel.id)).all().await.unwrap();
            if cash.len() > 1 {
                bad("hai dòng thu hộ");
            }
            let of_parcel: Vec<i64> = payments
                .iter()
                .filter(|one| one["note"] == parcel.number.as_str())
                .map(|one| minor(one, "amount_minor"))
                .collect();
            let recorded: Vec<i64> = cash
                .iter()
                .filter(|one| one.state == cash_state::RECORDED)
                .filter_map(|one| one.collected_minor)
                .filter(|sum| *sum > 0)
                .collect();
            if of_parcel != recorded {
                wrong
                    .entry("thu hộ khác khoản của đơn")
                    .or_default()
                    .push(format!("{place} {of_parcel:?} {recorded:?}"));
            }
            for one in &cash {
                if one.state == cash_state::TO_RECORD {
                    wrong.entry("tiền chưa vào đơn").or_default().push(place.clone());
                }
                if one.state == cash_state::OPEN && closed {
                    // Đã giao mà chưa ai báo tiền thì đơn phải còn nợ.
                    if parcel.status != "delivered"
                        || (minor(&seen["amounts"], "due_minor") == 0 && done)
                    {
                        wrong.entry("thu hộ mở mãi").or_default().push(place.clone());
                    }
                }
            }
            let news = read
                .find::<Update>()
                .filter(Update::PARCEL_ID.eq(Some(parcel.id)))
                .all()
                .await
                .unwrap();
            for new in news {
                if new.state == "waiting" {
                    wrong.entry("tin chờ mãi").or_default().push(place.clone());
                }
                // Người gõ số khác sau khi đơn từ chối số của hãng: họ đã xem.
                let settled = |one: &Cash, sum: i64| {
                    one.collected_minor == Some(sum)
                        || one.problem.is_some()
                        || one.reported_by.is_some()
                };
                if let Some(sum) = new.collected_minor
                    && !cash.iter().any(|one| settled(one, sum))
                {
                    wrong.entry("tiền hãng báo mất tăm").or_default().push(format!(
                        "{place} | {:?} {sum} {} {:?} {:?}",
                        new.status,
                        new.state,
                        new.problem,
                        cash.iter()
                            .map(|one| (&one.state, one.collected_minor, one.odd))
                            .collect::<Vec<_>>()
                    ));
                }
            }
        }
    }
    let (left, _) = store.stock_of(&chain.pan).await;
    if left != START - out {
        wrong.entry("kho sai").or_default().push(format!("còn {left}, đã đi {out}"));
    }
    wrong
}

async fn with_problem(store: &Store) -> Vec<Value> {
    let uri = "/shipping/parcels?problem=true&limit=100";
    call(store, "boss", "GET", uri, None).await.1["data"].as_array().unwrap().clone()
}

/// Kiện nào đã tới cuối đường mà còn vướng thì người đóng được, và nó hết vướng thật.
async fn close_all(store: &Store) {
    let ends = |one: &Value| match one["problem"].as_str() {
        Some("shipping.carrier_disagrees") => true,
        Some("shipping.order_cancelled") => one["status"] == "delivered",
        _ => false,
    };
    for parcel in with_problem(store).await.iter().filter(|one| ends(one)) {
        let uri = format!("/shipping/parcels/{}/close", id(parcel));
        ok(store, "boss", "POST", &uri, Some(json!({"note": "đã lo xong"}))).await;
    }
    pass(store, Duration::from_days(1)).await;
    let left = with_problem(store).await;
    let over = |one: &&Value| {
        one["settled"] == true
            || ["delivered", "cancelled"].contains(&text(&one["status"]).as_str())
    };
    assert_eq!(left.iter().filter(over).count(), 0, "{left:#?}");
}

async fn chain(seed: u64, at_once: usize) {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000, START).await;
        let hook = store.hook().await;
        let mut chain = Chain {
            store,
            hook,
            pan,
            all: Vec::new(),
            rng: Rng(0x9E37_79B9_7F4A_7C15 ^ (seed + 1).wrapping_mul(0xA24B_AED4_963E_E407)),
            events: 0,
            log: Vec::new(),
        };
        for _ in 0..7 {
            chain.new_order().await;
        }
        for _ in 0..70 {
            match chain.rng.below(14) {
                0 => {
                    let mood = chain.rng.of(&[
                        Mood::Kind,
                        Mood::Kind,
                        Mood::Down,
                        Mood::LostAnswer,
                        Mood::Refuses,
                    ]);
                    chain.log.push(format!("hãng {mood:?}"));
                    chain.store.carrier().set(mood);
                }
                1 | 2 => {
                    let time = Duration::from_mins(i64::try_from(chain.rng.below(300)).unwrap());
                    chain.log.push(format!("+{time:?}"));
                    chain.store.app.clock().advance(time);
                }
                3 | 4 => {
                    chain.log.push("drain".to_owned());
                    drain(&chain.store).await;
                }
                5 => {
                    chain.log.push("qua 20 phút".to_owned());
                    pass(&chain.store, Duration::from_mins(20)).await;
                }
                6 if chain.rng.below(3) == 0 => {
                    chain.log.push("qua một ngày".to_owned());
                    pass(&chain.store, Duration::from_days(1)).await;
                }
                7 => chain.crash().await,
                _ => {
                    let mut commands = Vec::new();
                    for _ in 0..at_once {
                        commands.push(chain.command().await);
                    }
                    chain.run(commands).await;
                }
            }
        }
        chain.store.carrier().set(Mood::Kind);
        for _ in 0..3 {
            pass(&chain.store, Duration::from_mins(20)).await;
        }
        pass(&chain.store, Duration::from_days(1)).await;
        pass(&chain.store, Duration::from_mins(20)).await;
        let wrong = check(&chain).await;
        for (kind, rows) in &wrong {
            for row in rows {
                eprintln!("SAI hạt {seed} [{kind}] {row}");
            }
        }
        if !wrong.is_empty() {
            eprintln!("{}", chain.log.join("\n"));
        }
        assert!(wrong.is_empty(), "hạt {seed}");
        close_all(&chain.store).await;
    })
    .await
    .unwrap();
}

async fn seeds(from: u64, at_once: usize) {
    let all = ONE.map_or(from..from + SEEDS, |one| one..one + 1);
    let mut bad = Vec::new();
    for seed in all {
        if tokio::spawn(chain(seed, at_once)).await.is_err() {
            bad.push(seed);
        }
    }
    assert!(bad.is_empty(), "hạt giống hỏng: {bad:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chuoi_lan_luot() {
    seeds(0, 1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chuoi_cung_luc() {
    seeds(1000, 4).await;
}
