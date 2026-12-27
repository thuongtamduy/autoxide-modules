//! Hàng vừa theo lô, vừa có số sê-ri: chiếc người lấy hàng cầm trên tay quyết định lô, kể cả khi lô đã giữ hết hạn, bị mang đi, hay chưa có lúc đặt trước.

use std::future::Future;

use autoxide_kernel::time::Timestamp;

use super::*;
use crate::api::{Piece, ReturnRequest};

fn lot_serials(house: &str, variant: &str, lot: &str, day: &str, codes: &[&str]) -> Value {
    let quantity = i64::try_from(codes.len()).unwrap();
    with_serials(lot_receipt(house, variant, quantity, lot, day), codes)
}

async fn pick(
    app: &TestApp,
    hold: Uuid,
    house: &str,
    variant: &str,
    codes: &[&str],
) -> (u16, String) {
    let body = json!({"warehouse_id": house, "lines": [{"variant_id": variant, "serials": codes}]});
    let (status, answer) =
        call(app, "ada", "PUT", &format!("/inventory/holds/{hold}/serials"), "*", Some(body)).await;
    (status.as_u16(), answer["code"].as_str().unwrap_or_default().to_owned())
}

async fn commit(app: &TestApp) -> Result<(), String> {
    let gone = orders(app).commit(&app.default_tenant(), Actor::system(), named("orders:1")).await;
    gone.map(drop).map_err(|error| error.code().to_owned())
}

async fn part(app: &TestApp, key: &str, lines: &[Quantity]) -> Result<(), String> {
    let tenant = app.default_tenant();
    let gone =
        orders(app).commit_part(&tenant, Actor::system(), named("orders:1"), key, lines).await;
    gone.map(drop).map_err(|error| error.code().to_owned())
}

/// Số các chiếc đã bán, theo thứ tự.
async fn sold(app: &TestApp) -> Vec<String> {
    let rows = listed(app, "ada", "/serials").await;
    let sold = rows.iter().filter(|row| row["state"] == "sold");
    let mut codes: Vec<_> = sold.map(|row| row["code"].as_str().unwrap().to_owned()).collect();
    codes.sort();
    codes
}

/// Lô đang giữ bị chuyển đi chỗ khác (được phép vì lô kia còn đủ), hàng lô kia có số sê-ri hết: phải có cách chọn chiếc để giao.
#[tokio::test]
async fn lo_giu_bi_mang_di() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_serials(&house, &milk, "A", "2098-01-01", &["A1", "A2"])).await;
        post(&app, lot_serials(&house, &milk, "B", "2099-01-01", &["B1", "B2"])).await;
        let held = hold(&app, "orders:1", &[of(&milk, 1)]).await;
        assert_eq!(held.lines[0].lot.as_deref(), Some("A"));
        let mut out = lot_serials(&house, &milk, "A", "2098-01-01", &["A1", "A2"]);
        (out["kind"], out["reason"]) = (json!("issue"), json!("internal_use"));
        ok(&app, "ada", "POST", "/movements", Some(out)).await;
        assert_eq!(commit(&app).await, Err("inventory.serials_required".to_owned()));
        let chosen = pick(&app, held.id, &house, &milk, &["B1"]).await;
        let gone = commit(&app).await;
        audit(&app).await;
        assert_eq!((chosen.0, gone), (200, Ok(())));
        assert_eq!(sold(&app).await, ["B1"]);
    })
    .await
    .unwrap();
}

/// Đã chọn một chiếc ở mỗi lô, giao phần 2 cái: phải đi đúng hai chiếc đó.
#[tokio::test]
async fn giao_phan_dung_chiec_o_hai_lo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_serials(&house, &milk, "A", "2098-01-01", &["A1", "A2"])).await;
        post(&app, lot_serials(&house, &milk, "B", "2099-01-01", &["B1", "B2"])).await;
        let held = hold(&app, "orders:1", &[of(&milk, 4)]).await;
        assert_eq!(pick(&app, held.id, &house, &milk, &["A1", "B1"]).await.0, 200);
        let gone = part(&app, "p1", &[of(&milk, 2)]).await;
        audit(&app).await;
        assert_eq!(gone, Ok(()));
        assert_eq!(sold(&app).await, ["A1", "B1"]);
    })
    .await
    .unwrap();
}

/// Giao A1, A2 (lô A) thành hai phần, rồi B1 (lô B); khách trả A1 và B1 cùng lúc.
#[tokio::test]
async fn hoan_mot_luc_hai_chiec_cua_hai_lo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_serials(&house, &milk, "A", "2098-01-01", &["A1", "A2"])).await;
        post(&app, lot_serials(&house, &milk, "B", "2099-01-01", &["B1", "B2"])).await;
        let held = hold(&app, "orders:1", &[of(&milk, 3)]).await;
        for code in ["A1", "A2", "B1"] {
            assert_eq!(pick(&app, held.id, &house, &milk, &[code]).await.0, 200);
            part(&app, code, &[of(&milk, 1)]).await.unwrap();
        }
        let lines = [of(&milk, 2)];
        let codes = ["A1", "B1"].map(|code| Piece { variant_id: uuid(&milk), code });
        let request = ReturnRequest::new("r1", named("orders:1"), &lines).of_pieces(&codes);
        let tenant = app.default_tenant();
        let back = orders(&app).take_back(&tenant, Actor::system(), request).await;
        audit(&app).await;
        assert_eq!(sold(&app).await, ["A2"]);
        assert!(back.is_ok(), "{:?}", back.map_err(|error| error.code().to_owned()));
    })
    .await
    .unwrap();
}

