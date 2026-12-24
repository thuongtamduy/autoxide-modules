//! Test nối dây event của phần bình luận qua bộ phát THẬT của kernel: `Section::start` đã đăng ký nghe event của
//! `content`; event module phát ra chỉ mang ID, không mang chữ, tên hay ghi chú.

use serde_json::json;
use uuid::Uuid;

use self::fake::{Listener, Seen};
use super::comments::*;
use super::*;

// Khối `mod … {}` có `#[cfg(test)]` ngay trong file: dạng duy nhất luật của core nhận là mã test (khỏi dịch mô tả event giả).
#[cfg(test)]
pub(super) mod fake {
    use std::sync::{Arc, Mutex};

    use autoxide_kernel::error::Error;
    use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
    use autoxide_kernel::module::{Manifest, Module, StartContext};

    /// Mọi event nhận được: (tên, nội dung).
    #[derive(Default)]
    pub(crate) struct Seen(pub Mutex<Vec<(String, String)>>);

    #[autoxide_kernel::async_trait]
    impl EventHandler for Seen {
        async fn handle(&self, event: &Delivered) -> Result<(), Error> {
            self.0.lock().unwrap().push((event.name.clone(), event.payload.to_string()));
            Ok(())
        }
    }

    /// Module giả nghe mọi event, như `audit` của core.
    pub(crate) struct Listener(pub Arc<Seen>);

    impl Module for Listener {
        fn manifest(&self) -> Manifest {
            Manifest::new("listener", "Hears every event, like the audit log of the core.")
        }

        fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
            context.subscribe(Subscription::new(Subscription::ALL, self.0.clone()))
        }
    }
}

#[tokio::test]
async fn event_di_dung_day_va_chi_mang_id() {
    TestDatabase::run(async |test| {
        let seen = Arc::new(Seen::default());
        let app = builder(test)
            .module(Listener(seen.clone()))
            .user("boss", BOSS, &ALL)
            .user("lan", LAN, &[])
            .build()
            .await
            .unwrap();
        turn_on(&app, "boss").await;
        let dispatcher = app.modules().dispatcher().unwrap();
        let user = Uuid::from_u128(LAN);
        set_phone(&app, &app.default_tenant(), LAN, PROVED);
        let entry = published(&app, "boss", "bai", None).await;
        let name = Some(json!({"display_name": "TEN-RIENG"}));
        ok(&app, "PUT", "/engage/public/comments/me", "lan", name).await;
        let comment = write(&app, "lan", &entry, "CHU-RIENG").await;
        moderate(&app, &comment, "approve").await;
        let edit = Some(json!({"body": "CHU-RIENG hai"}));
        ok(&app, "PATCH", &format!("/engage/public/comments/{comment}"), "lan", edit).await;
        let report = Some(json!({"reason": "spam", "note": "GHI-CHU-RIENG"}));
        ok(&app, "POST", &format!("/engage/public/comments/{comment}/reports"), "", report).await;
        let blocks = format!("/engage/commenters/{user}/blocks");
        let block = Some(json!({"reason": "LY-DO-RIENG"}));
        let block = id(&ok(&app, "POST", &blocks, "boss", block).await);
        let lift = Some(json!({"reason": "LY-DO-RIENG"}));
        ok(&app, "POST", &format!("/engage/comment-blocks/{block}/lift"), "boss", lift).await;
        let close = Some(json!({"closed": true}));
        ok(&app, "PUT", &format!("/engage/comment-threads/{entry}"), "boss", close).await;
        moderate(&app, &comment, "reject").await;
        ok(&app, "DELETE", &format!("/engage/comments/{comment}"), "boss", None).await;
        ok(&app, "DELETE", &format!("/content/entries/{entry}"), "boss", None).await;
        while dispatcher.run_once().await.unwrap() > 0 {}

        let threads = ok(&app, "GET", "/engage/comment-threads", "boss", None).await;
        assert_eq!(
            threads[0]["entry_deleted"], true,
            "the subscription to `content.entry_deleted`"
        );
        let seen = seen.0.lock().unwrap().clone();
        for wanted in [
            "engage.comment_submitted",
            "engage.comment_moderated",
            "engage.comment_edited",
            "engage.comment_reported",
            "engage.comment_deleted",
            "engage.commenter_blocked",
            "engage.commenter_unblocked",
            "engage.comment_thread_changed",
        ] {
            assert!(seen.iter().any(|(name, _)| name == wanted), "{wanted}");
        }
        for (name, payload) in seen.iter().filter(|(name, _)| name.starts_with("engage.")) {
            assert!(!payload.contains("RIENG"), "{name}: {payload}");
        }
    })
    .await
    .unwrap();
}
