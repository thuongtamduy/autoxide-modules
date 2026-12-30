//! Phản ví dụ của lượt kiểm độc lập thứ năm: kiện cũ và kiện mới cùng mã, hai kiện huỷ, nhãn bị từ chối, index, lùi rồi nâng lại.

use self::outside::SqlQueries as _;
use super::carrier::{FakeCarrier, Mood};
use super::shop::{acme, delivered, news, next_code, packed, paid, rows, see, shop, twin};
use super::*;
use crate::entity::Parcel;

#[cfg(test)]
mod outside {
    use autoxide_kernel::migration::ModuleMigrations;
    pub(super) use autoxide_kernel::unstable::db::SqlQueries;
    use autoxide_kernel::unstable::migration::Migrator;

    pub(super) fn migrator() -> Migrator {
        Migrator::new(vec![ModuleMigrations::new("shipping", crate::migration::all())]).unwrap()
    }
}

async fn now_of(app: &TestApp) -> Timestamp {
    app.clock().run(async { Timestamp::now() }).await
}

/// Tin "đã giao, thu 125.000" về `code`, xảy ra một giờ trước.
async fn fresh(app: &TestApp, id: &str, code: &str) -> Value {
    app.clock().advance(Duration::from_hours(5));
    let when = now_of(app).await - Duration::from_hours(1);
    json!([{"id": id, "code": code, "status": "delivered", "at": when, "collected": 125_000}])
}

async fn tell(app: &TestApp, hook: &str, tenant: &TenantContext, said: &Value) {
    let (status, answer) = send(app, hook, tenant.id(), said).await;
    assert_eq!(status.as_u16(), 200, "{answer}");
}

/// Kiện 1 mang X1, giao xong, đã thu tiền. 100 ngày sau X1 sang kiện 2 (`given`: hãng cấp lại; không thì người gõ): tin là của kiện 2, kiện 1 đã xong từ lâu.
async fn kien_cu_da_xong(test: &TestDatabase, given: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (one_order, _) = packed(&app, "boss", &a, Some("X1")).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    tell(&app, &hook, &acme, &delivered()).await;
    drain(&app).await;
    assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
    app.clock().advance(Duration::from_days(100));
    let (two_order, two) = if given {
        next_code(&app, "X1");
        packed(&app, "boss", &b, None).await
    } else {
        twin(&app, &acme, &b, "X1").await
    };
    let said = fresh(&app, "2", "X1").await;
    tell(&app, &hook, &acme, &said).await;
    pass(&app, Duration::from_mins(20)).await;
    let got =
        (text(&see(&app, "boss", &two).await["status"]), paid(&app, "boss", &two_order).await);
    assert_eq!(got, ("delivered".to_owned(), 125_000), "{:?}", rows(&acme).await);
    assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
}

#[tokio::test]
async fn kien_cu_da_xong_roi_cap_lai_ma() {
    for given in [true, false] {
        TestDatabase::run(async |test| kien_cu_da_xong(test, given).await).await.unwrap();
    }
}

/// Người bấm huỷ, hãng không chịu (đã lấy hàng). Tin "đã lấy", xảy ra trước lúc bấm huỷ, tới sau: vẫn làm.
#[tokio::test]
async fn huy_khong_duoc() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        next_code(&app, "X1");
        let (_, two) = packed(&app, "boss", &b, None).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        app.api::<FakeCarrier>().unwrap().set(Mood::Refuses);
        let uri = format!("/shipping/parcels/{}/cancel", id(&two));
        let (status, _) = call(&app, "boss", "POST", &uri, Some(json!({"note": "thôi"}))).await;
        assert_eq!(status.as_u16(), 409);
        app.api::<FakeCarrier>().unwrap().set(Mood::Kind);
        assert_eq!(see(&app, "boss", &two).await["booking"], "booked");
        app.clock().advance(Duration::from_mins(1));
        let said = news("1", "X1", "picked_up", "2026-12-20T08:00:00Z", None);
        tell(&app, &hook, &acme, &said).await;
        drain(&app).await;
        let got = text(&see(&app, "boss", &two).await["status"]);
        assert_eq!(got, "picked_up", "{:?}", rows(&acme).await);
    })
    .await
    .unwrap();
}

