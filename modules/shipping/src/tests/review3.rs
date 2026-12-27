//! Phản ví dụ của lượt kiểm độc lập thứ nhất: kiện, đơn, kho, tiền ở mọi thứ tự.

use super::carrier::Mood;
use super::*;
use crate::entity::{Parcel, Update};

async fn doing(store: &Store, order: &Value, what: &str, body: Value) {
    let uri = format!("/orders/{}/{what}", id(order));
    ok(store, "boss", "POST", &uri, Some(body)).await;
    drain(store).await;
}

fn bank(sum: i64) -> Value {
    json!({"key": format!("b{sum}"), "method": "bank_transfer", "amount_minor": sum, "reference": format!("GD{sum}")})
}

async fn paid(store: &Store, order: &Value) -> i64 {
    minor(&store.order_seen(order).await["amounts"], "paid_minor")
}

fn tin(id: &str, parcel: &Value, status: &str, at: &str, collected: Option<i64>) -> Value {
    json!([{"id": id, "code": parcel["tracking_code"], "status": status, "at": at, "collected": collected, "reason": (status == "failed").then_some("other")}])
}

async fn updates(store: &Store) -> Vec<(String, String, Option<String>)> {
    let tenant = store.default_tenant();
    let read = tenant.db().read_latest();
    let rows = read.find::<Update>().order_asc(Update::ID).all().await.unwrap();
    rows.into_iter().map(|row| (row.event_key, row.state, row.problem)).collect()
}

/// Hãng im lúc đặt; người mua chuyển khoản đủ; hãng sống lại: không được nhờ hãng thu 125.000 nữa.
#[tokio::test]
async fn dat_lai_voi_so_thu_ho_cu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.carrier().set(Mood::Down);
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        doing(&store, &order, "payments", bank(125_000)).await;
        store.carrier().set(Mood::Kind);
        pass(&store, Duration::from_mins(20)).await;
        let seen = store.seen(&parcel).await;
        let asked = store.carrier().0.lock().unwrap().bookings.values().next().unwrap().2;
        assert!(
            asked == 0 || seen["problem"] == "shipping.cash_changed",
            "hãng thu {asked}, problem {}",
            seen["problem"]
        );
    })
    .await
    .unwrap();
}

/// Như trên, nhưng hãng từ chối rồi người đặt lại.
#[tokio::test]
async fn dat_lai_sau_tu_choi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.carrier().set(Mood::Down);
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        doing(&store, &order, "payments", bank(125_000)).await;
        store.carrier().set(Mood::Refuses);
        pass(&store, Duration::from_mins(20)).await;
        assert_eq!(store.seen(&parcel).await["booking"], "refused");
        store.carrier().set(Mood::Kind);
        let after =
            ok(&store, "boss", "POST", &format!("/shipping/parcels/{}/book", id(&parcel)), None)
                .await;
        let asked = store.carrier().0.lock().unwrap().bookings.values().next().unwrap().2;
        assert!(
            asked == 0 || after["problem"] == "shipping.cash_changed",
            "hãng thu {asked}, problem {}",
            after["problem"]
        );
    })
    .await
    .unwrap();
}

/// Đơn huỷ mà hàng còn ở ngoài: `shipping.order_cancelled` phải ở lại tới khi hàng về, qua cả lượt đầu ngày.
#[tokio::test]
async fn luot_dau_ngay_xoa_dau_don_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.carrier().set(Mood::Refuses);
        doing(&store, &order, "cancel", json!({"reason": "buyer_asked"})).await;
        store.app.clock().set(at("2026-12-20T08:00:00Z"));
        store.tells(tin("1", &parcel, "in_transit", "2026-12-20T07:00:00Z", None)).await;
        assert_eq!(store.seen(&parcel).await["problem"], "shipping.order_cancelled");
        pass(&store, Duration::from_days(1)).await;
        let seen = store.seen(&parcel).await;
        assert_eq!(
            (&seen["status"], &seen["problem"]),
            (&json!("in_transit"), &json!("shipping.order_cancelled"))
        );
    })
    .await
    .unwrap();
}

