//! Đóng ảnh theo bản ghi (`autoxide_files::api::RecordFiles`): ảnh công khai mở được bằng địa chỉ riêng của nó, nên đưa hàng khỏi website
//! mà không đóng ảnh thì ai còn giữ địa chỉ vẫn xem được. Cùng luật với `content`.
//!
//! | Bản ghi | Việc | Ảnh |
//! | --- | --- | --- |
//! | Sản phẩm | vào thùng rác | đóng tạm (`hide`) |
//! | Sản phẩm, danh mục | bị ẩn vì lý do pháp lý ở mọi website (`restrictions.rs`) | đóng tạm; gỡ ẩn thì mở |
//! | Sản phẩm | khôi phục, và không còn lý do nào khác để đóng | ảnh nó còn dùng mở lại như cũ (`show`) |
//! | Sản phẩm, danh mục | luật cấm trưng bày từ một ngày (`rules/display.rs`) | đóng tạm, ở lượt kiểm đầu ngày |
//! | Danh mục | ẩn, hay nằm dưới một danh mục đang ẩn | đóng tạm; hiện lại thì mở |
//! | Sản phẩm, danh mục, thương hiệu | xoá hẳn | đóng hẳn (`withdraw`) |
//! | Sản phẩm | ngừng bán | giữ mở: trang của nó còn mở (`seo::KEEP_STOPPED_PAGES`); hằng đó tắt thì đóng |
//! | Mọi thứ | thay hay bỏ một ảnh | chỉ gỡ liên kết: đó là một lần sửa, file vẫn như người tải lên để |
//!
//! File mà bản ghi khác (hàng khác, module khác) còn để hiện thì không đóng: luật của core.
//!
//! **Không mất việc:** mỗi lần đổi trạng thái đóng / mở xếp job CÙNG transaction, và gọi ngay sau commit để ảnh đóng liền. Job chỉ mang ID:
//! nó đọc bản ghi như lúc nó chạy, nên job tới muộn không mở lại ảnh của thứ vừa bị đóng. Xoá hẳn thì event của chính lệnh đó chạy lại
//! phần này.

use std::collections::HashSet;
use std::sync::Arc;

use autoxide_files::api::{RecordFiles, RecordKey, Which};
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::Shops;
use crate::entity::{Category, Product, ProductImage};
use crate::images::ProductImages;
use crate::products::Status;
use crate::restrictions::{any_hidden, is_hidden};
use crate::rules::display::{Undisplayed, undisplayed};
use crate::{seo, tree};

/// Loại bản ghi trong khoá liên kết file.
pub(crate) const PRODUCT_KIND: &str = "catalog.product";
pub(crate) const CATEGORY_KIND: &str = "catalog.category";
pub(crate) const BRAND_KIND: &str = "catalog.brand";

/// Số lượt thử của job: còn thử là ảnh phải đóng vẫn đang mở, nên thử lâu hơn job thường (core giãn dần giữa các lượt).
const MAX_ATTEMPTS: i32 = 20;
/// Bản ghi đổi trạng thái đúng lúc đang đóng / mở ảnh của nó thì làm lại, tối đa chừng này lần: lệnh đổi trạng thái đó cũng có job riêng.
const ROUNDS: usize = 3;

/// Số hàng mỗi job của [`SettleGoods`]. Test chạy với lô nhỏ, để phần nối tiếp được chạy thật.
const BATCH: u64 = if cfg!(test) { 2 } else { 200 };

/// Job đưa ảnh của một sản phẩm về đúng trạng thái của nó.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct SettleProduct {
    pub product_id: Uuid,
}

impl Job for SettleProduct {
    const KIND: &'static str = "catalog.settle_product_files";
}

/// Như [`SettleProduct`] cho một danh mục và mọi danh mục dưới nó: ẩn danh mục cha là ẩn cả nhánh.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct SettleCategory {
    pub category_id: Uuid,
}

