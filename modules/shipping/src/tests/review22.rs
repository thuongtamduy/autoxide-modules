//! Phản ví dụ của lượt kiểm độc lập thứ năm: kiện cũ và kiện mới cùng mã, khách im đúng một câu hỏi, mốc 180 ngày qua gộp dây chuyền, tin giống hệt của hai tài khoản, nhãn bị từ chối.

use self::outside::SqlQueries as _;
use super::carrier::{FakeCarrier, Mood};
use super::review14::{
    acme, boss, delivered, news, next_code, packed, paid, rows, see, shop, split, turn,
};
use super::*;
use crate::entity::{Account, Parcel};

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

/// Kiện 1 (nhánh A) gõ tay X1, giao xong. `days` ngày sau, hãng cấp lại mã; người gõ X1 cho kiện 2. Kiện 1 đã xong từ lâu.
async fn kien_cu_da_xong(test: &TestDatabase, apart: bool, back: bool, days: i64) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (one_order, _) = packed(&app, "boss", &a, Some("X1")).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    tell(&app, &hook, &acme, &delivered()).await;
    drain(&app).await;
    assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
    if apart {
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
    }
    app.clock().advance(Duration::from_days(days));
    let (two_order, two) = packed(&app, "boss", &b, Some("X1")).await;
    if back {
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        drain(&app).await;
    }
    let said = fresh(&app, "2", "X1").await;
    tell(&app, &hook, &acme, &said).await;
    pass(&app, Duration::from_mins(20)).await;
    let got =
        (text(&see(&app, "boss", &two).await["status"]), paid(&app, "boss", &two_order).await);
    assert_eq!(got, ("delivered".to_owned(), 125_000), "{:?}", rows(&acme).await);
}

#[tokio::test]
async fn kien_cu_o_nhanh_100_ngay() {
    TestDatabase::run(async |test| kien_cu_da_xong(test, true, false, 100).await).await.unwrap();
}

/// Đối chứng: hai kiện ở một khách.
#[tokio::test]
async fn kien_cu_gop_ve_100_ngay() {
    TestDatabase::run(async |test| kien_cu_da_xong(test, true, true, 100).await).await.unwrap();
}

/// Hai nhánh đã tách, một tài khoản: kiện cũ (giao xong) và kiện mới (đang đi) cùng mang mã HÃNG TRẢ.
#[tokio::test]
async fn ma_hang_tra_cap_lai_hai_nhanh() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        next_code(&app, "X1");
        let (one_order, _) = packed(&app, "boss", &a, None).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        tell(&app, &hook, &acme, &delivered()).await;
        drain(&app).await;
        assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
        // Nhánh giữ kiện cũ tách SAU: core đưa lượt mới nhất ra trước.
        app.clock().advance(Duration::from_days(100));
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        next_code(&app, "X1");
        let (two_order, two) = packed(&app, "boss", &b, None).await;
        assert_eq!(two["tracking_code"], "X1");
        split(&app, "acme", tree.b, "south", "spare2").await;
        drain(&app).await;
        let said = fresh(&app, "2", "X1").await;
        tell(&app, &hook, &acme, &said).await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "south", &two_order).await, 125_000, "{:?}", rows(&acme).await);
    })
    .await
    .unwrap();
}

/// Hai đơn cùng gõ X1 ở hai khách; khách kia trả lời mọi câu trừ câu hỏi "mã người gõ" (hết giờ, hay một dòng hỏng).
#[tokio::test]
async fn im_dung_cau_ma_go() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (_, one) = packed(&app, "boss", &a, Some("X1")).await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        let (two_order, _) = packed(&app, "boss", &b, Some("X1")).await;
        // Dòng của kiện 1 đọc ra là lỗi: chỉ câu nào trả nó về mới hỏng.
        let write = autoxide_testkit::all_tenants(north.database()).begin_write().await.unwrap();
        if test.backend() != autoxide_kernel::config::DatabaseBackend::Sqlite {
            let sql = "ALTER TABLE shipping_parcel ALTER COLUMN number DROP NOT NULL";
            write.sql(sql).execute().await.unwrap();
            let sql = write.sql("UPDATE shipping_parcel SET number = NULL WHERE id = :id");
            assert_eq!(sql.bind("id", uuid(&id(&one))).execute().await.unwrap(), 1);
        } else {
            let sql = write.sql("UPDATE shipping_parcel SET created_at = 'hỏng' WHERE id = :id");
            assert_eq!(sql.bind("id", uuid(&id(&one))).execute().await.unwrap(), 1);
        }
        write.commit().await.unwrap();
        app.clock().set(at("2026-12-20T09:00:00Z"));
        tell(&app, &hook, &acme, &delivered()).await;
        let sum = paid(&app, "boss", &two_order).await;
        assert_eq!(sum, 0, "chưa nghe đủ mà ghi tiền cho mã gõ tay: {:?}", rows(&acme).await);
    })
    .await
    .unwrap();
}

