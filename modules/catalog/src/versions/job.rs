//! Job xét lại bản đã đăng của các sản phẩm khi thứ nằm NGOÀI chúng mà trang của chúng hiện thì đổi. Nó đọc theo lô, chỉ khoá và ghi sản phẩm
//! nào thật sự khác bản đang ghi. Ghi thời điểm là lúc lệnh đó chạy ([`KeepVersions::since`]), không phải lúc job tới lượt.
//!
//! Hai lần đổi liền nhau trước khi job kịp chạy thì chỉ bản sau được ghi: `docs/DECISIONS.md`.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::db::{Cond, Executor, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::entity::Version;
use super::{keep, snapshot};
use crate::attributes::entity::AttributeValue;
use crate::attributes::values;
use crate::bundles;
use crate::bundles::BundleItem;
use crate::config::Shops;
use crate::digital::DigitalFile;
use crate::entity::{Product, Variant};
use crate::options::to_json;
use crate::products::{ProductFull, assemble, assemble_one};
use crate::restrictions::entity::TargetKind;

// Test chạy với lô nhỏ, để phần nối tiếp được chạy thật.
const BATCH: u64 = if cfg!(test) { 2 } else { 50 };
const ROUNDS: usize = if cfg!(test) { 2 } else { 40 };

/// Sản phẩm nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Which {
    All,
    Brand(Uuid),
    Attribute(Uuid),
    /// Các combo có biến thể của sản phẩm này.
    BundlesWith(Uuid),
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct KeepVersions {
    which: Which,
    /// Lúc thứ kia đổi.
    since: Timestamp,
    /// Sản phẩm cuối đã xét.
    after: Uuid,
}

impl Job for KeepVersions {
    const KIND: &'static str = "catalog.keep_versions";
}

/// Xếp việc xét lại, cùng transaction với thay đổi. Không gộp với job đang chờ: job đang chạy có thể đã đi qua sản phẩm vừa đổi.
pub(crate) async fn enqueue<C: Executor>(
    transaction: &C,
    tenant: &TenantContext,
    which: Which,
) -> Result<(), Error> {
    let job = KeepVersions { which, since: Timestamp::now(), after: Uuid::nil() };
    JobQueue::new("catalog").enqueue(transaction, tenant, &job, EnqueueOptions::default()).await?;
    Ok(())
}

/// Xếp việc xét lại các combo có biến thể của sản phẩm `part`, mà trang vừa đổi lúc `since`. Không có combo nào thì không xếp.
pub(super) async fn enqueue_bundles_with(
    transaction: &TenantTx,
    tenant: &TenantContext,
    part: Uuid,
    since: Timestamp,
) -> Result<(), Error> {
    let own = transaction.sub(Variant::ID).filter(Variant::PRODUCT_ID.eq(part));
    let find = transaction.find::<BundleItem>().filter(BundleItem::COMPONENT_ID.in_sub(own));
    if !find.exists().await? {
        return Ok(());
    }
    let job = KeepVersions { which: Which::BundlesWith(part), since, after: Uuid::nil() };
    JobQueue::new("catalog").enqueue(transaction, tenant, &job, EnqueueOptions::default()).await?;
    Ok(())
}

/// Như [`enqueue`] cho mọi sản phẩm, chạy vào lúc `at`; `key`: đã xếp thì không xếp nữa. Nhãn mới có hiệu lực từ `at`.
pub(crate) async fn enqueue_all_at<C: Executor>(
    transaction: &C,
    tenant: &TenantContext,
    at: Timestamp,
    key: String,
) -> Result<(), Error> {
    let job = KeepVersions { which: Which::All, since: at, after: Uuid::nil() };
    let options = EnqueueOptions::default().run_at(at).unique_key(key);
    JobQueue::new("catalog").enqueue(transaction, tenant, &job, options).await?;
    Ok(())
}

pub(super) struct Keeper {
    pub shops: Shops,
}

pub(super) fn registration(keeper: Arc<Keeper>) -> JobRegistration {
    // Cả khi khách chỉ đọc: website của họ vẫn hiện.
    JobRegistration::new(KeepVersions::KIND, keeper)
        .timeout(std::time::Duration::from_secs(600))
        .allowed_while_read_only()
}

#[autoxide_kernel::async_trait]
impl JobHandler for Keeper {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let KeepVersions { which, since, mut after } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job.tenant.as_ref();
        let tenant = tenant.ok_or_else(|| Error::internal("versions belong to one tenant"))?;
        let mut failed = 0;
        let mut finished = false;
        for _ in 0..ROUNDS {
            let ids = Self::next(tenant, which, after).await?;
            let Some(last) = ids.last().copied() else {
                finished = true;
                break;
            };
            if let Err(error) = self.some(tenant, since, ids.clone()).await {
                // Một sản phẩm có dữ liệu hỏng không được giữ các sản phẩm khác lại.
                tracing::warn!(%error, "keeping the published versions of a batch failed; its products are taken one by one");
                for id in ids {
                    if let Err(error) = self.some(tenant, since, vec![id]).await {
                        failed += 1;
                        tracing::error!(product_id = %id, %error, "keeping the published version of a product failed");
                    }
                }
            }
            after = last;
        }
        let failure =
            || Error::internal(format!("the versions of {failed} products could not be kept"));
        if finished {
            return if failed > 0 { Err(failure()) } else { Ok(()) };
        }
        let transaction = tenant.db().begin_write().await?;
        let rest = KeepVersions { which, since, after };
        // Khoá để một lượt chạy lại sau sự cố không sinh chuỗi thứ hai.
        let options = EnqueueOptions::default().unique_key(format!("{which:?}:{since}:{after}"));
        JobQueue::new("catalog").enqueue(&transaction, tenant, &rest, options).await?;
        transaction.commit().await?;
        if failed > 0 { Err(failure()) } else { Ok(()) }
    }
}