impl Job for SettleCategory {
    const KIND: &'static str = "catalog.settle_category_files";
}

/// Như [`SettleProduct`] cho mọi hàng trong danh mục này (kể cả danh mục con) và combo có chúng: danh mục vào hay ra khỏi nhóm mà luật cấm
/// trưng bày (`rules/display.rs`). Có thể là hàng chục nghìn hàng, nên mỗi job làm một phần rồi xếp phần sau.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SettleGoods {
    category_id: Uuid,
    /// Chỉ hàng còn ảnh công khai: lượt kiểm mỗi ngày không làm lại những hàng đã đóng.
    open_only: bool,
    after: Uuid,
}

impl Job for SettleGoods {
    const KIND: &'static str = "catalog.settle_goods_files";
}

impl SettleGoods {
    pub(crate) fn all(category_id: Uuid) -> Self {
        SettleGoods { category_id, open_only: false, after: Uuid::nil() }
    }

    pub(crate) fn open_ones(category_id: Uuid) -> Self {
        SettleGoods { open_only: true, ..SettleGoods::all(category_id) }
    }
}

/// Xếp `job` trong `transaction`.
pub(crate) async fn queue_goods(
    transaction: &TenantTx,
    tenant: &TenantContext,
    job: SettleGoods,
) -> Result<(), Error> {
    queue(transaction, tenant, &job).await
}

async fn queue<J: Job + Serialize>(
    transaction: &TenantTx,
    tenant: &TenantContext,
    job: &J,
) -> Result<(), Error> {
    let options = EnqueueOptions::default().max_attempts(MAX_ATTEMPTS);
    JobQueue::new("catalog").enqueue(transaction, tenant, job, options).await?;
    Ok(())
}

/// Xếp job cho sản phẩm `product_id` trong `transaction` của lệnh vừa đổi trạng thái đóng / mở của nó.
pub(crate) async fn queue_product(
    transaction: &TenantTx,
    tenant: &TenantContext,
    product_id: Uuid,
) -> Result<(), Error> {
    queue(transaction, tenant, &SettleProduct { product_id }).await
}

/// Như [`queue_product`] cho danh mục `category_id` và nhánh dưới nó.
pub(crate) async fn queue_category(
    transaction: &TenantTx,
    tenant: &TenantContext,
    category_id: Uuid,
) -> Result<(), Error> {
    queue(transaction, tenant, &SettleCategory { category_id }).await
}

/// Ảnh của một bản ghi phải thế nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Open,
    Closed,
    /// Bản ghi đã xoá hẳn.
    Gone,
}

/// Trang của sản phẩm còn mở không, kể cả khi website chưa từng hiện nó (bản nháp: ảnh như người tải lên để, như bản nháp của `content`).
pub(crate) fn is_closed(product: &Product) -> bool {
    let stopped = product.status == Status::Inactive.as_str();
    product.deleted_at.is_some() || (stopped && !seo::KEEP_STOPPED_PAGES)
}

// Bản mới nhất: đọc bản sao trễ thì mở nhầm ảnh vừa phải đóng.
async fn product_state(
    tenant: &TenantContext,
    shops: Option<&Shops>,
    id: Uuid,
) -> Result<State, Error> {
    let read = tenant.db().read_latest();
    let found = read.find::<Product>().with_deleted().filter(Product::ID.eq(id)).one().await?;
    Ok(match found {
        None => State::Gone,
        Some(product)
            if is_closed(&product)
                || is_hidden(&read, tenant.id(), id).await?
                || !banned(tenant, shops).await?.among(&read, [id]).await?.is_empty() =>
        {
            State::Closed
        }
        Some(_) => State::Open,
    })
}

