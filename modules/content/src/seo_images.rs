//! Ảnh chia sẻ và ảnh đại diện của mục: kiểm, gắn, gỡ file của module `files` (core). Luật ghi SEO, và vì sao gắn trước khi ghi: `seo.rs`.

use std::collections::HashSet;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::Entry;
use crate::seo::{
    FILE_NOT_FOUND, Seo, SeoRow, SeoService, file_not_found, files_unavailable, is_image,
    not_an_image, record_key,
};

impl SeoService {
    /// Kiểm các ảnh mới: có, người gọi được xem (luật của `files`), là ảnh raster. Báo mọi lỗi một lần.
    pub(crate) async fn check_images(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        fresh: &[(&'static str, Uuid)],
    ) -> Result<(), Error> {
        let files = self.files.as_ref().ok_or_else(files_unavailable)?;
        let mut problems = Vec::new();
        for (field, file_id) in fresh {
            match files.find(tenant, principal, *file_id).await {
                Ok(info) if is_image(&info.content_type) => {}
                Ok(_) => problems.push(not_an_image(field)),
                Err(error) if error.code() == FILE_NOT_FOUND => {
                    problems.push(file_not_found(field))
                }
                Err(error) => return Err(error),
            }
        }
        if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
    }

    /// Gắn các ảnh mới vào mục. File vừa bị xoá giữa lúc kiểm và lúc gắn: lỗi đầu vào như file không có.
    pub(crate) async fn attach(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        fresh: &[(&'static str, Uuid)],
    ) -> Result<(), Error> {
        let attachments = self.attachments.as_ref().ok_or_else(files_unavailable)?;
        let record = record_key(entry_id)?;
        for (field, file_id) in fresh {
            match attachments.attach(tenant, principal, &record, *file_id).await {
                Ok(_) => {}
                Err(error) if error.code() == FILE_NOT_FOUND => {
                    return Err(Error::validation(vec![file_not_found(field)]));
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Gỡ liên kết các file gắn vào mục `entry_id` mà bản nháp lẫn bản đã đăng không còn trỏ tới (mục đã xoá: gỡ hết).
    /// Chạy lại bao nhiêu lần cũng được. `principal`: ghi là người gỡ trong event của `files`.
    pub(crate) async fn reconcile(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
    ) -> Result<(), Error> {
        self.align(tenant, principal, entry_id, &[]).await
    }

    /// `unwritten`: file mà một lệnh ghi HỎNG vừa gắn; mục không còn thì chỉ gỡ chúng, không đóng.
    pub(crate) async fn align(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        unwritten: &[Uuid],
    ) -> Result<(), Error> {
        let Some(attachments) = self.attachments.as_ref() else { return Ok(()) };
        let record = record_key(entry_id)?;
        // Đọc liên kết TRƯỚC, dòng SEO SAU: lệnh sửa khác gắn ảnh rồi ghi xong giữa hai lần đọc thì lần đọc dòng thấy
        // ảnh đó đang dùng, không gỡ nhầm. (Gỡ từng file: file gắn sau lần đọc liên kết không bị gỡ theo.)
        let mut linked = crate::held_files::linked(attachments.as_ref(), tenant, &record).await?;
        if linked.is_empty() {
            return Ok(());
        }
        // `read_latest`: vừa ghi xong (cùng request hay event vừa tới) thì phải thấy bản mới nhất.
        let rows = tenant
            .db()
            .read_latest()
            .find::<SeoRow>()
            .filter(SeoRow::ENTRY_ID.eq(entry_id))
            .all()
            .await?;
        let used: HashSet<Uuid> =
            rows.iter().flat_map(|row| Seo::of(row).files().collect::<Vec<_>>()).collect();
        // Không còn dòng SEO nào thì mới phải hỏi mục còn không: đã xoá thì ảnh thôi công khai.
        let gone = rows.is_empty() && {
            let read = tenant.db().read_latest();
            !read.find::<Entry>().filter(Entry::ID.eq(entry_id)).exists().await?
        };
        let (attachments, closer) = (attachments.as_ref(), &self.closer);
        let link = crate::held_files::Link { attachments, closer, record: &record };
        if gone {
            link.undo(tenant, principal, &mut linked, unwritten).await?;
        }
        link.release(tenant, principal, linked, &used, gone).await
    }
}
