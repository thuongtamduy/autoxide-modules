//! Event module phát, dạng `{"before": …, "after": …}`, ghi CÙNG transaction với thay đổi nó kể. Không mang tên hay chữ của bản ghi gốc: chỉ
//! ID. Từ khoá là vốn từ của cửa hàng, không phải dữ liệu của ai, nên có trong event.
//!
//! Không có event cho mỗi mục máy mở ra: đó là kết quả tính được, một lượt quét lại sinh hàng nghìn. Người cần biết thì có thông báo gộp.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

/// Something that needed a second look, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ItemSnapshot {
    /// Unit of the organization tree of the record.
    pub org_id: Uuid,
    /// Kind of the record, such as `catalog.product`.
    pub kind: String,
    pub record_id: Uuid,
    /// `open` or `dismissed`.
    pub status: String,
}

/// Payload of `moderation.item_reviewed`: the entry `before` and `after` a person marked it as fine, or undid that.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ItemReviewed(pub Change<ItemSnapshot>);

impl Event for ItemReviewed {
    const NAME: &'static str = "moderation.item_reviewed";
}

/// A keyword of the shop, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct KeywordSnapshot {
    pub phrase: String,
    pub group: Option<String>,
    pub match_accents: bool,
    pub except: Vec<String>,
    pub enabled: bool,
}

/// Payload of `moderation.keyword_changed`: a keyword of the shop `before` and `after`; one side is missing when it was added or
/// deleted.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct KeywordChanged(pub Change<KeywordSnapshot>);

impl Event for KeywordChanged {
    const NAME: &'static str = "moderation.keyword_changed";
}

/// Keywords read from a file.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ImportSnapshot {
    /// How many were added.
    pub added: i64,
    /// How many were changed.
    pub changed: i64,
}

/// Payload of `moderation.keywords_imported`: `after` tells how many keywords the file added and changed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct KeywordsImported(pub Change<ImportSnapshot>);

impl Event for KeywordsImported {
    const NAME: &'static str = "moderation.keywords_imported";
}

/// A default keyword or group of them, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct DefaultSnapshot {
    /// Code of the group (`tobacco`) or of the keyword (`tobacco.cigar`).
    pub code: String,
    pub enabled: bool,
}

/// Payload of `moderation.default_switched`: a default keyword or group `before` and `after` it was turned on or off.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DefaultSwitched(pub Change<DefaultSnapshot>);

impl Event for DefaultSwitched {
    const NAME: &'static str = "moderation.default_switched";
}

/// A check of everything that was there before, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct RescanSnapshot {
    pub id: Uuid,
}

/// Payload of `moderation.rescan_requested`: `after` is the check a person asked for.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RescanRequested(pub Change<RescanSnapshot>);

impl Event for RescanRequested {
    const NAME: &'static str = "moderation.rescan_requested";
}

/// How checks by an AI service are set up, as events tell it. Never the key.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct AiSnapshot {
    /// Code of the service (`openai`).
    pub provider: String,
    pub model: String,
    /// Texts are sent to it.
    pub texts: bool,
    /// Pictures are sent to it.
    pub pictures: bool,
    /// Most calls per day.
    pub daily_limit: i32,
    /// Another key was given with this change.
    pub key_changed: bool,
    /// Version of the notice about personal data that the person who turned it on accepted.
    pub notice_version: Option<String>,
}

/// Payload of `moderation.ai_changed`: the settings `before` and `after`; one side is missing when they were made or deleted.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AiChanged(pub Change<AiSnapshot>);

impl Event for AiChanged {
    const NAME: &'static str = "moderation.ai_changed";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<ItemReviewed>(
            "A person marked something that needed a second look as fine, or undid that.",
        )
        .about_unit(),
        EventInfo::of::<KeywordChanged>("A keyword of the shop was added, changed or deleted."),
        EventInfo::of::<KeywordsImported>("Keywords of the shop were read from a file."),
        EventInfo::of::<DefaultSwitched>("A default keyword or group was turned on or off."),
        EventInfo::of::<RescanRequested>("A person asked to check everything again."),
        EventInfo::of::<AiChanged>(
            "Checks by an AI service were set up, changed, turned off or deleted. Tells who accepted which notice, never the key.",
        ),
    ]
}
