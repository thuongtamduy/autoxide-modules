//! Gọi nhà cung cấp AI mà cửa hàng chọn, bằng khoá của chính họ.
//!
//! - **Địa chỉ cố định** ([`VENDORS`]): cửa hàng chọn nhà cung cấp chứ không nhập địa chỉ, nên không ai bắt máy chủ gọi vào mạng nội bộ được.
//!   Chỉ HTTPS, không đi theo chuyển hướng (khoá không theo tới chỗ khác), có hạn thời gian và trần cỡ câu trả lời.
//! - Mọi nhà cung cấp trong danh sách nhận cùng một dạng yêu cầu ("chat completions"), nên chỉ có một bộ nối. Thêm nhà cung cấp cùng dạng là thêm
//!   một dòng; dạng khác thì viết thêm một [`Provider`].
//! - **Câu trả lời lỗi của nhà cung cấp không đi đâu cả**: nó có thể nhắc lại khoá hay chữ vừa gửi. Chỉ đọc để xếp loại ([`Failure`]) rồi bỏ;
//!   không ghi nhật ký, không trả cho người gọi.

use std::time::Duration;

use autoxide_kernel::error::Error;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue, RETRY_AFTER};
use serde_json::{Value, json};

/// Trần cỡ câu trả lời.
const ANSWER_MAX: usize = 256 * 1024;
/// Trần chữ AI được viết ra, kể cả phần nó tự suy nghĩ (cũng tính tiền).
const TOKENS_MAX: u32 = 4_000;
const CONNECT: Duration = Duration::from_secs(5);

/// Một nhà cung cấp AI. Rà địa chỉ, tên trường theo tài liệu của họ ngày 24/12/2026.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Vendor {
    pub code: &'static str,
    pub name: &'static str,
    /// Công ty nhận dữ liệu, cho sổ bên xử lý dữ liệu.
    pub company: &'static str,
    /// Nước của công ty đó, khi biết chắc máy chủ không nằm ở nước khác; `None`: cửa hàng phải hỏi nhà cung cấp.
    pub country: Option<&'static str>,
    /// Trang tạo khoá.
    pub keys_url: &'static str,
    /// Trang kể các model.
    pub models_url: &'static str,
    endpoint: &'static str,
    /// Tên trường trần chữ viết ra: bản mới của giao thức đổi tên nó.
    tokens_field: &'static str,
    /// Gửi `store: false`: đừng giữ lại lượt gọi này.
    no_store: bool,
}

pub(crate) const VENDORS: &[Vendor] = &[
    Vendor {
        code: "openai",
        name: "OpenAI",
        company: "OpenAI",
        country: Some("US"),
        keys_url: "https://platform.openai.com/api-keys",
        models_url: "https://platform.openai.com/docs/models",
        endpoint: "https://api.openai.com/v1/chat/completions",
        tokens_field: "max_completion_tokens",
        no_store: true,
    },
    Vendor {
        code: "gemini",
        name: "Google Gemini",
        company: "Google",
        country: Some("US"),
        keys_url: "https://aistudio.google.com/apikey",
        models_url: "https://ai.google.dev/gemini-api/docs/models",
        endpoint: "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
        tokens_field: "max_tokens",
        no_store: false,
    },
    Vendor {
        code: "fpt",
        name: "FPT AI Marketplace",
        company: "FPT Smart Cloud",
        // Công ty Việt Nam có trung tâm dữ liệu ở Việt Nam và Nhật: chưa thấy văn bản nào nói cổng này chạy ở đâu.
        country: None,
        keys_url: "https://marketplace.fptcloud.com",
        models_url: "https://marketplace.fptcloud.com",
        endpoint: "https://mkp-api.fptcloud.com/v1/chat/completions",
        tokens_field: "max_tokens",
        no_store: false,
    },
];

pub(crate) fn vendor(code: &str) -> Option<&'static Vendor> {
    VENDORS.iter().find(|vendor| vendor.code == code)
}

