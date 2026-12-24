//! Tool MCP của bản tin ngoài các tool ở `newsletter_access.rs`: cùng kết quả, cùng lỗi, cùng dấu "chờ người duyệt" với REST.

use autoxide_kernel::access::ActorKind;
use autoxide_kernel::access::Principal;
use autoxide_kernel::time::Duration;
use autoxide_testkit::tool;
use serde_json::{Value, json};
use uuid::Uuid;

use super::newsletter::{ADA, ALL, API, Site, with_mailer};
use super::*;

#[tokio::test]
async fn danh_sach_nguoi_bi_chan_va_bang_chung() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let client = site.app.mcp("boss").await.unwrap();
        let run = async |name: &str, input: Value| {
            let answer = client.call_tool(tool(name, input)).await.unwrap();
            (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
        };
        let get = async |uri: &str| {
            site.app.get(&format!("{API}/{uri}")).token("boss").send().await.unwrap().json()
        };
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;

        let (error, list) = run("engage.get_newsletter_list", json!({"id": weekly})).await;
        assert!(!error, "{list}");
        assert_eq!(list["data"], get(&format!("lists/{weekly}")).await["data"]);
        let change = json!({"id": weekly, "version": list["data"]["version"], "name": "Tin mới"});
        let (error, changed) = run("engage.update_newsletter_list", change.clone()).await;
        assert!(!error, "{changed}");
        assert_eq!(get(&format!("lists/{weekly}")).await["data"], changed["data"]);
        assert_eq!(changed["data"]["consent_text"], list["data"]["consent_text"]);
        let (error, stale) = run("engage.update_newsletter_list", change).await;
        assert!(error);
        assert_eq!(stale["code"], "precondition_failed");

        let block = json!({"email": "bad@example.com", "note": "Hỏng"});
        let (error, blocked) = run("engage.block_newsletter_address", block).await;
        assert!(!error, "{blocked}");
        let (_, shown) = run("engage.list_newsletter_blocked", json!({})).await;
        assert_eq!(shown["data"], get("blocked").await["data"]);
        assert_eq!(shown["data"][0], blocked["data"]);
        let entry = json!({"id": blocked["data"]["id"]});
        assert!(!run("engage.unblock_newsletter_address", entry.clone()).await.0);
        let (error, gone) = run("engage.unblock_newsletter_address", entry).await;
        assert!(error);
        assert_eq!(gone["code"], "engage.newsletter_blocked_not_found");

        let (_, proofs) = run("engage.list_newsletter_consents", json!({"list_id": weekly})).await;
        assert_eq!(proofs["data"], get(&format!("consents?list_id={weekly}")).await["data"]);
        assert_eq!(proofs["data"][0]["action"], "confirmed");

        let person = get("subscribers").await["data"][0]["id"].clone();
        let (error, erased) =
            run("engage.delete_newsletter_subscriber", json!({"id": person})).await;
        assert!(!error, "{erased}");
        assert_eq!(erased["data"]["erased"], 1);
        assert_eq!(get("subscribers").await["data"], json!([]));
        let gone = json!({"id": weekly, "version": "*"});
        assert!(!run("engage.delete_newsletter_list", gone).await.0);
        assert_eq!(get("lists").await["data"], json!([]));
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dot_gui_tu_nhap_toi_huy() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let client = site.app.mcp("boss").await.unwrap();
        let run = async |name: &str, input: Value| {
            let answer = client.call_tool(tool(name, input)).await.unwrap();
            (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
        };
        let get = async |uri: &str| {
            site.app.get(&format!("{API}/{uri}")).token("boss").send().await.unwrap().json()
        };
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        let (_, ready) = run("engage.get_newsletter_readiness", json!({})).await;
        assert_eq!(ready["data"], get("readiness").await["data"]);
        assert_eq!(ready["data"]["ready"], false);
        site.sender().await;
        let (_, ready) = run("engage.get_newsletter_readiness", json!({})).await;
        assert_eq!(ready["data"], json!({"ready": true, "missing": []}));

        let id = site.draft(weekly, "Tin").await;
        let change = json!({"id": id, "version": "*", "subject": "Tin sửa"});
        let (error, changed) = run("engage.update_newsletter_campaign", change).await;
        assert!(!error, "{changed}");
        assert_eq!(site.campaign(id).await["subject"], "Tin sửa");
        let (_, list) = run("engage.list_newsletter_campaigns", json!({"list_id": weekly})).await;
        assert_eq!(list["data"], get("campaigns").await["data"]);
        let (error, preview) = run("engage.preview_newsletter_campaign", json!({"id": id})).await;
        assert!(!error, "{preview}");
        assert_eq!(preview["data"], get(&format!("campaigns/{id}/preview")).await["data"]);

        // Thư thử chỉ tới người của mình, như REST.
        site.set("boss", "engage.newsletter_test_emails", "thu@example.com").await;
        let test = |email: &str| json!({"id": id, "email": email});
        assert!(run("engage.test_newsletter_campaign", test("la@example.com")).await.0);
        let (error, sent) = run("engage.test_newsletter_campaign", test("thu@example.com")).await;
        assert!(!error, "{sent}");
        assert_eq!(site.ads("thu@example.com").len(), 1);

        // Gọi gửi hai lần với cùng phiên bản đã đọc: lần sau bị từ chối, không ai nhận hai thư.
        let send = json!({"id": id, "version": site.campaign(id).await["version"]});
        assert!(!run("engage.send_newsletter_campaign", send.clone()).await.0);
        let (error, again) = run("engage.send_newsletter_campaign", send.clone()).await;
        assert!(error, "{again}");
        let mut now = send;
        now["version"] = site.campaign(id).await["version"].clone();
        let (error, again) = run("engage.send_newsletter_campaign", now).await;
        assert!(error);
        assert_eq!(again["code"], "engage.newsletter_campaign_status");
        for (name, status) in [
            ("engage.pause_newsletter_campaign", "paused"),
            ("engage.resume_newsletter_campaign", "sending"),
            ("engage.cancel_newsletter_campaign", "canceled"),
        ] {
            let (error, after) = run(name, json!({"id": id})).await;
            assert!(!error, "{name}: {after}");
            assert_eq!(after["data"]["status"], status);
            assert_eq!(site.campaign(id).await["status"], status);
        }
        site.app.clock().advance(Duration::from_hours(1));
        site.work().await;
        assert!(site.ads(ADA).is_empty());
        // Đợt đã gửi (dù mới một phần) không xoá được; nháp thì được.
        let gone = |id: Uuid| json!({"id": id, "version": "*"});
        assert!(run("engage.delete_newsletter_campaign", gone(id)).await.0);
        let draft = site.draft(weekly, "Bỏ").await;
        assert!(!run("engage.delete_newsletter_campaign", gone(draft)).await.0);
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Agent: việc không lấy lại được chờ người duyệt; người chỉ đọc không thấy tool ghi; tool đọc dữ liệu cá nhân đòi đúng quyền.
#[tokio::test]
async fn agent_cho_duyet_va_thieu_quyen_thi_khong_thay() {
    TestDatabase::run(async |test| {
        let (builder, mailer) = with_mailer(test);
        let agent = Principal::new(Uuid::from_u128(7), ALL.map(str::to_owned))
            .with_actor_kind(ActorKind::Agent);
        let app = builder
            .user("boss", 1, &ALL)
            .user("reader", 2, &["engage.newsletter.read"])
            .principal("agent", agent)
            .build()
            .await
            .unwrap();
        let site = Site::ready(app, mailer).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        let id = site.draft(weekly, "Tin").await;
        let client = site.app.mcp("agent").await.unwrap();
        for (name, input) in [
            ("delete_newsletter_list", json!({"id": weekly, "version": "*"})),
            ("delete_newsletter_campaign", json!({"id": id, "version": "*"})),
            ("resume_newsletter_campaign", json!({"id": id})),
            ("delete_newsletter_subscriber", json!({"id": Uuid::now_v7()})),
        ] {
            let answer = client.call_tool(tool(&format!("engage.{name}"), input)).await.unwrap();
            assert!(format!("{answer:?}").contains("approval_required"), "{name}: {answer:?}");
        }
        assert_eq!(site.campaign(id).await["status"], "draft");
        client.cancel().await.unwrap();

        let reader = site.app.mcp("reader").await.unwrap();
        let shown = reader.list_all_tools().await.unwrap();
        let mut shown: Vec<&str> = shown
            .iter()
            .filter_map(|tool| tool.name.strip_prefix("engage."))
            .filter(|name| name.contains("newsletter"))
            .collect();
        shown.sort_unstable();
        assert_eq!(
            shown,
            [
                "find_newsletter_subscribers",
                "get_newsletter_campaign",
                "get_newsletter_list",
                "get_newsletter_readiness",
                "list_newsletter_blocked",
                "list_newsletter_campaigns",
                "list_newsletter_lists",
                "preview_newsletter_campaign",
            ]
        );
        reader.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
