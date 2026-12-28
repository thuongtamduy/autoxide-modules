//! Dữ liệu về người: xuất cho nhân viên, bỏ dấu khi tài khoản bị xoá, chữ tự do và tin cũ tự hết hạn; con số không đổi.

use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::privacy::USER_DELETED;

use super::*;
use crate::entity::{Cash, History, Parcel, Tariff, Update};
use crate::people::People;

#[tokio::test]
async fn nhan_vien_bi_xoa() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "delivered", "collected_minor": 1_000})).await;
        let cash = id(&store.cash_of(&parcel).await);
        ok(
            &store,
            "boss",
            "POST",
            &format!("/shipping/collections/{cash}/check"),
            Some(json!({"note": "ok"})),
        )
        .await;
        let tenant = store.default_tenant();
        let export = async || {
            let boss = Uuid::from_u128(BOSS);
            store.modules().personal_data().export(&tenant, boss).await.unwrap()["shipping"].clone()
        };
        let data = export().await;
        for (name, count) in [
            ("parcels_created", 1),
            ("steps_recorded", 2),
            ("fee_tables_created", 3),
            ("cash_checked", 1),
        ] {
            assert_eq!(data[name].as_array().unwrap().len(), count, "{name}: {data}");
        }
        let payload = json!({"before": {"id": Uuid::from_u128(BOSS)}, "after": null});
        let event = Delivered::new(tenant.clone(), "auth", USER_DELETED, payload);
        for _ in 0..2 {
            People.handle(&event).await.unwrap();
        }
        let data = export().await;
        assert!(!data.to_string().contains(&text(&parcel["number"])), "{data}");
        let read = tenant.db().read_latest();
        assert!(
            read.find::<History>().all().await.unwrap().iter().all(|row| row.created_by.is_none())
        );
        let row = read.find::<Cash>().one().await.unwrap().unwrap();
        assert_eq!(
            (row.checked_by, row.reported_by, row.collected_minor),
            (None, None, Some(1_000))
        );
        assert_eq!(store.order_seen(&order).await["status"], "delivered");
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chu_tu_do_het_han() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.fake, &pan).await;
        let body = json!({"order_id": order["id"], "note": "GHICHUCU"});
        let parcel = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
        store.app.clock().set(at("2026-12-21T03:00:00Z"));
        store.tells(json!([{"id": "1", "code": parcel["tracking_code"], "status": "picked_up", "at": "2026-12-20T05:00:00Z"}])).await;
        store.say(&parcel, json!({"status": "failed", "reason": "other", "note": "GHICHUCU"})).await;
        store.app.clock().advance(Duration::from_hours(1));
        store.say(&parcel, json!({"status": "delivered", "note": "GHICHUCU"})).await;
        let tenant = store.default_tenant();
        let left = async || {
            let seen = store.seen(&parcel).await;
            let uri = format!("/shipping/parcels/{}/history?limit=200", id(&parcel));
            let (_, history) = call(&store, "boss", "GET", &uri, None).await;
            let count = format!("{seen}{history}").matches("GHICHUCU").count();
            let updates = tenant.db().read_latest().find::<Update>().count().await.unwrap();
            (count, updates)
        };
        assert_eq!(left().await, (3, 1));
        pass(&store, Duration::from_days(59)).await;
        assert_eq!(left().await, (3, 1));
        pass(&store, Duration::from_days(2)).await;
        assert_eq!(left().await, (3, 0));
        pass(&store, Duration::from_days(32)).await;
        assert_eq!(left().await, (0, 0));
        assert_eq!(store.seen(&parcel).await["status"], "delivered");
    })
    .await
    .unwrap();
}

/// Từng cột giữ ID người đều được nêu cho lượt quét mỗi đêm của `privacy`, và thôi nêu khi đã bỏ dấu.
#[tokio::test]
async fn neu_moi_nguoi_con_dau() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.tells(json!([{"id": "1", "code": parcel["tracking_code"], "status": "picked_up", "at": "2026-12-20T02:00:00Z"}])).await;
        let tenant = store.default_tenant();
        assert_eq!(modules_common::people_check::listed(&People, &tenant).await.unwrap(), [Uuid::from_u128(BOSS)]);
        modules_common::person_marks!(People, tenant, [
            Parcel[ID] CREATED_BY,
            Parcel[ID] DOING_BY,
            History[ID] CREATED_BY,
            Cash[ID] CHECKED_BY,
            Cash[ID] REPORTED_BY,
            Update[ID] CREATED_BY,
            Tariff[ID] CREATED_BY,
        ]);
    })
    .await
    .unwrap();
}
