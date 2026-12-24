//! Định nghĩa trường của form: danh sách kiểu ĐÓNG, kiểm khi người quản trị tạo / sửa form, báo MỌI lỗi một lần theo
//! đường dẫn `fields[i]…`. Kiểm câu trả lời của người gửi ở `answers.rs`.
//!
//! Kiểu ở đây vừa là dạng lưu trong cột JSON (`engage_form.fields`, `engage_form_version.fields`) vừa là dạng của API: chỉ
//! thêm, không đổi tên.
//!
//! Luật về đồng ý (Luật 91/2025/QH15 Điều 9, `docs/DECISIONS.md`): form hỏi thứ có thể là dữ liệu cá nhân thì phải có ô
//! đồng ý xử lý và ô đó bắt buộc; mỗi mục đích một ô; ô nhận quảng cáo không được bắt buộc; không có chỗ khai giá trị
//! mặc định nên không ô nào đánh dấu sẵn được.

use std::collections::{BTreeSet, HashSet};

use autoxide_kernel::error::FieldError;
use autoxide_kernel::http::Schema;
use serde::{Deserialize, Serialize};

use crate::forms::texts::{Texts, check_texts};

/// The kind of a field. The list is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FieldKind {
    /// One line of text.
    Text,
    /// Several lines of text.
    Textarea,
    /// An email address.
    Email,
    /// A phone number: with `+` and the country code, or a Vietnamese number such as `0912 345 678`; spaces, `-`, `(`, `)` and
    /// `.` are allowed.
    Phone,
    /// A number, optionally between `min` and `max`.
    Number,
    /// One of `options`.
    Select,
    /// Any number of `options` (an array of their values).
    MultiSelect,
    /// A calendar date, `YYYY-MM-DD`.
    Date,
    /// A value the page fills in itself, such as a campaign tag; not shown to people.
    Hidden,
    /// A consent box: the label is the exact text the visitor agrees to. Never ticked in advance. The text, its
    /// language, the form version and the time are kept with the submission as proof.
    Consent,
}

impl FieldKind {
    pub(crate) fn has_options(self) -> bool {
        matches!(self, FieldKind::Select | FieldKind::MultiSelect)
    }

    /// Độ dài (mặc định, tối đa được khai) của kiểu chữ tự do; `None`: kiểu không nhận `min_length` / `max_length`.
    pub(crate) fn lengths(self) -> Option<(u32, u32)> {
        match self {
            FieldKind::Text => Some((200, 1_000)),
            FieldKind::Textarea => Some((5_000, 20_000)),
            FieldKind::Hidden => Some((200, 1_000)),
            _ => None,
        }
    }

    /// Câu trả lời có thể là dữ liệu cá nhân: mọi kiểu trừ chọn trong danh sách do form đặt sẵn. Số và ngày cũng tính
    /// (số giấy tờ, ngày sinh), trường ẩn cũng tính (trang có thể điền mã khách vào).
    fn may_be_personal(self) -> bool {
        !matches!(self, FieldKind::Select | FieldKind::MultiSelect | FieldKind::Consent)
    }
}

/// What a consent box asks for. One box per purpose: consent to several purposes in one box is not valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ConsentPurpose {
    /// Handling what the visitor sends (answering the request, running the survey). A form that asks for anything
    /// personal needs exactly one such box, and it must be `required`.
    Processing,
    /// Newsletters and advertising. Cannot be `required`: the request must be handled without it.
    Marketing,
    /// Any other purpose, stated in the label. Cannot be `required`.
    Other,
}

/// One choice of a `select` or `multi_select` field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FieldOption {
    /// What is sent and stored: 1 to 100 characters, unique in the field.
    #[schema(example = "sales")]
    pub value: String,
    /// What people see, by language.
    #[schema(example = json!({"en": "Sales"}))]
    pub label: Texts,
}