/// Người bấm "thử lại" cũng vậy.
#[tokio::test]
async fn thu_lai_xoa_dau_don_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.carrier().set(Mood::Refuses);
        doing(&store, &order, "cancel", json!({"reason": "buyer_asked"})).await;
        store.app.clock().set(at("2026-12-20T08:00:00Z"));
        store.tells(tin("1", &parcel, "in_transit", "2026-12-20T07:00:00Z", None)).await;
        call(&store, "boss", "POST", &format!("/shipping/parcels/{}/retry", id(&parcel)), None)
            .await;
        assert_eq!(store.seen(&parcel).await["problem"], "shipping.order_cancelled");
    })
    .await
    .unwrap();
}

/// Đơn huỷ, hãng không chịu huỷ; người tự huỷ ở hãng rồi ghi lại: kiện đã huỷ thì hết vướng.
#[tokio::test]
async fn kien_da_huy_van_vuong_mai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.carrier().set(Mood::Refuses);
        doing(&store, &order, "cancel", json!({"reason": "buyer_asked"})).await;
        assert_eq!(store.seen(&parcel).await["problem"], "shipping.order_cancelled");
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        ok(
            &store,
            "boss",
            "POST",
            &format!("{uri}/cancel"),
            Some(json!({"cancelled_at_carrier": true})),
        )
        .await;
        pass(&store, Duration::from_days(1)).await;
        pass(&store, Duration::from_days(1)).await;
        call(&store, "boss", "POST", &format!("{uri}/retry"), None).await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["status"], &seen["problem"]), (&json!("cancelled"), &Value::Null));
    })
    .await
    .unwrap();
}

/// Đơn huỷ, hãng không chịu huỷ, rồi GIAO và thu tiền thật: phải còn một lối đóng việc.
#[tokio::test]
async fn da_giao_cho_don_da_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.carrier().set(Mood::Refuses);
        doing(&store, &order, "cancel", json!({"reason": "buyer_asked"})).await;
        store.app.clock().set(at("2026-12-21T08:00:00Z"));
        store.tells(tin("1", &parcel, "delivered", "2026-12-21T07:00:00Z", Some(125_000))).await;
        store.app.clock().advance(Duration::from_hours(1));
        // Hàng về thật: mọi lối người ta bấm được.
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        let mut answers = Vec::new();
        for (what, body) in [
            ("status", json!({"status": "returned", "restock": true})),
            ("status", json!({"status": "lost", "restock": false})),
            ("cancel", json!({"cancelled_at_carrier": true})),
            ("retry", Value::Null),
        ] {
            let (status, answer) =
                call(&store, "boss", "POST", &format!("{uri}/{what}"), Some(body)).await;
            answers.push(format!("{what} {status} {}", answer["code"]));
        }
        let (status, answer) = call(
            &store,
            "boss",
            "POST",
            &format!("/orders/{}/undeliver", id(&order)),
            Some(json!({"restock": true})),
        )
        .await;
        answers.push(format!("orders/undeliver {status} {}", answer["code"]));
        for _ in 0..3 {
            pass(&store, Duration::from_days(1)).await;
        }
        assert_eq!(
            store.seen(&parcel).await["problem"],
            Value::Null,
            "kẹt mãi: {answers:?}; tồn {:?}",
            store.stock_of(&pan).await
        );
    })
    .await
    .unwrap();
}

/// Hãng đã giao một đơn mất tiền sau khi gói; quá hạn trả tiền thì đơn tự huỷ: kiện nói đúng chỗ vướng mới, và có lối đóng.
#[tokio::test]
async fn don_tu_huy_sau_khi_da_giao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.unpaid_again(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T08:00:00Z"));
        store.tells(tin("1", &parcel, "delivered", "2026-12-20T07:00:00Z", None)).await;
        assert_eq!(store.seen(&parcel).await["problem"], "orders.not_paid");
        let close = format!("/shipping/parcels/{}/close", id(&parcel));
        let note = json!({"note": "người mua giữ hàng, đã trả tiền mặt"});
        // Trả tiền rồi thử lại là đủ, nên chưa đóng được.
        refused(&store, "boss", "POST", &close, Some(note.clone()), (409, "shipping.wrong_status"))
            .await;
        for _ in 0..4 {
            pass(&store, Duration::from_days(1)).await;
        }
        assert_eq!(store.order_seen(&order).await["status"], "cancelled");
        assert_eq!(store.seen(&parcel).await["problem"], "shipping.order_cancelled");
        for _ in 0..2 {
            let closed = ok(&store, "boss", "POST", &close, Some(note.clone())).await;
            assert_eq!(
                (&closed["status"], &closed["problem"]),
                (&json!("delivered"), &Value::Null)
            );
        }
        pass(&store, Duration::from_days(1)).await;
        assert_eq!(store.seen(&parcel).await["problem"], Value::Null);
        let journey = store.journey(&parcel).await;
        assert_eq!(journey, ["waiting", "delivered", "~delivered"]);
        let uri = format!("/shipping/parcels/{}/history", id(&parcel));
        let (_, history) = call(&store, "boss", "GET", &uri, None).await;
        assert_eq!(history["data"][0]["note"], "người mua giữ hàng, đã trả tiền mặt");
    })
    .await
    .unwrap();
}