/// Một ảnh gửi kèm, đứng ngay sau tên của nó.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Image {
    /// Tên để AI gọi lại (`p1`).
    pub id: String,
    pub content_type: String,
    pub bytes: Vec<u8>,
}

/// Một câu hỏi: luật (của chương trình), dữ liệu (của cửa hàng, không tin được), và khuôn của câu trả lời.
#[derive(Debug, Clone)]
pub(crate) struct Question {
    pub rules: String,
    pub data: String,
    pub images: Vec<Image>,
    pub schema: Value,
}

/// Gọi bằng gì.
pub(crate) struct Access<'a> {
    pub vendor: &'static Vendor,
    pub model: &'a str,
    /// Khoá đã mở. Không có trong `Debug` của bất cứ kiểu nào.
    pub key: &'a [u8],
    pub timeout: Duration,
}

/// Vì sao phải ngừng gọi cho tới khi có người sửa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Halt {
    /// Khoá sai hay đã bị thu hồi.
    Key,
    /// Hết tiền hay hết hạn mức chi.
    Money,
    /// Không có model tên này, hay khoá không được dùng nó.
    Model,
    /// Nhà cung cấp từ chối hẳn (nước không được phục vụ, tài khoản bị khoá), hay câu trả lời nào cũng hỏng.
    Refused,
}

impl Halt {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Halt::Key => "key",
            Halt::Money => "money",
            Halt::Model => "model",
            Halt::Refused => "refused",
        }
    }
}

/// Một lượt gọi không ra kết quả.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    Halt(Halt),
    /// Bận hay lỗi mạng: thử lại sau; kèm số giây nhà cung cấp bảo chờ.
    Busy(Option<u64>),
    /// Quá hạn thời gian. Tách khỏi `Busy`: một bản ghi quá lớn thì lần nào cũng quá hạn, không được để nó chặn cả hàng chờ.
    Slow,
    /// Câu trả lời không dùng được, hay chính câu hỏi này bị từ chối.
    Broken,
}

impl Failure {
    /// Cho nhật ký: chỉ loại lỗi.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Failure::Halt(halt) => halt.as_str(),
            Failure::Busy(_) => "busy",
            Failure::Slow => "slow",
            Failure::Broken => "broken",
        }
    }
}

/// Bên trả lời câu hỏi. Test thay bằng bên giả.
#[autoxide_kernel::async_trait]
pub(crate) trait Provider: Send + Sync {
    /// Chữ AI trả lời, đúng ra là JSON theo `question.schema`; người gọi vẫn phải kiểm lại từng trường.
    async fn ask(&self, access: &Access<'_>, question: &Question) -> Result<String, Failure>;
}

/// Gọi thật, qua HTTPS.
pub(crate) struct Wire {
    client: reqwest::Client,
}

impl Wire {
    pub(crate) fn new() -> Result<Self, Error> {
        let client = reqwest::Client::builder()
            .https_only(!cfg!(test))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT)
            .build()
            .map_err(|error| Error::internal(format!("AI HTTP client: {error}")))?;
        Ok(Wire { client })
    }

    async fn post(
        &self,
        endpoint: &str,
        access: &Access<'_>,
        question: &Question,
    ) -> Result<String, Failure> {
        let mut header = b"Bearer ".to_vec();
        header.extend_from_slice(access.key);
        // Khoá đã kiểm lúc lưu; ký tự lạ thì nhà cung cấp cũng không nhận.
        let mut header = HeaderValue::from_bytes(&header).map_err(|_| Failure::Halt(Halt::Key))?;
        header.set_sensitive(true);
        let request = self
            .client
            .post(endpoint)
            .timeout(access.timeout)
            .header(AUTHORIZATION, header)
            .header(CONTENT_TYPE, "application/json")
            .body(body(access, question).to_string());
        let mut answer = request.send().await.map_err(|error| lost(&error))?;
        let status = answer.status().as_u16();
        let wait = answer.headers().get(RETRY_AFTER).and_then(|wait| wait.to_str().ok());
        let wait = wait.and_then(|wait| wait.trim().parse().ok());
        let mut bytes = Vec::new();
        while let Some(chunk) = answer.chunk().await.map_err(|error| lost(&error))? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > ANSWER_MAX {
                return Err(Failure::Broken);
            }
        }
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if status == 200 { content(&json) } else { Err(classify(status, &json, wait)) }
    }
}

