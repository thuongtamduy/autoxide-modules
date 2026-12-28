//! Ảnh sau một lượt gộp khách (`relocation_check.rs`). Liên kết file sang theo ID của bản ghi, nên ảnh của hồ sơ tác giả hay của SEO chuyên mục bị
//! bỏ lại vẫn tới, gắn vào một bản ghi không dùng nó. Gỡ chúng cần module `files`, không làm được trong transaction chép: một job, xếp cùng
//! transaction đó.
//!
//! - Hồ sơ hai bên cùng có, chuyên mục hai bên cùng có: đối chiếu như sau một lần sửa. Ảnh hồ sơ bị thay thì thôi mở được nếu không ai khác dùng,
//!   ảnh SEO bị thay thì chỉ gỡ liên kết.
//! - Hồ sơ mà khách nhận đã xoá theo yêu cầu: đóng đích danh ảnh, như lúc chính người đó đòi xoá (`HeldFiles::erase_photo`), dù bài khác còn đặt
//!   ảnh ấy hay người khác tải nó lên.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::held_files::HeldFiles;
use crate::terms_seo::TermSeoService;

/// Số bản ghi mỗi job.
const BATCH: usize = 200;

/// Ảnh phải xem lại sau một lượt gộp.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct SettleMerged {
    /// Hồ sơ không sang vì đã xoá theo yêu cầu, và ảnh của nó.
    #[serde(default)]
    pub erased: Vec<(Uuid, Option<Uuid>)>,
    #[serde(default)]
    pub authors: Vec<Uuid>,
    #[serde(default)]
    pub terms: Vec<Uuid>,
}

impl Job for SettleMerged {
    const KIND: &'static str = "content.settle_merged_images";
}

/// Xếp job cho `all`, trong transaction chép `receiving` của khách nhận `tenant`.
pub(crate) async fn queue(
    receiving: &TenantTx,
    tenant: &TenantContext,
    all: SettleMerged,
) -> Result<(), Error> {
    let SettleMerged { erased, authors, terms } = all;
    let erased = erased
        .chunks(BATCH)
        .map(|some| SettleMerged { erased: some.to_vec(), ..SettleMerged::default() });
    let authors = authors
        .chunks(BATCH)
        .map(|some| SettleMerged { authors: some.to_vec(), ..SettleMerged::default() });
    let terms = terms
        .chunks(BATCH)
        .map(|some| SettleMerged { terms: some.to_vec(), ..SettleMerged::default() });
    let jobs: Vec<SettleMerged> = erased.chain(authors).chain(terms).collect();
    for job in &jobs {
        let options = EnqueueOptions::default();
        JobQueue::new("content").enqueue(receiving, tenant, job, options).await?;
    }
    Ok(())
}

pub(crate) struct Settle {
    pub held: HeldFiles,
    pub terms: Arc<TermSeoService>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Settle {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let SettleMerged { erased, authors, terms } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        // Không có người gọi: gỡ liên kết không đòi quyền.
        let nobody = Principal::new(Uuid::nil(), Vec::<String>::new());
        for (id, photo) in erased {
            self.held.erase_photo(tenant, &nobody, id, photo).await?;
        }
        for id in authors {
            self.held.settle_photo(tenant, &nobody, id, &[]).await?;
        }
        for id in terms {
            self.terms.settle_images(tenant, &nobody, id).await?;
        }
        Ok(())
    }
}