/// Đang nhờ hãng huỷ (hãng im) thì hãng báo đã đi, bỏ sót bước lấy hàng: job không được đi huỷ vận đơn đang trên đường.
#[tokio::test]
async fn huy_van_don_dang_tren_duong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.carrier().set(Mood::Down);
        ok(
            &store,
            "boss",
            "POST",
            &format!("/shipping/parcels/{}/cancel", id(&parcel)),
            Some(json!({})),
        )
        .await;
        assert_eq!(store.seen(&parcel).await["booking"], "to_cancel");
        store.app.clock().set(at("2026-12-20T08:00:00Z"));
        store.tells(tin("1", &parcel, "in_transit", "2026-12-20T07:00:00Z", None)).await;
        assert_eq!(store.seen(&parcel).await["status"], "in_transit");
        store.carrier().set(Mood::Kind);
        let before = store.carrier().calls("cancel");
        for _ in 0..4 {
            pass(&store, Duration::from_mins(20)).await;
        }
        let seen = store.seen(&parcel).await;
        let calls = store.carrier().calls("cancel") - before;
        assert_eq!(
            (calls, store.carrier().live()),
            (0, 1),
            "kiện {} {}",
            seen["status"],
            seen["booking"]
        );
    })
    .await
    .unwrap();
}

/// Như trên với "đã giao": sau đó hãng nói "không huỷ được" thì kiện đã giao lại mang vướng.
#[tokio::test]
async fn huy_van_don_da_giao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.carrier().set(Mood::Down);
        ok(
            &store,
            "boss",
            "POST",
            &format!("/shipping/parcels/{}/cancel", id(&parcel)),
            Some(json!({})),
        )
        .await;
        store.app.clock().set(at("2026-12-20T08:00:00Z"));
        store.tells(tin("1", &parcel, "delivered", "2026-12-20T07:00:00Z", Some(125_000))).await;
        store.carrier().set(Mood::Kind);
        let before = store.carrier().calls("cancel");
        for _ in 0..4 {
            pass(&store, Duration::from_mins(20)).await;
        }
        assert_eq!(
            store.carrier().calls("cancel") - before,
            0,
            "{}",
            store.seen(&parcel).await["booking"]
        );
    })
    .await
    .unwrap();
}

/// Nhân viên bấm nhầm "hàng về" (hay hãng báo về rồi lại giao), rồi tin "đã giao" kèm tiền tới: tiền thật không được mất im lặng.
#[tokio::test]
async fn tien_bao_cho_kien_da_dong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let mut wrong = Vec::new();
        // Giao trước lúc bấm (tin tới muộn), và giao sau lúc bấm.
        for (key, delivered) in [("a", "2026-12-20T09:30:00Z"), ("b", "2026-12-20T10:30:00Z")] {
            store.app.clock().set(at("2026-12-20T03:00:00Z"));
            let (order, parcel) = store.packed(&store.fake, &pan).await;
            store.app.clock().set(at("2026-12-20T09:00:00Z"));
            store
                .tells(tin(&format!("{key}1"), &parcel, "picked_up", "2026-12-20T08:00:00Z", None))
                .await;
            store.app.clock().set(at("2026-12-20T10:00:00Z"));
            store.say(&parcel, json!({"status": "returned", "restock": true})).await;
            store.app.clock().set(at("2026-12-20T11:00:00Z"));
            store
                .tells(tin(&format!("{key}2"), &parcel, "delivered", delivered, Some(125_000)))
                .await;
            drain(&store).await;
            let (cash, seen) = (store.cash_of(&parcel).await, store.seen(&parcel).await);
            let visible =
                cash["odd"] == true || !seen["problem"].is_null() || paid(&store, &order).await > 0;
            if !visible {
                wrong.push(format!(
                    "{delivered}: cash {} {} odd {}, problem {}",
                    cash["state"], cash["collected_minor"], cash["odd"], seen["problem"]
                ));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}\n{:?}", updates(&store).await);
    })
    .await
    .unwrap();
}

