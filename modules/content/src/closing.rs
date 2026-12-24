//! Đóng ảnh theo bản ghi (`autoxide_files::api::RecordFiles`): ảnh công khai mở được bằng địa chỉ riêng của nó, nên bỏ bài khỏi
//! website mà không đóng ảnh thì ai còn giữ địa chỉ vẫn xem được.
//!
//! | Bản ghi | Việc | Ảnh |
//! | --- | --- | --- |
//! | Mục | lưu trữ, bị ẩn vì lý do pháp lý | đóng tạm (`hide`) |
//! | Mục | khôi phục, gỡ ẩn, đăng lại — và không còn lý do nào khác để đóng | ảnh bài còn dùng mở lại như cũ (`show`) |
//! | Mục, tác giả, banner, chuyên mục / thẻ | xoá hẳn | đóng hẳn (`withdraw`) |
//! | Mục | gỡ về nháp | giữ nguyên (lý do: `docs/DECISIONS.md`) |
//!
//! File mà bản ghi khác (bài khác, module khác) còn để hiện thì không đóng: luật của core.
//!
//! **Không mất việc:** mỗi lần đổi trạng thái đóng / mở của mục xếp job [`SettleFiles`] CÙNG transaction, và gọi ngay sau commit để
//! ảnh đóng liền. Job chỉ mang ID: nó đọc mục như lúc nó chạy ([`Closer::settle`]), nên job tới muộn không mở lại ảnh của mục vừa bị
//! đóng. Xoá tác giả, banner, chuyên mục thì event của chính lệnh đó chạy lại phần này.
//!
//! **Đăng một mục đang đóng ảnh** (từ lưu trữ, hay gỡ ẩn kèm đăng bản đã sửa): đăng đòi mọi ảnh đang công khai, mà ảnh lại đang bị
//! đóng. [`Closer::open_draft`] mở đúng những ảnh của bản nháp ngay trước transaction đăng; không đăng được thì
//! [`Closer::close_again`] đóng lại.

use std::sync::Arc;

use autoxide_files::api::{RecordFiles, RecordKey, Which};
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{Entry, EntryListing};
use crate::images::{self, FilesApi};
use crate::publish::Published;
use crate::seo::SeoRow;
use crate::{body, held_files, publish, seo};

/// Số lượt thử của job: còn thử là ảnh phải đóng vẫn đang mở, nên thử lâu hơn job thường (core giãn dần giữa các lượt).
const MAX_ATTEMPTS: i32 = 20;

/// Mở ảnh để đăng mà sau chừng này mục vẫn phải đóng ảnh (tiến trình chết giữa chừng) thì job đóng lại.
const REOPENED_CHECK_AFTER: Duration = Duration::from_mins(5);

/// Job đưa ảnh của mục `entry_id` về đúng trạng thái của mục.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct SettleFiles {
    pub entry_id: Uuid,
    /// Lưới an toàn của một lần đăng đã mở các file này ([`Closer::open_draft`]): mục vẫn phải đóng mà không file nào còn mở thì không có
    /// gì phải làm. Rỗng: luôn làm.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub if_open: Vec<Uuid>,
}

impl Job for SettleFiles {
    const KIND: &'static str = "content.settle_entry_files";
}

/// Ảnh của mục có đang bị đóng không.
pub(crate) fn is_closed(status: &str, restricted: bool) -> bool {
    restricted || status == publish::ARCHIVED
}

/// Xếp job cho mục `entry_id` trong `transaction` của lệnh vừa đổi trạng thái đóng / mở hay xoá mục.
pub(crate) async fn queue(
    transaction: &TenantTx,
    tenant: &TenantContext,
    entry_id: Uuid,
) -> Result<(), Error> {
    let options = EnqueueOptions::default().max_attempts(MAX_ATTEMPTS);
    JobQueue::new("content")
        .enqueue(transaction, tenant, &SettleFiles { entry_id, if_open: Vec::new() }, options)
        .await?;
    Ok(())
}

/// Ảnh vừa được mở để đăng; không đăng được thì phải đóng lại.
#[derive(Debug, Default)]
pub(crate) struct Opened {
    pub(crate) files: Vec<Uuid>,
    /// Ảnh bản nháp cần mà vẫn không công khai: chưa ai công khai chúng. Để chúng ngoài lệnh đóng, không thì không ai công khai được nữa
    /// để đăng.
    private: Vec<Uuid>,
}

impl Opened {
    fn set_private(&mut self, wanted: &[Uuid]) {
        self.private = wanted.iter().filter(|id| !self.files.contains(id)).copied().collect();
    }
}

/// Handle tới việc đóng / mở file của core. `None` (test dựng service tay): không làm gì.
#[derive(Clone, Default)]
pub(crate) struct Closer {
    files: Option<RecordFiles>,
}

/// Hai khoá liên kết của một mục: ảnh trong thân bài, ảnh chia sẻ và đại diện.
fn keys(entry_id: Uuid) -> Result<[RecordKey; 2], Error> {
    Ok([held_files::body_key(entry_id)?, seo::record_key(entry_id)?])
}

