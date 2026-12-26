//! Gộp hai hồ sơ: dữ liệu dồn đúng chỗ, ID cũ còn tra ra, và không tài khoản nào lặng lẽ thấy dữ liệu của hồ sơ khác.

use super::*;
use crate::entity::{Address, Contact, Customer, CustomerLabel, Merged, Note};

async fn version(app: &TestApp, id: &str) -> String {
    text(&ok(app, "GET", &format!("/{id}"), "boss", None).await["version"])
}

/// Gộp `from` vào `to` với phiên bản hiện tại của cả hai và thêm `extra` vào thân lệnh.
async fn merge(app: &TestApp, to: &str, from: &str, extra: Value) -> (StatusCode, Value) {
    let mut body = json!({"source_id": from, "source_version": version(app, from).await});
    body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let kept = version(app, to).await;
    call_at(app, "POST", &format!("/{to}/merge"), "boss", Some(body), Some(&kept)).await
}

#[tokio::test]
async fn don_moi_thu_sang_ho_so_o_lai() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let kept = customer(&app, "boss", json!({"name": "Ada", "email": "ada@example.com"})).await;
        let gone = json!({"name": "Ada E.", "email": "old@example.com", "phone": "0912345678", "gender": "female"});
        let gone = customer(&app, "boss", gone).await;
        let older = customer(&app, "boss", json!({"name": "Cũ"})).await;
        for id in [&kept, &gone] {
            ok(&app, "POST", &format!("/{id}/addresses"), "boss", Some(address("1"))).await;
            ok(&app, "POST", &format!("/{id}/notes"), "boss", Some(json!({"body": "x"}))).await;
        }
        let group = text(&ok(&app, "POST", "/groups", "boss", Some(json!({"name": "Sỉ"}))).await["id"]);
        ok(&app, "POST", &format!("/groups/{group}/members"), "boss", Some(json!({"add": [gone]}))).await;
        for (name, members) in [("A", vec![&kept, &gone]), ("B", vec![&gone])] {
            let label = text(&ok(&app, "POST", "/labels", "boss", Some(json!({ "name": name }))).await["id"]);
            ok(&app, "POST", &format!("/labels/{label}/members"), "boss", Some(json!({ "add": members }))).await;
        }
        ok(&app, "PATCH", &format!("/{gone}"), "boss", Some(json!({"status": "blocked"}))).await;
        // Hồ sơ từng gộp vào `gone` rồi `gone` lại gộp vào `kept`.
        assert_eq!(merge(&app, &gone, &older, json!({})).await.0, StatusCode::OK);
        let (status, answer) = merge(&app, &kept, &gone, json!({"take": ["name"]})).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let merged = &answer["data"];
        assert_eq!(merged["id"], json!(kept));
        assert_eq!((&merged["name"], &merged["email"]), (&json!("Ada E."), &json!("ada@example.com")));
        assert_eq!((&merged["phone"], &merged["gender"]), (&json!("+84912345678"), &json!("female")));
        assert_eq!((&merged["status"], &merged["group_id"]), (&json!("blocked"), &json!(group)));
        assert_eq!(merged["label_ids"].as_array().unwrap().len(), 2);
        assert_eq!(*merged, ok(&app, "GET", &format!("/{kept}"), "boss", None).await);

        assert_eq!(rows::<Customer>(&app).await.len(), 1);
        let kept = uuid(&kept);
        let addresses = rows::<Address>(&app).await;
        assert!(addresses.len() == 2 && addresses.iter().all(|row| row.customer_id == kept));
        assert_eq!(addresses.iter().filter(|row| row.default_shipping).count(), 1);
        assert_eq!(addresses.iter().filter(|row| row.default_billing).count(), 1);
        assert!(rows::<Note>(&app).await.iter().all(|row| row.customer_id == kept));
        let traces = rows::<Merged>(&app).await;
        assert!(traces.len() == 2 && traces.iter().all(|row| row.customer_id == kept));
        let read = app.default_tenant();
        let links: Vec<CustomerLabel> = read.db().read_latest().find().all().await.unwrap();
        assert!(links.iter().all(|link| link.customer_id == kept));
        let held: Vec<Contact> = read.db().read_latest().find().all().await.unwrap();
        assert!(held.len() == 2 && held.iter().all(|row| row.customer_id == kept));
        // Email không giữ lại thì người khác dùng được; hồ sơ mất thì 404.
        customer(&app, "boss", json!({"name": "X", "email": "old@example.com"})).await;
        assert_eq!(refused(&app, "GET", &format!("/{gone}"), "boss", None).await.0, 404);
        let events = super::customers::kit::events(&app, "customers_events").await;
        assert_eq!(events.iter().filter(|(name, _)| name == "customers.customer_merged").count(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_phien_ban_deu_phai_dung() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let [a, b] = [
            customer(&app, "boss", json!({"name": "A"})).await,
            customer(&app, "boss", json!({"name": "B"})).await,
        ];
        let (old_a, old_b) = (version(&app, &a).await, version(&app, &b).await);
        ok(&app, "PATCH", &format!("/{b}"), "boss", Some(json!({"name": "B2"}))).await;
        let uri = format!("/{a}/merge");
        let body =
            |from: &str, version: &str| Some(json!({"source_id": from, "source_version": version}));
        // Thiếu If-Match: 428. Phiên bản nguồn cũ, hay phiên bản đích sai: 412.
        assert_eq!(refused(&app, "POST", &uri, "boss", body(&b, "*")).await.0, 428);
        assert_eq!(
            call_at(&app, "POST", &uri, "boss", body(&b, &old_b), Some(&old_a)).await.0.as_u16(),
            412
        );
        assert_eq!(
            call_at(&app, "POST", &uri, "boss", body(&b, "*"), Some(&old_b)).await.0.as_u16(),
            412
        );
        let (status, same) = call_at(&app, "POST", &uri, "boss", body(&a, "*"), Some(&old_a)).await;
        assert_eq!((status.as_u16(), &same["errors"][0]["code"]), (422, &json!("same")));
        let wrong = Some(json!({"source_id": b, "source_version": "*", "take": ["status"]}));
        assert_eq!(call_at(&app, "POST", &uri, "boss", wrong, Some(&old_a)).await.0.as_u16(), 422);
        assert_eq!(rows::<Customer>(&app).await.len(), 2);
        assert_eq!(
            call_at(&app, "POST", &uri, "boss", body(&b, "*"), Some(&old_a)).await.0,
            StatusCode::OK
        );
    })
    .await
    .unwrap();
}

