//! Ghi đồng thời thật trên cả hai database: nhiều lệnh cùng lúc trên nhiều luồng, rồi [`audit`] đối chiếu lại kiện, đơn, kho, tiền.

use std::sync::Arc;

use super::*;

type Command = (&'static str, &'static str, String, Option<Value>);

/// Chạy mọi lệnh cùng lúc; trả (mã HTTP, thân) theo đúng thứ tự. Không lệnh nào được hỏng vì lỗi máy chủ.
async fn at_once(store: &Arc<Store>, commands: Vec<Command>) -> Vec<(u16, Value)> {
    let tasks: Vec<_> = commands
        .into_iter()
        .map(|(who, method, uri, body)| {
            let (store, clock) = (store.clone(), store.clock().clone());
            tokio::spawn(async move { clock.run(call(&store, who, method, &uri, body)).await })
        })
        .collect();
    let mut answers = Vec::new();
    for task in tasks {
        let (status, answer) = task.await.unwrap();
        assert!(status.as_u16() < 500, "{status}: {answer}");
        answers.push((status.as_u16(), answer));
    }
    answers
}

fn post(uri: impl Into<String>, body: Value) -> Command {
    ("boss", "POST", uri.into(), Some(body))
}

/// Sáu người cùng lập kiện cho một đơn: một kiện, một vận đơn ở hãng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_lap_kien() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000, 9).await;
        for _ in 0..3 {
            let order = store.order(&store.fake, &pan).await;
            let body = json!({"order_id": order["id"]});
            let commands = (0..6).map(|_| post("/shipping/parcels", body.clone())).collect();
            let answers = at_once(&store, commands).await;
            let ids: Vec<String> = answers.iter().map(|(_, answer)| id(&answer["data"])).collect();
            assert!(answers.iter().all(|(status, _)| *status == 201), "{answers:?}");
            assert!(ids.iter().all(|one| *one == ids[0]), "{ids:?}");
        }
        assert_eq!(store.carrier().live(), 3);
        assert_eq!(audit(&store).await, 3);
    })
    .await
    .unwrap();
}

/// Cùng một kiện: "đã giao" kèm tiền, "hàng về", "huỷ", hãng báo, đơn được bấm giao, tất cả cùng lúc. Chỉ một kết cục, và mọi con số khớp.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhieu_lenh_mot_kien() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000, 20).await;
        for round in 0..6 {
            let (order, parcel) = store.packed(&store.fake, &pan).await;
            let uri = format!("/shipping/parcels/{}", id(&parcel));
            let sale = format!("/orders/{}", id(&order));
            if round % 2 == 1 {
                store.say(&parcel, json!({"status": "picked_up"})).await;
            }
            let delivered = json!({"status": "delivered", "collected_minor": 125_000});
            let back = json!({"status": "returned", "restock": true});
            let commands = vec![
                post(format!("{uri}/status"), delivered.clone()),
                post(format!("{uri}/status"), delivered),
                post(format!("{uri}/status"), back),
                post(format!("{uri}/cancel"), json!({})),
                post(format!("{sale}/ship"), json!({})),
                post(
                    format!("{sale}/payments"),
                    json!({"key": "x", "method": "cod", "amount_minor": 125_000}),
                ),
                post(format!("{uri}/retry"), Value::Null),
            ];
            at_once(&store, commands).await;
            // Lệnh nào chen ngang thì báo bận hay bị từ chối; kết cục được làm nốt sau đó.
            pass(&store, Duration::from_mins(20)).await;
            pass(&store, Duration::from_mins(20)).await;
            let sold = store.order_seen(&order).await;
            assert!(minor(&sold["amounts"], "paid_minor") <= 125_000, "tiền một lần: {sold}");
        }
        assert_eq!(audit(&store).await, 6);
        let sold = 20 - store.stock_of(&pan).await.0;
        let (_, page) = call(&store, "boss", "GET", "/orders?limit=50", None).await;
        let gone = page["data"].as_array().unwrap().iter();
        let gone =
            gone.filter(|one| ["shipped", "delivered"].contains(&one["status"].as_str().unwrap()));
        assert_eq!(i64::try_from(gone.count()).unwrap(), sold, "kho khớp với đơn đã đi");
    })
    .await
    .unwrap();
}

