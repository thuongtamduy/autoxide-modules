//! Ẩn sản phẩm / danh mục vì lý do pháp lý (HTTP 451), cùng luật với `content`: kiểm dữ liệu nhập, hạn, hạn giữ sổ nằm ở `content::api`. Căn cứ
//! và lý do thiết kế: `docs/DECISIONS.md`, mục `catalog`, "Ẩn vì lý do pháp lý".
//!
//! - Lệnh ẩn là một LỚP PHỦ: trạng thái bán, giá, chữ nằm nguyên, gỡ ẩn là hiện lại. Một thứ mang được nhiều lệnh, còn một lệnh thì còn ẩn.
//! - **Phạm vi:** lệnh đặt ở nút của chính thứ đó ẩn nó khỏi mọi website; đặt ở một nút dưới thì chỉ ẩn ở website của nút đó và các nút dưới nữa.
//! - **MỌI đường đọc công khai** lọc bằng [`Hidden`], đọc một lần cho mỗi request (`public.rs::View`), và `api::Catalog` dùng chung nó. Đường
//!   đọc công khai mới thì đi qua `View::on_shelf`, `View::has_page`, `path_to`; đọc thẳng bảng sản phẩm hay danh mục mà không lọc là làm lộ.
//! - Thứ bị ẩn ở mọi website thì ảnh cũng thôi mở được bằng địa chỉ riêng (`closing.rs`). Ẩn ở một nút dưới thì ảnh còn mở, vì nơi khác còn hiện.
//! - Đang ẩn thì không mở bán, không xoá được; sửa thì được, vì sửa là để khắc phục. Địa chỉ cũ của nó không ai chiếm được.
//! - Sổ (`entity::Restriction`) giữ nguyên văn thứ đang công khai lúc ẩn, sống lâu hơn thứ bị ẩn, dọn sau hạn luật đặt (`clean.rs`).

