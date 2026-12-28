//! Dữ liệu cá nhân của chương trình: xuất đủ, xoá sạch, và xoá tài khoản nhân viên thì không còn tên họ.

use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::privacy::USER_DELETED;

use super::*;
use crate::loyalty::entity::TierChange;
use crate::people::People;

async fn user_deleted(club: &Club, user: u128) {
    let payload = json!({"before": {"id": Uuid::from_u128(user)}, "after": null});
    let event = Delivered::new(club.default_tenant(), "auth", USER_DELETED, payload);
    for _ in 0..2 {
        People { outbox: None, secrets: None }.handle(&event).await.unwrap();
    }
}

async fn left(club: &Club) -> [i64; 6] {
    let tenant = club.default_tenant();
    let read = tenant.db().read_latest();
    [
        read.find::<Member>().count().await.unwrap(),
        read.find::<Bucket>().count().await.unwrap(),
        read.find::<Entry>().count().await.unwrap(),
        read.find::<PointsOrder>().count().await.unwrap(),
        read.find::<Fact>().count().await.unwrap(),
        read.find::<TierChange>().count().await.unwrap(),
    ]
}

#[tokio::test]
async fn xuat_va_xoa() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let lan = ok(&club, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        let lan = uuid(&text(&lan["id"]));
        club.enrol(lan).await;
        club.buys(lan, 1_000_000).await;
        let body = json!({"key": "k", "points": 5, "reason": "goodwill", "note": "NOIBOMEMBER"});
        ok(&club, "POST", &format!("/{lan}/points"), "boss", Some(body)).await;
        let open = club.places(lan, &[goods(100_000)], 10).await.unwrap();
        let tenant = club.default_tenant();
        let people = club.modules().personal_data();
        let data = people.export(&tenant, Uuid::from_u128(0x1a)).await.unwrap();
        let loyalty = &data["customers"]["profile"]["loyalty"];
        assert_eq!(
            (&loyalty["points"], loyalty["ledger"].as_array().unwrap().len()),
            (&json!(95), 3)
        );
        assert_eq!(
            (&loyalty["tiers"][0]["to"], loyalty["orders"].as_array().unwrap().len()),
            (&json!("Bạc"), 2)
        );
        assert!(
            !data["customers"].to_string().contains("NOIBOMEMBER"),
            "the buyer gets no words of staff"
        );
        let staff = people.export(&tenant, Uuid::from_u128(1)).await.unwrap();
        // Một lệnh sửa điểm, và bộ quy tắc của cửa hàng.
        assert_eq!(staff["customers"]["loyalty_changes_made"], 2);
        // Nhân viên bị xoá: con số ở lại, tên họ thì không.
        user_deleted(&club, 1).await;
        let entries: Vec<Entry> = tenant.db().read_latest().find().all().await.unwrap();
        assert!(entries.len() == 3 && entries.iter().all(|entry| entry.created_by.is_none()));
        club.audit().await;
        user_deleted(&club, 0x1a).await;
        assert_eq!(left(&club).await, [0; 6]);
        // Tin về đơn cũ tới sau khi đã xoá: không dựng lại gì.
        club.completes(open).await;
        club.loyalty().drop_order(&tenant, open).await.unwrap();
        club.start_day().await;
        assert_eq!(left(&club).await, [0; 6]);
    })
    .await
    .unwrap();
}
