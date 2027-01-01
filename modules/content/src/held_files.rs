//! Giữ ảnh cho nội dung: gắn file của module `files` (core) vào bản ghi của module này, để ảnh thuộc về website chứ không
//! theo người tải lên. File KHÔNG gắn vào bản ghi nào thì bị xoá hẳn (kể cả đang công khai) khi tài khoản người tải lên
//! bị xoá — bài đang đăng mất ảnh, không khôi phục được.
//!
//! - Ảnh trong thân bài: khoá `content.entry_body:<id mục>`, theo thân bài nháp và bản đã đăng (phiên bản cũ không giữ
//!   ảnh, như SEO). Ảnh chia sẻ / đại diện có khoá riêng ở `seo.rs`, ảnh banner ở `banners_images.rs`.
//! - Ảnh chân dung tác giả: khoá `content.author:<id hồ sơ>`.
//!
//! Gắn SAU khi lệnh ghi đã commit và là "cố hết sức": `files` cho gắn file người gọi xem được (người tải lên, hay `files.manage`), và file
//! ĐANG CÔNG KHAI của người khác. Loại sau bài chỉ MƯỢN: người tải lên vẫn bỏ được, ẩn hay xoá bài không đóng nó, nhưng xoá tài khoản người
//! đó thì ảnh ở lại với bài. Ảnh còn riêng tư của người khác thì chưa gắn được: thử lại ở lần đăng (tay hay theo lịch), mà đăng thì đòi mọi ảnh
//! đang công khai (`images.rs`), nên bài đang đăng giữ được hết ảnh của nó. Gỡ thì theo event của chính
//! module (gửi lại khi hỏng), đọc liên kết TRƯỚC, nội dung SAU. Khe hẹp còn lại như SEO: lần đối chiếu của lệnh trước đọc
//! nội dung đúng trước khi lệnh sau thêm lại ảnh, rồi gỡ đúng sau lần gắn của lệnh sau — ảnh vẫn hiện, được giữ lại ở lần
//! đăng kế tiếp.
//!
//! Bỏ ảnh khỏi một bài còn đó là một lần sửa: chỉ gỡ liên kết, file vẫn công khai như người tải lên để. Bản ghi bị xoá thì ảnh thôi
//! công khai ([`release`], `closing.rs`); ảnh chân dung thì cả khi chỉ bị thay hay bỏ khỏi hồ sơ, vì nó là dữ liệu cá nhân.

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use autoxide_files::api::{Attachments, RecordKey, Which};
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::authors::Author;
use crate::body;
use crate::closing::Closer;
use crate::entity::Entry;
use crate::images::{self, FilesApi};
use crate::publish::Published;

/// Loại bản ghi trong khoá liên kết của ảnh thân bài.
pub(crate) const BODY_KIND: &str = "content.entry_body";
/// Loại bản ghi trong khoá liên kết của ảnh tác giả.
pub(crate) const AUTHOR_KIND: &str = "content.author";
/// Số file mỗi trang khi đọc liên kết của một bản ghi.
const PAGE: u32 = 100;
/// Số ảnh gắn tối đa mỗi lệnh ghi (mỗi ảnh một transaction của `files`): bài nhiều ảnh hơn thì gắn tiếp ở lần đăng sau.
const HOLD_MAX: usize = 200;
/// Số ảnh thử gắn tối đa mỗi lệnh ghi, kể cả ảnh người gọi không xem được (cũng tốn một transaction).
const TRY_MAX: usize = 400;

/// Khoá liên kết của ảnh trong thân bài của mục `entry_id`.
pub(crate) fn body_key(entry_id: Uuid) -> Result<RecordKey, Error> {
    RecordKey::new(BODY_KIND, entry_id)
}

/// Mọi file đang gắn vào `record` (trừ file trong thùng rác).
pub(crate) async fn linked(
    attachments: &dyn Attachments,
    tenant: &TenantContext,
    record: &RecordKey,
) -> Result<Vec<Uuid>, Error> {
    let mut linked = Vec::new();
    let mut page = PageRequest::first(PAGE, Order::Asc);
    loop {
        let found = attachments.list(tenant, record, &page).await?;
        let full = found.data.len() >= PAGE as usize;
        linked.extend(found.data.into_iter().map(|file| file.id));
        match linked.last() {
            Some(last) if full => page = PageRequest::first(PAGE, Order::Asc).after(*last),
            _ => return Ok(linked),
        }
    }
}

