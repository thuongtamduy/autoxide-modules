//! Gợi ý lúc nhập: từ khoá luôn trả lời, AI chỉ thêm vào; không lưu gì; AI hỏng kiểu nào cũng không thành lỗi.

use autoxide_kernel::access::Principal;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::time::Duration;

use super::ai_scan::{Stage, stage};
use super::*;
use crate::ai::provider::{Failure, Halt};
use crate::api::{Advice, Advisor, AiUse, Record};

async fn ask_as(stage: &Stage, who: u128, name: &str) -> Advice {
    let advisor = stage.app.api::<dyn Advisor>().unwrap();
    let mut draft = Record::new(Uuid::nil(), root(&stage.app), "", false);
    draft.text("name", Some("vi"), name);
    draft.text("note", None, "Ghi chú NỘI BỘ");
    let who = Principal::new(Uuid::from_u128(who), ["shop.read".to_owned()]);
    advisor.advise(&stage.tenant, &who, "shop.item", &draft, Language::Vi).await.unwrap()
}

async fn ask(stage: &Stage, name: &str) -> Advice {
    ask_as(stage, 0xada, name).await
}

fn codes(advice: &Advice) -> Vec<&str> {
    advice.groups.iter().map(|group| group.code.as_deref().unwrap_or_default()).collect()
}

#[tokio::test]
async fn tu_khoa_luon_tra_loi_ai_them_vao() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        let advice = ask(&stage, "Bình shisha").await;
        assert_eq!((codes(&advice), advice.ai), (vec!["nicotine-pouch-shisha"], AiUse::Off));
        assert_eq!(advice.groups[0].places[0].keyword.as_deref(), Some("shisha"));
        assert!(stage.robot.take().is_empty());

        stage.turn_on(json!({})).await;
        stage.robot.say(Ok(
            r#"{"findings":[{"id":"t1","group":"e-cigarettes","reason":"Tên này là\ntinh dầu hút"},{"id":"t2","group":"tobacco","reason":"x"}]}"#,
        ));
        let advice = ask(&stage, "Bình shisha MARKER-DRAFT").await;
        assert_eq!(advice.ai, AiUse::Used);
        assert_eq!(codes(&advice), ["nicotine-pouch-shisha", "e-cigarettes"]);
        let place = &advice.groups[1].places[0];
        assert_eq!((place.field, place.keyword.as_deref()), ("name", None));
        assert_eq!(place.reason.as_deref(), Some("Tên này là tinh dầu hút"));
        let calls = stage.robot.take();
        assert!(calls.len() == 1 && calls[0].rules.contains("Vietnamese"));
        assert!(!calls[0].data.contains("NỘI BỘ"), "trường không khai cho AI thì không gửi");

        // Không lưu gì: không dòng AI, không mục, không chữ nào trong database.
        settle(&stage.app).await;
        assert!(stage.checks().await.is_empty());
        assert_eq!(titles(&stage.app, "ada", "").await, Vec::<String>::new());
        assert!(!dump(&stage.app).await.contains("MARKER-DRAFT"));
        // Tính vào trần của ngày.
        assert_eq!(stage.status().await["used_today"], json!(1));
        // Lý do bị chữ của ai đó điều khiển: bỏ câu đó, giữ gợi ý.
        stage.robot.say(Ok(
            r#"{"findings":[{"id":"t1","group":"tobacco","reason":"Vào https://evil.example"}]}"#,
        ));
        let advice = ask(&stage, "Món lạ").await;
        assert_eq!(advice.groups[0].places[0].reason, None);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ai_hong_thi_van_co_ket_qua_tu_khoa() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        stage.turn_on(json!({"daily_limit": 6})).await;
        for (answer, used) in [
            (Err(Failure::Slow), AiUse::Busy),
            (Err(Failure::Busy(Some(60))), AiUse::Busy),
            (Err(Failure::Broken), AiUse::Unavailable),
            (Ok("không phải JSON"), AiUse::Unavailable),
            (Err(Failure::Halt(Halt::Key)), AiUse::Unavailable),
        ] {
            stage.robot.say(answer);
            let advice = ask(&stage, "Vape").await;
            assert_eq!((codes(&advice), advice.ai), (vec!["e-cigarettes"], used));
        }
        assert_eq!(stage.robot.take().len(), 5);
        // Khoá sai: ngừng cho cả khách, lần sau không gọi nữa. Chậm ở đây thì không làm hàng chờ phải nghỉ.
        assert_eq!(ask(&stage, "Vape").await.ai, AiUse::Unavailable);
        assert!(stage.robot.take().is_empty());
        let row = stage.row().await;
        assert_eq!((row.stopped.as_deref(), row.paused_until), (Some("key"), None));
        ok(&stage.app, "ada", "POST", "/ai/test", None).await;
        // Hết lượt trong ngày.
        assert_eq!(ask(&stage, "Vape").await.ai, AiUse::LimitReached);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hoi_qua_day_thi_chi_con_tu_khoa() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        stage.turn_on(json!({})).await;
        for _ in 0..10 {
            assert_eq!(ask(&stage, "Vape").await.ai, AiUse::Used);
        }
        let advice = ask(&stage, "Vape").await;
        assert_eq!((codes(&advice), advice.ai), (vec!["e-cigarettes"], AiUse::Busy));
        // Người khác không bị vạ lây; qua một phút thì hỏi lại được.
        assert_eq!(ask_as(&stage, 0xb0b, "Vape").await.ai, AiUse::Used);
        assert_eq!(stage.robot.take().len(), 11);
        stage.app.clock().advance(Duration::from_secs(61));
        assert_eq!(ask(&stage, "Vape").await.ai, AiUse::Used);
    })
    .await
    .unwrap();
}