/// A field of a form. Texts are plain text by language code (`{"vi": "…", "en": "…"}`); the default language of the
/// form is always needed, and is shown for a language that has no text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Field {
    /// Name of the answer: a lower-case letter, then lower-case letters, digits or `_`, at most 64 characters, unique in
    /// the form.
    #[schema(example = "email")]
    pub key: String,
    #[serde(rename = "type")]
    pub kind: FieldKind,
    /// What people see next to the field, at most 200 characters (`consent`: the whole text agreed to, at most 5,000).
    #[schema(example = json!({"en": "Your email"}))]
    pub label: Texts,
    /// Help shown under the field, at most 500 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<Texts>,
    /// Example shown in the empty field, at most 200 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<Texts>,
    /// An answer is needed (`consent`: the box must be ticked). Not for `hidden` fields.
    #[serde(default)]
    pub required: bool,
    /// The choices of a `select` or `multi_select` field, 1 to 100.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<FieldOption>,
    /// Fewest characters (`text`, `textarea`, `hidden`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_length: Option<u32>,
    /// Most characters (`text`, `hidden`: 200 unless set, at most 1,000; `textarea`: 5,000 unless set, at most 20,000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<u32>,
    /// Smallest number (`number`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    /// Largest number (`number`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// What a `consent` field asks for; `processing` when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<ConsentPurpose>,
}

impl Field {
    /// Mục đích của ô đồng ý; `None` với trường khác.
    pub(crate) fn consent(&self) -> Option<ConsentPurpose> {
        (self.kind == FieldKind::Consent)
            .then_some(self.purpose.unwrap_or(ConsentPurpose::Processing))
    }
}

pub(crate) const FIELDS_MAX: usize = 50;
const OPTIONS_MAX: usize = 100;
const OPTION_VALUE_MAX: usize = 100;
const LABEL_MAX: usize = 200;
const HELP_MAX: usize = 500;
const CONSENT_MAX: usize = 5_000;
/// Trần cỡ JSON của mọi trường cộng lại: chữ của 50 trường × 100 lựa chọn × 20 ngôn ngữ thì quá lớn để lưu mỗi phiên bản.
const DEFINITION_BYTES_MAX: usize = 256 * 1024;

