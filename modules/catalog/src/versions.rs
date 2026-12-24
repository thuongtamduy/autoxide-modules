//! Bản đã đăng: sau mỗi lần sửa thứ người mua nhìn thấy, bản CŨ được giữ lại để xem đúng những gì đã công khai ở một thời điểm. Căn cứ, hạn
//! giữ và giới hạn: `docs/DECISIONS.md`, mục `catalog`, "Bản đã đăng".
//!
//! - Ghi CÙNG transaction với lệnh sửa ([`keep_product`], [`keep_category`]). Bản mới giống bản đang công khai thì không ghi gì.
//! - Thứ nằm ngoài sản phẩm mà trang của nó vẫn hiện (tên thương hiệu, định nghĩa thuộc tính, quy tắc, giấy tờ, gói luật, ngày hiệu lực) đổi thì job
//!   [`job::KeepVersions`] xét lại các sản phẩm liên quan, trong một, hai phút.
//! - CHỈ THÊM: không endpoint, không tool nào sửa hay xoá một bản; job dọn bỏ bản quá hạn (`law.rs`, `clean.rs`). Tên người đứng tên giấy tờ
//!   để riêng (`entity::DocumentHolder`) nên xoá được theo yêu cầu mà không đụng bản nào.
//! - Giá đọc từ sổ lịch sử giá (`price_plans`), không chép lại.

pub(crate) mod clean;
pub(crate) mod entity;
mod holders;
mod http;
pub(crate) mod job;
pub(crate) mod law;
mod read;
pub(crate) mod snapshot;
#[cfg(test)]
mod tests;
mod tools;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, RecordInfo, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::Core;
use crate::categories::{self, CategoryFull};
use crate::config::Shop;
use crate::entity::Category;
use crate::options::to_json;
use crate::products::ProductFull;
use crate::relocation;
use crate::restrictions::entity::TargetKind;
use crate::search::refresh::UNIT_MOVED;
use entity::{DocumentHolder, Version, VersionLine};