/// Mục còn đó không, và ảnh của nó phải đóng không. Bản mới nhất: đọc bản sao trễ thì mở nhầm ảnh vừa phải đóng.
async fn closed(tenant: &TenantContext, entry_id: Uuid) -> Result<Option<bool>, Error> {
    let read = tenant.db().read_latest();
    let entry = read.find::<EntryListing>().filter(EntryListing::ID.eq(entry_id)).one().await?;
    Ok(entry.map(|entry| is_closed(&entry.status, entry.restricted)))
}

/// Ảnh mà bản nháp hay bản đã đăng của mục đang dùng, theo thứ tự của [`keys`].
async fn used(tenant: &TenantContext, entry_id: Uuid) -> Result<[Vec<Uuid>; 2], Error> {
    let read = tenant.db().read_latest();
    let draft = read.find::<Entry>().filter(Entry::ID.eq(entry_id)).one().await?;
    let live = read.find::<Published>().filter(Published::ENTRY_ID.eq(entry_id)).one().await?;
    let bodies = draft.iter().map(|row| &row.body).chain(live.iter().map(|row| &row.body));
    let seo = read.find::<SeoRow>().filter(SeoRow::ENTRY_ID.eq(entry_id)).all().await?;
    Ok([
        bodies.flat_map(|body| body::image_ids(body)).collect(),
        seo.iter().flat_map(|row| [row.og_file_id, row.featured_file_id]).flatten().collect(),
    ])
}

impl Closer {
    pub(crate) fn new(files: RecordFiles) -> Self {
        Closer { files: Some(files) }
    }

    /// Bản ghi `record` bỏ hẳn `which`: gỡ liên kết, và file không bản ghi nào khác giữ thì thôi công khai. `false`: không có
    /// core để gọi, người gọi tự gỡ liên kết.
    pub(crate) async fn withdraw(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        which: Which<'_>,
    ) -> Result<bool, Error> {
        let Some(files) = &self.files else { return Ok(false) };
        files.withdraw(tenant, actor, record, which).await?;
        Ok(true)
    }

    /// Đóng đích danh các file `only` gắn vào `record`, kể cả file bản ghi khác còn dùng hay bản ghi này chỉ mượn.
    pub(crate) async fn hide(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        only: &[Uuid],
    ) -> Result<(), Error> {
        let Some(files) = &self.files else { return Ok(()) };
        files.hide(tenant, actor, record, Which::Only(only)).await.map(drop)
    }

    /// Đưa ảnh của mục `entry_id` về đúng trạng thái của mục lúc này; trả các ảnh vừa đóng. Chạy lại bao nhiêu lần cũng được.
    pub(crate) async fn settle(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        entry_id: Uuid,
    ) -> Result<Vec<Uuid>, Error> {
        let mut stopped = Vec::new();
        let Some(files) = &self.files else { return Ok(stopped) };
        let keys = keys(entry_id)?;
        if closed(tenant, entry_id).await? == Some(false) {
            // Chỉ ảnh mục còn dùng: ảnh vừa bị bỏ khỏi bài vẫn gắn tới khi event gỡ nó, và nếu nó là phần vi phạm thì không được mở
            // lại giây nào. Gỡ một ảnh đang đóng là đóng hẳn nó (luật của core).
            for (key, used) in keys.iter().zip(used(tenant, entry_id).await?) {
                files.show(tenant, actor, key, Which::Only(&used)).await?;
            }
        }
        // Đọc lại sau khi mở: mục có thể vừa bị ẩn hay xoá giữa lúc đọc và lúc mở, mà lần đóng của lệnh đó đã chạy xong.
        match closed(tenant, entry_id).await? {
            Some(false) => {}
            Some(true) => {
                for key in &keys {
                    stopped.extend(files.hide(tenant, actor, key, Which::All).await?.stopped);
                }
            }
            None => {
                for key in &keys {
                    stopped.extend(files.withdraw(tenant, actor, key, Which::All).await?.stopped);
                }
            }
        }
        Ok(stopped)
    }

    /// Như [`settle`](Self::settle), ngay sau commit của lệnh đổi trạng thái. Lỗi chỉ ghi log: lệnh đã xong, và job xếp cùng
    /// transaction sẽ làm lại.
    pub(crate) async fn settle_now(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        entry_id: Uuid,
    ) -> Vec<Uuid> {
        self.settle(tenant, actor, entry_id).await.unwrap_or_else(|error| {
            tracing::warn!(entry_id = %entry_id, %error, "images of a content entry not settled; its job tries again");
            Vec::new()
        })
    }