/// Thứ luật cấm trưng bày hôm nay. Thường không truy vấn gì (`rules/display.rs`).
async fn banned(tenant: &TenantContext, shops: Option<&Shops>) -> Result<Undisplayed, Error> {
    let Some(shops) = shops else { return Ok(Undisplayed::default()) };
    let shop = shops.of(tenant).await?;
    undisplayed(&tenant.db().read_latest(), tenant, &shop, None).await
}

async fn category_state(
    tenant: &TenantContext,
    shops: Option<&Shops>,
    id: Uuid,
) -> Result<State, Error> {
    let read = tenant.db().read_latest();
    let known = tree::with_ancestors(&read, [id]).await?;
    if !known.contains_key(&id) {
        return Ok(State::Gone);
    }
    let path = tree::path(&known, id);
    // Dưới một danh mục bị ẩn vì lý do pháp lý thì cũng không có trang.
    let open = path.is_some_and(|path| path.iter().all(|row| row.visible));
    let banned = banned(tenant, shops).await?.categories;
    let hidden = known.keys().any(|id| banned.contains(id))
        || any_hidden(&read, tenant.id(), known.keys().copied()).await?;
    Ok(if open && !hidden { State::Open } else { State::Closed })
}

/// Danh mục `id` đáng lẽ đang hiện, mà nó hay một danh mục trên nó đang bị ẩn vì lý do pháp lý.
async fn taken_down(
    tenant: &TenantContext,
    shops: Option<&Shops>,
    id: Uuid,
) -> Result<bool, Error> {
    let read = tenant.db().read_latest();
    let known = tree::with_ancestors(&read, [id]).await?;
    let visible = tree::path(&known, id).is_some_and(|path| path.iter().all(|row| row.visible));
    let banned = banned(tenant, shops).await?.categories;
    let hidden = known.keys().any(|id| banned.contains(id));
    Ok(visible && (hidden || any_hidden(&read, tenant.id(), known.into_keys()).await?))
}

pub(crate) async fn product_pictures(
    tenant: &TenantContext,
    id: Uuid,
) -> Result<HashSet<Uuid>, Error> {
    let read = tenant.db().read_latest();
    let rows = read.find::<ProductImage>().filter(ProductImage::PRODUCT_ID.eq(id)).all().await?;
    Ok(rows.into_iter().map(|row| row.file_id).collect())
}

