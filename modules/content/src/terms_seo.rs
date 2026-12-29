//! SEO của chuyên mục / thẻ theo từng ngôn ngữ: `meta_title`, `meta_description`, `canonical_url`, `noindex`, ảnh chia sẻ
//! (`og_file_id`). Cùng luật kiểm với SEO của bài (`seo.rs`); khác ở hai điểm:
//!
//! - Không có bản nháp: chuyên mục / thẻ hiện ngay trên website, SEO của nó cũng vậy. Nên ảnh chưa công khai vẫn đặt được
//!   (như ảnh banner), endpoint công khai chỉ chưa có địa chỉ ảnh.
//! - Sửa SEO là sửa term: cần `content.manage`, `If-Match` theo phiên bản của term, đổi phiên bản của term; agent sửa thì nhãn
//!   AI của chữ trong ngôn ngữ đó lên `ai_generated` (`ai_label.rs`).
//!
//! Mỗi lệnh thay SEO của MỘT ngôn ngữ mà term đang có tên; bỏ ngôn ngữ hay xoá term thì bỏ SEO theo, cùng transaction. Ảnh gắn
//! vào khoá `content.term_seo:<id term>`, chung mọi ngôn ngữ của term (`record_images.rs`).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Delivered, Event, EventHandler, EventInfo, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use serde::Serialize;
use uuid::Uuid;

use crate::ai_label::{self, AiLabel, LiveEdit};
use crate::permissions::{CONTENT_MANAGE, CONTENT_READ};
use crate::record_images::{FieldImage, RecordImages, Used};
use crate::scope;
use crate::seo::{self, Seo, SeoInput};
use crate::terms::{term_not_found, term_subject};
use crate::terms_model::{Term, TermDeleted, TermText, TermUpdated};

/// Loại trong khoá liên kết file.
pub(crate) const RECORD_KIND: &str = "content.term_seo";

/// SEO của một term trong một ngôn ngữ; chưa đặt thì không có dòng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_term_seo", scope = tenant)]
pub(crate) struct TermSeoRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub term_id: Uuid,
    pub locale: String,
    pub meta_title: String,
    pub meta_description: String,
    pub canonical_url: String,
    pub noindex: bool,
    pub og_file_id: Option<Uuid>,
    pub updated_at: Timestamp,
}

/// Các trường SEO đã kiểm. `Default`: chưa đặt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TermSeo {
    pub meta_title: String,
    pub meta_description: String,
    pub canonical_url: String,
    pub noindex: bool,
    pub og_file_id: Option<Uuid>,
}

impl From<TermSeoRow> for TermSeo {
    fn from(row: TermSeoRow) -> Self {
        TermSeo {
            meta_title: row.meta_title,
            meta_description: row.meta_description,
            canonical_url: row.canonical_url,
            noindex: row.noindex,
            og_file_id: row.og_file_id,
        }
    }
}

impl From<Seo> for TermSeo {
    fn from(seo: Seo) -> Self {
        TermSeo {
            meta_title: seo.meta_title,
            meta_description: seo.meta_description,
            canonical_url: seo.canonical_url,
            noindex: seo.noindex,
            og_file_id: seo.og_file_id,
        }
    }
}

/// SEO của mọi ngôn ngữ term đang có (sắp theo ngôn ngữ; chưa đặt thì giá trị mặc định) và phiên bản của term.
#[derive(Debug, Clone)]
pub(crate) struct TermSeoTexts {
    pub term_id: Uuid,
    pub texts: Vec<(String, TermSeo)>,
    pub version: Timestamp,
}

pub(crate) struct TermSeoService {
    outbox: Outbox,
    images: RecordImages,
}

impl TermSeoService {
    pub(crate) fn new(outbox: Outbox, images: RecordImages) -> Self {
        TermSeoService { outbox, images }
    }

