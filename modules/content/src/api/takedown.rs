//! Luật chung của việc ẩn rồi cho hiện lại một trang vì lý do pháp lý: phải khai gì, hạn ẩn, giữ sổ bao lâu. Mở cho mọi module có trang công
//! khai qua `content::api`, để một luật chỉ viết ở một chỗ. Mỗi module tự giữ sổ, tự ẩn trang và ảnh của mình. Con số của luật nằm ở
//! `takedown_law.rs`.

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::time::{Duration, Timestamp};

use super::takedown_law::{self, Source};

/// Loại vi phạm: danh sách đóng để lọc và thống kê được.
const REASONS: [&str; 6] =
    ["illegal", "false_information", "defamation", "privacy", "intellectual_property", "other"];
const BASIS_MAX: usize = 500;
const AUTHORITY_MAX: usize = 200;
const REFERENCE_MAX: usize = 200;
/// Yêu cầu tới bằng cách nào.
const CHANNELS: [&str; 3] = ["document", "phone", "electronic"];
const NOTE_MAX: usize = 1000;
/// Yêu cầu nhập muộn: giờ nhận lùi tối đa chừng này ngày; xa hơn nhiều khả năng gõ nhầm.
const RECEIVED_DAYS: i64 = 30;
const CLOCK_SKEW_MINUTES: i64 = 2;

/// Why something is hidden, as a person typed it: [`check`](Self::check) it before use.
#[derive(Debug, Clone)]
pub struct TakedownRequest {
    pub source: Source,
    /// `illegal`, `false_information`, `defamation`, `privacy`, `intellectual_property` or `other`.
    pub reason: String,
    /// The law (document, article) or decision it is hidden under.
    pub basis: String,
    /// The authority that asked for it; required when the source is one.
    pub authority: Option<String>,
    /// How the request came: `document`, `phone` or `electronic`.
    pub channel: Option<String>,
    pub reference: Option<String>,
    pub note: Option<String>,
    /// When the request was received; `None`: now.
    pub received_at: Option<Timestamp>,
}

/// A checked [`TakedownRequest`], with its deadline.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Takedown {
    pub source: Source,
    pub reason: String,
    pub basis: String,
    pub authority: Option<String>,
    pub channel: Option<String>,
    pub reference: Option<String>,
    pub note: Option<String>,
    pub received_at: Timestamp,
    /// When the law (or, for a complaint, the rule of this program) wants it hidden.
    pub due_at: Timestamp,
}

