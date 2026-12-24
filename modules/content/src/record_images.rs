//! Ảnh của một bản ghi hiện ngay trên website (chuyên mục / thẻ `terms_seo.rs`, banner `banners_images.rs`): kiểm ảnh mới,
//! gắn file của module `files` (core) vào bản ghi, gỡ file không còn dùng. Cùng cách làm với ảnh SEO của bài (`seo.rs`).
//!
//! Trình tự một lệnh ghi: [`check`](RecordImages::check) và [`attach`](RecordImages::attach) ảnh MỚI trước transaction (file
//! đang được trỏ tới luôn có liên kết) → ghi → gắn lại ảnh mới (một lần đối chiếu chạy song song có thể vừa gỡ nó) →
//! [`reconcile`](RecordImages::reconcile). Event của chính bản ghi đối chiếu lần nữa, nên `files` lỗi thoáng qua không để lại
//! liên kết thừa mãi.

use std::collections::HashSet;
use std::sync::Arc;

use autoxide_files::api::{Attachments, Files, RecordKey};
use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::closing::Closer;
use crate::held_files;
use crate::seo;

/// Ảnh gửi lên: (tên trường trong request, ID file).
pub(crate) type FieldImage = (&'static str, Uuid);

/// Handle tới module `files` cho một loại bản ghi. `files` có thể vắng mặt (chương trình rút gọn, test): khi đó chỉ việc đặt
/// ảnh bị từ chối, phần còn lại của bản ghi vẫn ghi được.
pub(crate) struct RecordImages {
    /// Loại trong khoá liên kết (`content.banner`). Riêng cho mỗi tính năng: đối chiếu gỡ MỌI file gắn vào khoá mà bản ghi
    /// không dùng.
    kind: &'static str,
    files: Option<Arc<dyn Files>>,
    attachments: Option<Arc<dyn Attachments>>,
    closer: Closer,
}

/// Ảnh bản ghi đang dùng; `None`: bản ghi không còn.
pub(crate) type Used = Option<HashSet<Uuid>>;

impl RecordImages {
    pub(crate) fn new(
        kind: &'static str,
        files: Option<Arc<dyn Files>>,
        attachments: Option<Arc<dyn Attachments>>,
    ) -> Self {
        RecordImages { kind, files, attachments, closer: Closer::default() }
    }

    pub(crate) fn with_closer(mut self, closer: Closer) -> Self {
        self.closer = closer;
        self
    }

    /// Các ảnh mới: có, người gọi được xem (luật của `files`), là ảnh raster. Báo mọi lỗi một lần.
    pub(crate) async fn check(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        fresh: &[FieldImage],
    ) -> Result<(), Error> {
        if fresh.is_empty() {
            return Ok(());
        }
        let files = self.files.as_ref().ok_or_else(seo::files_unavailable)?;
        let mut problems: Vec<FieldError> = Vec::new();
        for (field, file_id) in fresh {
            match files.find(tenant, principal, *file_id).await {
                Ok(info) if seo::is_image(&info.content_type) => {}
                Ok(_) => problems.push(seo::not_an_image(field)),
                Err(error) if error.code() == seo::FILE_NOT_FOUND => {
                    problems.push(seo::file_not_found(field));
                }
                Err(error) => return Err(error),
            }
        }
        if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
    }

    /// Gắn các ảnh mới vào bản ghi `id`. File vừa bị xoá giữa lúc kiểm và lúc gắn: lỗi đầu vào như file không có.
    pub(crate) async fn attach(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        fresh: &[FieldImage],
    ) -> Result<(), Error> {
        if fresh.is_empty() {
            return Ok(());
        }
        let attachments = self.attachments.as_ref().ok_or_else(seo::files_unavailable)?;
        let record = RecordKey::new(self.kind, id)?;
        for (field, file_id) in fresh {
            match attachments.attach(tenant, principal, &record, *file_id).await {
                Ok(_) => {}
                Err(error) if error.code() == seo::FILE_NOT_FOUND => {
                    return Err(Error::validation(vec![seo::file_not_found(field)]));
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Gỡ các file gắn vào bản ghi `id` mà nó không còn dùng; bản ghi đã xoá thì gỡ hết và đóng chúng (`closing.rs`). Chạy lại bao
    /// nhiêu lần cũng được.
    ///
    /// `used` là future chứ không phải tập có sẵn: future của Rust chưa chạy cho tới khi `.await`, nên tập ảnh đang dùng được đọc
    /// SAU danh sách liên kết — lệnh khác gắn ảnh rồi ghi xong giữa hai lần đọc thì thấy ảnh đó đang dùng, không gỡ nhầm.
    pub(crate) async fn reconcile(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        used: impl Future<Output = Result<Used, Error>> + Send,
    ) -> Result<(), Error> {
        self.align(tenant, principal, id, &[], used).await
    }

    /// `unwritten`: file mà một lệnh ghi HỎNG vừa gắn.
    async fn align(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        unwritten: &[Uuid],
        used: impl Future<Output = Result<Used, Error>> + Send,
    ) -> Result<(), Error> {
        let Some(attachments) = self.attachments.as_deref() else { return Ok(()) };
        let record = RecordKey::new(self.kind, id)?;
        let mut linked = held_files::linked(attachments, tenant, &record).await?;
        if linked.is_empty() {
            return Ok(());
        }
        let used = used.await?;
        let gone = used.is_none();
        let link = held_files::Link { attachments, closer: &self.closer, record: &record };
        if gone {
            link.undo(tenant, principal, &mut linked, unwritten).await?;
        }
        link.release(tenant, principal, linked, &used.unwrap_or_default(), gone).await
    }

    /// Phần sau transaction của một lệnh ghi (thành công hay hỏng). Lỗi ở đây chỉ ghi log: lệnh đã xong (hay đã hỏng với
    /// lỗi của nó), và event của lệnh sẽ đối chiếu lại.
    pub(crate) async fn settle(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        fresh: &[FieldImage],
        written: bool,
        used: impl Future<Output = Result<Used, Error>> + Send,
    ) {
        if written && let Err(error) = self.attach(tenant, principal, id, fresh).await {
            tracing::warn!(kind = self.kind, id = %id, error = %error, "content: attaching the images again failed");
        }
        let unwritten: Vec<Uuid> = match written {
            true => Vec::new(),
            false => fresh.iter().map(|(_, file_id)| *file_id).collect(),
        };
        if let Err(error) = self.align(tenant, principal, id, &unwritten, used).await {
            tracing::warn!(kind = self.kind, id = %id, error = %error, "content: detaching unused images failed");
        }
    }
}