/// Kiện mã HÃNG TRẢ. Người bấm huỷ, hãng không chịu (đã lấy hàng). Tin "đã lấy" xảy ra trước lúc bấm huỷ tới sau. Một nhánh vừa tách đang nghỉ.
async fn huy_khong_duoc(test: &TestDatabase, cancel: bool) {
    let (app, acme, tree) = acme(test).await;
    shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    next_code(&app, "X1");
    let (_, two) = packed(&app, "boss", &b, None).await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    turn(&app, &north, "suspended").await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    if cancel {
        app.api::<FakeCarrier>().unwrap().set(Mood::Refuses);
        let uri = format!("/shipping/parcels/{}/cancel", id(&two));
        let (status, _) = call(&app, "boss", "POST", &uri, Some(json!({"note": "thôi"}))).await;
        assert_eq!(status.as_u16(), 409);
        app.api::<FakeCarrier>().unwrap().set(Mood::Kind);
        assert_eq!(see(&app, "boss", &two).await["booking"], "booked");
    }
    app.clock().advance(Duration::from_mins(1));
    tell(&app, &hook, &acme, &news("1", "X1", "picked_up", "2026-12-20T08:00:00Z", None)).await;
    for _ in 0..3 {
        pass(&app, Duration::from_days(1)).await;
    }
    let got = text(&see(&app, "boss", &two).await["status"]);
    assert_eq!(got, "picked_up", "{:?}", rows(&acme).await);
}

#[tokio::test]
async fn huy_khong_duoc_nhanh_nghi() {
    TestDatabase::run(async |test| huy_khong_duoc(test, true).await).await.unwrap();
}

#[tokio::test]
async fn khong_huy_nhanh_nghi() {
    TestDatabase::run(async |test| huy_khong_duoc(test, false).await).await.unwrap();
}

/// Cửa hàng chưa từng tách, gộp: X1 gõ nhầm vào đơn 1 rồi huỷ; gõ vào đơn 2; đơn 2 cũng huỷ (`cancelled_at_carrier`) mà hãng vẫn giao, thu tiền.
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

/// `north` có tài khoản riêng, gộp về. Kiện cũ của tài khoản `north` mang X1 (hãng trả), giao xong 100 ngày trước; nay `acme` có kiện X1 do hãng trả.
#[tokio::test]
async fn khach_tung_gop_kien_cu_cua_tai_khoan_kia() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        packed(&app, "boss", &b, None).await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        let theirs = hook_of(&app, "north").await;
        next_code(&app, "X1");
        let (one_order, _) = packed(&app, "north", &a, None).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        tell(&app, &theirs, &north, &delivered()).await;
        drain(&app).await;
        assert_eq!(paid(&app, "north", &one_order).await, 125_000);
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        drain(&app).await;
        app.clock().advance(Duration::from_days(100));
        next_code(&app, "X1");
        let (two_order, two) = packed(&app, "boss", &b, None).await;
        assert_eq!(two["tracking_code"], "X1");
        let said = fresh(&app, "2", "X1").await;
        tell(&app, &hook, &acme, &said).await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "boss", &two_order).await, 125_000, "{:?}", rows(&acme).await);
    })
    .await
    .unwrap();
}

