//! Tính lại dữ liệu mà danh sách công khai dựa vào (khoá tìm, `price_spans.rs`) khi thứ đổi không nằm trong sản phẩm: đổi tên thương hiệu,
//! đổi từ đồng nghĩa, chuyển nút trong cây tổ chức, tách / gộp khách. Một lệnh như vậy có thể chạm hàng chục nghìn sản phẩm nên không làm
//! trong chính nó; tới khi job xong thì chỉ ô tìm, thứ tự, bộ lọc giá và hai đầu giá chưa theo kịp; giá của từng sản phẩm luôn đúng.
//!
//! Mỗi thay đổi xếp HAI lượt: ngay, và sau [`SETTLED`]. Một lệnh ghi sản phẩm đang dở có thể đã đọc từ đồng nghĩa (hay cây tổ chức) cũ mà lượt đầu
//! chưa thấy chữ nó ghi; trên PostgreSQL hai bên không chờ nhau, không có lượt sau thì sản phẩm ấy sai mãi. Không khoá ở đường ghi sản phẩm: khoá
//! chung cả khách làm mọi lệnh ghi xếp hàng.
//!
//! Job tính lại TỪ dữ liệu gốc nên chạy hai lần, hai job cùng lúc, hay chạy tiếp sau sự cố đều ra cùng kết quả.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::db::{Cond, Executor, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{shares, sync_with, synonyms};
use crate::entity::{Brand, Product, ProductText};
use crate::price_spans;
use crate::products::assemble;

/// Event của module `organizations` (core).
pub(crate) const UNIT_MOVED: &str = "organizations.unit_moved";

/// Số sản phẩm mỗi transaction: đủ nhỏ để lệnh sửa sản phẩm không phải chờ lâu.
const BATCH: u64 = 50;
/// Số lượt mỗi lần chạy; còn nữa thì xếp job chạy tiếp, để job dài không giữ mãi một chỗ.
const ROUNDS: usize = 40;

/// Tới lúc này thì mọi lệnh ghi bắt đầu trước thay đổi đã xong: request và một lô nhập file đều có trần thời gian ngắn hơn nhiều.
const SETTLED: Duration = Duration::from_mins(10);

/// Những sản phẩm phải tính lại.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Which {
    All,
    /// Của một thương hiệu.
    Brand(Uuid),
    /// Đang tìm được bằng một trong các cụm từ này (`word_key`).
    Terms(Vec<String>),
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RefreshLists {
    which: Which,
    /// Sản phẩm cuối đã xong.
    after: Option<Uuid>,
}

impl Job for RefreshLists {
    const KIND: &'static str = "catalog.refresh_lists";
}

#[derive(Clone)]
pub(crate) struct Refresher(JobQueue);

impl Refresher {
    pub(crate) fn new(jobs: JobQueue) -> Self {
        Refresher(jobs)
    }

    /// Xếp việc tính lại, cùng transaction với thay đổi. Không gộp với job đang chờ: job đang chạy có thể đã đi qua sản phẩm vừa đổi.
    pub(crate) async fn enqueue<C: Executor>(
        &self,
        transaction: &C,
        tenant: &TenantContext,
        which: Which,
    ) -> Result<(), Error> {
        let job = RefreshLists { which, after: None };
        self.0.enqueue(transaction, tenant, &job, EnqueueOptions::default()).await?;
        let later = EnqueueOptions::default().run_at(Timestamp::now() + SETTLED);
        self.0.enqueue(transaction, tenant, &job, later).await?;
        Ok(())
    }

    async fn run(&self, tenant: &TenantContext, job: RefreshLists) -> Result<(), Error> {
        let RefreshLists { which, mut after } = job;
        for _ in 0..ROUNDS {
            let batch = || refresh_some(tenant, &which, after);
            match tenant.db().write_with_retry(batch).await? {
                Some(last) => after = Some(last),
                None => return Ok(()),
            }
        }
        let transaction = tenant.db().begin_write().await?;
        let rest = RefreshLists { which, after };
        self.0.enqueue(&transaction, tenant, &rest, EnqueueOptions::default()).await?;
        transaction.commit().await
    }
}