/// Handle tới module `files` để giữ ảnh; `files` vắng mặt thì mọi hàm không làm gì.
#[derive(Clone, Default)]
pub(crate) struct HeldFiles {
    attachments: Option<Arc<dyn Attachments>>,
    /// Để hỏi một ảnh còn công khai không ([`still_public`](Self::still_public)).
    files: FilesApi,
    closer: Closer,
}

/// Ảnh của một hồ sơ tác giả đã xoá mà file vẫn mở được ở địa chỉ công khai.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PublicPhoto {
    pub file_id: Uuid,
    pub url: String,
}

/// Ảnh có trong thân bài `body` mà chưa có trong `before`.
pub(crate) fn new_images(body: &str, before: Option<&str>) -> BTreeSet<Uuid> {
    let mut images: BTreeSet<Uuid> = body::image_ids(body).into_iter().collect();
    for old in before.map(body::image_ids).unwrap_or_default() {
        images.remove(&old);
    }
    images
}

impl HeldFiles {
    pub(crate) fn new(attachments: Option<Arc<dyn Attachments>>, files: FilesApi) -> Self {
        HeldFiles { attachments, files, closer: Closer::default() }
    }

    pub(crate) fn with_closer(mut self, closer: Closer) -> Self {
        self.closer = closer;
        self
    }

    pub(crate) fn closer(&self) -> &Closer {
        &self.closer
    }

    /// Ảnh `photo` có đang mở được ở địa chỉ công khai không. Hồ sơ tác giả bị xoá thì ảnh gắn vào nó đã được đóng
    /// ([`drop_photo`](Self::drop_photo)); còn mở là ảnh bản ghi khác đang dùng, hay ảnh của người khác mà hồ sơ chỉ mượn — phải nói cho người xoá biết để họ
    /// tự gỡ.
    pub(crate) async fn still_public(
        &self,
        tenant: &TenantContext,
        photo: Option<Uuid>,
    ) -> Result<Option<PublicPhoto>, Error> {
        let Some(file_id) = photo else { return Ok(None) };
        // Địa chỉ có thể đọc từ bản sao trễ, còn "đang mở không" thì phải theo lần đóng vừa xong.
        if images::public_now(&self.files, tenant, [file_id]).await?.is_empty() {
            return Ok(None);
        }
        let mut urls = images::public_images(&self.files, tenant, [file_id]).await?;
        Ok(urls.remove(&file_id).map(|image| PublicPhoto { file_id, url: image.url }))
    }

    /// Giữ ảnh của thân bài `body` vừa ghi (đã commit) vào mục `entry_id`. `before`: thân bài ngay trước lệnh sửa — chỉ
    /// thử ảnh MỚI thêm, không thử lại ở mỗi lần lưu những ảnh người viết vốn không gắn được; `None` (tạo, đăng): mọi ảnh
    /// chưa gắn. Không bao giờ làm hỏng lệnh đã xong. Trả các ảnh vừa bị đóng, khi mục đang phải đóng ảnh.
    pub(crate) async fn hold_body(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        body: &str,
        before: Option<&str>,
    ) -> Vec<Uuid> {
        let wanted = new_images(body, before);
        self.hold_images(tenant, principal, entry_id, wanted, before.is_none()).await
    }

    /// Như [`hold_body`](Self::hold_body), với các ảnh đã tính sẵn (`new_images`). `whole`: `wanted` là mọi ảnh của thân bài, không phải chỉ ảnh
    /// vừa thêm.
    pub(crate) async fn hold_images(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        wanted: BTreeSet<Uuid>,
        whole: bool,
    ) -> Vec<Uuid> {
        let mut stopped = Vec::new();
        let result = match self.hold(tenant, principal, BODY_KIND, entry_id, wanted).await {
            // Mục có thể vừa bị sửa / xoá tiếp trong lúc gắn, và event của việc đó đã đối chiếu xong: tự đối chiếu lại.
            Ok(held) if !held.is_empty() => {
                let settled = self.settle_body(tenant, principal, entry_id, &held).await;
                // Vừa đăng mà mục đã bị ẩn / lưu trữ: lần đóng của lệnh đó chạy trước khi ảnh này được gắn. (Sửa nháp của một mục
                // đang đóng thì không: ảnh mới còn riêng tư mà bị giữ thì không ai công khai nó để đăng được.)
                if whole {
                    let actor = Actor::from(principal);
                    stopped = self.closer.close_if_closed(tenant, actor, entry_id).await;
                }
                settled
            }
            other => other.map(drop),
        };
        log(result, entry_id);
        stopped
    }

