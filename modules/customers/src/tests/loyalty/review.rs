//! Những chỗ một lần kiểm độc lập đã phá được: mỗi test là một ví dụ phản chứng của nó.

use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Semaphore;

use super::*;

async fn next_rules(club: &Club, day: &str, change: Value) {
    let mut body = rules(change);
    body["starts_on"] = json!(day);
    ok(club, "POST", "/loyalty/versions", "boss", Some(body)).await;
    club.morning_of(day).await;
}

async fn merge(club: &Club, to: Uuid, from: Uuid) {
    let body = json!({"source_id": from, "source_version": "*", "account_verified": true});
    let sent = club.post(&format!("{API}/{to}/merge")).token("boss").header("if-match", "*");
    let answer = sent.json(body).send().await.unwrap();
    assert!(answer.status_code().is_success(), "{}", answer.text());
}

/// Đơn trả bằng hai loại điểm khác giá trị, trả lại MỘT món: tiền của số điểm quay về phải bằng phần điểm đã trả cho món đó.
async fn mixed(test: &TestDatabase, first: i64, second: i64, later: &str) -> (i64, i64) {
    let club = open(test).await;
    ok(
        &club,
        "POST",
        "/loyalty/versions",
        "boss",
        Some(rules(json!({"point_value_minor": first}))),
    )
    .await;
    let ada = club.member("Ada").await;
    club.gives(ada, 1_000).await;
    next_rules(&club, later, json!({"point_value_minor": second})).await;
    club.gives(ada, 100).await;
    let total = 1_000 * first + 100 * second;
    let order = club.places(ada, &[goods(total), goods(total)], 1_100).await.unwrap();
    club.completes(order).await;
    let paid = club.orders.get(order).parts[0].points_minor;
    club.returns(order, 0).await;
    club.audit().await;
    // Hàng trả làm mất điểm tích của nó; cộng lại để chỉ so phần điểm đã đổi.
    let read = club.here.db().read_latest();
    let uses = read.find::<Fact>().all().await.unwrap();
    let back = uses.iter().map(|one| one.returned * one.value_minor).sum();
    (paid, back)
}

#[tokio::test]
async fn tra_mot_mon_hai_loai_diem_khac_han() {
    TestDatabase::run(async |test| {
        let (paid, back) = mixed(test, 10, 1_000, "2026-09-01").await;
        assert!((paid - back).abs() < 1_000, "paid {paid} back {back}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tra_mot_mon_hai_loai_diem_cung_han() {
    TestDatabase::run(async |test| {
        let (paid, back) = mixed(test, 10, 1_000, "2026-08-21").await;
        assert!((paid - back).abs() < 1_000, "paid {paid} back {back}");
    })
    .await
    .unwrap();
}

/// `orders` giả trả lời xong thì dừng lại: đơn đổi tiếp trong lúc câu trả lời cũ còn trên đường.
struct Slow {
    inner: Arc<FakeOrders>,
    hold: AtomicBool,
    asked: Semaphore,
    go: Semaphore,
}

#[autoxide_kernel::async_trait]
impl Purchases for Slow {
    async fn purchases(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<Purchase>, Error> {
        let found = self.inner.purchases(tenant, ids).await?;
        if self.hold.swap(false, Ordering::SeqCst) {
            self.asked.add_permits(1);
            self.go.acquire().await.unwrap().forget();
        }
        Ok(found)
    }

    async fn ids_after(&self, tenant: &TenantContext, after: Uuid) -> Result<Vec<Uuid>, Error> {
        self.inner.ids_after(tenant, after).await
    }
}

async fn slow_club(test: &TestDatabase) -> (Arc<Club>, Arc<Slow>) {
    test.clock().set(at(OPENING));
    let app = shop(test).await;
    let inner = Arc::new(FakeOrders::default());
    let slow = Arc::new(Slow {
        inner: inner.clone(),
        hold: AtomicBool::new(false),
        asked: Semaphore::new(0),
        go: Semaphore::new(0),
    });
    app.api::<dyn Loyalty>().unwrap().plug_purchases(slow.clone()).unwrap();
    let here = app.default_tenant();
    let club = Club { app, orders: inner, here, who: "boss" };
    club.clock().set(at(OPENING));
    ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(json!({})))).await;
    (Arc::new(club), slow)
}

/// Hai tin về một đơn do hai nơi cùng xử lý (core giao không theo thứ tự, nhiều tiến trình): tin "hoàn tất" hỏi `orders` trước, tin "đã trả hàng" hỏi sau mà ghi trước.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cau_tra_loi_cu_ghi_sau() {
    TestDatabase::run(async |test| {
        let (club, slow) = slow_club(test).await;
        let ada = club.member("Ada").await;
        let order = club.places(ada, &[goods(1_000_000)], 0).await.unwrap();
        let done = club.orders.get(order).completed(Timestamp::now(), true);
        club.orders.set(&club.here, done);
        slow.hold.store(true, Ordering::SeqCst);
        let (late, clock) = (club.clone(), club.clock().clone());
        let first = tokio::spawn(async move { clock.run(late.told(order)).await });
        slow.asked.acquire().await.unwrap().forget();
        club.returns(order, 0).await;
        assert_eq!(club.points(ada).await, 0);
        slow.go.add_permits(1);
        first.await.unwrap();
        // Lượt đầu ngày sửa được không?
        club.morning_of("2026-08-21").await;
        club.reconcile().await;
        assert_eq!(club.points(ada).await, 0, "every thing was returned");
    })
    .await
    .unwrap();
}

/// Khoá dài của file nhập.
#[tokio::test]
async fn khoa_dai() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let mut seen = Vec::new();
        for length in [93, 94, 100] {
            let body = json!({"csv": format!("customer,points\n{ada},30"), "key": "k".repeat(length), "note": "x"});
            let (status, _) = call(&club, "POST", "/points/import", "boss", Some(body)).await;
            seen.push(status.as_u16());
        }
        let body = json!({"key": "k".repeat(100), "points": 70, "reason": "goodwill", "note": "x"});
        ok(&club, "POST", &format!("/{ada}/points"), "boss", Some(body)).await;
        assert_eq!(seen, [200; 3]);
    })
    .await
    .unwrap();
}