/// Kẻ xấu tạo hồ sơ với email của Ada rồi chờ nhân viên gộp: lệnh gộp bị từ chối tới khi người gộp nói đã kiểm, dù gộp theo chiều nào.
#[tokio::test]
async fn gop_voi_tai_khoan_phai_xac_nhan() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let ada = customer(&app, "boss", json!({"name": "Ada", "email": "ada@example.com"})).await;
        ok(&app, "POST", &format!("/{ada}/addresses"), "boss", Some(address("Nha Ada"))).await;
        let typed = json!({"name": "Lan", "email": "ada@example.com"});
        let lan = text(&ok(&app, "PATCH", "/me", "lan", Some(typed)).await["id"]);
        for (to, from) in [(&ada, &lan), (&lan, &ada)] {
            let (status, answer) = merge(&app, to, from, json!({})).await;
            assert_eq!(
                (status.as_u16(), &answer["code"]),
                (409, &json!("customers.account_not_verified"))
            );
        }
        assert_eq!(ok(&app, "GET", "/me/addresses", "lan", None).await, json!([]));
        let (status, answer) = merge(&app, &ada, &lan, json!({"account_verified": true})).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["data"]["possible_duplicate"], json!(false));
        // Tài khoản nay mở đúng hồ sơ ở lại.
        assert_eq!(ok(&app, "GET", "/me", "lan", None).await["id"], json!(ada));
        assert_eq!(
            ok(&app, "GET", "/me/addresses", "lan", None).await.as_array().unwrap().len(),
            1
        );
        // Hai hồ sơ cùng có tài khoản thì không gộp được, dù xác nhận.
        let minh =
            text(&ok(&app, "PATCH", "/me", "minh", Some(json!({"name": "Minh"}))).await["id"]);
        let (status, answer) = merge(&app, &ada, &minh, json!({"account_verified": true})).await;
        assert_eq!(
            (status.as_u16(), &answer["code"]),
            (409, &json!("customers.both_have_accounts"))
        );
    })
    .await
    .unwrap();
}
