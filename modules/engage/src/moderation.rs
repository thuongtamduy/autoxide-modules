//! Khai trường nhập của module cho module `moderation` ("nếu có"): trường nào được quét, trường nào không và vì sao; và nạp chữ của thư bản
//! tin, danh sách bản tin. Thêm trường nhập mới thì khai ở [`FIELDS`]: test `khai_du_moi_truong_nhap` đỏ khi thiếu.
//!
//! Bình luận, form và bài gửi: bước sau của bộ quét, vì chúng mang dữ liệu cá nhân của khách.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use moderation::api::{Field, Kind, Record, Source, Want};
use uuid::Uuid;

use crate::newsletter::entity::{Campaign, List};
use crate::permissions::NEWSLETTER_READ;

pub(crate) struct Declared;

const CAMPAIGN: &str = "engage.newsletter_campaign";
const LIST: &str = "engage.newsletter_list";

const KINDS: &[Kind] = &[
    Kind::new(
        CAMPAIGN,
        "newsletter campaign",
        "/api/v1/engage/newsletter/campaigns/{id}",
        &NEWSLETTER_READ,
    )
    .changed_by(&["engage.newsletter_campaign_changed"])
    .removed_by(&["engage.newsletter_campaign_deleted"]),
    Kind::new(LIST, "newsletter list", "/api/v1/engage/newsletter/lists/{id}", &NEWSLETTER_READ)
        .changed_by(&["engage.newsletter_list_created", "engage.newsletter_list_updated"])
        .removed_by(&["engage.newsletter_list_deleted"]),
];

const FIELDS: &[Field] = &[
    Field::ai(
        CAMPAIGN,
        "subject",
        &["CreateCampaignRequest.subject", "UpdateCampaignRequest.subject"],
    ),
    // Ảnh trong thư là địa chỉ ngoài, không phải file của hệ thống: chỉ quét chữ.
    Field::ai(
        CAMPAIGN,
        "body",
        &[
            "CreateCampaignRequest.body_html",
            "CreateCampaignRequest.body_text",
            "UpdateCampaignRequest.body_html",
            "UpdateCampaignRequest.body_text",
        ],
    ),
    Field::ai(LIST, "name", &["CreateListRequest.name", "UpdateListRequest.name"]),
    Field::ai(
        LIST,
        "description",
        &["CreateListRequest.description", "UpdateListRequest.description"],
    ),
    Field::skip(
        "What visitors write (comments, answers of a form): it may hold personal data, and is read only from a later step on.",
        &[
            "EditCommentRequest.body",
            "MyCommentNameRequest.display_name",
            "ReportCommentRequest.note",
            "SubmitFormRequest.answers",
            "WriteCommentRequest.body",
        ],
    ),
    Field::skip(
        "The questions of a form and the words around them, written by staff: read together with the answers, from a later step on.",
        &[
            "CreateFormRequest.name",
            "CreateFormRequest.success_message",
            "Field.help",
            "Field.label",
            "Field.placeholder",
            "FieldOption.label",
            "UpdateFormRequest.name",
            "UpdateFormRequest.success_message",
        ],
    ),
    Field::skip(
        "Personal data: the name or address of a person, or a note about one.",
        &[
            "AddressRequest.email",
            "BlockRequest.email",
            "BlockRequest.note",
            "CreateFormRequest.notify_emails",
            "EmailRequest.email",
            "ImportFileRequest.csv",
            "ImportPersonRequest.email",
            "ImportPersonRequest.name",
            "RefusalRequest.email",
            "RefusalRequest.note",
            "SubscribeRequest.email",
            "SubscribeRequest.name",
            "TestRequest.email",
            "UpdateFormRequest.notify_emails",
        ],
    ),
    Field::skip(
        "The record of a legal duty or of a decision about a person: it quotes what was wrong on purpose.",
        &[
            "CommentBlockRequest.reason",
            "CommentTakedownRequest.note",
            "CommentTakedownRequest.reason",
            "CommentTakedownRequest.reference",
            "LiftCommentBlockRequest.reason",
            "ModerateCommentRequest.basis",
            "ModerateCommentRequest.reason",
        ],
    ),
    Field::skip(
        "The exact words a person agreed to: kept as proof, about the use of personal data.",
        &[
            "CreateListRequest.consent_text",
            "ImportFileRequest.consent_source",
            "ImportFileRequest.consent_text",
            "ImportRequest.consent_source",
            "ImportRequest.consent_text",
            "UpdateListRequest.consent_text",
        ],
    ),
    Field::skip(
        "A trap for robots: people never see it, and what it holds is not kept.",
        &[
            "ReportCommentRequest.website",
            "SubmitFormRequest.trap",
            "SubscribeRequest.website",
            "WriteCommentRequest.website",
        ],
    ),
    Field::skip(
        "A code, a language, an address of a page or a fixed choice: not text people write.",
        &[
            "ChoiceRequest.key",
            "CreateFormRequest.allowed_origins",
            "CreateFormRequest.default_locale",
            "CreateFormRequest.key",
            "CreateListRequest.key",
            "CreateListRequest.locale",
            "Field.key",
            "FieldOption.value",
            "ImportPersonRequest.locale",
            "PreferencesRequest.unsubscribe",
            "RefusalRequest.channel",
            "ReportCommentRequest.reason",
            "SubmitFormRequest.locale",
            "SubmitFormRequest.page_url",
            "SubscribeRequest.locale",
            "SubscribeRequest.source",
            "UpdateFormRequest.allowed_origins",
            "UpdateFormRequest.default_locale",
            "UpdateFormRequest.status",
            "UpdateSubmissionRequest.status",
        ],
    ),
];