    /// SEO của term `id`. Không có, hay ngoài phạm vi `content.read`: `content.term_not_found`.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<TermSeoTexts, Error> {
        let read = tenant.db().read();
        let term = read.find::<Term>().filter(Term::ID.eq(id)).one().await?;
        let term = term.ok_or_else(|| term_not_found(id))?;
        scope::read(principal, &read, &CONTENT_READ, term.org_id, || term_not_found(id)).await?;
        let texts = read.find::<TermText>().filter(TermText::TERM_ID.eq(id)).all().await?;
        let rows = read.find::<TermSeoRow>().filter(TermSeoRow::TERM_ID.eq(id)).all().await?;
        Ok(assemble(id, &texts, rows, term.updated_at))
    }

    /// Thay SEO của term `id` trong ngôn ngữ `locale` bằng `input`. `expected`: phiên bản của term (`If-Match`). Không đổi gì
    /// thì phiên bản giữ nguyên, không event.
    pub(crate) async fn set(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        locale: &str,
        input: SeoInput,
        expected: Option<Timestamp>,
    ) -> Result<TermSeoTexts, Error> {
        let locale = locale.trim();
        let wanted = TermSeo::from(seo::check_input(input)?);
        // Đọc trước (không khoá) để biết ảnh có MỚI không và kiểm quyền trước khi gắn; lệnh ghi kiểm lại trong transaction.
        let read = tenant.db().read_latest();
        let term = read.find::<Term>().filter(Term::ID.eq(id)).one().await?;
        let term = term.ok_or_else(|| term_not_found(id))?;
        scope::early(principal, &read, &CONTENT_MANAGE, term.org_id, || term_not_found(id)).await?;
        if expected.is_some_and(|expected| expected != term.updated_at) {
            return Err(version::changed());
        }
        let row = read
            .find::<TermSeoRow>()
            .filter(TermSeoRow::TERM_ID.eq(id))
            .filter(TermSeoRow::LOCALE.eq(locale.to_owned()))
            .one()
            .await?;
        let read_before = row.map(TermSeo::from).unwrap_or_default();
        let fresh: Vec<FieldImage> = wanted
            .og_file_id
            .filter(|file| Some(*file) != read_before.og_file_id)
            .map(|file| ("og_file_id", file))
            .into_iter()
            .collect();
        self.images.check(tenant, principal, &fresh).await?;
        self.images.attach(tenant, principal, id, &fresh).await?;
        let change = Edit { id, locale, wanted: &wanted, read_before: &read_before };
        let written = self.write(tenant, principal, change, expected).await;
        if wanted.og_file_id != read_before.og_file_id {
            let used = images_of(tenant, id);
            self.images.settle(tenant, principal, id, &fresh, written.is_ok(), used).await;
        }
        written
    }

    async fn write(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        Edit { id, locale, wanted, read_before }: Edit<'_>,
        expected: Option<Timestamp>,
    ) -> Result<TermSeoTexts, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng term như lệnh sửa chữ và lệnh xoá: các lệnh đổi một term chạy lần lượt.
        let term = transaction.find::<Term>().filter(Term::ID.eq(id)).for_update().one().await?;
        let term = term.ok_or_else(|| term_not_found(id))?;
        scope::write(principal, &transaction, &CONTENT_MANAGE, term.org_id, || term_not_found(id))
            .await?;
        if expected.is_some_and(|expected| expected != term.updated_at) {
            return Err(version::changed());
        }
        let texts = transaction.find::<TermText>().filter(TermText::TERM_ID.eq(id)).all().await?;
        let text = texts.iter().find(|text| text.locale == locale).ok_or_else(no_such_language)?;
        let mut rows =
            transaction.find::<TermSeoRow>().filter(TermSeoRow::TERM_ID.eq(id)).all().await?;
        let row = rows.iter().find(|row| row.locale == locale).cloned();
        let old_id = row.as_ref().map(|row| row.id);
        let before = row.map(TermSeo::from).unwrap_or_default();
        // SEO đổi giữa lần đọc trước và lúc khoá (lệnh khác gửi `*`): ảnh coi là "đang có" có thể đã bị gỡ, nên không ghi
        // trên giả định cũ.
        if before != *read_before {
            return Err(version::changed());
        }
        if before == *wanted {
            transaction.rollback().await?;
            return Ok(assemble(id, &texts, rows, term.updated_at));
        }
        let now = Timestamp::now();
        transaction
            .delete::<TermSeoRow>()
            .filter(TermSeoRow::TERM_ID.eq(id))
            .filter(TermSeoRow::LOCALE.eq(locale.to_owned()))
            .exec()
            .await?;
        let new = TermSeoRow {
            // Giữ ID qua mọi lần sửa, và suy ra được: xem `twin_id.rs`.
            id: old_id.unwrap_or_else(|| crate::twin_id::of("content_term_seo", id, locale)),
            tenant_id: TenantKey::new(tenant.id()),
            term_id: id,
            locale: locale.to_owned(),
            meta_title: wanted.meta_title.clone(),
            meta_description: wanted.meta_description.clone(),
            canonical_url: wanted.canonical_url.clone(),
            noindex: wanted.noindex,
            og_file_id: wanted.og_file_id,
            updated_at: now,
        };
        transaction.insert(new.clone()).exec().await?;
        rows.retain(|row| row.locale != locale);
        rows.push(new);
        let label_before = AiLabel::stored(&text.ai_label);
        let edit = LiveEdit {
            id,
            org: term.org_id,
            before: label_before,
            asked: None,
            writes_content: true,
        };
        let label = ai_label::live_label(&transaction, principal, edit).await?;
        if label != label_before {
            transaction
                .update::<TermText>()
                .set(TermText::AI_LABEL, label.as_str().to_owned())
                .filter(TermText::ID.eq(text.id))
                .exec()
                .await?;
        }
        transaction
            .update::<Term>()
            .set(Term::UPDATED_AT, now)
            .filter(Term::ID.eq(id))
            .exec()
            .await?;
        let event = TermSeoChanged(Change::updated(
            snapshot(&term, locale, &before, label_before),
            snapshot(&term, locale, wanted, label),
        ));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), term_subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(term_id = %id, locale, "content term seo changed");
        Ok(assemble(id, &texts, rows, now))
    }
}

