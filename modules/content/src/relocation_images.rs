//! Ảnh sau một lượt gộp khách (`relocation_check.rs`). Liên kết file sang theo ID của bản ghi, nên ảnh của hồ sơ tác giả hay của SEO chuyên mục bị
//! bỏ lại vẫn tới, gắn vào một bản ghi không dùng nó. Gỡ chúng cần module `files`, không làm được trong transaction chép: một job, xếp cùng
//! transaction đó, đối chiếu từng bản ghi như sau một lần sửa: ảnh của hồ sơ không còn thì thôi mở được, ảnh SEO bị thay thì chỉ gỡ liên kết.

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

/// Đối chiếu ảnh của các hồ sơ tác giả `authors` và các chuyên mục / thẻ `terms` với thứ khách đang giữ.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct SettleMerged {
    #[serde(default)]
    authors: Vec<Uuid>,
    #[serde(default)]
    terms: Vec<Uuid>,
}

impl Job for SettleMerged {
    const KIND: &'static str = "content.settle_merged_images";
}

/// Xếp job trong transaction chép `receiving` của khách nhận `tenant`.
pub(crate) async fn queue(
    receiving: &TenantTx,
    tenant: &TenantContext,
    authors: Vec<Uuid>,
    terms: Vec<Uuid>,
) -> Result<(), Error> {
    let authors = authors
        .chunks(BATCH)
        .map(|some| SettleMerged { authors: some.to_vec(), ..SettleMerged::default() });
    let terms = terms
        .chunks(BATCH)
        .map(|some| SettleMerged { terms: some.to_vec(), ..SettleMerged::default() });
    let jobs: Vec<SettleMerged> = authors.chain(terms).collect();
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
        let SettleMerged { authors, terms } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        // Không có người gọi: gỡ liên kết không đòi quyền.
        let nobody = Principal::new(Uuid::nil(), Vec::<String>::new());
        for id in authors {
            self.held.settle_photo(tenant, &nobody, id, &[]).await?;
        }
        for id in terms {
            self.terms.settle_images(tenant, &nobody, id).await?;
        }
        Ok(())
    }
}