impl ProductImages {
    /// Đưa ảnh của sản phẩm `id` về đúng trạng thái của nó lúc này; trả các ảnh vừa đóng. Chạy lại bao nhiêu lần cũng được.
    pub(crate) async fn settle_product(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Result<Vec<Uuid>, Error> {
        let mut stopped = Vec::new();
        let Some(files) = &self.closer else { return Ok(stopped) };
        let record = RecordKey::new(PRODUCT_KIND, id)?;
        for _ in 0..ROUNDS {
            let state = product_state(tenant, self.shops.as_ref(), id).await?;
            if state == State::Open {
                // Chỉ ảnh nó còn dùng: ảnh vừa bị bỏ vẫn gắn tới khi event gỡ nó, và nếu nó là phần vi phạm thì không được mở lại giây nào.
                let used: Vec<Uuid> = product_pictures(tenant, id).await?.into_iter().collect();
                files.show(tenant, actor, &record, Which::Only(&used)).await?;
            } else {
                stopped.extend(close(files, tenant, actor, &record, state).await?);
            }
            if product_state(tenant, self.shops.as_ref(), id).await? == state {
                break;
            }
        }
        Ok(stopped)
    }

    /// Như [`settle_product`](Self::settle_product) cho ảnh của danh mục `id`.
    pub(crate) async fn settle_category(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Result<(), Error> {
        let Some(files) = &self.closer else { return Ok(()) };
        let record = RecordKey::new(CATEGORY_KIND, id)?;
        for _ in 0..ROUNDS {
            let state = category_state(tenant, self.shops.as_ref(), id).await?;
            let picture = category_picture(tenant, id).await?;
            if state == State::Open {
                let used: Vec<Uuid> = picture.into_iter().collect();
                files.show(tenant, actor, &record, Which::Only(&used)).await?;
            } else if state == State::Gone
                || self.is_public(tenant, picture).await?
                || taken_down(tenant, self.shops.as_ref(), id).await?
            {
                // Danh mục đang chuẩn bị (ẩn) mà ảnh còn riêng tư thì để yên: bị giữ lại thì không ai công khai nó được nữa cho lúc hiện.
                close(files, tenant, actor, &record, state).await?;
            }
            if category_state(tenant, self.shops.as_ref(), id).await? == state {
                break;
            }
        }
        Ok(())
    }

    /// Mọi danh mục từ `root` trở xuống có ảnh.
    pub(crate) async fn settle_branch(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        root: Uuid,
    ) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let below = tree::subtree(&read, root, false).await?;
        let pictured = read
            .find::<Category>()
            .filter(Category::ID.is_in(below))
            .filter(Category::IMAGE_FILE_ID.is_not_null())
            .select((Category::ID,));
        for (id,) in pictured.all().await? {
            self.settle_category(tenant, actor, id).await?;
        }
        Ok(())
    }

    /// Ảnh vừa được gắn thêm vào sản phẩm `id`: sản phẩm đang phải đóng ảnh thì đóng, không thì không làm gì.
    pub(crate) async fn close_if_closed(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        if product_state(tenant, self.shops.as_ref(), id).await? != State::Open {
            self.settle_product(tenant, Actor::from(principal), id).await?;
        }
        Ok(())
    }

    async fn is_public(&self, tenant: &TenantContext, file: Option<Uuid>) -> Result<bool, Error> {
        Ok(!self.public_now(tenant, file).await?.is_empty())
    }

    /// Ngay sau commit của lệnh đổi trạng thái sản phẩm. Lỗi chỉ ghi log: lệnh đã xong, và job xếp cùng transaction sẽ làm lại.
    pub(crate) async fn settle_product_now(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Vec<Uuid> {
        self.settle_product(tenant, actor, id).await.unwrap_or_else(|error| {
            tracing::warn!(product_id = %id, %error, "pictures of a product not settled; its job tries again");
            Vec::new()
        })
    }

    /// Như [`settle_product_now`](Self::settle_product_now) cho danh mục `id`; nhánh dưới nó thì chờ job.
    pub(crate) async fn settle_category_now(&self, tenant: &TenantContext, actor: Actor, id: Uuid) {
        if let Err(error) = self.settle_category(tenant, actor, id).await {
            tracing::warn!(category_id = %id, %error, "the picture of a category not settled; its job or event tries again");
        }
    }

    /// Bản ghi `kind:id` vừa bị xoá hẳn: đóng ảnh của nó. Lỗi chỉ ghi log: event của lệnh xoá làm lại.
    pub(crate) async fn withdraw_now(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        kind: &str,
        id: Uuid,
    ) {
        let Some(files) = &self.closer else { return };
        let done = async {
            let record = RecordKey::new(kind, id)?;
            files.withdraw(tenant, actor, &record, Which::All).await
        };
        if let Err(error) = done.await {
            tracing::warn!(kind, %id, %error, "pictures of a deleted record not closed; its event tries again");
        }
    }
}

async fn category_picture(tenant: &TenantContext, id: Uuid) -> Result<Option<Uuid>, Error> {
    let read = tenant.db().read_latest();
    let row = read.find::<Category>().filter(Category::ID.eq(id)).one().await?;
    Ok(row.and_then(|row| row.image_file_id))
}

async fn close(
    files: &RecordFiles,
    tenant: &TenantContext,
    actor: Actor,
    record: &RecordKey,
    state: State,
) -> Result<Vec<Uuid>, Error> {
    let done = match state {
        State::Gone => files.withdraw(tenant, actor, record, Which::All).await?,
        _ => files.hide(tenant, actor, record, Which::All).await?,
    };
    Ok(done.stopped)
}

/// Chạy cả khi khách chỉ đọc: đóng ảnh theo lệnh pháp lý có hạn luật đặt.
pub(crate) fn jobs(images: &ProductImages) -> [JobRegistration; 3] {
    let one = Arc::new(Settle(images.clone()));
    let goods = Arc::new(SettleMany(images.clone()));
    [
        JobRegistration::new(SettleProduct::KIND, one.clone()),
        JobRegistration::new(SettleCategory::KIND, one),
        JobRegistration::new(SettleGoods::KIND, goods),
    ]
    .map(JobRegistration::allowed_while_read_only)
}

struct SettleMany(ProductImages);

impl SettleMany {
    /// Các hàng có ảnh của một lô, sau `job.after`; rỗng: đã hết.
    async fn batch(tenant: &TenantContext, job: &SettleGoods) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let inside = tree::forest(&read, &[job.category_id]).await?;
        let Some(goods) = Undisplayed::everything_in(inside).products(&read) else {
            return Ok(Vec::new());
        };
        let pictured = read.sub(ProductImage::ID);
        let find = read
            .find::<Product>()
            .filter(goods)
            .filter(Product::ID.exists_in(pictured, ProductImage::PRODUCT_ID))
            .filter(Product::ID.gt(job.after));
        let rows = find.order_asc(Product::ID).limit(BATCH).select((Product::ID,)).all().await?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    /// Những hàng trong `ids` còn ảnh công khai.
    async fn open(&self, tenant: &TenantContext, ids: &[Uuid]) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let of = ProductImage::PRODUCT_ID.is_in(ids.iter().copied());
        let columns = (ProductImage::PRODUCT_ID, ProductImage::FILE_ID);
        let pictures = read.find::<ProductImage>().filter(of).select(columns).all().await?;
        let public = self.0.public_now(tenant, pictures.iter().map(|(_, file)| *file)).await?;
        let open = pictures.into_iter().filter(|(_, file)| public.contains(file));
        let open: HashSet<Uuid> = open.map(|(product, _)| product).collect();
        Ok(ids.iter().copied().filter(|id| open.contains(id)).collect())
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for SettleMany {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let mut goods: SettleGoods =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let ids = Self::batch(tenant, &goods).await?;
        let Some(last) = ids.last().copied() else { return Ok(()) };
        let wanted = if goods.open_only { self.open(tenant, &ids).await? } else { ids };
        for id in wanted {
            self.0.settle_product(tenant, Actor::system(), id).await?;
        }
        goods.after = last;
        // Khoá theo job này: nó chạy lại sau sự cố thì không sinh hai phần nối tiếp.
        let options = EnqueueOptions::default()
            .max_attempts(MAX_ATTEMPTS)
            .unique_key(format!("goods:{}", job.id));
        let transaction = tenant.db().begin_write().await?;
        JobQueue::new("catalog").enqueue(&transaction, tenant, &goods, options).await?;
        transaction.commit().await
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        tracing::error!(job_id = %job.id, error, "pictures of goods the law bans from display could not be closed or opened: run the job again (dead-letter queue)");
    }
}

struct Settle(ProductImages);

#[autoxide_kernel::async_trait]
impl JobHandler for Settle {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        // Hai loại job khác nhau ở tên trường mang ID.
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Payload {
            Product(SettleProduct),
            Category(SettleCategory),
        }
        let payload = serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        match payload {
            Payload::Product(SettleProduct { product_id }) => {
                self.0.settle_product(tenant, Actor::system(), product_id).await.map(drop)
            }
            Payload::Category(SettleCategory { category_id }) => {
                self.0.settle_branch(tenant, Actor::system(), category_id).await
            }
        }
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        tracing::error!(job_id = %job.id, error, "pictures of a product or category could not be closed or opened: run the job again (dead-letter queue)");
    }
}
