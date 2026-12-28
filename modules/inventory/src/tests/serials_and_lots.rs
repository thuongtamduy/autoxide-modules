//! Hàng vừa theo lô, vừa có số sê-ri: chiếc người lấy hàng cầm trên tay quyết định lô, kể cả khi lô đã giữ hết hạn, bị mang đi, hay chưa có lúc đặt trước.

use std::future::Future;

use autoxide_kernel::time::Timestamp;

use super::*;
use crate::api::{Piece, ReturnRequest};

pub(super) fn lot_serials(
    house: &str,
    variant: &str,
    lot: &str,
    day: &str,
    codes: &[&str],
) -> Value {
    let quantity = i64::try_from(codes.len()).unwrap();
    with_serials(lot_receipt(house, variant, quantity, lot, day), codes)
}

pub(super) async fn pick(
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

pub(super) async fn commit_of(app: &TestApp, key: &str) -> Result<(), String> {
    let gone = orders(app).commit(&app.default_tenant(), Actor::system(), named(key)).await;
    gone.map(drop).map_err(|error| error.code().to_owned())
}

async fn commit(app: &TestApp) -> Result<(), String> {
    commit_of(app, "orders:1").await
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

/// Hàng của lô `lot` vỡ, kể cả phần đang giữ cho đơn.
pub(super) fn broken(
    house: &str,
    variant: &str,
    quantity: i64,
    lot: &str,
    codes: &[&str],
) -> Value {
    json!({"warehouse_id": house, "kind": "issue", "reason": "damage", "take_held": true,
        "lines": [{"variant_id": variant, "quantity": quantity, "lot": {"code": lot}, "serials": codes}]})
}

pub(super) fn at(text: &str) -> Timestamp {
    Timestamp::parse_rfc3339(text).unwrap()
}

/// Lô A có A1, A2 (ghi số), giữ cho hai đơn; A2 vỡ. Đơn 1 đã chọn A1. Đơn 2 phải lấy được chiếc của lô B.
#[tokio::test]
async fn hai_don_mot_chiec_con_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_serials(&house, &milk, "A", "2098-01-01", &["A1", "A2"])).await;
        let one = hold(&app, "orders:1", &[of(&milk, 1)]).await;
        let two = hold(&app, "orders:2", &[of(&milk, 1)]).await;
        post(&app, lot_serials(&house, &milk, "B", "2099-01-01", &["B1"])).await;
        post(&app, broken(&house, &milk, 1, "A", &["A2"])).await;
        assert_eq!(pick(&app, one.id, &house, &milk, &["A1"]).await.0, 200);
        assert_eq!(commit_of(&app, "orders:2").await, Err("inventory.serials_required".to_owned()));
        assert_eq!(pick(&app, two.id, &house, &milk, &["A1"]).await.1, "inventory.serial_not_here");
        let b1 = pick(&app, two.id, &house, &milk, &["B1"]).await;
        let after = commit_of(&app, "orders:2").await;
        audit(&app).await;
        assert_eq!((b1.0, after), (200, Ok(())));
    })
    .await
    .unwrap();
}

/// Lô A có A1, A2 giữ cho hai đơn, lô B còn B1, B2. A2 chuyển sang cửa hàng khác bằng phiếu BÌNH THƯỜNG (kho cho, vì lô B đủ bù). Đơn 1 đã chọn A1. Đơn 2 lấy B1.
#[tokio::test]
async fn chuyen_di_mot_chiec_van_giao_duoc_ca_hai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let other = warehouse(&app, "K2", json!({"serves": "own_unit", "priority": 9})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_serials(&house, &milk, "A", "2098-01-01", &["A1", "A2"])).await;
        post(&app, lot_serials(&house, &milk, "B", "2099-01-01", &["B1", "B2"])).await;
        let one = hold(&app, "orders:1", &[of(&milk, 1)]).await;
        let two = hold(&app, "orders:2", &[of(&milk, 1)]).await;
        let sent = json!({"from_warehouse_id": house, "to_warehouse_id": other, "lines": [{"variant_id": milk, "quantity": 1, "serials": ["A2"]}]});
        ok(&app, "ada", "POST", "/transfers", Some(sent)).await;
        assert_eq!(pick(&app, one.id, &house, &milk, &["A1"]).await.0, 200);
        let b1 = pick(&app, two.id, &house, &milk, &["B1"]).await;
        let after = commit_of(&app, "orders:2").await;
        audit(&app).await;
        assert_eq!(commit(&app).await, Ok(()));
        assert_eq!(sold(&app).await, ["A1", "B1"]);
        assert_eq!((b1.0, after), (200, Ok(())));
    })
    .await
    .unwrap();
}