/// Đơn đã chọn chiếc của một món thì vẫn giao trước được món kia.
#[tokio::test]
async fn giao_phan_khi_da_chon_mon_khac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let (phone, pan) = (goods(&app, "MAY").await, goods(&app, "CHAO").await);
        post(&app, with_serials(receipt(&house, &phone, 1), &["A"])).await;
        post(&app, receipt(&house, &pan, 1)).await;
        let held = hold(&app, "orders:1", &[of(&phone, 1), of(&pan, 1)]).await;
        assert_eq!(pick(&app, held.id, &house, &phone, &["A"]).await.0, 200);
        let gone = part(&app, "p1", &[of(&pan, 1)]).await;
        assert_eq!(gone, Ok(()));
        assert_eq!(commit(&app).await, Ok(()));
        assert_eq!(sold(&app).await, ["A"]);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Lô đã giữ hết hạn trong lúc giữ, lô thay thế ghi đủ số sê-ri: chọn chiếc của lô mới thì giao được, chọn chiếc đã hết hạn thì không.
#[tokio::test]
async fn lo_giu_het_han() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(Timestamp::parse_rfc3339("2027-06-01T03:00:00Z").unwrap());
        let house = warehouse(&app, "K1", json!({})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_serials(&house, &milk, "A", "2027-06-03", &["A1"])).await;
        post(&app, lot_serials(&house, &milk, "B", "2027-12-01", &["B1", "B2"])).await;
        let held = hold(&app, "orders:1", &[of(&milk, 1)]).await;
        app.clock().set(Timestamp::parse_rfc3339("2027-06-05T03:00:00Z").unwrap());
        assert_eq!(commit(&app).await, Err("inventory.serials_required".to_owned()));
        let old = pick(&app, held.id, &house, &milk, &["A1"]).await;
        assert_eq!(old, (409, "inventory.serial_in_other_lot".to_owned()));
        assert_eq!(pick(&app, held.id, &house, &milk, &["B2"]).await.0, 200);
        assert_eq!(commit(&app).await, Ok(()));
        assert_eq!(sold(&app).await, ["B2"]);
    })
    .await
    .unwrap();
}

/// Đơn đặt trước, hàng về ở hai lô: chọn chiếc ở lô về sau thì đúng chiếc đó đi.
#[tokio::test]
async fn dat_truoc_chon_chiec_lo_sau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({"allow_backorder": true})).await;
        let milk = milk(&app, "SUA").await;
        let held = hold(&app, "orders:1", &[of(&milk, 1)]).await;
        post(&app, lot_receipt(&house, &milk, 1, "A", "2098-01-01")).await;
        post(&app, lot_serials(&house, &milk, "B", "2099-01-01", &["B1"])).await;
        let chosen = pick(&app, held.id, &house, &milk, &["B1"]).await;
        assert_eq!(chosen.0, 200);
        assert_eq!(commit(&app).await, Ok(()));
        assert_eq!(sold(&app).await, ["B1"]);
        audit(&app).await;
    })
    .await
    .unwrap();
}

fn asking(
    app: &Arc<TestApp>,
    method: &'static str,
    uri: &str,
    body: Value,
) -> impl Future<Output = (u16, String)> + Send + use<> {
    let (app, uri) = (app.clone(), format!("/inventory{uri}"));
    async move {
        let (status, answer) = call(&app, "ada", method, &uri, "*", Some(body)).await;
        (status.as_u16(), answer["code"].as_str().unwrap_or_default().to_owned())
    }
}

/// Một chiếc đã bán: hoàn về kho KHÁC và ghi số đó ở kho cũ cùng lúc. Chỉ một bên được.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hoan_kho_khac_va_ghi_so_cung_luc() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let a = warehouse(&app, "A", json!({"priority": 1})).await;
        let b = warehouse(&app, "B", json!({"priority": 2})).await;
        let phone = goods(&app, "MAY").await;
        for round in 0..15 {
            let code = format!("S{round}");
            post(&app, with_serials(receipt(&a, &phone, 2), &[&code])).await;
            let made = json!({"key": format!("k{round}"), "org_id": root(&app).as_uuid(), "warehouse_id": a,
                "lines": [{"variant_id": phone, "quantity": 1}]});
            let own = id(&ok(&app, "ada", "POST", "/holds", Some(made)).await);
            assert_eq!(pick(&app, uuid(&own), &a, &phone, &[&code]).await.0, 200);
            ok(&app, "ada", "POST", &format!("/holds/{own}/commit"), None).await;
            let back = json!({"key": "r", "warehouse_id": b, "lines": [{"variant_id": phone, "quantity": 1}],
                "serials": [{"variant_id": phone, "serials": [code]}]});
            let again = json!({"warehouse_id": a, "variant_id": phone, "serials": [code]});
            let back = asking(&app, "POST", &format!("/holds/{own}/returns"), back);
            let again = asking(&app, "POST", "/serials", again);
            let (back, again) = tokio::join!(tokio::spawn(back), tokio::spawn(again));
            let (back, again) = (back.unwrap(), again.unwrap());
            assert!(back.0 >= 300 || again.0 >= 300, "{back:?} {again:?}");
            assert!(back.0 < 500 && again.0 < 500, "{back:?} {again:?}");
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}
