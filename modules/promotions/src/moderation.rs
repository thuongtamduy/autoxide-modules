//! Khai trường nhập của module cho bộ quét nội dung (hợp đồng `unstable::content` của core; bộ quét là module `moderation`): tên và thể lệ hiện cho người mua thì được quét, chữ còn lại thì
//! không và vì sao. Thêm trường nhập mới thì khai ở [`FIELDS`]: test `khai_du_moi_truong_nhap` đỏ khi thiếu.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::content::{
    ContentField, ContentKind, ContentRecord, ContentSource, Want,
};
use uuid::Uuid;

use crate::entity::{Program, status};
use crate::permissions::PROMOTIONS_READ;

const PROGRAM: &str = "promotions.program";

pub(crate) const KINDS: &[ContentKind] = &[ContentKind::new(
    PROGRAM,
    "promotion",
    "/api/v1/promotions/programs/{id}",
    PROMOTIONS_READ.permission(),
)
.changed_by(&[
    "promotions.program_created",
    "promotions.program_updated",
    // Bật, dừng: đổi điều ai cũng thấy hay không, tức là được gửi ra ngoài hay không.
    "promotions.program_activated",
    "promotions.program_paused",
    "promotions.program_ended",
])
.removed_by(&["promotions.program_deleted"])];

pub(crate) const FIELDS: &[ContentField] = &[
    ContentField::outside(
        PROGRAM,
        "title",
        &[
            "CreateProgramRequest.title",
            "CreateProgramRequest.title_en",
            "UpdateProgramRequest.title",
            "UpdateProgramRequest.title_en",
        ],
    ),
    ContentField::outside(
        PROGRAM,
        "terms",
        &[
            "CreateProgramRequest.terms",
            "CreateProgramRequest.terms_en",
            "UpdateProgramRequest.terms",
            "UpdateProgramRequest.terms_en",
        ],
    ),
    ContentField::never(
        "A code, a key, a number, a language or a fixed choice: not text for readers.",
        &[
            "CreateCodeBatchRequest.key",
            "CreateCodeBatchRequest.prefix",
            "CreateCodeRequest.code",
            "CreateProgramRequest.count_by",
            "CreateProgramRequest.exclusion_group",
            "CreateProgramRequest.kind",
            "CreateProgramRequest.percent",
            "CreateProgramRequest.trigger",
            "DeclareProgramLegalRequest.exemption",
            "EvaluateBasketRequest.codes",
            "EvaluateBasketRequest.locale",
            "OwnPromotionSettings.kind",
            "OwnPromotionSettings.max_percent",
            "OwnPromotionSettings.reason",
            "SearchCodeRequest.code",
            "StopProgramRequest.reason",
            "SwitchUnitProgramRequest.reason",
            "UpdateProgramRequest.count_by",
            "UpdateProgramRequest.exclusion_group",
            "UpdateProgramRequest.kind",
            "UpdateProgramRequest.percent",
            "UpdateProgramRequest.trigger",
        ],
    ),
    ContentField::never(
        "For staff only, never shown to buyers: the name of a promotion among staff, a note about a code.",
        &[
            "CreateCodeRequest.note",
            "CreateProgramRequest.name",
            "UpdateCodeRequest.note",
            "UpdateProgramRequest.name",
        ],
    ),
    ContentField::never(
        "The record of a legal duty: numbers of documents, and who the seller is.",
        &[
            "DeclareProgramLegalRequest.exemption_reference",
            "DeclareProgramLegalRequest.notice_reference",
            "OwnPromotionSettings.area",
            "OwnPromotionSettings.seller_address",
            "OwnPromotionSettings.seller_name",
            "OwnPromotionSettings.seller_phone",
        ],
    ),
];

pub(crate) struct Declared;

#[autoxide_kernel::async_trait]
impl ContentSource for Declared {
    async fn load(
        &self,
        tenant: &TenantContext,
        kind: &str,
        ids: &[Uuid],
        _want: Want,
    ) -> Result<Vec<ContentRecord>, Error> {
        if kind != PROGRAM {
            return Ok(Vec::new());
        }
        let (read, now) = (tenant.db().read_latest(), Timestamp::now());
        let find = read.find::<Program>().filter(Program::ID.is_in(ids.iter().copied()));
        let records = find.all().await?.into_iter().map(|row| {
            // Tên hiện trong đơn của người mua dù chương trình không nằm ở danh sách công khai; ra ngoài thì chỉ thứ ai cũng thấy.
            // Chưa tới ngày thì danh sách công khai cũng chưa có nó.
            let running = row.starts_at <= now && now < row.ends_at;
            let public = row.listed && row.status == status::ACTIVE && running;
            let mut record = ContentRecord::new(row.id, row.org_id, row.title.as_str(), public);
            record.text("title", Some("vi"), row.title);
            record.text("title", Some("en"), row.title_en.unwrap_or_default());
            record.text("terms", Some("vi"), row.terms.unwrap_or_default());
            record.text("terms", Some("en"), row.terms_en.unwrap_or_default());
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
        if kind != PROGRAM {
            return Ok(Vec::new());
        }
        let read = tenant.db().read_latest();
        let find = read.find::<Program>().filter(Program::ID.gt(after));
        let ids = find.order_asc(Program::ID).limit(limit).select((Program::ID,)).all().await?;
        Ok(ids.into_iter().map(|(id,)| id).collect())
    }
}