/// Lô đã giữ hết hạn, đã chọn B1 của lô B. Một đơn MỚI tới trước khi giao: đơn cũ vẫn phải giao được đúng chiếc đã chọn.
#[tokio::test]
async fn don_moi_khong_gianh_chiec_da_chon() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(at("2027-06-01T03:00:00Z"));
        let house = warehouse(&app, "K1", json!({})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_serials(&house, &milk, "A", "2027-06-03", &["A1"])).await;
        post(&app, lot_serials(&house, &milk, "B", "2027-12-01", &["B1"])).await;
        post(&app, lot_serials(&house, &milk, "C", "2028-12-01", &["C1"])).await;
        let one = hold(&app, "orders:1", &[of(&milk, 1)]).await;
        app.clock().set(at("2027-06-05T03:00:00Z"));
        assert_eq!(pick(&app, one.id, &house, &milk, &["B1"]).await.0, 200);
        let two = hold(&app, "orders:2", &[of(&milk, 1)]).await;
        // Đơn mới được giữ ở lô còn trống, không phải lô của chiếc đang cầm.
        assert_eq!(two.lines[0].lot.as_deref(), Some("C"));
        assert_eq!(commit(&app).await, Ok(()));
        assert_eq!(pick(&app, two.id, &house, &milk, &["C1"]).await.0, 200);
        assert_eq!(commit_of(&app, "orders:2").await, Ok(()));
        assert_eq!(sold(&app).await, ["B1", "C1"]);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Đặt trước, hàng về ở lô còn ít ngày: kho cho chọn chiếc thì phải cho giao.
#[tokio::test]
async fn dat_truoc_lo_ngan_ngay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(at("2027-06-01T03:00:00Z"));
        let house = warehouse(&app, "K1", json!({"allow_backorder": true})).await;
        let milk = milk(&app, "SUA").await;
        let uri = format!("/warehouses/{house}/stock/{milk}/settings");
        ok(&app, "ada", "PUT", &uri, Some(json!({"min_days_left": 30}))).await;
        let one = hold(&app, "orders:1", &[of(&milk, 1)]).await;
        post(&app, lot_serials(&house, &milk, "A", "2027-06-10", &["A1"])).await;
        let chosen = pick(&app, one.id, &house, &milk, &["A1"]).await;
        assert_eq!(chosen, (409, "inventory.serial_in_other_lot".to_owned()));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hai kho, đơn giữ ở cả hai; ở K2 chọn chiếc lô khác vì lô đã giữ mất, rồi lô đã giữ có hàng lại; giao trước 1 cái (chiếc đang cầm).
#[tokio::test]
async fn giao_phan_chiec_da_chon_o_kho_hai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = warehouse(&app, "K1", json!({"priority": 1})).await;
        let b = warehouse(&app, "K2", json!({"priority": 2})).await;
        let milk = milk(&app, "SUA").await;
        post(&app, lot_receipt(&a, &milk, 1, "A", "2098-01-01")).await;
        post(&app, lot_receipt(&b, &milk, 1, "A", "2098-01-01")).await;
        post(&app, lot_serials(&b, &milk, "B", "2099-01-01", &["B1"])).await;
        let one = hold(&app, "orders:1", &[of(&milk, 2)]).await;
        assert_eq!(one.lines.len(), 2, "{one:?}");
        post(&app, broken(&b, &milk, 1, "A", &[])).await;
        assert_eq!(pick(&app, one.id, &b, &milk, &["B1"]).await.0, 200);
        post(&app, lot_receipt(&b, &milk, 1, "A", "2098-01-01")).await;
        let gone = part(&app, "p1", &[of(&milk, 1)]).await;
        audit(&app).await;
        assert_eq!(gone, Ok(()));
    })
    .await
    .unwrap();
}

/// Đơn lớn nhất chọn được trong một lần: 5.000 chiếc, chọn rồi giao.
#[tokio::test]
async fn nam_nghin_chiec() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K", json!({})).await;
        let phone = goods(&app, "MAY").await;
        let codes: Vec<String> = (0..5000).map(|n| format!("SERIAL-{n:08}")).collect();
        let codes: Vec<&str> = codes.iter().map(String::as_str).collect();
        for some in codes.chunks(1000) {
            post(&app, with_serials(receipt(&house, &phone, 1000), some)).await;
        }
        let held = hold(&app, "orders:1", &[of(&phone, 5000)]).await;
        assert_eq!(pick(&app, held.id, &house, &phone, &codes).await, (200, String::new()));
        assert_eq!(commit(&app).await, Ok(()));
        audit(&app).await;
    })
    .await
    .unwrap();
}