/// `north` gộp vào `acme` đã 200 ngày. Mới đây `acme` tách `far`, mang theo kiện có X1 (gõ đúng), rồi `far` nghỉ. Người ở `acme` gõ nhầm X1. Tin phải CHỜ, dù tài khoản `north` đã "yên" từ lâu.
#[tokio::test]
async fn nhanh_moi_tach_khong_bi_bo_sot() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        packed(&app, "boss", &b, None).await;
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        let old_hook = hook_of(&app, "north").await;
        packed(&app, "north", &a, None).await;
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        drain(&app).await;
        app.clock().advance(Duration::from_days(200));
        let (one_order, _) = packed(&app, "boss", &b, Some("X1")).await;
        let far = split(&app, "acme", tree.b, "far", "spare2").await;
        drain(&app).await;
        turn(&app, &far, "suspended").await;
        let (two_order, _) = packed(&app, "boss", &a, Some("X1")).await;
        let said = fresh(&app, "1", "X1").await;
        for hook in [&hook, &old_hook] {
            tell(&app, hook, &acme, &said).await;
            pass(&app, Duration::from_mins(20)).await;
            let kept = rows(&acme).await;
            assert_eq!(paid(&app, "boss", &two_order).await, 0, "{kept:?}");
            assert_eq!(kept.last().unwrap().2.as_deref(), Some("shipping.update_undecided"));
        }
        turn(&app, &far, "active").await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "far", &one_order).await + paid(&app, "boss", &two_order).await, 0);
    })
    .await
    .unwrap();
}

/// Gộp dây chuyền: `north` vào `acme` (200 ngày trước), `acme` tách `far` (mới đây, giữ X1, nghỉ), rồi `acme` vào `big`. `worked`: việc sau gộp đã chạy chưa.
async fn day_chuyen(test: &TestDatabase, worked: bool) {
    let app = builder(test)
        .tenant("acme")
        .tenant("other")
        .placement("spare")
        .placement("spare2")
        .principal_in("acme", "boss", boss())
        .publish_users()
        .build()
        .await
        .unwrap();
    app.clock().set(at("2026-12-20T03:00:00Z"));
    born_earlier(&app).await;
    let acme = app.tenant("acme").await.unwrap();
    let other = app.tenant("other").await.unwrap();
    let tree = Tree::plant(&acme).await;
    let top = Tree::plant(&other).await;
    let big = split(&app, "other", top.a, "big", "spare2").await;
    drain(&app).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    packed(&app, "boss", &b, None).await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    packed(&app, "north", &a, None).await;
    app.merge_tenant("north", "acme", tree.root).await.unwrap();
    drain(&app).await;
    app.clock().advance(Duration::from_days(200));
    let (one_order, _) = packed(&app, "boss", &b, Some("X1")).await;
    let far = split(&app, "acme", tree.b, "far", "spare").await;
    drain(&app).await;
    let (two_order, _) = packed(&app, "boss", &a, Some("X1")).await;
    turn(&app, &far, "suspended").await;
    app.merge_tenant("acme", "big", top.a).await.unwrap();
    if worked {
        drain(&app).await;
    } else {
        // `merge_tenant` của testkit đã chạy luôn việc sau gộp: dựng lại đúng điều lượt gộp để lại trước việc đó.
        let write = big.db().begin_write().await.unwrap();
        let old = now_of(&app).await - Duration::from_days(200);
        for (home, joined) in [(acme.id().as_uuid(), None), (north.id().as_uuid(), Some(old))] {
            let update = write.update::<Account>().set(Account::JOINED_AT, joined);
            let update = update.set(Account::ORG_ID, tree.root.as_uuid());
            assert_eq!(update.filter(Account::HOME.eq(home)).exec().await.unwrap(), 1);
        }
        write.commit().await.unwrap();
    }
    let said = fresh(&app, "1", "X1").await;
    tell(&app, &hook, &big, &said).await;
    assert_eq!(paid(&app, "big", &two_order).await, 0, "{:?}", rows(&big).await);
    drain(&app).await;
    pass(&app, Duration::from_mins(20)).await;
    let kept = rows(&big).await;
    assert_eq!(paid(&app, "big", &two_order).await, 0, "{kept:?}");
    assert_eq!(kept.last().unwrap().2.as_deref(), Some("shipping.update_undecided"));
    turn(&app, &far, "active").await;
    pass(&app, Duration::from_mins(20)).await;
    assert_eq!(paid(&app, "far", &one_order).await + paid(&app, "big", &two_order).await, 0);
}

#[tokio::test]
async fn day_chuyen_da_lam() {
    TestDatabase::run(async |test| Box::pin(day_chuyen(test, true)).await).await.unwrap();
}