/// `collected_minor` của hợp đồng: "thu được tới giờ". Hãng kèm 0 đồng ở tin "đang giao", rồi 125.000 ở tin "đã giao".
#[tokio::test]
async fn thu_toi_gio_la_khong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T10:00:00Z"));
        store.tells(tin("1", &parcel, "in_transit", "2026-12-20T08:00:00Z", Some(0))).await;
        store.tells(tin("2", &parcel, "delivered", "2026-12-20T09:00:00Z", Some(125_000))).await;
        assert_eq!(paid(&store, &order).await, 125_000, "{}", store.cash_of(&parcel).await);
    })
    .await
    .unwrap();
}

/// Đơn từ chối vì có khoản ghi tay nhầm; người đảo khoản đó rồi bấm ghi lại đúng số thu hộ: phải vào đơn.
#[tokio::test]
async fn ghi_lai_sau_khi_dao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "picked_up"})).await;
        let pay = json!({"key": "nham", "method": "cod", "amount_minor": 130_000});
        let row =
            ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(pay))
                .await;
        store.app.clock().advance(Duration::from_hours(1));
        store.say(&parcel, json!({"status": "delivered", "collected_minor": 130_000})).await;
        let cash = store.cash_of(&parcel).await;
        assert_eq!(cash["state"], "refused");
        let payment = store.order_seen(&order).await["payments"][0]["id"].clone();
        let uri = format!("/orders/{}/payments/{}/reverse", id(&order), text(&payment));
        let (status, answer) =
            call(&store, "boss", "POST", &uri, Some(json!({"note": "ghi nhầm đơn"}))).await;
        assert!(status.is_success(), "{row} {answer}");
        let uri = format!("/shipping/collections/{}/record", id(&cash));
        let after =
            ok(&store, "boss", "POST", &uri, Some(json!({"collected_minor": 130_000}))).await;
        assert_eq!(
            (&after["state"], paid(&store, &order).await),
            (&json!("recorded"), 130_000),
            "{after}"
        );
    })
    .await
    .unwrap();
}

/// Hãng nhận đặt mà câu trả lời mất; người giao tới lấy, nhân viên bấm "đã lấy": tin và tiền của hãng về kiện này vẫn phải tới.
#[tokio::test]
async fn mat_cau_tra_loi_roi_hang_di() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.carrier().set(Mood::LostAnswer);
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        assert_eq!(store.carrier().live(), 1);
        store.carrier().set(Mood::Kind);
        store.say(&parcel, json!({"status": "picked_up"})).await;
        store.app.clock().set(at("2026-12-20T10:00:00Z"));
        store.tells(json!([{"id": "1", "code": "FK000001", "status": "delivered", "at": "2026-12-20T09:00:00Z", "collected": 125_000}])).await;
        for _ in 0..5 {
            pass(&store, Duration::from_days(1)).await;
        }
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["status"], paid(&store, &order).await), (&json!("delivered"), 125_000), "{} {} {:?}", seen["booking"], seen["problem"], updates(&store).await);
    })
    .await
    .unwrap();
}

/// Hãng bỏ sót "đã lấy" rồi báo mất.
#[tokio::test]
async fn mat_khi_con_cho_lay() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T10:00:00Z"));
        store.tells(tin("1", &parcel, "lost", "2026-12-20T09:00:00Z", None)).await;
        drain(&store).await;
        let seen = store.seen(&parcel).await;
        assert!(
            seen["status"] == "lost" || !seen["problem"].is_null(),
            "{} {} {:?}",
            seen["status"],
            seen["problem"],
            updates(&store).await
        );
    })
    .await
    .unwrap();
}

/// Tin cũ "mất" tới sau tin mới hơn "đang giao" (tìm lại được): "Tin cũ hơn điều đã biết thì vào hành trình, không đổi trạng thái".
#[tokio::test]
async fn tin_mat_cu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T12:00:00Z"));
        store.tells(tin("2", &parcel, "in_transit", "2026-12-20T10:00:00Z", None)).await;
        store.tells(tin("1", &parcel, "lost", "2026-12-20T09:00:00Z", None)).await;
        store.tells(tin("3", &parcel, "returned", "2026-12-20T09:00:00Z", None)).await;
        assert_eq!(
            store.seen(&parcel).await["status"],
            "in_transit",
            "{:?}",
            store.journey(&parcel).await
        );
    })
    .await
    .unwrap();
}

