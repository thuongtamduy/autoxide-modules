//! Lúc GỘP, dòng của khách bị gộp có cùng khoá chính với một dòng khách nhận đang giữ thì core bỏ nó: hai dòng là hai bản của một dòng, từ một lần
//! tách trước. Điều đó đúng khi dòng đang có ở nút trên của nhánh vừa về. Khi khách nhận là khách THỨ BA, dòng đang có có thể ở nút của một nhánh
//! khác cùng gốc đã sang trước: nó không nói gì về nhánh vừa về.
//!
//! - **Nhóm hàng, quy tắc bán** ([`RelocationCheck::complete_merge`]): chèn lại bản của nhánh vừa về với ID mới, cùng transaction chép dòng của core, nên
//!   không lúc nào hàng của nhánh bán mà thiếu điều kiện. Chỉ thêm điều kiện cho chính nhánh đó.
//! - **Danh mục, thương hiệu, thuộc tính**: không chèn lại được (địa chỉ, mã là duy nhất trong cả khách, và nhiều nơi giữ ID của chúng), nên bản chạy thử
//!   báo trước cho người vận hành (`docs/DECISIONS.md`, "GỘP: trước").

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::db::{
    AcceptedBy, Col, Executor, Queries, Record, Tenant, TenantKey, TenantTx,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
// Bản ổn định của core không có chỗ nào cho module thấy dòng bị bỏ lúc gộp: `docs/DECISIONS.md`, "Cách làm".
use autoxide_kernel::unstable::tenancy::{
    Narrowed, RelocationCheck, RelocationContext, RelocationKind,
};
use uuid::Uuid;

use crate::attributes::entity::Attribute;
use crate::entity::{Brand, Category};
use crate::rules::entity::{CategoryGroup, Rule};

/// Số ID mỗi câu truy vấn.
const CHUNK: usize = 500;

pub(crate) struct TwinsElsewhere;

#[autoxide_kernel::async_trait]
impl RelocationCheck for TwinsElsewhere {
    fn applies(&self, kind: RelocationKind) -> bool {
        kind == RelocationKind::Merge
    }

    async fn refusals(&self, _context: &RelocationContext) -> Result<Vec<Error>, Error> {
        Ok(Vec::new())
    }

    async fn narrow(&self, context: &RelocationContext) -> Result<Narrowed, Error> {
        let mut found = Narrowed::new();
        let both = context.source_has_module("catalog").await?
            && context.target_has_module("catalog").await?;
        if context.kind() != RelocationKind::Merge || !both {
            return Ok(found);
        }
        let above = above(&context.target_latest(), context).await?;
        let counts = [
            ("catalog_category", elsewhere(context, &above, Category::ID, Category::ORG_ID).await?),
            ("catalog_brand", elsewhere(context, &above, Brand::ID, Brand::ORG_ID).await?),
            (
                "catalog_attribute",
                elsewhere(context, &above, Attribute::ID, Attribute::ORG_ID).await?,
            ),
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

    async fn complete_merge(
        &self,
        context: &RelocationContext,
        receiving: &TenantTx,
    ) -> Result<(), Error> {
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
        let lost: Vec<CategoryGroup> = lost
            .map(|row| CategoryGroup { id: Uuid::now_v7(), tenant_id: tenant, ..row })
            .collect();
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