#[tokio::test]
async fn day_chuyen_chua_lam() {
    TestDatabase::run(async |test| Box::pin(day_chuyen(test, false)).await).await.unwrap();
}

/// Database nâng từ m0001: khách đã gộp từ trước khi có cột (`joined_at` NULL), nhánh nghỉ hẳn đã 200 ngày. Tin mã hãng trả có kẹt không.
#[tokio::test]
async fn gop_tu_truoc_khi_co_cot() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a1.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        packed(&app, "boss", &b, None).await;
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        packed(&app, "north", &a, None).await;
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        drain(&app).await;
        let far = split(&app, "acme", tree.a1, "far", "spare2").await;
        drain(&app).await;
        turn(&app, &far, "suspended").await;
        // Đúng như m0002 để lại trên database cũ.
        let write = acme.db().begin_write().await.unwrap();
        write.update::<Account>().set(Account::JOINED_AT, None).exec().await.unwrap();
        write.commit().await.unwrap();
        // Lượt đầu ngày kế tiếp điền lúc đó, và hạn 180 ngày tính từ đấy.
        pass(&app, Duration::from_days(1)).await;
        app.clock().advance(Duration::from_days(400));
        next_code(&app, "X1");
        let (order, _) = packed(&app, "boss", &b, None).await;
        let said = fresh(&app, "1", "X1").await;
        tell(&app, &hook, &acme, &said).await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "boss", &order).await, 125_000, "{:?}", rows(&acme).await);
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
        let rest = "org_id, homes, source, event_key, parcel_id, tracking_key, status, happened_at, reason, place, collected_minor, restock, note, state";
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

/// Lùi m0002 rồi nâng lại trên dữ liệu thật: mọi dòng còn nguyên, các cột mới trống.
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
            let account = read.find::<Account>().one().await.unwrap().unwrap();
            let update = read.find::<crate::entity::Update>().one().await.unwrap().unwrap();
            (parcel, account, update)
        };
        let mut before = all().await;
        assert!(before.0.label_asked_at.is_some());
        let undone = outside::migrator().down(store.database(), "shipping", 1).await.unwrap();
        assert_eq!(undone.len(), 1);
        outside::migrator().up(store.database()).await.unwrap();
        before.0.label_asked_at = None;
        before.0.code_at = None;
        assert_eq!(all().await, before);
        assert_eq!(store.get(&uri).token("boss").send().await.unwrap().status_code().as_u16(), 200);
    })
    .await
    .unwrap();
}

/// Sau khi gộp: tin E (mã X3, 125.000) của tài khoản `north` làm xong ở kiện 1, mã người gõ. Kiện 2 của tài khoản `acme` cũng mang X3; hãng gửi tin của nó, cùng mã tin và nội dung, chỉ khác giờ. `given`: mã của kiện 1 do hãng trả (đối chứng).
async fn hai_tai_khoan_tin_giong_het(test: &TestDatabase, given: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    packed(&app, "boss", &b, None).await;
    split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    let theirs = hook_of(&app, "north").await;
    if given {
        next_code(&app, "X3");
    }
    let (one_order, _) = packed(&app, "north", &a, (!given).then_some("X3")).await;
    app.merge_tenant("north", "acme", tree.root).await.unwrap();
    drain(&app).await;
    let said = fresh(&app, "E", "X3").await;
    tell(&app, &theirs, &acme, &said).await;
    drain(&app).await;
    assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
    let (two_order, _) = packed(&app, "boss", &b, Some("X3")).await;
    let said = fresh(&app, "E", "X3").await;
    tell(&app, &hook, &acme, &said).await;
    pass(&app, Duration::from_mins(20)).await;
    let kept = rows(&acme).await;
    let loud = kept.iter().any(|row| row.2.is_some());
    assert!(paid(&app, "boss", &two_order).await > 0 || loud, "mất im lặng: {kept:?}");
}

#[tokio::test]
async fn tin_giong_het_ma_go() {
    TestDatabase::run(async |test| hai_tai_khoan_tin_giong_het(test, false).await).await.unwrap();
}

#[tokio::test]
async fn tin_giong_het_ma_hang_tra() {
    TestDatabase::run(async |test| hai_tai_khoan_tin_giong_het(test, true).await).await.unwrap();
}