/// Đơn của người KHÔNG là hội viên lúc đặt, sau đó hồ sơ gộp vào một hội viên cũ: `docs/DECISIONS.md` nói đơn đó không tính. Lượt đi hết mọi đơn thì sao?
#[tokio::test]
async fn gop_roi_di_het_moi_don() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let bob = uuid(&customer(&club, "boss", json!({"name": "Bob"})).await);
        club.clock().set(at("2026-08-25T03:00:00Z"));
        club.buys(bob, 2_000_000).await;
        merge(&club, ada, bob).await;
        let before = club.points(ada).await;
        run(&club.app, &club.here, &Again {}).await;
        club.audit().await;
        assert_eq!(club.points(ada).await, before);
    })
    .await
    .unwrap();
}

/// Gửi lại file nhập theo email sau khi hồ sơ đó đã gộp vào hồ sơ khác.
#[tokio::test]
async fn gui_lai_file_sau_khi_gop() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let old = customer(&club, "boss", json!({"name": "Ada cũ", "email": "ada@example.com"})).await;
        let file = json!({"csv": "customer,points\nada@example.com,500", "key": "f1", "note": "x", "enrol": true, "ages_checked": true});
        ok(&club, "POST", "/points/import", "boss", Some(file.clone())).await;
        merge(&club, ada, uuid(&old)).await;
        assert_eq!(club.points(ada).await, 500);
        ok(&club, "POST", "/points/import", "boss", Some(file)).await;
        assert_eq!(club.points(ada).await, 500);
    })
    .await
    .unwrap();
}

/// Trả hàng từng phần sau khi một phần điểm hết hạn: tổng đòi lại phải đúng bằng số đã TIÊU, dù đi qua mấy bước.
#[tokio::test]
async fn doi_tung_phan_sau_het_han() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let order =
            club.places(ada, &[goods(400_000), goods(400_000), goods(200_000)], 0).await.unwrap();
        club.completes(order).await;
        club.places(ada, &[goods(1_000_000)], 50).await.unwrap();
        club.morning_of("2027-09-01").await;
        // Hưởng 100, tiêu 50, hết hạn 50.
        let mut seen = Vec::new();
        for part in [80, 40, 0, 80, 40, 80, 0, 100] {
            club.turns(order, |mut purchase| {
                let mut left = (100 - part) * 10_000;
                for one in &mut purchase.parts {
                    one.returned_minor = one.total_minor.min(left);
                    left -= one.returned_minor;
                }
                purchase
            })
            .await;
            club.audit().await;
            seen.push((100 - part, club.points(ada).await));
        }
        // Cùng một tình trạng của đơn thì cùng một số dư, đi đường nào tới cũng vậy.
        let mut known = BTreeMap::new();
        for (back, balance) in seen {
            let first = *known.entry(back).or_insert(balance);
            assert_eq!(first, balance, "returned {back}");
        }
    })
    .await
    .unwrap();
}

/// Báo cáo cho người quản lý chương trình: phần điểm đã TRẢ LẠI không được tính là đã bớt (`Report::redeemed_minor`).
#[tokio::test]
async fn bao_cao_sau_khi_tra_hang() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 1_000).await;
        let order = club.places(ada, &[goods(200_000)], 1_000).await.unwrap();
        club.completes(order).await;
        club.returns(order, 0).await;
        assert_eq!(club.points(ada).await, 1_000);
        let seen = ok(&club, "GET", "/loyalty/report", "boss", None).await;
        assert_eq!(seen["redeemed_minor"], 0, "{seen}");
    })
    .await
    .unwrap();
}