/// Một lượt, trong transaction của nó. Trả sản phẩm cuối của lượt; `None`: không còn gì.
async fn refresh_some(
    tenant: &TenantContext,
    which: &Which,
    after: Option<Uuid>,
) -> Result<Option<Uuid>, Error> {
    let transaction = tenant.db().begin_write().await?;
    let wanted = match which {
        Which::All => Cond::all(),
        Which::Brand(id) => Product::BRAND_ID.eq(Some(*id)),
        Which::Terms(terms) => {
            let found = terms.iter().map(|term| ProductText::SEARCH_FOLDED.contains_verbatim(term));
            let texts = transaction.sub(ProductText::PRODUCT_ID);
            Product::ID.in_sub(texts.filter(found.fold(Cond::any(), Cond::with)))
        }
    };
    // Khoá theo thứ tự ID, như mọi lệnh sửa nhiều sản phẩm. Cả bản nháp: khoá tìm của nó phải đúng từ lúc mở bán.
    let mut find = transaction.find::<Product>().filter(wanted);
    if let Some(after) = after {
        find = find.filter(Product::ID.gt(after));
    }
    let products = find.order_asc(Product::ID).limit(BATCH).for_update().all().await?;
    let Some(last) = products.last().map(|product| product.id) else {
        transaction.rollback().await?;
        return Ok(None);
    };
    let ids: Vec<Uuid> = products.iter().map(|product| product.id).collect();
    let brands = products.iter().filter_map(|product| product.brand_id);
    let brands = transaction.find::<Brand>().filter(Brand::ID.is_in(brands)).all().await?;
    let brands: HashMap<Uuid, Brand> = brands.into_iter().map(|brand| (brand.id, brand)).collect();
    // (thương hiệu, nút) → sản phẩm ở nút đó có thấy nó không: vài cặp cho cả lượt.
    let mut shared: HashMap<(Uuid, Uuid), bool> = HashMap::new();
    let synonyms = synonyms::load(&transaction).await?;
    for mut full in assemble(&transaction, products).await? {
        let org = full.product.org_id;
        let mut brand = full.product.brand_id.and_then(|id| brands.get(&id));
        if let Some(found) = brand {
            let seen = match shared.get(&(found.id, org)) {
                Some(seen) => *seen,
                None => shares(&transaction, tenant, found, org).await?,
            };
            shared.insert((found.id, org), seen);
            brand = brand.filter(|_| seen);
        }
        let brand = brand.map(|brand| brand.name.as_str());
        sync_with(&transaction, &mut full, brand, &synonyms).await?;
    }
    if *which == Which::All {
        price_spans::sync(&transaction, tenant, &ids, Timestamp::now()).await?;
    }
    transaction.commit().await?;
    Ok(Some(last))
}

pub(super) fn registration(refresher: Refresher) -> JobRegistration {
    JobRegistration::new(RefreshLists::KIND, Arc::new(Handler(refresher)))
        .timeout(std::time::Duration::from_secs(600))
}

struct Handler(Refresher);

#[autoxide_kernel::async_trait]
impl JobHandler for Handler {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload = serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job.tenant.as_ref();
        let tenant = tenant.ok_or_else(|| Error::internal("a refresh belongs to one tenant"))?;
        self.0.run(tenant, payload).await
    }
}

/// Nghe tách / gộp khách (ở khách nhận dữ liệu) và chuyển nút: giá ở một nút tuỳ các nút trên nó, thương hiệu một sản phẩm thấy cũng vậy.
pub(super) struct Moved(pub Refresher);

#[autoxide_kernel::async_trait]
impl EventHandler for Moved {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let transaction = event.tenant.db().begin_write().await?;
        self.0.enqueue(&transaction, &event.tenant, Which::All).await?;
        transaction.commit().await
    }
}
