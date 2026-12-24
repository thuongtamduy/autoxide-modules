//! Nhịp trao thư quảng cáo cho module `mail`.

use autoxide_kernel::time::Duration;
use serde_json::{Value, json};

use super::newsletter::{ALL, API, Site, with_mailer};
use super::newsletter_sending::state;
use super::*;

/// Thư chờ ở module này chứ không dồn vào hàng đợi của `mail`: người từ chối trong lúc chờ không nhận nữa, tạm dừng là dừng thật.
#[tokio::test]
async fn trao_thu_theo_nhip_nen_tu_choi_va_tam_dung_co_hieu_luc() {
    TestDatabase::run(async |test| {
        let (builder, mailer) = with_mailer(test);
        let builder = builder
            .setting("APP_ENGAGE_NEWSLETTER_PER_MINUTE", "4")
            .setting("APP_ENGAGE_NEWSLETTER_PER_HOUR", "10")
            .user("boss", 1, &ALL)
            .publish_users();
        let site = Site::ready(builder.build().await.unwrap(), mailer).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        let people: Vec<Value> = (0..13).map(|n| json!({"email": format!("n{n}@example.com")})).collect();
        let import = json!({"consent_source": "x", "consent_text": "x", "consented_at": "2026-01-01T00:00:00Z", "subscribers": people});
        site.done(&format!("{API}/lists/{weekly}/import"), import).await;
        let id = site.draft(weekly, "Tin").await;
        site.ok(id, "send").await;
        site.work().await;
        assert_eq!(site.state(id).await, state("sending", (9, 4, 0, 0)));

        let waiting = (0..13).map(|n| format!("n{n}@example.com")).find(|email| site.ads(email).is_empty());
        let waiting = waiting.unwrap();
        let refusal = json!({"email": waiting, "channel": "phone"});
        site.done(&format!("{API}/refusals"), refusal).await;
        site.ok(id, "pause").await;
        site.app.clock().advance(Duration::from_mins(1));
        site.work().await;
        assert_eq!(site.state(id).await, state("paused", (9, 4, 0, 0)));

        // Người bị bỏ qua không tốn suất: ba phút đủ mười thư của giờ này, phần còn lại chờ giờ sau.
        site.ok(id, "resume").await;
        for _ in 0..3 {
            site.work().await;
            site.app.clock().advance(Duration::from_mins(1));
        }
        let (status, _, sent, ..) = site.state(id).await;
        assert_eq!((status.as_str(), sent), ("sending", 10));
        site.app.clock().advance(Duration::from_hours(1));
        site.work().await;
        assert_eq!(site.state(id).await, state("done", (0, 12, 1, 0)));
        assert!(site.ads(&waiting).is_empty());
    })
    .await
    .unwrap();
}

/// Module `mail` đếm từ thư đầu tiên, không theo giờ tròn: trao dồn hai bên một giờ tròn là vượt mức của nó.
#[tokio::test]
async fn nhip_gio_la_cua_so_truot() {
    TestDatabase::run(async |test| {
        let (builder, mailer) = with_mailer(test);
        let builder = builder
            .setting("APP_ENGAGE_NEWSLETTER_PER_MINUTE", "0")
            .setting("APP_ENGAGE_NEWSLETTER_PER_HOUR", "12")
            .user("boss", 1, &ALL)
            .publish_users();
        let site = Site::ready(builder.build().await.unwrap(), mailer).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        let people: Vec<Value> = (0..20).map(|n| json!({"email": format!("n{n}@example.com")})).collect();
        let import = json!({"consent_source": "x", "consent_text": "x", "consented_at": "2026-01-01T00:00:00Z", "subscribers": people});
        site.done(&format!("{API}/lists/{weekly}/import"), import).await;
        site.app.clock().advance(Duration::from_mins(59));
        let id = site.draft(weekly, "Tin").await;
        site.ok(id, "send").await;
        site.work().await;
        assert_eq!(site.state(id).await, state("sending", (8, 12, 0, 0)));
        site.app.clock().advance(Duration::from_mins(59));
        site.work().await;
        assert_eq!(site.state(id).await, state("sending", (8, 12, 0, 0)));
        site.app.clock().advance(Duration::from_mins(1));
        site.work().await;
        assert_eq!(site.state(id).await, state("done", (0, 20, 0, 0)));
    })
    .await
    .unwrap();
}