/// Kiện mang `cash_changed` (hãng đang thu số cũ), hàng đi: dấu còn không?
#[tokio::test]
async fn thu_so_cu_khi_hang_di() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        doing(&store, &order, "payments", bank(125_000)).await;
        assert_eq!(store.seen(&parcel).await["problem"], "shipping.cash_changed");
        store.app.clock().set(at("2026-12-20T10:00:00Z"));
        store.tells(tin("1", &parcel, "picked_up", "2026-12-20T09:00:00Z", None)).await;
        drain(&store).await;
        assert_eq!(store.seen(&parcel).await["problem"], "shipping.cash_changed");
    })
    .await
    .unwrap();
}

/// Thuế quanh 31/12/2026: hãng báo muộn, bỏ sót bước; đơn trả trước mà tiền tới sau khi mức đã đổi; hãng báo khi đơn đã được bấm giao.
#[tokio::test]
async fn ngay_thue_khi_hang_bao_muon() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let rate = async |order: &Value| text(&store.order_seen(order).await["lines"][0]["parts"][0]["tax_rate"]);
        store.app.clock().set(at("2026-12-31T03:00:00Z"));
        let (jump, one) = store.packed(&store.fake, &pan).await;
        let (after, two) = store.packed(&store.fake, &pan).await;
        let (late, three) = store.unpaid_again(&store.fake, &pan).await;
        let (clicked, four) = store.packed(&store.fake, &pan).await;
        ok(&store, "boss", "POST", &format!("/orders/{}/ship", id(&clicked)), Some(json!({}))).await;
        store.app.clock().set(at("2027-01-01T01:00:00Z"));
        store.tells(tin("1", &one, "delivered", "2026-12-31T16:59:59Z", Some(133_000))).await;
        store.tells(tin("2", &two, "delivered", "2026-12-31T17:00:00Z", Some(133_000))).await;
        store.tells(tin("3", &three, "delivered", "2026-12-31T16:00:00Z", None)).await;
        store.tells(tin("4", &four, "delivered", "2026-12-31T16:00:00Z", Some(133_000))).await;
        let pay = json!({"key": "1", "method": "bank_transfer", "amount_minor": 133_000, "reference": "GD"});
        ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&late)), Some(pay)).await;
        ok(&store, "boss", "POST", &format!("/shipping/parcels/{}/retry", id(&three)), None).await;
        assert_eq!([rate(&jump).await, rate(&after).await, rate(&late).await, rate(&clicked).await], ["8%", "10%", "8%", "8%"]);
        assert_eq!(audit(&store).await, 4);
    })
    .await
    .unwrap();
}

