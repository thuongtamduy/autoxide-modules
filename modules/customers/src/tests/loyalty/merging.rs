//! Gộp hai hồ sơ của một người: điểm, nợ, hạng, đơn đang đi dở.

use super::*;

/// Gộp `from` vào `to`.
pub(super) async fn merge(club: &Club, to: Uuid, from: Uuid) {
    let body = json!({"source_id": from, "source_version": "*", "account_verified": true});
    let sent = club.post(&format!("{API}/{to}/merge")).token(club.who).header("if-match", "*");
    let answer = sent.json(body).send().await.unwrap();
    assert!(answer.status_code().is_success(), "{}", answer.text());
}

/// Hai hội viên, mỗi người có điểm, có đơn đang đi dở: cộng lại đúng từng điểm, đơn của hồ sơ đã mất vẫn tích và trả điểm vào hồ sơ còn.
#[tokio::test]
async fn hai_hoi_vien() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let (old, new) = (club.member("Ada cũ").await, club.member("Ada").await);
        club.buys(old, 700_000).await;
        club.buys(new, 600_000).await;
        club.gives(new, 40).await;
        let waiting = club.places(old, &[goods(200_000)], 20).await.unwrap();
        let cancelled = club.places(old, &[goods(200_000)], 30).await.unwrap();
        club.told(waiting).await;
        assert_eq!((club.points(old).await, club.points(new).await), (20, 100));
        merge(&club, new, old).await;
        club.audit().await;
        let seen = club.seen(new).await;
        assert_eq!(seen["points"], 120);
        // 700.000 + 600.000: cộng lại mới đủ hạng bạc.
        assert_eq!((&seen["tier"]["name"], &seen["measured"]), (&json!("Bạc"), &json!(1_300_000)));
        assert_eq!(refused(&club, "GET", &format!("/{old}/membership"), "boss", None).await.0, 404);
        club.cancels(cancelled).await;
        assert_eq!(club.points(new).await, 150);
        club.completes(waiting).await;
        assert_eq!(club.points(new).await, 150 + 19);
        // Giỏ mở từ trước vẫn cầm ID cũ.
        let late = club.places(old, &[goods(100_000)], 10).await.unwrap();
        club.completes(late).await;
        assert_eq!(club.points(new).await, 169 - 10 + 9);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Hồ sơ kia đang nợ: nợ trừ vào điểm. Hồ sơ kia đã rời: người còn tham gia thì vẫn tham gia.
#[tokio::test]
async fn no_va_nguoi_da_roi() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let (debtor, ada) = (club.member("Nợ").await, club.member("Ada").await);
        let first = club.buys(debtor, 1_000_000).await;
        club.places(debtor, &[goods(100_000)], 100).await.unwrap();
        club.returns(first, 0).await;
        club.gives(ada, 130).await;
        merge(&club, ada, debtor).await;
        assert_eq!(club.points(ada).await, 30);
        club.audit().await;
        for (keeps_member, points) in [(true, 30), (false, 30)] {
            let gone = club.member("Đã rời").await;
            club.gives(gone, 5).await;
            let (status, _) =
                call(&club, "DELETE", &format!("/{gone}/membership"), "boss", None).await;
            assert_eq!(status.as_u16(), 204);
            let (to, from) = if keeps_member { (ada, gone) } else { (gone, ada) };
            merge(&club, to, from).await;
            assert_eq!(club.points(to).await, points, "keeps_member: {keeps_member}");
            club.audit().await;
        }
    })
    .await
    .unwrap();
}

/// Chỉ một bên là hội viên: gộp chiều nào thì người còn lại cũng là hội viên với đủ điểm và hạng.
#[tokio::test]
async fn chi_mot_ben_la_hoi_vien() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        for member_is_source in [true, false] {
            let member = club.member("Ada").await;
            club.buys(member, 5_000_000).await;
            let plain = uuid(&customer(&club, "boss", json!({"name": "Khách"})).await);
            let (to, from) = if member_is_source { (plain, member) } else { (member, plain) };
            merge(&club, to, from).await;
            let seen = club.seen(to).await;
            assert_eq!((&seen["points"], &seen["tier"]["name"]), (&json!(500), &json!("Vàng")));
            club.audit().await;
        }
        assert_eq!(rows_of_members(&club).await, 2);
    })
    .await
    .unwrap();
}