/// X1 gõ nhầm vào đơn 1 rồi huỷ; gõ vào đơn 2; đơn 2 cũng huỷ (`cancelled_at_carrier`) mà hãng vẫn giao, thu tiền.
#[tokio::test]
async fn hai_kien_huy_khac_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let mut all = Vec::new();
        for _ in 0..2 {
            let order = store.order(&store.fake, &pan).await;
            let body = json!({"order_id": order["id"], "tracking_code": "X1"});
            let parcel = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
            let uri = format!("/shipping/parcels/{}/cancel", id(&parcel));
            let body = json!({"note": "thôi", "cancelled_at_carrier": true});
            ok(&store, "boss", "POST", &uri, Some(body)).await;
            all.push((order, parcel));
        }
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store.tells(delivered()).await;
        pass(&store, Duration::from_mins(20)).await;
        let kept = rows(&store.default_tenant()).await;
        // Không biết hãng thu tiền của đơn nào: người xem thấy tin, và ghi tay (mã của kiện đã huỷ thì không sửa được nữa).
        let why = Some("shipping.update_undecided".to_owned());
        assert_eq!(kept, [("waiting".to_owned(), None, why)]);
    })
    .await
    .unwrap();
}

/// Huỷ rồi lập lại cho CÙNG đơn với cùng mã.
#[tokio::test]
async fn huy_lap_lai_cung_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.fake, &pan).await;
        let body = json!({"order_id": order["id"], "tracking_code": "X1"});
        for turn in 0..3 {
            let parcel = ok(&store, "boss", "POST", "/shipping/parcels", Some(body.clone())).await;
            if turn < 2 {
                let uri = format!("/shipping/parcels/{}/cancel", id(&parcel));
                let body = json!({"note": "thôi", "cancelled_at_carrier": true});
                ok(&store, "boss", "POST", &uri, Some(body)).await;
            }
        }
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store.tells(delivered()).await;
        assert_eq!(paid(&store, "boss", &order).await, 125_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// In nhãn không đổi phiên bản kiện, và lệnh sửa kiện không xoá lần hỏi.
#[tokio::test]
async fn nhan_va_phien_ban() {
    TestDatabase::run(async |test| {
        let own = TestApp::builder(test).module(autoxide_files::module());
        let store = stock_up(people(builder_on(own)).build().await.unwrap()).await;
        born_earlier(&store).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        let label = async || {
            let uri = format!("/api/v1{uri}/label");
            store.get(&uri).token("boss").send().await.unwrap().status_code().as_u16()
        };
        let seen = store.seen(&parcel).await;
        assert_eq!(label().await, 200);
        let version = text(&seen["version"]);
        let body = json!({"note": "gói kỹ"});
        let (status, answer) = call_at(&store, "boss", "PATCH", &uri, &version, Some(body)).await;
        assert_eq!(status.as_u16(), 200, "{answer}");
        store.carrier().set(Mood::Down);
        assert_eq!(label().await, 200, "bản giữ còn đúng sau khi sửa ghi chú");
        let tenant = store.default_tenant();
        let read = tenant.db().read_latest();
        let row = read.find::<Parcel>().one().await.unwrap().unwrap();
        assert!(row.label_asked_at.is_some());
    })
    .await
    .unwrap();
}

/// Nhãn bị hãng từ chối ở lần hỏi lại (`again`): lần in thường sau đó ra gì.
#[tokio::test]
async fn hoi_lai_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let own = TestApp::builder(test).module(autoxide_files::module());
        let store = stock_up(people(builder_on(own)).build().await.unwrap()).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        let label = async |query: &str| {
            let uri = format!("/api/v1/shipping/parcels/{}/label{query}", id(&parcel));
            store.get(&uri).token("boss").send().await.unwrap().status_code().as_u16()
        };
        assert_eq!(label("").await, 200);
        store.app.clock().advance(Duration::from_mins(1));
        store.carrier().set(Mood::Refuses);
        let again = label("?again=true").await;
        store.app.clock().advance(Duration::from_mins(1));
        let plain = label("").await;
        assert_eq!(plain, again, "hãng vừa từ chối mà vẫn đưa nhãn cũ");
    })
    .await
    .unwrap();
}