impl TermSeoService {
    /// Gỡ liên kết file của term `id` mà SEO của nó không dùng.
    pub(crate) async fn settle_images(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        self.images.reconcile(tenant, principal, id, images_of(tenant, id)).await
    }
}

/// Một lần thay SEO: của term nào, ngôn ngữ nào, thành gì, và SEO lúc đọc trước.
struct Edit<'a> {
    id: Uuid,
    locale: &'a str,
    wanted: &'a TermSeo,
    read_before: &'a TermSeo,
}

/// Mọi ảnh SEO term `id` đang dùng, ở mọi ngôn ngữ. `read_latest`: vừa ghi xong thì phải thấy bản mới nhất.
async fn images_of(tenant: &TenantContext, id: Uuid) -> Result<Used, Error> {
    let read = tenant.db().read_latest();
    let rows = read.find::<TermSeoRow>().filter(TermSeoRow::TERM_ID.eq(id)).all().await?;
    // Không còn dòng SEO nào thì mới phải hỏi chuyên mục còn không.
    if rows.is_empty() && !read.find::<Term>().filter(Term::ID.eq(id)).exists().await? {
        return Ok(None);
    }
    Ok(Some(rows.into_iter().filter_map(|row| row.og_file_id).collect()))
}

/// Event của chính module làm đổi tập ảnh một term dùng (sửa SEO, bỏ ngôn ngữ, xoá term): đối chiếu liên kết file. Handler lỗi
/// thì event được gửi lại, chạy lại an toàn.
#[autoxide_kernel::async_trait]
impl EventHandler for TermSeoService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(id) = event
            .subject
            .as_deref()
            .and_then(|subject| subject.strip_prefix("content.term:"))
            .and_then(|id| Uuid::try_parse(id).ok())
        else {
            return Ok(());
        };
        let actor = modules_common::caller::doer(&event.actor, event.tenant.id());
        self.settle_images(&event.tenant, &actor, id).await
    }
}