    /// Giữ ảnh `photo` vừa ghi (đã commit) cho hồ sơ tác giả `author_id`.
    pub(crate) async fn hold_photo(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        author_id: Uuid,
        photo: Option<Uuid>,
    ) {
        let wanted = photo.into_iter().collect();
        let result = match self.hold(tenant, principal, AUTHOR_KIND, author_id, wanted).await {
            Ok(held) if !held.is_empty() => {
                self.settle_photo(tenant, principal, author_id, &held).await
            }
            other => other.map(drop),
        };
        log(result, author_id);
    }

    /// Gỡ ảnh gắn vào mục `entry_id` mà thân bài nháp lẫn bản đã đăng không còn dùng (mục đã xoá: gỡ hết). `fresh`:
    /// file vừa gắn, có thể chưa thấy trong danh sách liên kết (đọc từ bản sao trễ). Chạy lại bao nhiêu lần cũng được.
    pub(crate) async fn settle_body(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        fresh: &[Uuid],
    ) -> Result<(), Error> {
        let Some(attachments) = &self.attachments else { return Ok(()) };
        let record = body_key(entry_id)?;
        let mut linked = linked(attachments.as_ref(), tenant, &record).await?;
        linked.extend(fresh.iter().filter(|id| !linked.contains(id)).copied().collect::<Vec<_>>());
        if linked.is_empty() {
            return Ok(());
        }
        let read = tenant.db().read_latest();
        let draft = read.find::<Entry>().filter(Entry::ID.eq(entry_id)).one().await?;
        let live = read.find::<Published>().filter(Published::ENTRY_ID.eq(entry_id)).one().await?;
        let gone = draft.is_none();
        let bodies = draft.iter().map(|row| &row.body).chain(live.iter().map(|row| &row.body));
        let used: HashSet<Uuid> = bodies.flat_map(|body| body::image_ids(body)).collect();
        let link =
            Link { attachments: attachments.as_ref(), closer: &self.closer, record: &record };
        link.release(tenant, principal, linked, &used, gone).await
    }

    /// Như [`settle_body`](Self::settle_body) cho ảnh của hồ sơ tác giả `author_id`.
    pub(crate) async fn settle_photo(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        author_id: Uuid,
        fresh: &[Uuid],
    ) -> Result<(), Error> {
        let Some(attachments) = &self.attachments else { return Ok(()) };
        let record = RecordKey::new(AUTHOR_KIND, author_id)?;
        let mut linked = linked(attachments.as_ref(), tenant, &record).await?;
        linked.extend(fresh.iter().filter(|id| !linked.contains(id)).copied().collect::<Vec<_>>());
        if linked.is_empty() {
            return Ok(());
        }
        let read = tenant.db().read_latest();
        let author = read.find::<Author>().filter(Author::ID.eq(author_id)).one().await?;
        let used = author.and_then(|author| author.photo_file_id).into_iter().collect();
        let link =
            Link { attachments: attachments.as_ref(), closer: &self.closer, record: &record };
        link.release(tenant, principal, linked, &used, true).await
    }

    /// Hồ sơ tác giả `author_id` bị xoá: đóng ảnh gắn vào nó. Người đó đòi xoá dữ liệu thì gọi TRƯỚC khi xoá hồ sơ: hỏng giữa chừng
    /// thì hồ sơ còn đó và cả việc được chạy lại; làm sau thì không còn gì nhớ tới liên kết. File mà người tải lên cũng đã bị xoá thì
    /// `files` cho vào thùng rác.
    pub(crate) async fn drop_photo(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        author_id: Uuid,
    ) -> Result<(), Error> {
        let record = RecordKey::new(AUTHOR_KIND, author_id)?;
        self.closer.withdraw(tenant, Actor::from(principal), &record, Which::All).await.map(drop)
    }