#[autoxide_kernel::async_trait]
impl Provider for Wire {
    async fn ask(&self, access: &Access<'_>, question: &Question) -> Result<String, Failure> {
        self.post(access.vendor.endpoint, access, question).await
    }
}

fn lost(error: &reqwest::Error) -> Failure {
    // Không nối được máy chủ cũng báo "quá hạn", nhưng đó không phải lỗi của câu hỏi.
    if error.is_timeout() && !error.is_connect() { Failure::Slow } else { Failure::Busy(None) }
}

fn body(access: &Access<'_>, question: &Question) -> Value {
    let mut parts = vec![json!({"type": "text", "text": question.data})];
    for image in &question.images {
        let data = STANDARD.encode(&image.bytes);
        let url = format!("data:{};base64,{data}", image.content_type);
        parts.push(json!({"type": "text", "text": format!("Picture {}:", image.id)}));
        parts.push(json!({"type": "image_url", "image_url": {"url": url}}));
    }
    // Không gửi `temperature`: nhiều model mới từ chối nó.
    let mut body = json!({
        "model": access.model,
        "messages": [
            {"role": "system", "content": question.rules},
            {"role": "user", "content": parts},
        ],
        "response_format": {
            "type": "json_schema",
            "json_schema": {"name": "answer", "strict": true, "schema": question.schema},
        },
    });
    body[access.vendor.tokens_field] = json!(TOKENS_MAX);
    if access.vendor.no_store {
        body["store"] = json!(false);
    }
    body
}

/// Chữ trong câu trả lời 200.
fn content(json: &Value) -> Result<String, Failure> {
    let choice = &json["choices"][0];
    // `length`: bị cắt giữa chừng; `content_filter`: không chịu trả lời.
    let whole = matches!(choice["finish_reason"].as_str(), None | Some("stop"));
    let text = choice["message"]["content"].as_str().unwrap_or_default().trim();
    if !whole || text.is_empty() {
        return Err(Failure::Broken);
    }
    Ok(text.to_owned())
}

/// Xếp loại một câu trả lời lỗi theo mã HTTP và mã lỗi của nhà cung cấp.
fn classify(status: u16, json: &Value, wait: Option<u64>) -> Failure {
    // Có nơi bọc lỗi trong một mảng một phần tử.
    let error = json.get(0).unwrap_or(json);
    let error = error.get("error").unwrap_or(error);
    let text = |key: &str| error[key].as_str().unwrap_or_default().to_lowercase();
    let (code, kind, said) = (text("code"), text("type"), text("message"));
    let money = kind == "insufficient_quota"
        || code == "insufficient_quota"
        || code == "credit_balance_exhausted"
        || code.ends_with("_spend_limit_exceeded")
        || code.ends_with("_usage_limit_exceeded");
    match status {
        401 => Failure::Halt(Halt::Key),
        402 => Failure::Halt(Halt::Money),
        _ if money => Failure::Halt(Halt::Money),
        403 => Failure::Halt(Halt::Refused),
        404 => Failure::Halt(Halt::Model),
        // Có nơi báo khoá sai, sai tên model bằng 400.
        400 if said.contains("api key") => Failure::Halt(Halt::Key),
        400 if code == "model_not_found" => Failure::Halt(Halt::Model),
        408 | 409 | 425 | 429 | 500.. => Failure::Busy(wait),
        _ => Failure::Broken,
    }
}

#[cfg(test)]
#[path = "provider_tests.rs"]
mod tests;