/// Danh sách `problem=true` dùng index nào, trên nhiều dòng.
#[tokio::test]
async fn index_danh_sach() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store.tells(news("1", "KHONGAI", "delivered", "2026-12-20T08:00:00Z", None)).await;
        let postgres = test.backend() != autoxide_kernel::config::DatabaseBackend::Sqlite;
        let all = autoxide_testkit::all_tenants(store.database());
        let write = all.begin_write().await.unwrap();
        let rest = "org_id, source, event_key, parcel_id, tracking_key, status, happened_at, reason, place, collected_minor, restock, note, state";
        let tail = "created_by, created_by_kind, created_at, done_at";
        let (series, made) = if postgres {
            ("generate_series(1, 20000) AS n(i)", "gen_random_uuid()")
        } else {
            (
                "(WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000) SELECT i FROM n) AS n",
                "randomblob(16)",
            )
        };
        let sql = format!(
            "INSERT INTO shipping_update (id, tenant_id, {rest}, problem, {tail}) SELECT {made}, tenant_id, {rest}, CASE WHEN i % 400 = 0 THEN 'x' ELSE NULL END, {tail} FROM shipping_update, {series}"
        );
        write.sql(&sql).execute().await.unwrap();
        write.commit().await.unwrap();
        let write = all.begin_write().await.unwrap();
        write.sql("ANALYZE").execute().await.unwrap();
        write.commit().await.unwrap();
        let tenant = store.default_tenant();
        let read = tenant.db().read_latest();
        let row = read.find::<crate::entity::Update>().one().await.unwrap().unwrap();
        for org in ["", " AND org_id = :org"] {
            let sql = format!(
                "{} SELECT * FROM shipping_update WHERE tenant_id = :t{org} AND problem IS NOT NULL ORDER BY id DESC LIMIT 51",
                if postgres { "EXPLAIN" } else { "EXPLAIN QUERY PLAN" }
            );
            let read = all.read_latest();
            let mut ask = read.sql(&sql).bind("t", row.tenant_id.as_uuid());
            if !org.is_empty() {
                ask = ask.bind("org", row.org_id);
            }
            let plan: Vec<String> = if postgres {
                let plan: Vec<(String,)> = ask.all().await.unwrap();
                plan.into_iter().map(|(line,)| line).collect()
            } else {
                let plan: Vec<(i64, i64, i64, String)> = ask.all().await.unwrap();
                plan.into_iter().map(|(_, _, _, line)| line).collect()
            };
            // Có `org_id` thì SQLite có khi chọn index theo nút rồi lọc: vẫn là một index.
            let plan = plan.join(" ");
            let known = if org.is_empty() { "shipping_update_problem_idx" } else { "shipping_update_" };
            assert!(plan.contains(known) && plan.contains("_idx"), "{plan}");
        }
    })
    .await
    .unwrap();
}

/// Lùi một bước rồi nâng lại trên dữ liệu thật: mọi dòng còn nguyên.
#[tokio::test]
async fn lui_mot_buoc_co_du_lieu() {
    TestDatabase::run(async |test| {
        let own = TestApp::builder(test).module(autoxide_files::module());
        let store = stock_up(people(builder_on(own)).build().await.unwrap()).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        let uri = format!("/api/v1/shipping/parcels/{}/label", id(&parcel));
        assert_eq!(store.get(&uri).token("boss").send().await.unwrap().status_code().as_u16(), 200);
        store.tells(news("1", "KHONGAI", "delivered", "2026-12-20T02:00:00Z", None)).await;
        let tenant = store.default_tenant();
        let all = async || {
            let read = tenant.db().read_latest();
            let parcel = read.find::<Parcel>().one().await.unwrap().unwrap();
            let update = read.find::<crate::entity::Update>().one().await.unwrap().unwrap();
            (parcel, update)
        };
        let before = all().await;
        assert!(before.0.label_asked_at.is_some());
        let undone = outside::migrator().down(store.database(), "shipping", 1).await.unwrap();
        assert_eq!(undone.len(), 1);
        outside::migrator().up(store.database()).await.unwrap();
        assert_eq!(all().await, before);
        assert_eq!(store.get(&uri).token("boss").send().await.unwrap().status_code().as_u16(), 200);
    })
    .await
    .unwrap();
}