pub(crate) mod clean;
pub(crate) mod entity;
mod events;
mod http;
pub(crate) mod service;
#[cfg(test)]
pub(crate) mod tests;
mod tools;

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::db::{AcceptedBy, Cond, Queries, RecordInfo, Tenant, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::job::JobRegistration;
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
use autoxide_kernel::tenancy::{TenantContext, TenantId, root_of};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::Core;
use crate::addresses::Page;
use crate::config::Shops;
use crate::entity::Product;
use crate::rules::display::{Undisplayed, undisplayed};
use crate::seo::former::Redirect;
use entity::{Restriction, RestrictionContent, TargetKind};

/// Khai thêm vào manifest.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest
        .records([RecordInfo::of::<Restriction>(), RecordInfo::of::<RestrictionContent>()])
        .events(events::events())
        .schedules([clean::schedule()])
        .cross_tenant([clean::SWEEP])
        .retention([RetentionPolicy::new(
            "catalog.restrictions",
            "The account that hid a product or category for legal reasons, lifted the restriction or erased its evidence: the law \
             has the handling of such requests logged with who did it. Kept until 24 months after the restriction is lifted, also \
             when that account is deleted.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        )])
}

/// Đăng ký route, tool MCP, job.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    context.job(JobRegistration::new(clean::CLEAN, Arc::new(clean::Clean)))?;
    let service = Arc::new(service::RestrictionService {
        outbox: context.kernel()?,
        shops: core.shops.clone(),
        images: core.images.clone(),
    });
    context.tools(tools::all(&service))?;
    context.routes(http::routes(service))
}

/// Những gì đang bị ẩn ở một nơi: ID sản phẩm, danh mục có lệnh ẩn, và thứ luật cấm trưng bày. Thường rỗng.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Hidden {
    products: BTreeSet<Uuid>,
    categories: BTreeSet<Uuid>,
    law: Undisplayed,
}

impl Hidden {
    /// Ở website thấy các nút `units` (nút của nó và các nút trên). `None`: website của cả khách, bán mỗi thứ như ở nút của chính nó, nên lệnh
    /// chỉ đặt ở một nút dưới không áp dụng.
    pub(crate) async fn at<D: Queries + Sync>(
        db: &D,
        tenant: TenantId,
        units: Option<&[Uuid]>,
    ) -> Result<Self, Error>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        let mut here = everywhere(tenant);
        if let Some(units) = units {
            here = here.with(Restriction::ORG_ID.is_in(units.iter().copied()));
        }
        Hidden::read(db, here).await
    }

    /// Như [`at`](Self::at), kèm thứ đã được cho hiện lại sau `since`: từ lúc đó nó từng bị ẩn.
    pub(crate) async fn since<D: Queries + Sync>(
        db: &D,
        tenant: TenantId,
        units: &[Uuid],
        since: Timestamp,
    ) -> Result<Self, Error>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        let mut hidden = Hidden::at(db, tenant, Some(units)).await?;
        let here = everywhere(tenant).with(Restriction::ORG_ID.is_in(units.iter().copied()));
        let find = db.find::<Restriction>().filter(here);
        let find = find.filter(Restriction::LIFTED_AT.gt(Some(since)));
        let find =
            find.filter(Restriction::TARGET_KIND.eq(TargetKind::Product.as_str().to_owned()));
        let lifted = find.select((Restriction::TARGET_ID,)).all().await?;
        hidden.products.extend(lifted.into_iter().map(|(id,)| id));
        Ok(hidden)
    }

    /// Bị ẩn ở một nơi nào đó, dù lệnh đặt ở đâu.
    pub(crate) async fn anywhere<D: Queries + Sync>(db: &D) -> Result<Self, Error>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        Hidden::read(db, Cond::all()).await
    }

    async fn read<D: Queries + Sync>(db: &D, here: Cond<Restriction>) -> Result<Self, Error>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        let find = db.find::<Restriction>().filter(Restriction::LIFTED_AT.is_null()).filter(here);
        let mut hidden = Hidden::default();
        for (kind, id) in
            find.select((Restriction::TARGET_KIND, Restriction::TARGET_ID)).all().await?
        {
            if kind == TargetKind::Product.as_str() {
                hidden.products.insert(id);
            } else {
                hidden.categories.insert(id);
            }
        }
        Ok(hidden)
    }

    /// Kèm thứ luật cấm trưng bày (`rules/display.rs`): với người mua thì như bị ẩn vì lý do pháp lý.
    pub(crate) fn and(mut self, more: Undisplayed) -> Self {
        self.categories.extend(more.categories.iter().copied());
        self.law = more;
        self
    }

    /// Sản phẩm `id` có LỆNH ẩn. Không nói gì về thứ luật cấm trưng bày: cho người mua thì hỏi [`among`](Self::among).
    pub(crate) fn ordered(&self, id: Uuid) -> bool {
        self.products.contains(&id)
    }

    /// Các sản phẩm bị ẩn trong `ids`. Chỉ truy vấn khi luật đang cấm trưng bày thứ gì đó của cửa hàng.
    pub(crate) async fn among<D: Queries + Sync>(
        &self,
        db: &D,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Result<BTreeSet<Uuid>, Error>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        let ids: BTreeSet<Uuid> = ids.into_iter().collect();
        let ordered = &ids & &self.products;
        Ok(&ordered | &self.law.among(db, ids).await?)
    }

    pub(crate) fn category(&self, id: Uuid) -> bool {
        self.categories.contains(&id)
    }

    pub(crate) fn categories(&self) -> &BTreeSet<Uuid> {
        &self.categories
    }

    /// Điều kiện "đang bị ẩn" cho câu truy vấn sản phẩm. `None`: không gì bị ẩn.
    pub(crate) fn closed_products<D: Queries>(&self, db: &D) -> Option<Cond<Product>>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        let ids = self.products.iter().copied();
        let ordered = (!self.products.is_empty()).then(|| Product::ID.is_in(ids));
        match (ordered, self.law.products(db)) {
            (Some(ordered), Some(banned)) => Some(Cond::any().with(ordered).with(banned)),
            (ordered, banned) => ordered.or(banned),
        }
    }

    /// Điều kiện "không bị ẩn" cho câu truy vấn sản phẩm. Không gì bị ẩn thì câu truy vấn y như không có điều kiện này.
    pub(crate) fn open_products<D: Queries>(&self, db: &D) -> Option<Cond<Product>>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        self.closed_products(db).map(|closed| !closed)
    }

    /// Như [`open_products`](Self::open_products) cho danh mục.
    pub(crate) fn open_categories(&self) -> Option<Cond<crate::entity::Category>> {
        let ids = self.categories.iter().copied();
        (!self.categories.is_empty()).then(|| !crate::entity::Category::ID.is_in(ids))
    }
}

/// Lệnh có hiệu lực ở mọi website của khách: đặt ở nút của chính thứ bị ẩn, hay ở nút gốc (mọi nút đều nằm dưới nó). Vế sau cần cho lúc một nhánh vừa
/// thành khách riêng: lệnh của chính nhánh đó trên một danh mục dùng chung nay đặt ở nút gốc, mà cờ `whole` chỉ được sửa khi `relocation::rehome` chạy.
fn everywhere(tenant: TenantId) -> Cond<Restriction> {
    Cond::any()
        .with(Restriction::WHOLE.eq(true))
        .with(Restriction::ORG_ID.eq(root_of(tenant).as_uuid()))
}