    /// Như [`drop_photo`](Self::drop_photo), khi CHÍNH người trong ảnh `photo` đòi xoá dữ liệu hay tài khoản của họ bị xoá: đóng đích danh ảnh, dù
    /// hồ sơ chỉ mượn nó hay bản ghi khác còn dùng nó. Ảnh chưa gắn (hồ sơ có từ trước) thì gắn trước, vì core chỉ đóng file của bản ghi.
    pub(crate) async fn erase_photo(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        author_id: Uuid,
        photo: Option<Uuid>,
    ) -> Result<(), Error> {
        if let Some(photo) = photo {
            let record = RecordKey::new(AUTHOR_KIND, author_id)?;
            self.hold(tenant, principal, AUTHOR_KIND, author_id, [photo].into()).await?;
            self.closer.hide(tenant, Actor::from(principal), &record, &[photo]).await?;
        }
        self.drop_photo(tenant, principal, author_id).await
    }

    /// Gắn những file trong `wanted` vào bản ghi, trả các file đã gắn. Không hỏi trước file nào đã gắn: gắn lại vô hại, và
    /// một lần đối chiếu đang chạy có thể sắp gỡ nó.
    async fn hold(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        id: Uuid,
        wanted: BTreeSet<Uuid>,
    ) -> Result<Vec<Uuid>, Error> {
        let mut held = Vec::new();
        let Some(attachments) = &self.attachments else { return Ok(held) };
        let record = RecordKey::new(kind, id)?;
        for file_id in wanted.into_iter().take(TRY_MAX) {
            if held.len() >= HOLD_MAX {
                break;
            }
            match attachments.attach(tenant, principal, &record, file_id).await {
                Ok(_) => held.push(file_id),
                // File không có, hay còn riêng tư mà người gọi không xem được (người không có quyền nào của `files` thì là 403): bỏ qua
                // ảnh này. Ảnh sau vẫn thử: nó có thể đang công khai.
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::NotFound | ErrorKind::Forbidden | ErrorKind::Unauthenticated
                    ) =>
                {
                    tracing::debug!(record = %record, file_id = %file_id, code = error.code(), "content image not held");
                }
                Err(error) => return Err(error),
            }
        }
        Ok(held)
    }
}

/// Liên kết file của một bản ghi, và cách bỏ chúng.
pub(crate) struct Link<'a> {
    pub attachments: &'a dyn Attachments,
    pub closer: &'a Closer,
    pub record: &'a RecordKey,
}

impl Link<'_> {
    /// Lệnh ghi hỏng mà bản ghi không có: gỡ các file `fresh` lệnh đó vừa gắn, KHÔNG đóng chúng — bản ghi chưa từng hiện chúng, và chúng
    /// có thể đang hiện ở nơi khác của website mà không gắn. Bỏ chúng khỏi `linked`.
    pub(crate) async fn undo(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        linked: &mut Vec<Uuid>,
        fresh: &[Uuid],
    ) -> Result<(), Error> {
        for file_id in linked.extract_if(.., |id| fresh.contains(id)) {
            self.attachments.detach(tenant, principal, self.record, file_id).await?;
        }
        Ok(())
    }

    /// Gỡ các file trong `linked` không nằm trong `used`. `close`: chúng cũng thôi công khai (bản ghi đã xoá), trừ file bản ghi khác
    /// còn giữ.
    pub(crate) async fn release(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        linked: Vec<Uuid>,
        used: &HashSet<Uuid>,
        close: bool,
    ) -> Result<(), Error> {
        let unused: Vec<Uuid> = linked.into_iter().filter(|id| !used.contains(id)).collect();
        if unused.is_empty() {
            return Ok(());
        }
        let (actor, which) = (Actor::from(principal), Which::Only(&unused));
        if close && self.closer.withdraw(tenant, actor, self.record, which).await? {
            return Ok(());
        }
        for file_id in unused {
            self.attachments.detach(tenant, principal, self.record, file_id).await?;
        }
        Ok(())
    }
}

fn log(result: Result<(), Error>, id: Uuid) {
    if let Err(error) = result {
        tracing::warn!(id = %id, error = %error, "content: holding images failed; the next write tries again");
    }
}