/// Khoá của trường: chữ thường đứng đầu, rồi chữ thường, số, `_`; tối đa 64 ký tự.
fn is_field_key(key: &str) -> bool {
    key.len() <= 64
        && key.starts_with(|c: char| c.is_ascii_lowercase())
        && key.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Mọi ngôn ngữ mà form có chữ (nhãn, lựa chọn), kể cả ngôn ngữ gốc.
pub(crate) fn locales<'a>(fields: &'a [Field], default: &'a str) -> BTreeSet<&'a str> {
    let labels = fields.iter().flat_map(|field| {
        field.label.keys().chain(field.options.iter().flat_map(|option| option.label.keys()))
    });
    labels.map(String::as_str).chain([default]).collect()
}

/// Form có ô đồng ý xử lý dữ liệu (nên bài gửi của nó được phép gắn với tài khoản).
pub(crate) fn asks_processing_consent(fields: &[Field]) -> bool {
    fields.iter().any(|field| field.consent() == Some(ConsentPurpose::Processing))
}

/// Kiểm và chuẩn hoá các trường. Lỗi vào `problems`.
pub(crate) fn check_fields(
    raw: &[Field],
    default_locale: &str,
    problems: &mut Vec<FieldError>,
) -> Vec<Field> {
    if raw.is_empty() || raw.len() > FIELDS_MAX {
        problems.push(
            FieldError::new("fields", "length", "must have 1 to {max} fields")
                .with_param("max", FIELDS_MAX),
        );
        return Vec::new();
    }
    let before = problems.len();
    let mut keys = HashSet::new();
    let clean: Vec<Field> = raw
        .iter()
        .enumerate()
        .map(|(index, field)| check_field(index, field, default_locale, &mut keys, problems))
        .collect();
    check_consents(&clean, default_locale, problems);
    // Chỉ đo khi mọi thứ khác đúng: lỗi từng trường đã đủ để sửa.
    let size = serde_json::to_vec(&clean).map_or(0, |json| json.len());
    if problems.len() == before && size > DEFINITION_BYTES_MAX {
        problems.push(
            FieldError::new(
                "fields",
                "length",
                "is {size} bytes of JSON; at most {max_bytes} are accepted",
            )
            .with_param("size", size)
            .with_param("max_bytes", DEFINITION_BYTES_MAX),
        );
    }
    clean
}

fn check_field(
    index: usize,
    field: &Field,
    default_locale: &str,
    keys: &mut HashSet<String>,
    problems: &mut Vec<FieldError>,
) -> Field {
    let at = |name: &str| format!("fields[{index}].{name}");
    let key = field.key.trim().to_owned();
    if !is_field_key(&key) {
        problems.push(FieldError::new(
            at("key"),
            "invalid",
            "must be a lower-case letter, then lower-case letters, digits or `_`, at most 64 characters",
        ));
    } else if !keys.insert(key.clone()) {
        problems.push(FieldError::new(at("key"), "duplicate", "is used by another field"));
    }
    let consent = field.kind == FieldKind::Consent;
    let label_max = if consent { CONSENT_MAX } else { LABEL_MAX };
    let label =
        needed_texts(&field.label, &at("label"), label_max, consent, default_locale, problems);
    let mut optional = |texts: &Option<Texts>, name: &str, max: usize| {
        let texts = check_texts(texts.as_ref()?, &at(name), max, name == "help", problems);
        (!texts.is_empty()).then_some(texts)
    };
    let help = optional(&field.help, "help", HELP_MAX);
    let placeholder = optional(&field.placeholder, "placeholder", LABEL_MAX);
    if field.kind == FieldKind::Hidden && field.required {
        problems.push(FieldError::new(
            at("required"),
            "not_allowed",
            "a `hidden` field cannot be required: the visitor cannot fill it in",
        ));
    }
    if !consent && field.purpose.is_some() {
        problems.push(FieldError::new(
            at("purpose"),
            "not_allowed",
            "only `consent` fields have a purpose",
        ));
    }
    let options = check_options(field, &at("options"), default_locale, problems);
    check_lengths(field, &at, problems);
    check_range(field, &at, problems);
    Field {
        key,
        kind: field.kind,
        label,
        help,
        placeholder,
        required: field.required,
        options,
        min_length: field.min_length,
        max_length: field.max_length,
        min: field.min,
        max: field.max,
        purpose: field.consent(),
    }
}

/// Chữ bắt buộc: phải có bản ở ngôn ngữ gốc của form.
fn needed_texts(
    raw: &Texts,
    at: &str,
    max: usize,
    many_lines: bool,
    default_locale: &str,
    problems: &mut Vec<FieldError>,
) -> Texts {
    let before = problems.len();
    let texts = check_texts(raw, at, max, many_lines, problems);
    // Bản ngôn ngữ gốc đang có lỗi riêng (quá dài…) thì không báo thêm là thiếu.
    if problems.len() == before && !texts.contains_key(default_locale) {
        problems.push(
            FieldError::new(
                at,
                "required",
                "needs a text in the default language of the form (`{locale}`)",
            )
            .with_param("locale", default_locale),
        );
    }
    texts
}

fn check_options(
    field: &Field,
    at: &str,
    default_locale: &str,
    problems: &mut Vec<FieldError>,
) -> Vec<FieldOption> {
    if !field.kind.has_options() {
        if !field.options.is_empty() {
            problems.push(FieldError::new(
                at,
                "not_allowed",
                "only `select` and `multi_select` fields have options",
            ));
        }
        return Vec::new();
    }
    if field.options.is_empty() || field.options.len() > OPTIONS_MAX {
        problems.push(
            FieldError::new(at, "length", "must have 1 to {max} options")
                .with_param("max", OPTIONS_MAX),
        );
        return Vec::new();
    }
    let mut values = HashSet::new();
    let mut clean = Vec::with_capacity(field.options.len());
    for (index, option) in field.options.iter().enumerate() {
        let value = option.value.trim().to_owned();
        let value_at = format!("{at}[{index}].value");
        if value.is_empty()
            || value.chars().count() > OPTION_VALUE_MAX
            || !crate::forms::texts::is_plain_line(&value)
        {
            problems.push(
                FieldError::new(value_at, "invalid", "must be 1 to {max} characters of plain text")
                    .with_param("max", OPTION_VALUE_MAX),
            );
        } else if !values.insert(value.clone()) {
            problems.push(FieldError::new(value_at, "duplicate", "is used by another option"));
        }
        let label_at = format!("{at}[{index}].label");
        let label =
            needed_texts(&option.label, &label_at, LABEL_MAX, false, default_locale, problems);
        clean.push(FieldOption { value, label });
    }
    clean
}

fn check_lengths(field: &Field, at: &dyn Fn(&str) -> String, problems: &mut Vec<FieldError>) {
    let Some((default, cap)) = field.kind.lengths() else {
        for (name, value) in [("min_length", field.min_length), ("max_length", field.max_length)] {
            if value.is_some() {
                problems.push(FieldError::new(
                    at(name),
                    "not_allowed",
                    "only `text`, `textarea` and `hidden` fields have a length",
                ));
            }
        }
        return;
    };
    if field.max_length.is_some_and(|max| max == 0 || max > cap) {
        problems.push(
            FieldError::new(at("max_length"), "range", "must be between {min} and {max}")
                .with_param("min", 1)
                .with_param("max", cap),
        );
    } else if field.min_length.is_some_and(|min| min > field.max_length.unwrap_or(default)) {
        problems.push(FieldError::new(
            at("min_length"),
            "range",
            "must not be more than the longest answer allowed",
        ));
    }
}

fn check_range(field: &Field, at: &dyn Fn(&str) -> String, problems: &mut Vec<FieldError>) {
    if field.kind != FieldKind::Number {
        for (name, value) in [("min", field.min), ("max", field.max)] {
            if value.is_some() {
                problems.push(FieldError::new(
                    at(name),
                    "not_allowed",
                    "only `number` fields have `min` and `max`",
                ));
            }
        }
    } else if let (Some(min), Some(max)) = (field.min, field.max)
        && min > max
    {
        problems.push(FieldError::new(at("min"), "range", "must not be more than `max`"));
    }
}

/// Luật về đồng ý trên cả form (đầu file).
fn check_consents(fields: &[Field], default_locale: &str, problems: &mut Vec<FieldError>) {
    let known = locales(fields, default_locale);
    let mut processing = 0;
    for (index, field) in fields.iter().enumerate() {
        let Some(purpose) = field.consent() else { continue };
        if purpose == ConsentPurpose::Processing {
            processing += 1;
            if processing > 1 {
                problems.push(FieldError::new(
                    format!("fields[{index}].purpose"),
                    "duplicate",
                    "a form has one `processing` consent; use `marketing` or `other` for another purpose",
                ));
            }
            if !field.required {
                problems.push(FieldError::new(
                    format!("fields[{index}].required"),
                    "consent_required",
                    "the `processing` consent must be required",
                ));
            }
        } else if field.required {
            problems.push(FieldError::new(
                format!("fields[{index}].required"),
                "consent_optional",
                "only the `processing` consent can be required: the visitor must be free to refuse the others",
            ));
        }
        // Đồng ý bằng chữ người xem không đọc được thì không phải đồng ý rõ ràng: không dùng bản ngôn ngữ gốc thay.
        let missing: Vec<&str> =
            known.iter().filter(|locale| !field.label.contains_key(**locale)).copied().collect();
        if !missing.is_empty() && field.label.contains_key(default_locale) {
            problems.push(
                FieldError::new(
                    format!("fields[{index}].label"),
                    "required",
                    "a consent needs its text in every language of the form; missing: {missing}",
                )
                .with_param("missing", missing.join(", ")),
            );
        }
    }
    if processing == 0 && fields.iter().any(|field| field.kind.may_be_personal()) {
        problems.push(FieldError::new(
            "fields",
            "consent_required",
            "a form with fields other than choices can receive personal data, so it needs a required `consent` field with purpose `processing`",
        ));
    }
}