async fn rows_of_members(club: &Club) -> i64 {
    club.here.db().read_latest().find::<Member>().count().await.unwrap()
}

/// Hạng cao hơn thắng, kể cả hạng nhân viên đặt; hạn giữ đi theo hạng.
#[tokio::test]
async fn giu_hang_cao_hon() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let (ada, vip) = (club.member("Ada").await, club.member("Ada VIP").await);
        club.buys(ada, 1_000_000).await;
        let all = ok(&club, "GET", "/public/loyalty", "", None).await;
        let gold =
            json!({"tier_id": all["tiers"][1]["tier_id"], "until": "2026-10-15", "note": "x"});
        ok(&club, "PUT", &format!("/{vip}/tier"), "boss", Some(gold)).await;
        merge(&club, ada, vip).await;
        let seen = club.seen(ada).await;
        assert_eq!(
            (&seen["tier"]["name"], &seen["tier"]["until"]),
            (&json!("Vàng"), &json!("2026-10-15"))
        );
        club.morning_of("2026-10-16").await;
        assert_eq!(club.seen(ada).await["tier"]["name"], "Bạc");
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Hai ngăn cùng giá trị, cùng hạn ở hai hồ sơ, một bên đã hết hạn một phần: đòi lại sau khi gộp vẫn không đòi điểm đã hết hạn.
#[tokio::test]
async fn phan_da_het_han_di_theo() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let (old, new) = (club.member("Ada cũ").await, club.member("Ada").await);
        let orders = [club.buys(old, 1_000_000).await, club.buys(new, 1_000_000).await];
        club.places(old, &[goods(100_000)], 40).await.unwrap();
        club.morning_of("2027-09-01").await;
        merge(&club, new, old).await;
        for order in orders {
            club.returns(order, 0).await;
        }
        assert_eq!(club.points(new).await, -40);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Gộp dây chuyền khi đơn đang đi dở: Ada vào Bob (đã rời), Bob vào Cy. Đơn cũ của Ada hoàn tất, huỷ, rồi trả hàng thì vẫn về đúng người còn lại.
#[tokio::test]
async fn gop_day_chuyen() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let (ada, bob) = (club.member("Ada").await, club.member("Bob").await);
        let cy = club.member("Cy").await;
        club.gives(ada, 300).await;
        club.gives(bob, 30).await;
        let done = club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
        let gone = club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
        for id in [done, gone] {
            club.told(id).await;
        }
        // Bob rời trước khi nhận hồ sơ của Ada: 30 điểm mất.
        let uri = format!("/{bob}/membership");
        assert_eq!(call(&club, "DELETE", &uri, "boss", None).await.0.as_u16(), 204);
        merge(&club, bob, ada).await;
        merge(&club, cy, bob).await;
        assert_eq!(club.points(cy).await, 100);
        club.completes(done).await;
        club.cancels(gone).await;
        club.audit().await;
        assert_eq!(club.points(cy).await, 100 + 100 + 99);
        club.returns(done, 0).await;
        club.audit().await;
        assert_eq!(club.points(cy).await, 300);
    })
    .await
    .unwrap();
}

/// Quy tắc mới đổi giá trị một điểm: hai hồ sơ có điểm của hai thời gộp lại thì mỗi điểm giữ giá trị của nó, dùng được cùng lúc.
#[tokio::test]
async fn diem_khac_gia_tri() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 10).await;
        let next = json!({"starts_on": "2026-09-01", "point_value_minor": 1_000});
        ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(next))).await;
        club.morning_of("2026-09-01").await;
        let bob = club.member("Bob").await;
        club.gives(bob, 100).await;
        merge(&club, ada, bob).await;
        assert_eq!(club.seen(ada).await["worth_minor"], 101_000);
        let offer = club.price(ada, 110, &[goods(1_000_000)], false).await.unwrap().unwrap();
        assert_eq!((offer.used, offer.used_minor), (110, 101_000));
        club.audit().await;
    })
    .await
    .unwrap();
}