/// Như p03, nhưng câu trả lời cũ nằm trong lượt đi hết mọi đơn (sau khi gộp khách thuê, hay module chạy lại): hàng trả đúng lúc đó.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn luot_di_het_moi_don_ghi_de() {
    TestDatabase::run(async |test| {
        let (club, slow) = slow_club(test).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 50).await;
        let order = club.buys(ada, 6_000_000).await;
        assert_eq!(club.points(ada).await, 650);
        slow.hold.store(true, Ordering::SeqCst);
        let (late, clock) = (club.clone(), club.clock().clone());
        let first =
            tokio::spawn(async move { clock.run(run(&late.app, &late.here, &Again {})).await });
        slow.asked.acquire().await.unwrap().forget();
        club.returns(order, 0).await;
        assert_eq!(club.points(ada).await, 50);
        slow.go.add_permits(1);
        first.await.unwrap();
        for day in ["2026-08-21", "2026-08-22"] {
            club.morning_of(day).await;
        }
        assert_eq!(club.points(ada).await, 50, "everything was returned");
    })
    .await
    .unwrap();
}

/// Khoá của lệnh điều chỉnh và khoá của file là hai loại; cùng tên file mà số khác thì bị từ chối chứ không lờ đi.
#[tokio::test]
async fn khoa_cua_lenh_va_cua_file() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let body = json!({"key": "import:f1", "points": 1, "reason": "goodwill", "note": "x"});
        ok(&club, "POST", &format!("/{ada}/points"), "boss", Some(body)).await;
        let file = |points: i64| Some(json!({"csv": format!("customer,points\n{ada},{points}"), "key": "f1", "note": "x"}));
        assert_eq!(ok(&club, "POST", "/points/import", "boss", file(500)).await["added"], 1);
        let found = refused(&club, "POST", "/points/import", "boss", file(900)).await;
        assert_eq!(found.2, ["lines.2.points:changed"]);
        assert_eq!(club.points(ada).await, 501);
    })
    .await
    .unwrap();
}

/// Tin trả hàng của một đơn đã hoàn tất thất lạc: lượt đầu ngày tự khớp lại.
#[tokio::test]
async fn tin_that_lac_cua_don_da_xong() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let order = club.buys(ada, 1_000_000).await;
        let mut purchase = club.orders.get(order);
        purchase.parts[0].returned_minor = 1_000_000;
        club.orders.set(&club.here, purchase);
        assert_eq!(club.points(ada).await, 100);
        club.morning_of("2026-08-21").await;
        assert_eq!(club.points(ada).await, 0);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Như core xếp khi module chạy lại: thân không nói gì.
#[derive(Debug, Serialize, Deserialize)]
struct Again {}

impl Job for Again {
    const KIND: &'static str = crate::loyalty::daily::CATCH_UP;
}

/// Đi hết đơn thì từng chặng một, nhớ chỗ đã tới: tới đơn cuối dù mỗi chặng chỉ đi được vài đơn. Job xếp bằng thân `null` của core cũng vậy.
#[tokio::test]
async fn di_het_don_tung_chang() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let mut orders = Vec::new();
        for _ in 0..23 {
            orders.push(club.places(ada, &[goods(100_000)], 0).await.unwrap());
        }
        for id in &orders {
            club.orders.set(&club.here, club.orders.get(*id).completed(Timestamp::now(), true));
        }
        run(&club.app, &club.here, &Again {}).await;
        assert_eq!(club.points(ada).await, 230);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Đơn hoàn tất mà chưa trả đủ tiền: rời rồi vào lại, sau đó tiền mới đủ thì cũng không tích, như đơn chưa hoàn tất.
#[tokio::test]
async fn roi_thi_don_chua_tra_du_cung_thoi() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let owing = club.places(ada, &[goods(1_000_000)], 0).await.unwrap();
        club.turns(owing, |one| one.completed(Timestamp::now(), false)).await;
        let uri = format!("/{ada}/membership");
        assert_eq!(call(&club, "DELETE", &uri, "boss", None).await.0.as_u16(), 204);
        club.enrol(ada).await;
        club.turns(owing, |one| one.completed(Timestamp::now(), true)).await;
        assert_eq!(club.points(ada).await, 0);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Đơn huỷ sau khi người mua đã rời: điểm quay về bù nợ, phần dư mất như mọi điểm khác lúc rời.
#[tokio::test]
async fn diem_ve_sau_khi_da_roi() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        for (owes, left) in [(0, 0), (150, -50), (50, 0)] {
            let ada = club.member("Ada").await;
            let first = club.buys(ada, 10_000 * (owes + 100)).await;
            let order = club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
            club.places(ada, &[goods(10_000_000)], owes).await.unwrap();
            let uri = format!("/{ada}/membership");
            if owes > 0 {
                club.turns(first, |mut one| {
                    one.parts[0].returned_minor = 10_000 * owes;
                    one
                })
                .await;
            }
            assert_eq!(call(&club, "DELETE", &uri, "boss", None).await.0.as_u16(), 204);
            club.cancels(order).await;
            club.audit().await;
            assert_eq!(club.enrol(ada).await["points"], left, "owes {owes}");
        }
    })
    .await
    .unwrap();
}
