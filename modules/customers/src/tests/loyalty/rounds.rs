//! Việc đầu ngày đi từng chặng, mỗi chặng một job ngắn: chương trình có bao nhiêu hội viên cũng đi hết, và một người hỏng không giữ ai lại.

use super::*;
use crate::loyalty::rounds::{BATCH, PAGES};

use self::lab::SqlQueries as _;

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod lab {
    pub(super) use autoxide_kernel::unstable::db::SqlQueries;
}

/// Payload của các job đi vòng: core bỏ payload của job đã xong nên job đó là `null`.
async fn stretches(club: &Club) -> Vec<Value> {
    let kind = crate::loyalty::daily::ROUND;
    let sql = format!(
        "SELECT CAST(payload AS TEXT) FROM customers_jobs WHERE kind = '{kind}' ORDER BY id"
    );
    let tenants = autoxide_testkit::all_tenants(club.here.database());
    let rows: Vec<(String,)> = tenants.read().sql(&sql).all().await.unwrap();
    rows.iter().map(|(raw,)| serde_json::from_str(raw).unwrap()).collect()
}

#[tokio::test]
async fn moi_chang_mot_job() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let leg = usize::try_from(BATCH).unwrap() * PAGES;
        let shown = ok(&club, "GET", "/public/loyalty", "", None).await;
        let silver = shown["tiers"][0]["tier_id"].clone();
        let mut ids = Vec::new();
        // Hai chặng đầy và một chặng lẻ.
        for at in 0..=2 * leg {
            let id = club.member(&format!("Khách {at}")).await;
            club.gives(id, 7).await;
            let tier = json!({"tier_id": silver, "until": "2027-08-31", "note": "x"});
            ok(&club, "PUT", &format!("/{id}/tier"), "boss", Some(tier)).await;
            ids.push(id);
        }
        let before = stretches(&club).await.len();
        club.morning_of("2027-09-01").await;
        for id in &ids {
            let seen = club.seen(*id).await;
            assert_eq!((&seen["points"], &seen["tier"]), (&json!(0), &Value::Null));
            assert_eq!(ledger(&club, *id).await, lines(&[("adjust", 7), ("expire", -7)]));
        }
        // Bốn vòng; vòng bỏ điểm và vòng xét hạng đi ba chặng.
        assert_eq!(stretches(&club).await.len() - before, 3 + 1 + 1 + 3);
        // Chạy lại không làm gì thêm.
        club.start_day().await;
        assert_eq!(ledger(&club, ids[0]).await, lines(&[("adjust", 7), ("expire", -7)]));
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Một hội viên không ghi được (ở đây: một ràng buộc thêm vào lúc thử) thì mọi người khác vẫn xong trong lượt đó; người ấy được thử lại riêng.
#[tokio::test]
async fn mot_nguoi_hong_khong_giu_nguoi_sau() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let first = club.member("Hỏng").await;
        club.gives(first, 3).await;
        club.morning_of("2027-09-01").await;
        let mut others = Vec::new();
        for at in 0..5 {
            let id = club.member(&format!("Khách {at}")).await;
            club.gives(id, 7).await;
            others.push(id);
        }
        club.gives(first, 5).await;
        let index = "CREATE UNIQUE INDEX one_expiry_each ON customers_points_entry (customer_id) WHERE kind = 'expire'";
        let tenants = autoxide_testkit::all_tenants(club.here.database());
        let write = tenants.begin_write().await.unwrap();
        write.sql(index).execute().await.unwrap();
        write.commit().await.unwrap();
        club.morning_of("2028-10-01").await;
        for id in &others {
            assert_eq!(ledger(&club, *id).await, lines(&[("adjust", 7), ("expire", -7)]));
        }
        assert_eq!(ledger(&club, first).await.len(), 3);
        let alone = stretches(&club).await;
        let alone: Vec<_> = alone.iter().filter(|one| !one["only"].is_null()).collect();
        assert_eq!(alone.len(), 1, "{alone:?}");
        assert_eq!((&alone[0]["round"], &alone[0]["only"]), (&json!("expire"), &json!(first)));
        let write = tenants.begin_write().await.unwrap();
        write.sql("DROP INDEX one_expiry_each").execute().await.unwrap();
        write.commit().await.unwrap();
        club.clock().advance(Duration::from_hours(1));
        settle(&club).await;
        assert_eq!(ledger(&club, first).await[3], ("expire".to_owned(), -5));
        club.audit().await;
    })
    .await
    .unwrap();
}