impl Keeper {
    /// ID một lô sau `after`; rỗng: không còn gì.
    async fn next(tenant: &TenantContext, which: Which, after: Uuid) -> Result<Vec<Uuid>, Error> {
        let transaction = tenant.db().read_latest();
        let wanted = match which {
            Which::All => Cond::all(),
            Which::Brand(id) => Product::BRAND_ID.eq(Some(id)),
            Which::Attribute(id) => {
                let having = transaction.sub(AttributeValue::PRODUCT_ID);
                Product::ID.in_sub(having.filter(AttributeValue::ATTRIBUTE_ID.eq(id)))
            }
            Which::BundlesWith(id) => {
                let own = transaction.sub(Variant::ID).filter(Variant::PRODUCT_ID.eq(id));
                let having = transaction.sub(BundleItem::PRODUCT_ID);
                Product::ID.in_sub(having.filter(BundleItem::COMPONENT_ID.in_sub(own)))
            }
        };
        let shown = Product::FIRST_ACTIVE_AT.is_not_null();
        let find = transaction.find::<Product>().filter(shown).filter(wanted);
        let find = find.filter(Product::ID.gt(after)).order_asc(Product::ID).limit(BATCH);
        let rows = find.select((Product::ID,)).all().await?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    /// Xét các sản phẩm `ids`, ghi bản mới cho cái nào khác bản đang ghi.
    async fn some(
        &self,
        tenant: &TenantContext,
        since: Timestamp,
        ids: Vec<Uuid>,
    ) -> Result<(), Error> {
        let shop = self.shops.of(tenant).await?;
        // Transaction ghi vì `snapshot` có thể phải thêm một tên người đứng tên giấy tờ; bình thường không ghi gì.
        let transaction = tenant.db().begin_write().await?;
        let find = transaction.find::<Product>().filter(Product::ID.is_in(ids.clone()));
        let rows = find.order_asc(Product::ID).all().await?;
        let mut products = assemble(&transaction, rows).await?;
        let mut attributes = values::of_products(&transaction, ids.clone()).await?;
        let find = transaction.find::<DigitalFile>();
        let files = find.filter(DigitalFile::PRODUCT_ID.is_in(ids.iter().copied()));
        let mut files = files.order_asc(DigitalFile::ID).all().await?;
        for full in &mut products {
            full.digital =
                files.extract_if(.., |file| file.product_id == full.product.id).collect();
            full.attributes = attributes.remove(&full.product.id).unwrap_or_default();
            full.components = bundles::of_product(&transaction, &full.product).await?;
        }
        let taken = snapshot::products(&transaction, tenant, &shop, &products).await?;
        let find = transaction.find::<Version>().filter(Version::TARGET_ID.is_in(ids.clone()));
        let current = find.filter(Version::SHOWN_TO.is_null()).all().await?;
        let current: HashMap<Uuid, Version> =
            current.into_iter().map(|row| (row.target_id, row)).collect();
        let mut stale = Vec::new();
        for (id, (label, content)) in taken {
            let (label, content) = (to_json(&label)?, to_json(&content)?);
            let same = current
                .get(&id)
                .is_some_and(|row| row.label == label && row.content.as_ref() == Some(&content));
            if !same {
                stale.push(id);
            }
        }
        transaction.rollback().await?;
        stale.sort_unstable();
        for id in stale {
            let attempt = || self.one(tenant, id, since);
            tenant.db().write_with_retry(attempt).await?;
        }
        Ok(())
    }

    /// Khoá sản phẩm `id`, tính lại, ghi bản mới khi vẫn khác.
    async fn one(&self, tenant: &TenantContext, id: Uuid, since: Timestamp) -> Result<(), Error> {
        let shop = self.shops.of(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        let find = transaction.find::<Product>().filter(Product::ID.eq(id)).for_update();
        let Some(product) = find.one().await? else { return transaction.rollback().await };
        let full: ProductFull = assemble_one(&transaction, product).await?;
        let one = std::slice::from_ref(&full);
        if let Some((label, content)) =
            snapshot::products(&transaction, tenant, &shop, one).await?.remove(&id)
        {
            let target = (TargetKind::Product, id, full.product.org_id);
            let json = (to_json(&label)?, to_json(&content)?);
            keep(&transaction, tenant, target, json, since).await?;
        }
        transaction.commit().await
    }
}

/// Nghe tách / gộp khách (ở khách nhận dữ liệu) và nút dời chỗ trong cây.
pub(super) struct Moved;

#[autoxide_kernel::async_trait]
impl EventHandler for Moved {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let transaction = event.tenant.db().begin_write().await?;
        enqueue(&transaction, &event.tenant, Which::All).await?;
        transaction.commit().await
    }
}