impl TakedownRequest {
    /// Checks everything at `now`; the error lists every problem, by field.
    pub fn check(self, now: Timestamp) -> Result<Takedown, Error> {
        let mut problems = Vec::new();
        if !REASONS.contains(&self.reason.as_str()) {
            problems.push(FieldError::new(
                "reason",
                "choice",
                "must be `illegal`, `false_information`, `defamation`, `privacy`, `intellectual_property` or `other`",
            ));
        }
        let basis = required("basis", &self.basis, BASIS_MAX, &mut problems);
        let reference = optional("reference", self.reference, REFERENCE_MAX, &mut problems);
        let note = optional("note", self.note, NOTE_MAX, &mut problems);
        let authority = optional("authority", self.authority, AUTHORITY_MAX, &mut problems);
        // Số văn bản không bắt buộc: cơ quan được yêu cầu cả qua điện thoại. Tên cơ quan thì phải có để chứng minh được.
        if matches!(self.source, Source::Authority { .. }) && authority.is_none() {
            problems.push(FieldError::new(
                "authority",
                "required",
                "must name the authority that asked for it",
            ));
        }
        if self.channel.as_deref().is_some_and(|channel| !CHANNELS.contains(&channel)) {
            problems.push(FieldError::new(
                "channel",
                "choice",
                "must be `document`, `phone` or `electronic`",
            ));
        }
        let received_at = self.received_at.unwrap_or(now);
        let oldest = now
            .checked_sub(Duration::from_days(RECEIVED_DAYS))
            .ok_or_else(|| Error::internal("the oldest accepted request time is out of range"))?;
        // Đồng hồ máy người dùng nhanh vài giây: nhận, và coi như vừa nhận.
        let soon = now + Duration::from_mins(CLOCK_SKEW_MINUTES);
        let received_at = if received_at > now && received_at <= soon { now } else { received_at };
        if received_at > now || received_at < oldest {
            problems.push(
                FieldError::new("received_at", "range", "must be within the last {days} days")
                    .with_param("days", RECEIVED_DAYS),
            );
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        Ok(Takedown {
            source: self.source,
            reason: self.reason,
            basis,
            authority,
            channel: self.channel,
            reference,
            note,
            received_at,
            due_at: self.source.due_at(received_at)?,
        })
    }
}

/// Checks why something is shown again: the reason, and the document or decision that allows it (`None` when empty).
pub fn check_lift(reason: &str, basis: Option<String>) -> Result<(String, Option<String>), Error> {
    let mut problems = Vec::new();
    let reason = required("lift_reason", reason, NOTE_MAX, &mut problems);
    let basis = optional("lift_basis", basis, BASIS_MAX, &mut problems);
    if problems.is_empty() { Ok((reason, basis)) } else { Err(Error::validation(problems)) }
}

/// What the authorities asked to hide may be shown again only with a document or decision that allows it (Decree 147/2024/ND-CP,
/// Article 24.4). `source`: [`Source::as_str`] as stored.
pub fn ensure_lift_basis(source: &str, basis: Option<&str>) -> Result<(), Error> {
    if basis.is_some() || source != (Source::Authority { urgent: false }).as_str() {
        return Ok(());
    }
    Err(Error::validation(vec![FieldError::new(
        "lift_basis",
        "required",
        "must name the document or decision that lets the content be shown again",
    )]))
}

/// Checks why kept evidence or personal data is erased before its time (field `erase_reason`).
pub fn check_erase_reason(reason: &str) -> Result<String, Error> {
    let mut problems = Vec::new();
    let reason = required("erase_reason", reason, NOTE_MAX, &mut problems);
    if problems.is_empty() { Ok(reason) } else { Err(Error::validation(problems)) }
}

/// Records of restrictions lifted before this moment are past their retention period.
pub fn restrictions_kept_since(now: Timestamp) -> Result<Timestamp, Error> {
    takedown_law::kept_since(now)
}

/// The free text of the records of restrictions lifted before this moment is past its retention period of `months`
/// (from `RESTRICTION_TEXT_MONTHS` to `RESTRICTION_MONTHS`).
pub fn restriction_text_kept_since(now: Timestamp, months: u32) -> Result<Timestamp, Error> {
    takedown_law::months_before(now, months)
}

// `char::is_control` chỉ gồm nhóm Cc nên phải liệt kê thêm nhóm Cf hay gặp.
/// Whether `c` shows nothing or changes the direction of the text around it: used to pass one text off as another.
pub fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{034F}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFFB}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// Chữ bắt buộc, nhiều dòng được.
fn required(field: &'static str, raw: &str, max: usize, problems: &mut Vec<FieldError>) -> String {
    let text = clean(field, raw, max, problems);
    if text.is_empty() {
        problems.push(FieldError::new(field, "required", "must not be empty"));
    }
    text
}

fn optional(
    field: &'static str,
    raw: Option<String>,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    raw.map(|raw| clean(field, &raw, max, problems)).filter(|text| !text.is_empty())
}

fn clean(field: &'static str, raw: &str, max: usize, problems: &mut Vec<FieldError>) -> String {
    let text = raw.replace("\r\n", "\n").trim().to_owned();
    if text.chars().count() > max {
        problems.push(
            FieldError::new(field, "length", "must be at most {max_length} characters")
                .with_param("max_length", max),
        );
    }
    // NUL thì PostgreSQL không lưu được; chữ vô hình / đảo chiều làm sai hồ sơ người khác đọc.
    let bad = |c: char| (c.is_control() && c != '\n') || is_invisible(c);
    if text.chars().any(bad) {
        problems.push(FieldError::new(
            field,
            "format",
            "must not contain control characters or invisible characters",
        ));
    }
    text
}