/// Event mà [`TermSeoService`] nghe.
pub(crate) fn watched_events() -> [&'static str; 3] {
    [TermSeoChanged::NAME, TermUpdated::NAME, TermDeleted::NAME]
}

/// Bỏ SEO của term `id` trong transaction sửa / xoá nó: `locales` là các ngôn ngữ vừa bỏ, `None` là cả term. Ảnh được gỡ khi
/// event của lệnh đó tới.
pub(crate) async fn drop_in(
    transaction: &TenantTx,
    id: Uuid,
    locales: Option<&[String]>,
) -> Result<(), Error> {
    let mut delete = transaction.delete::<TermSeoRow>().filter(TermSeoRow::TERM_ID.eq(id));
    match locales {
        Some([]) => return Ok(()),
        Some(locales) => delete = delete.filter(TermSeoRow::LOCALE.is_in(locales.to_vec())),
        None => {}
    }
    delete.exec().await?;
    Ok(())
}

/// SEO của term `id` trong ngôn ngữ `locale` cho trang công khai của nó (một truy vấn). Người gọi đã kiểm trang được hiện.
pub(crate) async fn published(
    tenant: &TenantContext,
    id: Uuid,
    locale: &str,
) -> Result<TermSeo, Error> {
    let row = tenant
        .db()
        .read()
        .find::<TermSeoRow>()
        .filter(TermSeoRow::TERM_ID.eq(id))
        .filter(TermSeoRow::LOCALE.eq(locale.to_owned()))
        .one()
        .await?;
    Ok(row.map(TermSeo::from).unwrap_or_default())
}

fn assemble(
    term_id: Uuid,
    texts: &[TermText],
    rows: Vec<TermSeoRow>,
    version: Timestamp,
) -> TermSeoTexts {
    let mut texts: Vec<(String, TermSeo)> = texts
        .iter()
        .map(|text| {
            let row = rows.iter().find(|row| row.locale == text.locale).cloned();
            (text.locale.clone(), row.map(TermSeo::from).unwrap_or_default())
        })
        .collect();
    texts.sort_by(|a, b| a.0.cmp(&b.0));
    TermSeoTexts { term_id, texts, version }
}

fn no_such_language() -> Error {
    Error::validation(vec![FieldError::new(
        "locale",
        "not_found",
        "the term has no text in this language",
    )])
}

// ---- event ------------------------------------------------------------------------------------------------------

pub(crate) fn events() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<TermSeoChanged>(
            "The SEO fields or sharing image of a category or tag were changed in one language.",
        )
        .about_unit(),
    ]
}

/// SEO of a category or tag in one language, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TermSeoSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    /// `category` or `tag`.
    pub kind: String,
    pub locale: String,
    pub meta_title: String,
    pub meta_description: String,
    pub canonical_url: String,
    pub noindex: bool,
    pub og_file_id: Option<Uuid>,
    /// AI label of the texts in this language: `none`, `ai_assisted` or `ai_generated`.
    pub ai_label: String,
}

/// Payload of `content.term_seo_changed`: the SEO in one language `before` and `after` the change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TermSeoChanged(pub Change<TermSeoSnapshot>);

impl Event for TermSeoChanged {
    const NAME: &'static str = "content.term_seo_changed";
}

fn snapshot(term: &Term, locale: &str, seo: &TermSeo, label: AiLabel) -> TermSeoSnapshot {
    TermSeoSnapshot {
        org_id: term.org_id,
        kind: term.kind.clone(),
        locale: locale.to_owned(),
        meta_title: seo.meta_title.clone(),
        meta_description: seo.meta_description.clone(),
        canonical_url: seo.canonical_url.clone(),
        noindex: seo.noindex,
        og_file_id: seo.og_file_id,
        ai_label: label.as_str().to_owned(),
    }
}