/// Quyền lùi ngày: không cách nào ở đây cho người thiếu quyền ghi ngày giao xa.
#[tokio::test]
async fn lui_ngay_can_quyen() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        store.app.clock().set(at("2027-01-04T03:00:00Z"));
        let uri = format!("/shipping/parcels/{}/status", id(&parcel));
        for status in ["picked_up", "delivered", "returned"] {
            let body = json!({"status": status, "at": "2026-12-25T03:00:00Z", "restock": (status == "returned").then_some(true)});
            refused(&store, "clerk", "POST", &uri, Some(body), (403, "permission_denied")).await;
        }
        let body = json!({"status": "delivered", "at": "2026-12-30T03:00:00Z", "collected_minor": 1});
        refused(&store, "clerk", "POST", &uri, Some(body), (403, "permission_denied")).await;
        ok(&store, "clerk", "POST", &uri, Some(json!({"status": "delivered", "at": "2026-12-30T03:00:00Z"}))).await;
        assert_eq!(store.order_seen(&order).await["delivered_at"], "2026-12-30T03:00:00Z");
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Đơn bị sửa giá xuống 0, đơn trả một phần; đơn lẫn dịch vụ; đơn chỉ có dịch vụ.
#[tokio::test]
async fn don_khong_dong_va_dich_vu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let body = json!({"kind": "service", "tax_category": "vat.standard_reducible",
            "translations": [{"locale": "vi", "name": "Lắp đặt", "unit": "lần"}],
            "variants": [{"sku": "LAP", "price": {"amount_minor": 50_000}}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        ok(&store, "boss", "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
        let work = id(&made["variants"][0]);
        let org = root(&store).as_uuid();
        let mixed = order_at(&store, "boss", "m", org, &store.own, &[(&pan, 2), (&work, 1)]).await;
        let parcel = store.pack(&mixed).await;
        assert_eq!((parcel["lines"].as_array().unwrap().len(), minor(&parcel, "cash_minor")), (1, 280_000));
        store.say(&parcel, json!({"status": "delivered", "collected_minor": 280_000})).await;
        assert_eq!(store.stock_of(&pan).await, (7, 0));

        let (order, parcel) = store.packed(&store.own, &pan).await;
        ok(&store, "boss", "POST", &format!("/orders/{}/lower-price", id(&order)), Some(json!({"discount": {"amount_minor": 100_000, "label": "đền"}, "shipping_fee_minor": 0}))).await;
        drain(&store).await;
        store.say(&parcel, json!({"status": "delivered", "collected_minor": 0})).await;
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

/// Kiện nhận tại cửa hàng, đơn được bấm giao rồi "không giao được" ở màn đơn.
#[tokio::test]
async fn nhan_tai_cua_hang_bam_o_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.pickup, &pan).await;
        store.say(&parcel, json!({"status": "ready"})).await;
        doing(&store, &order, "ship", json!({})).await;
        doing(&store, &order, "undeliver", json!({"restock": true})).await;
        assert_eq!(
            (store.seen(&parcel).await["status"].clone(), store.stock_of(&pan).await),
            (json!("cancelled"), (9, 0))
        );
        let (order, parcel) = store.packed(&store.pickup, &pan).await;
        doing(&store, &order, "ship", json!({})).await;
        store.app.clock().advance(Duration::from_hours(1));
        doing(&store, &order, "deliver", json!({})).await;
        assert_eq!(store.seen(&parcel).await["status"], "delivered");
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

/// Đọc thẳng kiện, để xem cột không có ở REST.
#[tokio::test]
async fn thieu_hang_luc_hang_bao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 1).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        // Kho mất hàng: xuất hỏng hết trong lúc đang giữ.
        let body = json!({"warehouse_id": store.house, "kind": "adjustment", "reason": "damage", "lines": [{"variant_id": pan, "quantity": -1}]});
        call(&store, "boss", "POST", "/inventory/movements", Some(body)).await;
        store.app.clock().set(at("2026-12-20T10:00:00Z"));
        store.tells(tin("1", &parcel, "delivered", "2026-12-20T09:00:00Z", Some(125_000))).await;
        let seen = store.seen(&parcel).await;
        if !seen["problem"].is_null() {
            receive(&store, &store.house, &pan, 1).await;
            pass(&store, Duration::from_days(1)).await;
        }
        assert_eq!((store.order_seen(&order).await["delivered_at"].clone(), store.stock_of(&pan).await), (json!("2026-12-20T09:00:00Z"), (0, 0)));
        let tenant = store.default_tenant();
        let row = tenant.db().read_latest().find::<Parcel>().one().await.unwrap().unwrap();
        assert!(row.doing.is_none() && row.problem.is_none(), "{:?}", row.problem);
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

mod slow {
    //! Hãng nhận lệnh đặt chậm: lệnh huỷ tới trước lệnh đặt.
    use std::sync::Arc;

    use autoxide_kernel::error::Error;
    use autoxide_kernel::inbound::{InboundRequest, InboundWebhook};
    use autoxide_kernel::module::{Manifest, Module, StartContext};
    use tokio::sync::Semaphore;

    use super::super::carrier::FakeCarrier;
    use super::*;
    use crate::api::{
        BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierQuote,
        CarrierUpdate, MessageCheck, QuoteRequest,
    };

    pub(super) struct Slow {
        pub inner: Arc<FakeCarrier>,
        /// Lệnh đặt đang trên đường tới hãng.
        pub sent: Semaphore,
        /// Cho lệnh đặt tới nơi.
        pub gate: Semaphore,
    }

    #[autoxide_kernel::async_trait]
    impl Carrier for Slow {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn title(&self) -> &'static str {
            "Hãng Chậm"
        }
        async fn ready(&self, tenant: &TenantContext, org: OrgId) -> Result<bool, Error> {
            self.inner.ready(tenant, org).await
        }
        async fn quote(
            &self,
            tenant: &TenantContext,
            parcel: QuoteRequest<'_>,
        ) -> Result<Option<CarrierQuote>, Error> {
            self.inner.quote(tenant, parcel).await
        }
        async fn book(
            &self,
            tenant: &TenantContext,
            parcel: BookRequest<'_>,
        ) -> Result<CarrierBooking, Error> {
            self.sent.add_permits(1);
            self.gate.acquire().await.unwrap().forget();
            self.inner.book(tenant, parcel).await
        }
        async fn find(
            &self,
            tenant: &TenantContext,
            booking: BookingRef<'_>,
        ) -> Result<Option<CarrierBooking>, Error> {
            self.inner.find(tenant, booking).await
        }
        async fn cancel(
            &self,
            tenant: &TenantContext,
            booking: BookingRef<'_>,
        ) -> Result<(), Error> {
            self.inner.cancel(tenant, booking).await
        }
        async fn label(
            &self,
            tenant: &TenantContext,
            booking: BookingRef<'_>,
        ) -> Result<CarrierLabel, Error> {
            self.inner.label(tenant, booking).await
        }
        fn webhook(&self) -> Option<InboundWebhook> {
            self.inner.webhook()
        }
        async fn check_message(
            &self,
            tenant: &TenantContext,
            message: &InboundRequest,
        ) -> Result<MessageCheck, Error> {
            self.inner.check_message(tenant, message).await
        }
        fn read_message(&self, message: &InboundRequest) -> Result<Vec<CarrierUpdate>, Error> {
            self.inner.read_message(message)
        }
    }

    pub(super) struct Plug(pub Arc<Slow>);

    impl Module for Plug {
        fn manifest(&self) -> Manifest {
            Manifest::new("fake_carrier", "A slow carrier for tests.")
        }
        fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
            context.contribute::<dyn Carrier>(self.0.clone())
        }
    }

    pub(super) async fn store(test: &TestDatabase) -> (Arc<Store>, Arc<Slow>) {
        let inner = Arc::new(FakeCarrier::default());
        let slow = Arc::new(Slow {
            inner: inner.clone(),
            sent: Semaphore::new(0),
            gate: Semaphore::new(0),
        });
        let builder = depended(TestApp::builder(test))
            .provide::<FakeCarrier>(inner)
            .module(Plug(slow.clone()))
            .module(crate::module());
        (Arc::new(stock_up(people(builder).build().await.unwrap()).await), slow)
    }
}