/// Khai thêm vào manifest.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest
        .records([RecordInfo::of::<Version>(), RecordInfo::of::<VersionLine>(), RecordInfo::of::<DocumentHolder>()])
        .events([holders::ERASED])
        .schedules([clean::schedule()])
        .cross_tenant([clean::SWEEP])
        .retention([RetentionPolicy::new(
            "catalog.document_holders",
            "The name of the person or business a published licence was issued to, as old versions of product pages showed it: \
             kept 5 years after the version was replaced (Decree 37/2026/ND-CP, Article 41), or until it is erased on request.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        )])
}

/// Đăng ký route, tool MCP, job, event nghe.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    context
        .job(autoxide_kernel::job::JobRegistration::new(clean::CLEAN, Arc::new(clean::Clean)))?;
    let keeper = Arc::new(job::Keeper { shops: core.shops.clone() });
    context.job(job::registration(keeper))?;
    // Khách nhận dữ liệu lúc tách / gộp, và nút dời chỗ: quy tắc, thương hiệu, thuộc tính một sản phẩm thấy đều theo cây tổ chức.
    let moved = Subscription::new(relocation::FINISHED, Arc::new(job::Moved));
    context.subscribe(moved.allowed_while_read_only())?;
    let moved = Subscription::optional(UNIT_MOVED, Arc::new(job::Moved));
    context.subscribe(moved.allowed_while_read_only())?;
    let service =
        Arc::new(read::VersionService { shops: core.shops.clone(), outbox: context.kernel()? });
    context.tools(tools::all(&service))?;
    context.routes(http::routes(service))
}

/// Ghi bản mới của thứ `kind` / `id` khi nó khác bản đang công khai. Combo hiện cả cảnh báo, tuổi, SKU của món trong nó, nên món có bản mới thì
/// các combo đó được xét lại. `at`: từ lúc nào người mua thấy nó. Dòng của thứ đó đang bị khoá.
async fn keep(
    transaction: &TenantTx,
    tenant: &TenantContext,
    (kind, id, org): (TargetKind, Uuid, Uuid),
    (label, content): (String, String),
    at: Timestamp,
) -> Result<(), Error> {
    let current = current(transaction, id, org).await?;
    let mut shown_from = at;
    if let Some(current) = current {
        if current.label == label && current.content.as_ref() == Some(&content) {
            return Ok(());
        }
        // Mốc luôn tăng: hai lần sửa trong cùng một micro giây, hay một job báo lúc đổi sớm hơn bản vừa ghi.
        if shown_from <= current.shown_from {
            shown_from = Timestamp::now().max(current.shown_from + Duration::from_micros(1));
        }
        end(transaction, current.id, shown_from).await?;
    }
    let row = Version {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: org,
        target_kind: kind.as_str().to_owned(),
        target_id: id,
        shown_from,
        shown_to: None,
        label,
        content: Some(content),
    };
    transaction.insert(row).exec().await?;
    if kind == TargetKind::Product {
        job::enqueue_bundles_with(transaction, tenant, id, shown_from).await?;
    }
    Ok(())
}

/// Bản đang công khai của thứ `id` ở nút `org` của nó.
async fn current(transaction: &TenantTx, id: Uuid, org: Uuid) -> Result<Option<Version>, Error> {
    let find = transaction.find::<Version>().filter(Version::TARGET_ID.eq(id));
    let find = find.filter(Version::ORG_ID.eq(org));
    find.filter(Version::SHOWN_TO.is_null()).one().await
}

async fn end(transaction: &TenantTx, id: Uuid, at: Timestamp) -> Result<(), Error> {
    let update = transaction.update::<Version>().set(Version::SHOWN_TO, Some(at));
    update.filter(Version::ID.eq(id)).exec().await?;
    Ok(())
}

/// Sau khi gộp khách: danh mục dùng chung nay chỉ còn bản của khách nhận, nên bản đang công khai của bên vừa gộp (mang nút khác nút của danh mục)
/// thôi công khai từ lúc này. Gọi lại không đổi gì.
pub(crate) async fn end_merged(transaction: &TenantTx) -> Result<(), Error> {
    let find = transaction.find::<Version>().filter(Version::SHOWN_TO.is_null());
    let find = find.filter(Version::TARGET_KIND.eq(TargetKind::Category.as_str().to_owned()));
    let columns = (Version::ID, Version::ORG_ID, Version::TARGET_ID, Version::SHOWN_FROM);
    let rows: Vec<(Uuid, Uuid, Uuid, Timestamp)> = find.select(columns).all().await?;
    let homes = transaction.find::<Category>().select((Category::ID, Category::ORG_ID));
    let homes: HashMap<Uuid, Uuid> = homes.all().await?.into_iter().collect();
    for (id, org, target, from) in rows {
        if homes.get(&target).is_some_and(|home| *home != org) {
            end(transaction, id, Timestamp::now().max(from + Duration::from_micros(1))).await?;
        }
    }
    Ok(())
}

/// Sau khi tách khách: danh mục được CHÉP sang thì bản đã đăng của nó ở lại khách cũ, mà website mới đang hiện nó. Ghi bản đầu cho nó, không thì tra
/// "lúc đó website hiện gì" không ra gì cho tới lần sửa đầu. Gọi lại không đổi gì.
pub(crate) async fn keep_arrived(tenant: &TenantContext) -> Result<(), Error> {
    let read = tenant.db().read_latest();
    let find = read.find::<Version>().filter(Version::SHOWN_TO.is_null());
    let find = find.filter(Version::TARGET_KIND.eq(TargetKind::Category.as_str().to_owned()));
    let known = find.select((Version::TARGET_ID, Version::ORG_ID)).all().await?;
    let known: HashSet<(Uuid, Uuid)> = known.into_iter().collect();
    let find = read.find::<Category>().filter(Category::VISIBLE.eq(true));
    let rows = find.order_asc(Category::ID).select((Category::ID, Category::ORG_ID));
    for (id, org) in rows.all().await?.into_iter().filter(|row| !known.contains(row)) {
        tracing::debug!(category_id = %id, org_id = %org, "first published version after a split");
        tenant.db().write_with_retry(|| keep_first(tenant, id)).await?;
    }
    Ok(())
}

/// Ghi bản đầu của danh mục `id`. Khoá dòng rồi mới đọc: người quản trị có thể đang sửa nó, và lệnh sửa cũng ghi một bản.
async fn keep_first(tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    let find = transaction.find::<Category>().filter(Category::ID.eq(id)).for_update();
    let row = find.one().await?.filter(|row| row.visible);
    let Some(row) = row else { return transaction.rollback().await };
    if current(&transaction, id, row.org_id).await?.is_none() {
        keep_one(&transaction, tenant, &categories::load(&transaction, id).await?).await?;
    }
    transaction.commit().await
}

/// Sản phẩm `after` vừa được ghi thay `before` (`None`: không có trạng thái trước để so). Chưa từng mở bán thì chưa ai thấy gì.
pub(crate) async fn keep_product(
    transaction: &TenantTx,
    tenant: &TenantContext,
    shop: &Shop,
    before: Option<&ProductFull>,
    after: &ProductFull,
) -> Result<(), Error> {
    let id = after.product.id;
    if after.product.first_active_at.is_none() {
        return Ok(());
    }
    let known = current(transaction, id, after.product.org_id).await?.is_some();
    // Hàng mở bán từ trước khi có bảng này: bản vừa bị thay cũng phải còn.
    let earlier = before.filter(|one| !known && one.product.first_active_at.is_some());
    for full in earlier.into_iter().chain([after]) {
        let one = std::slice::from_ref(full);
        let taken = snapshot::products(transaction, tenant, shop, one).await?.remove(&id);
        let Some((label, content)) = taken else { continue };
        let target = (TargetKind::Product, id, full.product.org_id);
        let json = (to_json(&label)?, to_json(&content)?);
        keep(transaction, tenant, target, json, full.product.updated_at).await?;
    }
    Ok(())
}

/// Danh mục vừa tạo, sửa, chuyển (`after`) hay xoá (`None`) từ `before`.
pub(crate) async fn keep_category(
    transaction: &TenantTx,
    tenant: &TenantContext,
    before: Option<&CategoryFull>,
    after: Option<&CategoryFull>,
) -> Result<(), Error> {
    let Some(row) = after.or(before).map(|full| &full.category) else { return Ok(()) };
    let id = row.id;
    let known = current(transaction, id, row.org_id).await?;
    let Some(after) = after else {
        let mut known = known;
        if let Some(before) = before.filter(|one| known.is_none() && one.category.visible) {
            // Chưa bản nào (danh mục chép sang lúc tách khách, chưa sửa lần nào) mà bị xoá: thứ người mua đã thấy vẫn phải còn.
            keep_one(transaction, tenant, before).await?;
            known = current(transaction, id, row.org_id).await?;
        }
        if let Some(known) = known {
            let at = Timestamp::now().max(known.shown_from + Duration::from_micros(1));
            end(transaction, known.id, at).await?;
        }
        return Ok(());
    };
    // Danh mục chưa từng hiện thì chưa ai thấy gì.
    let earlier = before.filter(|one| known.is_none() && one.category.visible);
    if known.is_none() && earlier.is_none() && !after.category.visible {
        return Ok(());
    }
    for full in earlier.into_iter().chain([after]) {
        keep_one(transaction, tenant, full).await?;
    }
    Ok(())
}

async fn keep_one(
    transaction: &TenantTx,
    tenant: &TenantContext,
    full: &CategoryFull,
) -> Result<(), Error> {
    let target = (TargetKind::Category, full.category.id, full.category.org_id);
    let json = ("{}".to_owned(), to_json(&snapshot::category(full))?);
    keep(transaction, tenant, target, json, full.category.updated_at).await
}