    /// Mở các ảnh `wanted` của mục `entry_id` mà chính mục đang đóng, để đăng nó. Người gọi đã kiểm quyền đăng.
    pub(crate) async fn open_draft(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        entry_id: Uuid,
        wanted: &[Uuid],
    ) -> Result<Opened, Error> {
        let Some(files) = &self.files else { return Ok(Opened::default()) };
        // TRƯỚC khi mở: tiến trình chết bất cứ lúc nào sau đó thì job này đóng lại.
        let transaction = tenant.db().begin_write().await?;
        let options = EnqueueOptions::default()
            .run_at(Timestamp::now() + REOPENED_CHECK_AFTER)
            .max_attempts(MAX_ATTEMPTS);
        let job = SettleFiles { entry_id, if_open: wanted.to_vec() };
        JobQueue::new("content").enqueue(&transaction, tenant, &job, options).await?;
        transaction.commit().await?;
        let mut opened = Opened::default();
        for key in keys(entry_id)? {
            match files.show(tenant, actor, &key, Which::Only(wanted)).await {
                Ok(shown) => opened.files.extend(shown.reopened),
                Err(error) => {
                    opened.set_private(wanted);
                    self.close_again(tenant, actor, entry_id, &opened).await;
                    return Err(error);
                }
            }
        }
        opened.set_private(wanted);
        Ok(opened)
    }

    /// Đóng mọi ảnh của mục `entry_id`, trừ `private`: ảnh chưa ai công khai, bị giữ thì không ai công khai được nữa để đăng. Trong lúc đó
    /// mục hết phải đóng (lệnh khác vừa đăng) thì đưa ảnh về đúng trạng thái mới.
    ///
    /// `private` chỉ là lời đoán của người gọi: hai lần đăng chồng nhau thì lần sau thấy ảnh lần trước đã mở mà tưởng là chưa công khai. Câu
    /// trả lời của core mới chắc: thả ra mà ảnh mở lại, hay còn bị bản ghi khác giữ, thì nó không phải ảnh riêng tư và phải đóng lại.
    async fn close(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        entry_id: Uuid,
        private: &[Uuid],
    ) -> Result<(), Error> {
        let Some(files) = &self.files else { return Ok(()) };
        for key in &keys(entry_id)? {
            files.hide(tenant, actor, key, Which::All).await?;
            let shown = files.show(tenant, actor, key, Which::Only(private)).await?;
            let wrong = [shown.reopened, shown.still_hidden].concat();
            if !wrong.is_empty() {
                let private: Vec<Uuid> =
                    private.iter().filter(|id| !wrong.contains(id)).copied().collect();
                files.hide(tenant, actor, key, Which::All).await?;
                files.show(tenant, actor, key, Which::Only(&private)).await?;
            }
        }
        if closed(tenant, entry_id).await? != Some(true) {
            self.settle(tenant, actor, entry_id).await?;
        }
        Ok(())
    }

    /// Lệnh đăng đã chạy (được hay không) sau [`open_draft`](Self::open_draft): mục vẫn phải đóng ảnh thì đóng lại. Đóng cả mục chứ không
    /// nêu tên từng ảnh: nêu tên thì core giữ cả ảnh bài khác đang dùng, và bài đó không mở lại được.
    pub(crate) async fn close_again(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        entry_id: Uuid,
        opened: &Opened,
    ) {
        if opened.files.is_empty() && opened.private.is_empty() {
            return;
        }
        let closing = async {
            if closed(tenant, entry_id).await? == Some(true) {
                self.close(tenant, actor, entry_id, &opened.private).await?;
            }
            Ok::<_, Error>(())
        };
        if let Err(error) = closing.await {
            tracing::warn!(entry_id = %entry_id, %error, "images opened to publish a content entry not closed again yet; a job does it in a few minutes");
        }
    }

    /// Mục đang phải đóng ảnh thì đóng (ảnh vừa được gắn thêm), trả các ảnh vừa đóng; không thì không làm gì.
    pub(crate) async fn close_if_closed(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        entry_id: Uuid,
    ) -> Vec<Uuid> {
        match closed(tenant, entry_id).await {
            Ok(Some(false)) => Vec::new(),
            Ok(_) => self.settle_now(tenant, actor, entry_id).await,
            Err(error) => {
                tracing::warn!(entry_id = %entry_id, %error, "whether a content entry is hidden could not be read after attaching images");
                Vec::new()
            }
        }
    }
}

/// Chạy job [`SettleFiles`].
struct SettleFilesJob {
    closer: Closer,
    files: FilesApi,
}

/// Chạy cả khi khách chỉ đọc: đóng ảnh theo lệnh pháp lý có hạn luật đặt.
pub(crate) fn job(closer: Closer, files: FilesApi) -> JobRegistration {
    JobRegistration::new(SettleFiles::KIND, Arc::new(SettleFilesJob { closer, files }))
        .allowed_while_read_only()
}

#[autoxide_kernel::async_trait]
impl JobHandler for SettleFilesJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let input: SettleFiles =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let (actor, entry_id) = (Actor::system(), input.entry_id);
        if !input.if_open.is_empty() && closed(tenant, entry_id).await? == Some(true) {
            let wanted = input.if_open;
            let open = images::public_images(&self.files, tenant, wanted.iter().copied()).await?;
            if open.is_empty() {
                return Ok(());
            }
            let private: Vec<Uuid> =
                wanted.into_iter().filter(|id| !open.contains_key(id)).collect();
            return self.closer.close(tenant, actor, entry_id, &private).await;
        }
        self.closer.settle(tenant, actor, entry_id).await.map(drop)
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        tracing::error!(job_id = %job.id, error, "images of a content entry could not be closed or opened: run the job again (dead-letter queue)");
    }
}