/// Huỷ kiện (hay huỷ đơn) trong lúc lệnh đặt còn trên đường: không được để lại một vận đơn sống mà không kiện nào biết.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn huy_trong_luc_dang_dat() {
    TestDatabase::run(async |test| {
        let (store, slow) = slow::store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.fake, &pan).await;
        let packing = {
            let (store, clock, order) = (store.clone(), store.clock().clone(), order.clone());
            tokio::spawn(async move { clock.run(store.pack(&order)).await })
        };
        slow.sent.acquire().await.unwrap().forget();
        doing(&store, &order, "cancel", json!({"reason": "buyer_asked"})).await;
        slow.gate.add_permits(10);
        let parcel = packing.await.unwrap();
        for _ in 0..3 {
            pass(&store, Duration::from_days(1)).await;
        }
        let seen = store.seen(&parcel).await;
        assert_eq!(
            store.carrier().live(),
            0,
            "kiện {} {} {} {}: hãng vẫn tới lấy",
            seen["status"],
            seen["booking"],
            seen["tracking_code"],
            seen["problem"]
        );
    })
    .await
    .unwrap();
}

/// Đơn được trả tiền trong lúc lệnh đặt còn trên đường.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tra_tien_trong_luc_dang_dat() {
    TestDatabase::run(async |test| {
        let (store, slow) = slow::store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.fake, &pan).await;
        let packing = {
            let (store, clock, order) = (store.clone(), store.clock().clone(), order.clone());
            tokio::spawn(async move { clock.run(store.pack(&order)).await })
        };
        slow.sent.acquire().await.unwrap().forget();
        doing(&store, &order, "payments", bank(125_000)).await;
        slow.gate.add_permits(10);
        let parcel = packing.await.unwrap();
        drain(&store).await;
        let asked = store.carrier().0.lock().unwrap().bookings.values().next().unwrap().2;
        let seen = store.seen(&parcel).await;
        assert!(
            asked == 0 || seen["problem"] == "shipping.cash_changed",
            "hãng thu {asked}, problem {}",
            seen["problem"]
        );
    })
    .await
    .unwrap();
}

