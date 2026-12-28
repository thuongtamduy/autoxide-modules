//! Dữ liệu cá nhân của chương trình: xuất đủ, xoá sạch, và xoá tài khoản nhân viên thì không còn tên họ.

use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::privacy::USER_DELETED;

use super::*;
use crate::loyalty::entity::{TierChange, Version};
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

/// Người từng sửa điểm, đặt hạng, soạn quy tắc được nêu cho lượt dọn mỗi đêm, thôi nêu khi đã bỏ tên. ID của hội viên thì không: họ không có tài khoản, nêu ra là dữ liệu của họ bị xoá.
#[tokio::test]
async fn neu_nguoi_tung_lam() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 50).await;
        let rules = ok(&club, "GET", "/loyalty/versions", "boss", None).await;
        let gold =
            json!({"tier_id": rules[0]["tiers"][1]["tier_id"], "until": "2027-01-31", "note": "x"});
        ok(&club, "PUT", &format!("/{ada}/tier"), "boss", Some(gold)).await;
        let (people, tenant) = (People { outbox: None, secrets: None }, club.default_tenant());
        let listed = modules_common::people_check::listed(&people, &tenant).await.unwrap();
        assert_eq!(listed, [Uuid::from_u128(1)], "chỉ nhân viên đã làm");
        modules_common::person_marks!(
            people,
            tenant,
            [Entry[ID] CREATED_BY, TierChange[ID] CREATED_BY, Version[ID] CREATED_BY]
        );
        // Bỏ tên người làm không đụng tới điểm và hạng.
        let seen = club.seen(ada).await;
        assert_eq!((&seen["points"], &seen["tier"]["name"]), (&json!(50), &json!("Vàng")));
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Chủ tài khoản là hội viên, tài khoản không còn: lượt dọn mỗi đêm nêu họ, và tin xoá bỏ trọn hồ sơ cùng điểm, hạng.
#[tokio::test]
async fn hoi_vien_mat_tai_khoan() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let lan = ok(&club, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        let lan = uuid(&text(&lan["id"]));
        club.enrol(lan).await;
        club.buys(lan, 1_000_000).await;
        let ada = club.member("Ada").await;
        club.buys(ada, 1_000_000).await;
        let (people, tenant) = (People { outbox: None, secrets: None }, club.default_tenant());
        let listed = modules_common::people_check::listed(&people, &tenant).await.unwrap();
        assert!(listed.contains(&Uuid::from_u128(0x1a)) && !listed.contains(&ada), "{listed:?}");
        user_deleted(&club, 0x1a).await;
        let read = tenant.db().read_latest();
        let of_lan = Entry::CUSTOMER_ID.eq(lan);
        assert_eq!(read.find::<Entry>().filter(of_lan).count().await.unwrap(), 0);
        assert_eq!(club.points(ada).await, 100, "hội viên khác còn nguyên");
        let listed = modules_common::people_check::listed(&people, &tenant).await.unwrap();
        assert!(!listed.contains(&Uuid::from_u128(0x1a)), "{listed:?}");
        club.audit().await;
    })
    .await
    .unwrap();
}
