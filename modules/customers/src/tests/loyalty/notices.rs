//! Tin cho người mua: lên, xuống hạng, điểm sắp hết hạn; đúng người, đúng một lần, không lộ gì ra ngoài.

use autoxide_notifications::api::{Notification, Recipient};

use super::*;

/// (loại tin, người nhận, tham số), theo thứ tự gửi.
fn told(club: &Club) -> Vec<(String, Uuid, Value)> {
    let notifier = club.api::<FakeNotifier>().unwrap();
    let ours = notifier.sent().into_iter().filter(|one| one.kind != "customers.duplicates_waiting");
    ours.map(|one: Notification| {
        let Recipient::User(user) = one.recipient else { panic!("{one:?}") };
        assert_eq!(one.link.as_deref(), Some("/account/membership"));
        (one.kind.clone(), user, one.params)
    })
    .collect()
}

#[tokio::test]
async fn bao_dung_nguoi_mot_lan() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let lan = ok(&club, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        let lan = uuid(&text(&lan["id"]));
        club.enrol(lan).await;
        // Khách không có tài khoản: không có ai để báo.
        let guest = club.member("Khách").await;
        for id in [lan, guest] {
            club.buys(id, 1_000_000).await;
        }
        settle(&club).await;
        let account = Uuid::from_u128(0x1a);
        let up = |tier: &str| ("customers.tier_up".to_owned(), account, json!({ "tier": tier }));
        assert_eq!(told(&club), [up("Bạc")]);
        club.buys(lan, 4_000_000).await;
        settle(&club).await;
        assert_eq!(told(&club), [up("Bạc"), up("Vàng")]);
        // 500 điểm hết hạn 31/8/2027: báo một lần, trong 30 ngày cuối.
        for day in ["2027-07-31", "2027-08-01", "2027-08-02", "2027-08-03"] {
            club.morning_of(day).await;
        }
        let expiring = json!({"points": 500, "day": "31/08/2027"});
        assert_eq!(told(&club)[2..], [("customers.points_expiring".to_owned(), account, expiring)]);
        // Hết hạn giữ hạng.
        club.morning_of("2027-09-01").await;
        settle(&club).await;
        assert_eq!(told(&club)[3..], [("customers.tier_down".to_owned(), account, json!({}))]);
    })
    .await
    .unwrap();
}