/// Hàng đã đi, người mua chuyển khoản đủ, nhân viên bấm "đã giao" ở màn hình đơn: khoản thu hộ phải tự đóng như khi bấm ở kiện.
#[tokio::test]
async fn thu_ho_mo_mai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "picked_up"})).await;
        drain(&store).await;
        doing(&store, &order, "payments", bank(130_000)).await;
        store.app.clock().advance(Duration::from_hours(1));
        doing(&store, &order, "deliver", json!({})).await;
        for _ in 0..3 {
            pass(&store, Duration::from_days(1)).await;
        }
        assert_eq!(store.seen(&parcel).await["status"], "delivered");
        assert_eq!(store.cash_of(&parcel).await["state"], "void");
    })
    .await
    .unwrap();
}

/// Như trên, nhưng tiền vào trước khi hàng đi, hãng đang thu số cũ (`cash_changed`).
#[tokio::test]
async fn thu_ho_mo_mai_cua_hang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        doing(&store, &order, "payments", bank(125_000)).await;
        store.app.clock().advance(Duration::from_hours(1));
        store.say(&parcel, json!({"status": "picked_up"})).await;
        drain(&store).await;
        store.app.clock().advance(Duration::from_hours(1));
        doing(&store, &order, "deliver", json!({})).await;
        for _ in 0..3 {
            pass(&store, Duration::from_days(1)).await;
        }
        assert_eq!(store.seen(&parcel).await["status"], "delivered");
        assert_eq!(store.cash_of(&parcel).await["state"], "void");
    })
    .await
    .unwrap();
}

/// Người nói đã huỷ ở hãng mà hãng vẫn lấy, vẫn giao và thu tiền: kiện đã huỷ thì ở yên, nhưng có người được gọi, và tiền thật vẫn vào đơn.
#[tokio::test]
async fn hang_van_giao_kien_da_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        let outside = json!({"cancelled_at_carrier": true});
        ok(&store, "boss", "POST", &format!("{uri}/cancel"), Some(outside)).await;
        // Chưa vướng gì thì đóng là không làm gì.
        let note = json!({"note": "đã gọi hãng"});
        ok(&store, "boss", "POST", &format!("{uri}/close"), Some(note.clone())).await;
        assert_eq!(store.journey(&parcel).await, ["waiting", "cancelled"]);
        store.app.clock().set(at("2026-12-20T08:00:00Z"));
        store.tells(tin("1", &parcel, "delivered", "2026-12-20T07:00:00Z", Some(125_000))).await;
        for _ in 0..2 {
            let seen = store.seen(&parcel).await;
            assert_eq!(
                (&seen["status"], &seen["problem"]),
                (&json!("cancelled"), &json!("shipping.carrier_disagrees"))
            );
            pass(&store, Duration::from_days(1)).await;
        }
        assert_eq!(paid(&store, &order).await, 125_000);
        assert_eq!(updates(&store).await[0].1, "refused");
        let empty = json!({"note": " "});
        let (status, _) = call(&store, "boss", "POST", &format!("{uri}/close"), Some(empty)).await;
        assert_eq!(status.as_u16(), 422);
        let closed = ok(&store, "boss", "POST", &format!("{uri}/close"), Some(note)).await;
        assert_eq!(closed["problem"], Value::Null);
        // Người không có quyền ghi ở nút này thì không thấy kiện, hay không được đóng.
        let (status, _) =
            call(&store, "nobody", "POST", &format!("{uri}/close"), Some(json!({"note": "x"})))
                .await;
        assert!(status.is_client_error());
    })
    .await
    .unwrap();
}

/// Hãng báo một số đơn không nhận (nhiều hơn số còn nợ), rồi báo số khác: số mới vào đơn, nhưng có người được nhắc hỏi hãng số nào đúng.
#[tokio::test]
async fn hang_bao_hai_so_khac_nhau() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T10:00:00Z"));
        store.tells(tin("1", &parcel, "delivered", "2026-12-20T09:00:00Z", Some(135_000))).await;
        assert_eq!(store.cash_of(&parcel).await["state"], "refused");
        store.tells(tin("2", &parcel, "delivered", "2026-12-20T09:00:00Z", Some(125_000))).await;
        assert_eq!(paid(&store, &order).await, 125_000);
        let cash = store.cash_of(&parcel).await;
        assert_eq!(
            (&cash["state"], &cash["odd"], &cash["problem"]),
            (&json!("recorded"), &json!(true), &json!("shipping.cash_reported_twice"))
        );
    })
    .await
    .unwrap();
}
