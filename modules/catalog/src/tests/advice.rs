//! Gợi ý nhóm hàng lúc nhập, với bên trả lời giả; với `moderation` thật: `server/tests/moderation.rs`.

use std::sync::Mutex;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::content::{
    ContentChecker, ContentRecord, Finding, OutsideUse, Place, Verdict,
};

use super::*;

/// Luôn trả lời một nhóm, và nhớ đã được hỏi gì.
#[derive(Default)]
struct Oracle(Mutex<Vec<(String, ContentRecord, Language)>>);

#[autoxide_kernel::async_trait]
impl ContentChecker for Oracle {
    async fn check(
        &self,
        _: &TenantContext,
        _: &Principal,
        kind: &str,
        record: &ContentRecord,
        language: Language,
    ) -> Result<Verdict, Error> {
        self.0.lock().unwrap().push((kind.to_owned(), record.clone(), language));
        let nothing = || Verdict::new(Vec::new(), OutsideUse::Used);
        match record.texts[0].text.as_str() {
            "Xem hết" => return Ok(nothing().complete()),
            "Xem dở" => return Ok(nothing()),
            _ => {}
        }
        let place = |words: Option<&str>| {
            let mut place = Place::new("name", "Pod");
            place.locale = Some("vi".to_owned());
            place.words = words.map(str::to_owned);
            place.reason = words.is_none().then(|| "Vì sao".to_owned());
            place
        };
        let mut places = vec![place(Some("Pod")), place(None)];
        places.extend((0..20).map(|_| place(None)));
        let finding = Finding::new(Some("e-cigarettes".to_owned()), places);
        Ok(Verdict::new(vec![finding], OutsideUse::Used))
    }
}

fn draft() -> Value {
    json!({"texts": [{"locale": "vi", "name": "Pod", "description": "Vị nho"}]})
}

const URI: &str = "/products/group-suggestions";

#[tokio::test]
async fn hoi_truoc_khi_luu() {
    TestDatabase::run(async |test| {
        let oracle = std::sync::Arc::new(Oracle::default());
        let app = TestApp::builder(test)
            .user("ada", ADA, &ALL)
            .user("own", 0x0e4, &["catalog.write_own"])
            .user("bob", 0xb0b, &["catalog.read"])
            .provide::<dyn ContentChecker>(oracle.clone())
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for who in ["ada", "own"] {
            let (status, answer) = send(&app, who, "POST", URI, "", Some(draft())).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            let data = &answer["data"];
            assert_eq!((&data["checked"], &data["ai"]), (&json!(true), &json!("used")));
            assert_eq!(data["groups"][0]["group"], json!("e-cigarettes"));
            assert_eq!(data["clean"], json!(false));
            let places = data["groups"][0]["places"].as_array().unwrap();
            assert_eq!(places.len(), 10);
            assert_eq!(
                (&places[0]["source"], &places[1]["source"]),
                (&json!("keyword"), &json!("ai"))
            );
            assert_eq!(places[1]["reason"], json!("Vì sao"));
        }
        let (status, _) = send(&app, "bob", "POST", URI, "", Some(draft())).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let long = json!({"texts": [{"locale": "vi", "name": "a".repeat(201)}]});
        for body in [long, json!({"texts": []})] {
            let (status, _) = send(&app, "ada", "POST", URI, "", Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        }
        let asked = std::mem::take(&mut *oracle.0.lock().unwrap());
        assert_eq!(asked.len(), 2, "sai đầu vào hay thiếu quyền thì không hỏi ai");
        let (kind, record, _) = &asked[0];
        assert_eq!((kind.as_str(), record.id), ("catalog.product", Uuid::nil()));
        let fields: Vec<&str> = record.texts.iter().map(|text| text.field).collect();
        assert_eq!(fields, ["name", "description"]);

        // Không thấy gì: chỉ là "sạch" khi bên quét nói đã xem hết.
        for (name, clean) in [("Xem hết", true), ("Xem dở", false)] {
            let body = json!({"texts": [{"locale": "vi", "name": name}]});
            let answer = ok(&app, "POST", URI, Some(body)).await;
            assert_eq!(
                (&answer["groups"], &answer["clean"]),
                (&json!([]), &json!(clean)),
                "{name}"
            );
        }

        // Tool MCP: cùng câu trả lời, cùng quyền.
        let client = app.mcp("ada").await.unwrap();
        let call = autoxide_testkit::tool(
            "catalog.suggest_product_groups",
            json!({"locale": "vi", "name": "Pod", "description": "Vị nho"}),
        );
        let answer = client.call_tool(call).await.unwrap().structured_content.unwrap();
        assert_eq!(answer["data"]["groups"][0]["group"], json!("e-cigarettes"));
        let client = app.mcp("bob").await.unwrap();
        let tools = client.list_all_tools().await.unwrap();
        assert!(tools.iter().all(|tool| tool.name != "catalog.suggest_product_groups"));
    })
    .await
    .unwrap();
}

/// Server không có `moderation`: vẫn trả lời, nói rõ là chưa kiểm.
#[tokio::test]
async fn khong_co_bo_quet_van_tra_loi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let answer = ok(&app, "POST", URI, Some(draft())).await;
        assert_eq!(answer, json!({"checked": false, "clean": false, "groups": [], "ai": "off"}));
    })
    .await
    .unwrap();
}
