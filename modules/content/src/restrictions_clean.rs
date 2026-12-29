//! Job dọn hằng ngày của sổ lệnh ẩn, mọi khách. Lệnh chưa gỡ không bao giờ bị dọn. Chạy lại vô hại. Con số: `api/takedown_law.rs`.
//!
//! - Lệnh gỡ đã quá hạn giữ sổ: xoá cả dòng, kèm nguyên văn trong đó. Nguyên văn vừa bị xoá sớm thì dòng ở lại thêm cho đủ hạn của việc xoá đó.
//! - Trước đó, quá [`TEXT_MONTHS`]: chỉ xoá chữ người xử lý tự gõ, vì có thể nêu tên người khiếu nại. ID, trạng thái, mốc giờ, loại, tên cơ quan
//!   yêu cầu và nguyên văn bài ở lại. Mốc đếm là lúc GỠ ẨN; riêng lý do xoá nguyên văn sớm đếm từ lúc xoá, vì nó được ghi sau.
//!
//! Căn cứ (`basis`) luôn phải khai, nên `basis` rỗng là dấu "đã xoá chữ" ([`text_erased`]): không cần thêm cột.

use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting, parse_in_range};
use autoxide_kernel::db::{AllTenants, Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::CrossTenant;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::{
    RESTRICTION_MONTHS, RESTRICTION_TEXT_MONTHS, restriction_text_kept_since,
    restrictions_kept_since,
};
use crate::restrictions::Restriction;

pub(crate) const CLEAN: &str = "content.clean_restrictions";

/// Lý do job rời bộ lọc khách: kernel chỉ nhận lý do khai trong manifest.
pub(crate) const SWEEP: CrossTenant = CrossTenant::new(
    "content.clean_restrictions",
    "Delete the records of legal restrictions past their retention period, of every tenant.",
);

pub(crate) const TEXT_MONTHS: Setting = Setting::new(
    "APP_CONTENT_RESTRICTION_TEXT_MONTHS",
    "How many months after a legal restriction of a post or page is lifted the free text of its record is erased, 12 to \
     24: legal basis, reference, note, reasons. It may name the person who complained, so it is not kept longer than \
     needed; Decree 333/2026/ND-CP wants at least 12 months. The rest of the record is deleted after 24 months.",
)
.with_default("12");

/// Đọc `APP_CONTENT_RESTRICTION_TEXT_MONTHS` (ở `Module::configure`).
pub(crate) fn read_text_months(reader: &mut ConfigReader<'_>) -> Result<u32, Invalid> {
    reader.get_with(&TEXT_MONTHS, |raw| {
        parse_in_range(raw.trim(), RESTRICTION_TEXT_MONTHS, RESTRICTION_MONTHS)
    })
}

/// Chữ tự do của `row` đã bị xoá vì hết hạn giữ.
pub(crate) fn text_erased(row: &Restriction) -> bool {
    row.basis.is_empty()
}

/// Lệnh còn giữ chữ tự do.
pub(crate) fn with_text() -> Cond<Restriction> {
    Cond::any()
        .with(Restriction::BASIS.ne(String::new()))
        .with(Restriction::ERASE_REASON.is_not_null())
}

/// `Source::Authority` như ghi trong sổ.
const BY_AUTHORITY: &str = "authority";

/// Số dòng mỗi transaction: mỗi dòng có thể mang nguyên văn hơn 512 KiB.
const BATCH: u64 = 200;

pub(crate) fn schedule() -> Schedule {
    Schedule::new(CLEAN, CLEAN, Duration::from_secs(24 * 3_600))
}

pub(crate) struct Clean {
    /// Số tháng giữ chữ tự do sau khi gỡ ẩn.
    pub text_months: u32,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Clean {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let now = Timestamp::now();
        let everyone = job.sweep_all_tenants(&SWEEP)?;
        let text = restriction_text_kept_since(now, self.text_months)?;
        delete_old(&everyone, restrictions_kept_since(now)?, text).await?;
        erase_text(&everyone, text).await
    }
}

/// Xoá hẳn lệnh gỡ trước `expired`. Nguyên văn bị xoá sớm sau `text` thì khoan: việc xoá đó cũng là một lần xử lý, dấu vết của nó (ai, lúc nào, vì
/// sao) phải còn đủ hạn như chữ tự do.
async fn delete_old(
    everyone: &AllTenants<'_>,
    expired: Timestamp,
    text: Timestamp,
) -> Result<(), Error> {
    let settled = || {
        Cond::any()
            .with(Restriction::CONTENT_ERASED_AT.is_null())
            .with(Restriction::CONTENT_ERASED_AT.lt(Some(text)))
    };
    loop {
        let transaction = everyone.begin_write().await?;
        let old: Vec<(Uuid,)> = transaction
            .find::<Restriction>()
            .filter(Restriction::LIFTED_AT.lt(Some(expired)))
            .filter(settled())
            .order_asc(Restriction::LIFTED_AT)
            .limit(BATCH)
            .select((Restriction::ID,))
            .all()
            .await?;
        if old.is_empty() {
            return Ok(());
        }
        let ids: Vec<Uuid> = old.into_iter().map(|(id,)| id).collect();
        transaction.delete::<Restriction>().filter(Restriction::ID.is_in(ids)).exec().await?;
        transaction.commit().await?;
    }
}

/// Xoá chữ tự do của lệnh gỡ trước `expired`, và lý do xoá nguyên văn ghi trước `expired`.
async fn erase_text(everyone: &AllTenants<'_>, expired: Timestamp) -> Result<(), Error> {
    let lifted = || {
        Cond::all()
            .with(Restriction::LIFTED_AT.lt(Some(expired)))
            .with(Restriction::BASIS.ne(String::new()))
    };
    let erased = || {
        Cond::all()
            .with(Restriction::LIFTED_AT.is_not_null())
            .with(Restriction::CONTENT_ERASED_AT.lt(Some(expired)))
            .with(Restriction::ERASE_REASON.is_not_null())
    };
    loop {
        let transaction = everyone.begin_write().await?;
        let find =
            transaction.find::<Restriction>().filter(Cond::any().with(lifted()).with(erased()));
        let old: Vec<(Uuid,)> =
            find.order_asc(Restriction::ID).limit(BATCH).select((Restriction::ID,)).all().await?;
        if old.is_empty() {
            return Ok(());
        }
        let ids: Vec<Uuid> = old.into_iter().map(|(id,)| id).collect();
        let these = || Restriction::ID.is_in(ids.iter().copied());
        // Tên cơ quan yêu cầu là phần của sổ; ở lệnh không do cơ quan yêu cầu thì ô đó cũng là chữ gõ tuỳ ý.
        transaction
            .update::<Restriction>()
            .set(Restriction::AUTHORITY, None)
            .filter(these())
            .filter(lifted())
            .filter(Restriction::SOURCE.ne(BY_AUTHORITY.to_owned()))
            .exec()
            .await?;
        // Trước câu xoá `basis`: `lifted()` lọc theo chính cột đó.
        transaction
            .update::<Restriction>()
            .set(Restriction::BASIS, String::new())
            .set(Restriction::REFERENCE, None)
            .set(Restriction::NOTE, None)
            .set(Restriction::LIFT_REASON, None)
            .set(Restriction::LIFT_BASIS, None)
            .filter(these())
            .filter(lifted())
            .exec()
            .await?;
        transaction
            .update::<Restriction>()
            .set(Restriction::ERASE_REASON, None)
            .filter(these())
            .filter(erased())
            .exec()
            .await?;
        transaction.commit().await?;
        tracing::info!(records = ids.len(), "free text of old content restrictions erased");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::unstable::config::ConfigSource;

    /// Không ngắn hơn mức luật, không dài hơn hạn của cả sổ.
    #[test]
    fn han_giu_chu_tu_12_toi_24_thang() {
        let read = |raw: Option<&str>| {
            let pairs = raw.map(|raw| ("APP_CONTENT_RESTRICTION_TEXT_MONTHS", raw));
            let source = ConfigSource::from_pairs(pairs.into_iter().collect::<Vec<_>>());
            let mut reader = ConfigReader::new(&source);
            let months = read_text_months(&mut reader);
            reader.finish(months).map(|(months, _)| months).map_err(|error| error.to_string())
        };
        assert_eq!(read(None).unwrap(), RESTRICTION_TEXT_MONTHS);
        assert_eq!([read(Some("12")).unwrap(), read(Some(" 24 ")).unwrap()], [12, 24]);
        for wrong in ["11", "25", "0", "-12", "một năm"] {
            let error = read(Some(wrong)).unwrap_err();
            assert!(error.contains("APP_CONTENT_RESTRICTION_TEXT_MONTHS"), "{error}");
        }
    }
}