#[autoxide_kernel::async_trait]
impl Source for Declared {
    fn module(&self) -> &'static str {
        "engage"
    }

    fn kinds(&self) -> &'static [Kind] {
        KINDS
    }

    fn fields(&self) -> &'static [Field] {
        FIELDS
    }

    async fn load(
        &self,
        tenant: &TenantContext,
        kind: &str,
        ids: &[Uuid],
        _: Want,
    ) -> Result<Vec<Record>, Error> {
        let read = tenant.db().read_latest();
        let ids = ids.iter().copied();
        if kind == LIST {
            let rows = read.find::<List>().filter(List::ID.is_in(ids)).all().await?;
            let records = rows.into_iter().map(|row| {
                let mut record = Record::new(row.id, row.org_id, row.name.as_str(), row.public);
                record.text("name", Some(&row.locale), row.name);
                record.text("description", Some(&row.locale), row.description);
                record
            });
            return Ok(records.collect());
        }
        let rows = read.find::<Campaign>().filter(Campaign::ID.is_in(ids)).all().await?;
        let records = rows.into_iter().map(|row| {
            // Đã bắt đầu gửi thì người nhận đã đọc.
            let sent = row.started_at.is_some();
            let mut record = Record::new(row.id, row.org_id, row.subject.as_str(), sent);
            record.text("subject", None, row.subject);
            record.text("body", None, row.body_text);
            record.text("body", None, plain(&row.body_html.unwrap_or_default()));
            record
        });
        Ok(records.collect())
    }

    async fn ids_after(
        &self,
        tenant: &TenantContext,
        kind: &str,
        after: Uuid,
        limit: u64,
    ) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let ids: Vec<(Uuid,)> = if kind == LIST {
            let find = read.find::<List>().filter(List::ID.gt(after)).order_asc(List::ID);
            find.limit(limit).select((List::ID,)).all().await?
        } else {
            let find = read.find::<Campaign>().filter(Campaign::ID.gt(after));
            let find = find.order_asc(Campaign::ID).limit(limit);
            find.select((Campaign::ID,)).all().await?
        };
        Ok(ids.into_iter().map(|(id,)| id).collect())
    }
}

/// Thẻ nằm trong dòng chữ: người đọc thấy chữ hai bên liền nhau (`thu<b>ốc</b>`).
const INLINE: [&str; 12] =
    ["a", "b", "code", "em", "i", "s", "small", "span", "strong", "sub", "sup", "u"];

/// Chữ người nhận đọc được trong thân HTML đã lọc (`newsletter/html.rs`: thẻ đóng đủ, thuộc tính trong ngoặc kép), kèm chữ mô tả ảnh. Chỉ để
/// tìm từ khoá: không dùng để hiện lại như HTML.
fn plain(html: &str) -> String {
    let mut text = String::new();
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        text.push_str(&rest[..open]);
        // Dấu `>` trong ngoặc kép là của thuộc tính.
        let mut quoted = false;
        let close = rest[open..].char_indices().find(|(_, character)| {
            quoted ^= *character == '"';
            *character == '>' && !quoted
        });
        let Some((close, _)) = close else {
            rest = "";
            break;
        };
        let tag = &rest[open + 1..open + close];
        let name = tag.trim_start_matches('/').split([' ', '/']).next().unwrap_or_default();
        if !INLINE.contains(&name) {
            text.push('\n');
        }
        for attribute in [" alt=\"", " title=\""] {
            let said = tag.split_once(attribute).and_then(|(_, value)| value.split('"').next());
            if let Some(said) = said {
                text.push('\n');
                text.push_str(said);
                text.push('\n');
            }
        }
        rest = &rest[open + close + 1..];
    }
    text.push_str(rest);
    // `&amp;` sau cùng: `&amp;lt;` là chữ `&lt;`, không phải `<`.
    [
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&amp;", "&"),
    ]
    .into_iter()
    .fold(text, |text, (entity, character)| text.replace(entity, character))
}

#[cfg(test)]
mod tests;
