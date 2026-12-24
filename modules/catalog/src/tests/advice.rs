//! Gợi ý nhóm hàng lúc nhập, với bên trả lời giả; với `moderation` thật: `server/tests/moderation.rs`.

use std::sync::Mutex;

use ::moderation::api::{Advice, Advisor, AiUse, GroupAdvice, Place, Record};
use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::TenantContext;

use super::*;

/// Luôn trả lời một nhóm, và nhớ đã được hỏi gì.
#[derive(Default)]
struct Oracle(Mutex<Vec<(String, Record, Language)>>);

#[autoxide_kernel::async_trait]
impl Advisor for Oracle {
    async fn advise(
        &self,
        _: &TenantContext,
        _: &Principal,
        kind: &str,
        record: &Record,
        language: Language,
    ) -> Result<Advice, Error> {
        self.0.lock().unwrap().push((kind.to_owned(), record.clone(), language));
        let place = |keyword: Option<&str>| Place {
            field: "name",
            locale: Some("vi".to_owned()),
            excerpt: "Pod".to_owned(),
            keyword: keyword.map(str::to_owned),
            reason: keyword.is_none().then(|| "Vì sao".to_owned()),
        };
        let mut places = vec![place(Some("Pod")), place(None)];
        places.extend((0..20).map(|_| place(None)));
        let group = GroupAdvice {
            code: Some("e-cigarettes".to_owned()),
            names: Default::default(),
            suggestion: Default::default(),
            places,
        };
        Ok(Advice::new(vec![group], AiUse::Used))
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
            .provide::<dyn Advisor>(oracle.clone())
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
        assert_eq!(answer, json!({"checked": false, "groups": [], "ai": "off"}));
    })
    .await
    .unwrap();
}