/// `id` đang bị ẩn ở mọi website. Đọc trong transaction đang giữ khoá dòng của nó: lệnh ẩn cũng khoá dòng đó trước khi ghi sổ.
pub(crate) async fn is_hidden<D: Queries + Sync>(
    db: &D,
    tenant: TenantId,
    id: Uuid,
) -> Result<bool, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    any_hidden(db, tenant, [id]).await
}

/// Một trong `ids` đang bị ẩn ở mọi website.
pub(crate) async fn any_hidden<D: Queries + Sync>(
    db: &D,
    tenant: TenantId,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<bool, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let find = db.find::<Restriction>().filter(Restriction::TARGET_ID.is_in(ids));
    find.filter(Restriction::LIFTED_AT.is_null()).filter(everywhere(tenant)).exists().await
}

/// `id` không còn lệnh ẩn nào chưa gỡ, kể cả lệnh chỉ áp dụng ở một nút dưới: xoá nó là mất chứng cứ và mất câu trả lời 451.
pub(crate) async fn ensure_none(
    transaction: &TenantTx,
    kind: TargetKind,
    id: Uuid,
) -> Result<(), Error> {
    let find = transaction.find::<Restriction>().filter(Restriction::TARGET_ID.eq(id));
    let any = find.filter(Restriction::LIFTED_AT.is_null()).exists().await?;
    if any { Err(restricted(kind, id)) } else { Ok(()) }
}

/// Địa chỉ `slug` không phải địa chỉ cũ của một thứ KHÁC đang bị ẩn (có lệnh ẩn, hay luật cấm trưng bày): thứ mới tới chiếm thì địa chỉ đó thôi trả 451. Xét ở mọi nút, vì website
/// nào thấy thứ bị ẩn cũng trả 451 ở đó.
pub(crate) async fn ensure_address_free(
    transaction: &TenantTx,
    (tenant, shops): (&TenantContext, &Shops),
    (page, id): (Page, Uuid),
    locale: &str,
    slug: &str,
) -> Result<(), Error> {
    if !matches!(page, Page::Product | Page::Category) {
        return Ok(());
    }
    let find = transaction
        .find::<Redirect>()
        .filter(Redirect::KIND.eq(page.as_str().to_owned()))
        .filter(Redirect::LOCALE.eq(locale.to_owned()))
        .filter(Redirect::SLUG.eq(slug.to_owned()))
        .filter(Redirect::TARGET_ID.ne(id));
    let others = find.select((Redirect::TARGET_ID,)).all().await?;
    if others.is_empty() {
        return Ok(());
    }
    let others: BTreeSet<Uuid> = others.into_iter().map(|(id,)| id).collect();
    let ids = others.iter().copied();
    let find = transaction.find::<Restriction>().filter(Restriction::TARGET_ID.is_in(ids));
    if !find.filter(Restriction::LIFTED_AT.is_null()).exists().await? {
        let banned = undisplayed(transaction, tenant, &shops.of(tenant).await?, None).await?;
        // Danh mục dùng chung mà chỉ một nhánh xếp vào nhóm bị cấm: website của nhánh đó cũng trả 451.
        let closed = match page {
            Page::Category => {
                others.iter().any(|id| banned.categories.contains(id) || banned.roots.contains(id))
            }
            _ => !banned.among(transaction, others).await?.is_empty(),
        };
        if !closed {
            return Ok(());
        }
    }
    // Không nói của ai: người gọi có thể không được xem thứ đó.
    Err(Error::conflict(
        "catalog.address_reserved",
        "The slug `{slug}` in language `{locale}` leads to something hidden for legal reasons; choose another one.",
    )
    .with_param("slug", slug)
    .with_param("locale", locale))
}

/// Việc bị chặn vì `id` đang bị ẩn.
pub(crate) fn restricted(kind: TargetKind, id: Uuid) -> Error {
    match kind {
        TargetKind::Product => Error::conflict(
            "catalog.product_restricted",
            "Product `{id}` is hidden for legal reasons: lift the restriction first.",
        ),
        TargetKind::Category => Error::conflict(
            "catalog.category_restricted",
            "Category `{id}` is hidden for legal reasons: lift the restriction first.",
        ),
    }
    .with_param("id", id)
}

/// 451 cho người đọc. Không nói lý do, cơ quan, tên: như `content`.
pub(crate) fn public_restricted() -> Error {
    Error::new(
        ErrorKind::UnavailableForLegalReasons,
        "catalog.public_restricted",
        "This page is not available for legal reasons.",
    )
}