/// Hãng gửi cùng một tin mười lần cùng lúc, lẫn với các tin khác: mỗi tin một lần, tiền một lần.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tin_trung_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000, 9).await;
        let hook = store.hook().await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T12:00:00Z"));
        let code = parcel["tracking_code"].clone();
        let news = [
            json!([{"id": "1", "code": code, "status": "picked_up", "at": "2026-12-20T05:00:00Z"}]),
            json!([{"id": "2", "code": code, "status": "failed", "at": "2026-12-20T07:00:00Z", "reason": "recipient_absent"}]),
            json!([{"id": "3", "code": code, "status": "delivered", "at": "2026-12-20T09:00:00Z", "collected": 125_000}]),
        ];
        let tasks: Vec<_> = (0..12)
            .map(|turn| {
                let (store, clock, hook) = (store.clone(), store.clock().clone(), hook.clone());
                let news = news[turn % 3].clone();
                let tenant = store.default_tenant().id();
                tokio::spawn(async move { clock.run(send(&store, &hook, tenant, &news)).await })
            })
            .collect();
        for task in tasks {
            let (status, answer) = task.await.unwrap();
            assert_eq!(status.as_u16(), 200, "{answer}");
        }
        pass(&store, Duration::from_mins(20)).await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["status"], &seen["delivered_at"]), (&json!("delivered"), &json!("2026-12-20T09:00:00Z")), "{seen}");
        assert_eq!(minor(&store.order_seen(&order).await["amounts"], "paid_minor"), 125_000);
        let mut journey = store.journey(&parcel).await;
        journey.sort();
        journey.iter_mut().for_each(|one| *one = one.trim_start_matches('~').to_owned());
        journey.sort();
        assert_eq!(journey, ["delivered", "failed", "picked_up", "waiting"]);
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

/// Hai người sửa cùng phiên bản: một người được. Xoá vùng lúc bảng phí mới đang dùng nó: không bao giờ còn dòng phí trỏ tới vùng không có.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn phien_ban_va_vung() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let uri = format!("/shipping/services/{}", store.own);
        let version = text(&ok(&store, "boss", "GET", &uri, None).await["version"]);
        let tasks: Vec<_> = (0..5)
            .map(|turn| {
                let (store, clock) = (store.clone(), store.clock().clone());
                let (uri, version) = (uri.clone(), version.clone());
                tokio::spawn(async move {
                    let body = json!({"service": {"kind": "own", "name": format!("Tên {turn}")}});
                    clock.run(call_at(&store, "boss", "PUT", &uri, &version, Some(body))).await.0
                })
            })
            .collect();
        let mut statuses = Vec::new();
        for task in tasks {
            statuses.push(task.await.unwrap().as_u16());
        }
        statuses.sort_unstable();
        assert_eq!(statuses, [200, 412, 412, 412, 412]);
        for _ in 0..4 {
            store.app.clock().advance(Duration::from_mins(1));
            let zone = json!({"zone": {"name": "HN", "areas": [{"province_code": "01"}]}, "org_id": root(&store).as_uuid()});
            let zone = id(&ok(&store, "boss", "POST", "/shipping/zones", Some(zone)).await);
            let table = json!({"rates": [{"zone_id": zone, "fee_minor": 1, "min_days": 1, "max_days": 3}]});
            let answers = at_once(&store, vec![
                post(format!("{uri}/tariffs"), table),
                ("boss", "DELETE", format!("/shipping/zones/{zone}"), None),
            ]).await;
            let won: Vec<bool> = answers.iter().map(|(status, _)| *status < 300).collect();
            assert_ne!(won[0], won[1], "đúng một bên thắng: {answers:?}");
        }
    })
    .await
    .unwrap();
}
