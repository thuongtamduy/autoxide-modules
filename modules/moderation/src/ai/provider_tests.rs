//! Bộ nối thật, nói chuyện với một máy chủ giả trên máy này: đúng dạng yêu cầu, và mọi kiểu trả lời hỏng.

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use super::*;

const KEY: &str = "sk-KEY-MARKER-0001";

fn question() -> Question {
    Question {
        rules: "Luật".to_owned(),
        data: "Dữ liệu".to_owned(),
        images: vec![Image {
            id: "p1".to_owned(),
            content_type: "image/png".to_owned(),
            bytes: vec![1, 2, 3],
        }],
        schema: json!({"type": "object"}),
    }
}

/// Máy chủ trả đúng `answer` cho một lượt gọi (`None`: im lặng); trả về cả yêu cầu nó nhận được.
async fn call(
    vendor: &'static Vendor,
    answer: Option<String>,
) -> (Result<String, Failure>, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let read = socket.read(&mut buffer).await.unwrap();
            request.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&request).into_owned();
            let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
            let length = head.lines().find_map(|line| {
                let (name, value) = line.split_once(": ")?;
                name.eq_ignore_ascii_case("content-length").then(|| value.parse().unwrap())
            });
            if body.len() >= length.unwrap_or(0) || read == 0 {
                match &answer {
                    Some(answer) => {
                        // Bên gọi có thể cúp máy giữa chừng khi câu trả lời quá dài.
                        let _ = socket.write_all(answer.as_bytes()).await;
                        let _ = socket.shutdown().await;
                    }
                    None => tokio::time::sleep(Duration::from_secs(5)).await,
                }
                return text;
            }
        }
    });
    let wire = Wire::new().unwrap();
    let timeout = Duration::from_millis(if cfg!(windows) { 2_000 } else { 700 });
    let access = Access { vendor, model: "any-model", key: KEY.as_bytes(), timeout };
    let result = wire.post(&address, &access, &question()).await;
    let request =
        if matches!(result, Err(Failure::Slow)) { String::new() } else { server.await.unwrap() };
    (result, request)
}

fn http(status: u16, headers: &str, body: &str) -> Option<String> {
    let length = body.len();
    Some(format!("HTTP/1.1 {status} X\r\ncontent-length: {length}\r\n{headers}\r\n{body}"))
}

fn said(finish: &str, content: &str) -> String {
    json!({"choices": [{"finish_reason": finish, "message": {"content": content}}]}).to_string()
}

#[tokio::test]
async fn gui_dung_dang_va_doc_cau_tra_loi() {
    for (code, tokens, store) in [
        ("openai", "max_completion_tokens", true),
        ("gemini", "max_tokens", false),
        ("fpt", "max_tokens", false),
    ] {
        let vendor = vendor(code).unwrap();
        let (answer, request) = call(vendor, http(200, "", &said("stop", " {\"a\":1} "))).await;
        assert_eq!(answer.unwrap(), "{\"a\":1}");
        let (head, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /v1/chat/completions "), "{head}");
        assert!(head.contains(&format!("authorization: Bearer {KEY}")), "{head}");
        assert!(!body.contains(KEY));
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["model"], json!("any-model"));
        assert_eq!(body["messages"][0]["role"], json!("system"));
        // Dữ liệu của cửa hàng chỉ nằm ở lời của người dùng, không bao giờ ở phần luật.
        assert_eq!(body["messages"][0]["content"], json!("Luật"));
        assert_eq!(body["messages"][1]["content"][0]["text"], json!("Dữ liệu"));
        let image = &body["messages"][1]["content"][2]["image_url"]["url"];
        assert_eq!(image, &json!("data:image/png;base64,AQID"));
        assert_eq!(body["response_format"]["json_schema"]["strict"], json!(true));
        assert!(body.get("tools").is_none() && body.get("temperature").is_none());
        assert!(body[tokens].is_u64(), "{body}");
        assert_eq!(body.get("store").is_some(), store);
    }
}

#[tokio::test]
async fn xep_loai_loi() {
    let openai = vendor("openai").unwrap();
    let error = |code: &str, kind: &str, said: &str| {
        json!({"error": {"code": code, "type": kind, "message": said}}).to_string()
    };
    let halt = |halt| Err(Failure::Halt(halt));
    // Đúng dạng ba nhà cung cấp trả về khi khoá sai.
    let gemini = r#"[{"error":{"code":400,"message":"Please pass a valid API key","status":"INVALID_ARGUMENT"}}]"#;
    let fpt = r#"{"code":401,"subcode":401000,"message":"Access denied","description":"Invalid API Key"}"#;
    for (answer, expected) in [
        (http(401, "", &error("invalid_api_key", "invalid_request_error", "")), halt(Halt::Key)),
        (http(400, "", gemini), halt(Halt::Key)),
        (http(401, "", fpt), halt(Halt::Key)),
        (http(402, "", ""), halt(Halt::Money)),
        (http(429, "", &error("", "insufficient_quota", "")), halt(Halt::Money)),
        (http(429, "", &error("credit_balance_exhausted", "", "")), halt(Halt::Money)),
        (http(429, "", &error("project_spend_limit_exceeded", "", "")), halt(Halt::Money)),
        (
            http(429, "retry-after: 7\r\n", &error("", "rate_limit_error", "")),
            Err(Failure::Busy(Some(7))),
        ),
        (http(404, "", &error("model_not_found", "", "")), halt(Halt::Model)),
        (http(403, "", ""), halt(Halt::Refused)),
        (http(503, "", "<html>"), Err(Failure::Busy(None))),
        (http(400, "", &error("", "", "image too large")), Err(Failure::Broken)),
        // Không đi theo chuyển hướng: khoá không theo tới nơi khác.
        (http(302, "location: http://127.0.0.1:1/steal\r\n", ""), Err(Failure::Broken)),
        // 200 mà không dùng được.
        (http(200, "", "không phải JSON"), Err(Failure::Broken)),
        (http(200, "", &said("length", "{\"a\":")), Err(Failure::Broken)),
        (http(200, "", &said("content_filter", "")), Err(Failure::Broken)),
        (http(200, "", &said("stop", &"x".repeat(ANSWER_MAX))), Err(Failure::Broken)),
        (None, Err(Failure::Slow)),
    ] {
        let shown = answer.clone().unwrap_or_default().chars().take(90).collect::<String>();
        assert_eq!(call(openai, answer).await.0, expected, "{shown}");
    }
}

#[test]
fn dia_chi_co_dinh_va_chi_https() {
    for vendor in VENDORS {
        assert!(vendor.endpoint.starts_with("https://"), "{}", vendor.code);
        assert!(vendor.keys_url.starts_with("https://"), "{}", vendor.code);
        assert!(vendor.models_url.starts_with("https://"), "{}", vendor.code);
    }
}
