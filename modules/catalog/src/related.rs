//! Gợi ý mua kèm: sản phẩm dùng kèm (`goes_with`) và sản phẩm tương tự (`similar`), người bán chọn tay, có thứ tự.
//!
//! Danh sách là một phần của khối sản phẩm (một nhánh `Edit::Related`, cùng phiên bản). Một chiều: chọn B cho A không đặt A cho B.
//! Website chỉ hiện hàng nó đang bán ở ngôn ngữ đang xem; hàng ngừng bán ở lại danh sách và tự hiện lại khi bán lại. Mục trỏ tới thứ
//! không còn (ở lại khách cũ sau lượt tách) chỉ là không hiện.

mod entity;
mod events;
mod http;
mod public;
#[cfg(test)]
mod tests;
mod tools;

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AcceptedBy, Cond, Queries, RecordInfo, Tenant, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

pub(crate) use http::RelatedResponse;

use crate::categories::fail_if;
use crate::entity::Product;
use crate::products::ProductFull;
use crate::products_check as check;
use crate::public::PublicService;
use crate::{Core, scope};
use entity::RelatedProduct;
use events::{RelatedProductsChanged, RelatedSnapshot};

/// Số sản phẩm tối đa của mỗi danh sách.
const RELATED_MAX: usize = 30;

const GOES_WITH: &str = "goes_with";
const SIMILAR: &str = "similar";

/// Khai thêm vào manifest: record, event.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest.records([RecordInfo::of::<RelatedProduct>()]).events(events::all())
}

/// Đăng ký route, tool MCP.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    context.tools(tools::all(&core.products))?;
    context.routes(http::routes(core.products.clone()))?;
    let public = PublicService::new(core.shops.clone(), core.content.clone(), core.images.clone());
    context.routes(public::routes(Arc::new(public)))
}

/// Hai danh sách của một sản phẩm, theo thứ tự hiển thị.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Related {
    pub goes_with: Vec<Uuid>,
    pub similar: Vec<Uuid>,
}

/// Danh sách mới; `None`: giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct RelatedChanges {
    pub goes_with: Option<Vec<Uuid>>,
    pub similar: Option<Vec<Uuid>>,
}

pub(crate) async fn of_product<D: Queries + Sync>(db: &D, id: Uuid) -> Result<Related, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let find = db.find::<RelatedProduct>().filter(RelatedProduct::PRODUCT_ID.eq(id));
    let mut related = Related::default();
    for row in find.order_asc(RelatedProduct::SORT_ORDER).all().await? {
        match row.kind.as_str() {
            GOES_WITH => related.goes_with.push(row.related_id),
            _ => related.similar.push(row.related_id),
        }
    }
    Ok(related)
}

/// Thay các danh sách có gửi. `None`: không đổi gì.
pub(crate) async fn change(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    full: &mut ProductFull,
    changes: RelatedChanges,
) -> Result<Option<RelatedProductsChanged>, Error> {
    let id = full.product.id;
    let before = full.related.clone();
    let mut after = before.clone();
    let mut problems = Vec::new();
    for (field, given, list) in [
        (GOES_WITH, changes.goes_with, &mut after.goes_with),
        (SIMILAR, changes.similar, &mut after.similar),
    ] {
        let Some(given) = given else { continue };
        check::ids(field, &given, RELATED_MAX, &mut problems);
        if given.contains(&id) {
            problems.push(FieldError::new(field, "self", "lists the product itself"));
        }
        *list = given;
    }
    fail_if(problems)?;
    if after == before {
        return Ok(None);
    }
    // Chỉ kiểm mục MỚI: danh sách đang có một mục không còn dùng được thì vẫn sửa được phần khác.
    let known: BTreeSet<Uuid> = before.goes_with.iter().chain(&before.similar).copied().collect();
    let fresh = |list: &[Uuid]| -> BTreeSet<Uuid> {
        list.iter().copied().filter(|id| !known.contains(id)).collect()
    };
    let (with, similar) = (fresh(&after.goes_with), fresh(&after.similar));
    let usable =
        usable(transaction, tenant, principal, full.product.org_id, &with | &similar).await?;
    let mut problems = Vec::new();
    for (field, given) in [(GOES_WITH, with), (SIMILAR, similar)] {
        if !given.is_subset(&usable) {
            problems.push(FieldError::new(
                field,
                "not_found",
                "lists a product that does not exist",
            ));
        }
    }
    fail_if(problems)?;
    let rows = [(GOES_WITH, &after.goes_with), (SIMILAR, &after.similar)];
    let rows = rows.into_iter().flat_map(|(kind, ids)| {
        ids.iter().zip(0..).map(move |(related_id, sort_order)| (kind, *related_id, sort_order))
    });
    let rows = rows.map(|(kind, related_id, sort_order)| RelatedProduct {
        id: Uuid::now_v7(),
        tenant_id: full.product.tenant_id,
        product_id: id,
        kind: kind.to_owned(),
        related_id,
        sort_order,
    });
    let rows: Vec<RelatedProduct> = rows.collect();
    let old = RelatedProduct::PRODUCT_ID.eq(id);
    transaction.delete::<RelatedProduct>().filter(old).exec().await?;
    if !rows.is_empty() {
        transaction.insert_many(rows).exec().await?;
    }
    full.related = after.clone();
    let tell = |related: Related| RelatedSnapshot {
        org_id: full.product.org_id,
        product_id: id,
        goes_with: related.goes_with,
        similar: related.similar,
    };
    Ok(Some(RelatedProductsChanged(Change::updated(tell(before), tell(after)))))
}

/// Các sản phẩm trong `ids` mà một thứ ở nút `org` nêu được: của nút đó hay nút trên. Của nhánh khác, hay hàng nháp của nút trên mà người gọi
/// không đọc được, thì báo như không có.
pub(crate) async fn usable(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    org: Uuid,
    ids: BTreeSet<Uuid>,
) -> Result<BTreeSet<Uuid>, Error> {
    if ids.is_empty() {
        return Ok(ids);
    }
    let chain = scope::chain(transaction, tenant, org).await?;
    let find = transaction.find::<Product>().filter(Product::ID.is_in(ids));
    let find = find.filter(Product::ORG_ID.is_in(chain));
    let found = find.select((Product::ID, Product::ORG_ID, Product::FIRST_ACTIVE_AT)).all().await?;
    let rows = found.iter().map(|(_, unit, sold)| (*unit, sold.is_some()));
    let unread = scope::unread_drafts(transaction, principal, org, rows).await?;
    let seen = found.into_iter().filter(|(_, unit, sold)| sold.is_some() || !unread.contains(unit));
    Ok(seen.map(|(id, ..)| id).collect())
}

/// Xoá danh sách của các sản phẩm `products` bị xoá hẳn, và gỡ chúng khỏi danh sách của sản phẩm khác.
pub(crate) async fn erase(transaction: &TenantTx, products: &[Uuid]) -> Result<(), Error> {
    let either = Cond::any()
        .with(RelatedProduct::PRODUCT_ID.is_in(products.to_vec()))
        .with(RelatedProduct::RELATED_ID.is_in(products.to_vec()));
    transaction.delete::<RelatedProduct>().filter(either).exec().await?;
    Ok(())
}
