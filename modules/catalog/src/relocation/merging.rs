//! Lúc GỘP, dòng của khách bị gộp có cùng khoá chính với một dòng khách nhận đang giữ thì core bỏ nó: hai dòng là hai bản của một dòng, từ một lần
//! tách trước. Điều đó đúng khi dòng đang có ở nút trên của nhánh vừa về. Khi khách nhận là khách THỨ BA, dòng đang có có thể ở nút của một nhánh
//! khác cùng gốc đã sang trước: nó không nói gì về nhánh vừa về.
//!
//! - **Nhóm hàng, quy tắc bán** ([`keep_conditions`]): chèn lại bản của nhánh vừa về với ID mới, cùng transaction chép dòng của core, nên
//!   không lúc nào hàng của nhánh bán mà thiếu điều kiện. Chỉ thêm điều kiện cho chính nhánh đó.
//! - **Lệnh ẩn vì lý do pháp lý** ([`keep_orders`]): như trên. Dòng còn trùng ID là khi khách bị gộp chưa từng có module này trong gói (`rehome` cấp ID mới).
//! - **Danh mục, thương hiệu, thuộc tính**: không chèn lại được (địa chỉ, mã là duy nhất trong cả khách, và nhiều nơi giữ ID của chúng), nên bản chạy thử
//!   báo trước cho người vận hành (`docs/DECISIONS.md`, "GỘP: trước").

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::db::{
    AcceptedBy, Col, Executor, Queries, Record, Tenant, TenantKey, TenantTx,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
// Bản ổn định của core không có chỗ nào cho module thấy dòng bị bỏ lúc gộp: `docs/DECISIONS.md`, "Cách làm".
use autoxide_kernel::unstable::tenancy::{Narrowed, RelocationContext, RelocationKind};
use uuid::Uuid;

use crate::attributes::entity::Attribute;
use crate::entity::{Brand, Category};
use crate::restrictions::entity::{Restriction, RestrictionContent, TargetKind};
use crate::rules::entity::{CategoryGroup, Rule};

/// Số ID mỗi câu truy vấn.
const CHUNK: usize = 500;

/// Cảnh báo của bản chạy thử.
pub(super) async fn warnings(context: &RelocationContext) -> Result<Narrowed, Error> {
    let mut found = Narrowed::new();
    let both =
        context.source_has_module("catalog").await? && context.target_has_module("catalog").await?;
    if context.kind() != RelocationKind::Merge || !both {
        return Ok(found);
    }
    let above = above(&context.target_latest(), context).await?;
    let counts = [
        ("catalog_category", elsewhere(context, &above, Category::ID, Category::ORG_ID).await?),
        ("catalog_brand", elsewhere(context, &above, Brand::ID, Brand::ORG_ID).await?),
        ("catalog_attribute", elsewhere(context, &above, Attribute::ID, Attribute::ORG_ID).await?),
    ];
    for (table, count) in counts.into_iter().filter(|(_, count)| *count > 0) {
        let message = format!(
            "{count} row(s) of the merged tenant were copied from a unit that another branch, already at the receiving \
             tenant, was split from too. The receiving tenant keeps the copy of that branch, which the website of the \
             unit that arrives does not show. Merge each branch back into the tenant it was split from first, or create \
             them again in the unit after the merge."
        );
        found = found.warn(table, "catalog.merge_shared_rows_elsewhere", message);
    }
    Ok(found)
}

/// Chèn lại điều kiện bán của nhánh vừa về.
pub(super) async fn keep_conditions(
    context: &RelocationContext,
    receiving: &TenantTx,
) -> Result<(), Error> {
    // Module đang tắt ở chương trình này thì database nhận có thể chưa có bảng của nó: khi đó không dòng nào sang.
    if !context.target_has_module("catalog").await? {
        return Ok(());
    }
    let above = above(receiving, context).await?;
    let source = context.source_latest();
    let groups = source.find::<CategoryGroup>().all().await?;
    let rules = source.find::<Rule>().all().await?;
    let units = groups.iter().map(|row| row.org_id).chain(rules.iter().map(|row| row.org_id));
    let units: BTreeSet<Uuid> = units.collect();
    let units: Vec<OrgId> = units.into_iter().map(OrgId::from_uuid).collect();
    let tree = OrgTree::ancestors_of(&source, context.source_tenant(), &units).await?;
    let mut reach: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (unit, one) in tree {
        reach.entry(unit.as_uuid()).or_default().insert(one.as_uuid());
    }
    // Dòng khách nhận đang giữ có ràng buộc hàng ở nút `unit` của nhánh vừa về không.
    let binds = |held: &Uuid, unit: &Uuid| {
        above.contains(held) || reach.get(unit).is_some_and(|units| units.contains(held))
    };
    let tenant = TenantKey::new(context.target_tenant());

    let sent: Vec<Uuid> = groups.iter().map(|row| row.id).collect();
    let held = homes(receiving, CategoryGroup::ID, CategoryGroup::ORG_ID, &sent).await?;
    let lost = groups
        .into_iter()
        .filter(|row| held.get(&row.id).is_some_and(|unit| !binds(unit, &row.org_id)));
    let lost: Vec<CategoryGroup> =
        lost.map(|row| CategoryGroup { id: Uuid::now_v7(), tenant_id: tenant, ..row }).collect();
    let mut kept = lost.len();
    receiving.insert_many(lost).exec().await?;

    let sent: Vec<Uuid> = rules.iter().map(|row| row.id).collect();
    let held = homes(receiving, Rule::ID, Rule::ORG_ID, &sent).await?;
    let lost = rules
        .into_iter()
        .filter(|row| held.get(&row.id).is_some_and(|unit| !binds(unit, &row.org_id)));
    let lost: Vec<Rule> =
        lost.map(|row| Rule { id: Uuid::now_v7(), tenant_id: tenant, ..row }).collect();
    kept += lost.len();
    receiving.insert_many(lost).exec().await?;
    if kept > 0 {
        tracing::info!(
            count = kept,
            "conditions of sale kept under new ids: the receiving tenant held those of a sibling branch"
        );
    }
    Ok(())
}

/// Chèn lại lệnh ẩn còn hiệu lực ở nhánh vừa về, khi dòng cùng ID mà khách nhận đang giữ không ẩn gì ở nhánh đó: đã gỡ, hay đặt ở một nút mà nhánh không
/// còn nằm dưới (nhánh gộp về chỗ khác). Chỉ ẩn ở chính nhánh; `rehome` sửa nốt cờ `whole`.
pub(super) async fn keep_orders(
    context: &RelocationContext,
    receiving: &TenantTx,
) -> Result<(), Error> {
    if !context.target_has_module("catalog").await? {
        return Ok(());
    }
    let source = context.source_latest();
    let find = source.find::<Restriction>().filter(Restriction::LIFTED_AT.is_null());
    let find = find.filter(Restriction::TARGET_KIND.eq(TargetKind::Category.as_str().to_owned()));
    let sent = find.order_asc(Restriction::ID).all().await?;
    let mut held: HashMap<Uuid, Restriction> = HashMap::new();
    for chunk in sent.chunks(CHUNK) {
        let ids = chunk.iter().map(|row| row.id);
        let find = receiving.find::<Restriction>().filter(Restriction::ID.is_in(ids));
        held.extend(find.all().await?.into_iter().map(|row| (row.id, row)));
    }
    if held.is_empty() {
        return Ok(());
    }
    let above = above(receiving, context).await?;
    let root = context.merged_root();
    let mut kept = 0_usize;
    for row in sent {
        // Dòng vừa sang trọn vẹn thì chính nó nằm ở khách nhận.
        let Some(other) = held.get(&row.id).filter(|other| !same_place(other, &row)) else {
            continue;
        };
        // Lệnh "mọi website" có thể còn mang nút của khách cũ. Lệnh khác ở ngoài cây của khách bị gộp là của một nhánh khác.
        let unit = if row.whole { root } else { OrgId::from_uuid(row.org_id) };
        let over = OrgTree::ancestors_of(&source, context.source_tenant(), &[unit]).await?;
        let over: HashSet<Uuid> = over.into_iter().map(|(_, one)| one.as_uuid()).collect();
        if over.is_empty() {
            continue;
        }
        let hides = other.whole || above.contains(&other.org_id) || over.contains(&other.org_id);
        if other.lifted_at.is_none() && hides {
            continue;
        }
        let find = source.find::<RestrictionContent>();
        let content = find.filter(RestrictionContent::ID.eq(row.id)).one().await?;
        let id = Uuid::now_v7();
        let tenant_id = TenantKey::new(context.target_tenant());
        let row = Restriction { id, tenant_id, org_id: unit.as_uuid(), whole: false, ..row };
        receiving.insert(row).exec().await?;
        receiving
            .update::<RestrictionContent>()
            .set(RestrictionContent::CONTENT, content.and_then(|one| one.content))
            .filter(RestrictionContent::ID.eq(id))
            .exec()
            .await?;
        kept += 1;
    }
    if kept > 0 {
        tracing::info!(count = kept, "legal restrictions of the merged tenant kept under new ids");
    }
    Ok(())
}

/// Hai dòng cùng ID nói cùng một điều.
fn same_place(one: &Restriction, other: &Restriction) -> bool {
    (one.org_id, one.whole, one.lifted_at) == (other.org_id, other.whole, other.lifted_at)
}

/// Nút mà khách bị gộp nằm dưới, và mọi nút trên nó.
async fn above<D: Executor>(db: &D, context: &RelocationContext) -> Result<HashSet<Uuid>, Error> {
    let found = OrgTree::ancestors_of(db, context.target_tenant(), &[context.org()]).await?;
    Ok(found.into_iter().map(|(_, one)| one.as_uuid()).collect())
}

/// Nút của những dòng trong `ids` mà `db` đang giữ.
async fn homes<D, R>(
    db: &D,
    id: Col<R, Uuid>,
    org: Col<R, Uuid>,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Uuid>, Error>
where
    D: Queries + Sync,
    R: Record,
    R::Scope: AcceptedBy<D::Access>,
{
    let mut found = HashMap::new();
    for chunk in ids.chunks(CHUNK) {
        let find = db.find::<R>().filter(id.is_in(chunk.iter().copied()));
        found.extend(find.select((id, org)).all().await?);
    }
    Ok(found)
}

/// Số dòng của khách bị gộp mà khách nhận đang giữ ở một nút khác các nút `above`.
async fn elsewhere<R>(
    context: &RelocationContext,
    above: &HashSet<Uuid>,
    id: Col<R, Uuid>,
    org: Col<R, Uuid>,
) -> Result<usize, Error>
where
    R: Record<Scope = Tenant>,
{
    let source = context.source_latest();
    let ids: Vec<Uuid> =
        source.find::<R>().select((id,)).all().await?.into_iter().map(|(id,)| id).collect();
    let held = homes(&context.target_latest(), id, org, &ids).await?;
    Ok(held.values().filter(|unit| !above.contains(unit)).count())
}
