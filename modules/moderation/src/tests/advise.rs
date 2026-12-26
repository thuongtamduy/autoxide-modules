//! Gợi ý lúc nhập: từ khoá luôn trả lời, AI chỉ thêm vào; không lưu gì; AI hỏng kiểu nào cũng không thành lỗi.

use autoxide_kernel::access::Principal;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::OrgId;
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::content::{ContentChecker, ContentRecord, OutsideUse, Verdict};

use super::ai_scan::{Stage, stage};
use super::*;
use crate::ai::provider::{Failure, Halt};

async fn ask_as(stage: &Stage, who: u128, name: &str) -> Verdict {
    let checker = stage.app.api::<dyn ContentChecker>().unwrap();
    let mut draft = ContentRecord::draft(OrgId::from_uuid(root(&stage.app)));
    draft.text("name", Some("vi"), name);
    draft.text("note", None, "Ghi chú NỘI BỘ");
    let who = Principal::new(Uuid::from_u128(who), ["shop.read".to_owned()]);
    checker.check(&stage.tenant, &who, "shop.item", &draft, Language::Vi).await.unwrap()
}

async fn ask(stage: &Stage, name: &str) -> Verdict {
    ask_as(stage, 0xada, name).await
}

fn codes(verdict: &Verdict) -> Vec<&str> {
    let codes = verdict.findings.iter().map(|finding| finding.code.as_deref());
    codes.map(Option::unwrap_or_default).collect()
}

#[tokio::test]
async fn tu_khoa_luon_tra_loi_ai_them_vao() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        let verdict = ask(&stage, "Bình shisha").await;
        assert_eq!((codes(&verdict), verdict.outside), (vec!["nicotine-pouch-shisha"], OutsideUse::Off));
        assert_eq!(verdict.findings[0].places[0].words.as_deref(), Some("shisha"));
        assert!(stage.robot.take().is_empty());

        stage.turn_on(json!({})).await;
        stage.robot.say(Ok(
            r#"{"findings":[{"id":"t1","group":"e-cigarettes","reason":"Tên này là\ntinh dầu hút"},{"id":"t2","group":"tobacco","reason":"x"}]}"#,
        ));
        let verdict = ask(&stage, "Bình shisha MARKER-DRAFT").await;
        assert_eq!(verdict.outside, OutsideUse::Used);
        assert_eq!(codes(&verdict), ["nicotine-pouch-shisha", "e-cigarettes"]);
        let place = &verdict.findings[1].places[0];
        assert_eq!((place.field.as_str(), place.words.as_deref()), ("name", None));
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
        let verdict = ask(&stage, "Món lạ").await;
        assert_eq!(verdict.findings[0].places[0].reason, None);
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
            (Err(Failure::Slow), OutsideUse::Busy),
            (Err(Failure::Busy(Some(60))), OutsideUse::Busy),
            (Err(Failure::Broken), OutsideUse::Unavailable),
            (Ok("không phải JSON"), OutsideUse::Unavailable),
            (Err(Failure::Halt(Halt::Key)), OutsideUse::Unavailable),
        ] {
            stage.robot.say(answer);
            let verdict = ask(&stage, "Vape").await;
            assert_eq!((codes(&verdict), verdict.outside), (vec!["e-cigarettes"], used));
        }
        assert_eq!(stage.robot.take().len(), 5);
        // Khoá sai: ngừng cho cả khách, lần sau không gọi nữa. Chậm ở đây thì không làm hàng chờ phải nghỉ.
        assert_eq!(ask(&stage, "Vape").await.outside, OutsideUse::Unavailable);
        assert!(stage.robot.take().is_empty());
        let row = stage.row().await;
        assert_eq!((row.stopped.as_deref(), row.paused_until), (Some("key"), None));
        ok(&stage.app, "ada", "POST", "/ai/test", None).await;
        // Hết lượt trong ngày.
        assert_eq!(ask(&stage, "Vape").await.outside, OutsideUse::LimitReached);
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
            assert_eq!(ask(&stage, "Vape").await.outside, OutsideUse::Used);
        }
        let verdict = ask(&stage, "Vape").await;
        assert_eq!((codes(&verdict), verdict.outside), (vec!["e-cigarettes"], OutsideUse::Busy));
        // Người khác không bị vạ lây; qua một phút thì hỏi lại được.
        assert_eq!(ask_as(&stage, 0xb0b, "Vape").await.outside, OutsideUse::Used);
        assert_eq!(stage.robot.take().len(), 11);
        stage.app.clock().advance(Duration::from_secs(61));
        assert_eq!(ask(&stage, "Vape").await.outside, OutsideUse::Used);
    })
    .await
    .unwrap();
}

/// "Sạch" chỉ khi mọi chữ đã được xem tới hết bằng mọi cách cửa hàng bật: chữ quá dài cho AI, AI không trả lời, hay có ảnh thì không nói vậy.
#[tokio::test]
async fn chi_noi_sach_khi_da_xem_het() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        assert!(ask(&stage, "Ấm").await.is_clean());
        assert!(!ask(&stage, "Vape").await.is_clean());
        // AI tắt: từ khoá đọc hết chữ, dài mấy cũng vậy.
        let (long, many) = ("ấm ".repeat(9_000), "ấm\n".repeat(401));
        assert!(ask(&stage, &long).await.is_clean());
        stage.turn_on(json!({})).await;
        assert!(ask(&stage, "Ấm").await.is_clean());
        for name in [&long, &many] {
            let verdict = ask(&stage, name).await;
            assert_eq!((verdict.findings.len(), verdict.outside), (0, OutsideUse::Used));
            assert!(!verdict.is_clean());
        }
        // AI có báo mà bằng mã lạ: không biết nó nói gì, nên không phải là sạch.
        for odd in [
            r#"{"findings":[{"id":"1","group":"e-cigarettes"}]}"#,
            r#"{"findings":[{"id":"t1","group":"la"}]}"#,
        ] {
            stage.robot.say(Ok(odd));
            let verdict = ask(&stage, "Ấm").await;
            assert_eq!((verdict.findings.len(), verdict.is_clean()), (0, false), "{odd}");
        }
        stage.robot.say(Err(Failure::Slow));
        assert!(!ask(&stage, "Ấm").await.is_clean());

        let checker = stage.app.api::<dyn ContentChecker>().unwrap();
        let mut draft = ContentRecord::draft(OrgId::from_uuid(root(&stage.app)));
        draft.text("name", Some("vi"), "Ấm");
        draft.picture("photo", Uuid::now_v7());
        let who = Principal::new(Uuid::from_u128(0xada), ["shop.read".to_owned()]);
        let verdict = checker.check(&stage.tenant, &who, "shop.item", &draft, Language::Vi).await;
        assert!(!verdict.unwrap().is_clean());
    })
    .await
    .unwrap();
}
