//! Hàng gói luật không cho TRƯNG BÀY trên mạng (`Require::Ban { no_display }`; thuốc lá các loại: chặn sớm hơn luật, `docs/DECISIONS.md`): từ ngày quy tắc có hiệu lực, nó, danh mục của nó và combo có nó không còn ở đâu
//! trên website, như thứ bị ẩn vì lý do pháp lý (451). Tính lúc hỏi, từ ngày ghi trong gói luật: dời ngày là đổi một dòng dữ liệu, và đúng 0 giờ
//! không phải chờ job nào. Trước ngày đó không câu truy vấn nào chạy; sau ngày đó cửa hàng không có nhóm này tốn một câu.
//!
//! Chỉ đọc DANH MỤC bị cấm; hàng trong đó là một điều kiện của câu truy vấn, không phải một danh sách ID: cửa hàng có thể có hàng chục nghìn
//! hàng như vậy.
//!
//! Ảnh thì phải đóng bằng tay: lượt kiểm đầu ngày gọi [`ProductService::close_undisplayed`].

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::db::{AcceptedBy, Cond, Executor, Queries, Tenant};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::Date;
use uuid::Uuid;

use super::applied::{Duty, today};
use super::entity::CategoryGroup;
use super::pack::{self, Require};
use crate::bundles::BundleItem;
use crate::closing::{self, SettleGoods};
use crate::config::Shop;
use crate::entity::{Category, Product, ProductCategory, Variant};
use crate::products::ProductService;
use crate::tree;

/// Thứ không được trưng bày.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Undisplayed {
    /// Danh mục mang nhóm bị cấm, do nút nào xếp cũng tính.
    pub roots: BTreeSet<Uuid>,
    /// Danh mục không có trang ở website đang hỏi.
    pub categories: BTreeSet<Uuid>,
    shelves: Vec<Shelf>,
}

/// Hàng nằm trong một trong các danh mục `inside` và thuộc các nút `units`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shelf {
    units: Units,
    inside: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Units {
    All,
    These(Vec<Uuid>),
}

impl Undisplayed {
    /// Mọi hàng trong các danh mục `inside`, của nút nào cũng vậy.
    pub(crate) fn everything_in(inside: Vec<Uuid>) -> Self {
        Undisplayed { shelves: vec![Shelf { units: Units::All, inside }], ..Undisplayed::default() }
    }

    /// Điều kiện "không được trưng bày" của sản phẩm: hàng trong các danh mục đó, và combo có nó. `None`: không có gì như vậy.
    pub(crate) fn products<D: Queries>(&self, db: &D) -> Option<Cond<Product>>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        if self.shelves.is_empty() {
            return None;
        }
        let own = || {
            self.shelves.iter().fold(Cond::any(), |any, shelf| {
                let inside = ProductCategory::CATEGORY_ID.is_in(shelf.inside.iter().copied());
                let linked = db.sub(ProductCategory::ID).filter(inside);
                let mut on =
                    Cond::all().with(Product::ID.exists_in(linked, ProductCategory::PRODUCT_ID));
                if let Units::These(units) = &shelf.units {
                    on = on.with(Product::ORG_ID.is_in(units.iter().copied()));
                }
                any.with(on)
            })
        };
        let parts = db.sub(Product::ID).filter(own());
        let parts = db.sub(Variant::ID).filter(Variant::PRODUCT_ID.exists_in(parts, Product::ID));
        let holding = db.sub(BundleItem::ID);
        let holding = holding.filter(BundleItem::COMPONENT_ID.exists_in(parts, Variant::ID));
        Some(own().with(Product::ID.exists_in(holding, BundleItem::PRODUCT_ID)))
    }

    /// Hàng không được trưng bày trong các sản phẩm `ids`. Không truy vấn khi không có gì bị cấm.
    pub(crate) async fn among<D: Queries + Sync>(
        &self,
        db: &D,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Result<BTreeSet<Uuid>, Error>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        let ids: BTreeSet<Uuid> = ids.into_iter().collect();
        let Some(banned) = self.products(db).filter(|_| !ids.is_empty()) else {
            return Ok(BTreeSet::new());
        };
        let find = db.find::<Product>().with_deleted().filter(Product::ID.is_in(ids));
        let found = find.filter(banned).select((Product::ID,)).all().await?;
        Ok(found.into_iter().map(|(id,)| id).collect())
    }
}

/// Các nhóm của gói luật mà ngày `day` bị cấm trưng bày.
fn groups_on(day: Date) -> Result<Vec<String>, Error> {
    let law = pack::law()?;
    let banned = law.groups.iter().filter(|group| {
        let mut rules =
            law.with_included([group.code.as_str()]).into_iter().flat_map(|one| &one.rules);
        rules.any(|rule| {
            matches!(rule.require, Require::Ban { no_display: true, .. })
                && Duty::of_law(rule).applies_on(day)
        })
    });
    Ok(banned.map(|group| group.code.clone()).collect())
}

/// Thứ không được trưng bày hôm nay ở website thấy các nút `units` (`None`: cả khách).
pub(crate) async fn undisplayed<D>(
    db: &D,
    tenant: &TenantContext,
    shop: &Shop,
    units: Option<&[Uuid]>,
) -> Result<Undisplayed, Error>
where
    D: Queries + Executor + Sync,
    Tenant: AcceptedBy<D::Access>,
{
    undisplayed_on(db, tenant, shop, units, today()).await
}

/// Như [`undisplayed`] cho ngày `day`, theo nhóm mà các danh mục đang mang HÔM NAY: sổ không giữ nhóm của ngày cũ.
pub(crate) async fn undisplayed_on<D>(
    db: &D,
    tenant: &TenantContext,
    shop: &Shop,
    units: Option<&[Uuid]>,
    day: Date,
) -> Result<Undisplayed, Error>
where
    D: Queries + Executor + Sync,
    Tenant: AcceptedBy<D::Access>,
{
    let mut found = Undisplayed::default();
    let codes = if shop.law { groups_on(day)? } else { Vec::new() };
    if codes.is_empty() {
        return Ok(found);
    }
    let rows = db.find::<CategoryGroup>().filter(CategoryGroup::GROUP_CODE.is_in(codes));
    let rows = rows.select((CategoryGroup::CATEGORY_ID, CategoryGroup::ORG_ID)).all().await?;
    if rows.is_empty() {
        return Ok(found);
    }
    let named = Category::ID.is_in(rows.iter().map(|(category, _)| *category));
    let homes = db.find::<Category>().filter(named).select((Category::ID, Category::ORG_ID));
    let homes: HashMap<Uuid, Uuid> = homes.all().await?.into_iter().collect();
    // Mỗi nút đã xếp nhóm một lượt: nhóm do một nhánh xếp chỉ áp cho hàng của nhánh đó.
    let mut by_unit: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (category, org) in rows {
        let home = homes.get(&category).is_some_and(|home| *home == org);
        if home || units.is_some_and(|units| units.contains(&org)) {
            found.categories.insert(category);
        }
        by_unit.entry(org).or_default().push(category);
    }
    for (org, categories) in by_unit {
        let Some(units) = below(db, tenant, org, units).await? else { continue };
        let inside = tree::forest(db, &categories).await?;
        found.roots.extend(categories);
        found.shelves.push(Shelf { units, inside });
    }
    Ok(found)
}

/// Các nút mà hàng ở đó website nhìn thấy (`seen`, nút của nó trước; `None`: cả khách) và là `org` hay nằm dưới nó. `None`: không có nút nào.
async fn below<D: Executor>(
    db: &D,
    tenant: &TenantContext,
    org: Uuid,
    seen: Option<&[Uuid]>,
) -> Result<Option<Units>, Error> {
    if let Some(seen) = seen {
        // Từ nút của website đi lên: những nút tới `org` là những nút dưới nó.
        let at = seen.iter().position(|unit| *unit == org);
        return Ok(at.map(|at| Units::These(seen[..=at].to_vec())));
    }
    if org == root_of(tenant.id()).as_uuid() {
        return Ok(Some(Units::All));
    }
    let units = OrgTree::descendants(db, tenant.id(), &[OrgId::from_uuid(org)]).await?;
    let units: BTreeSet<Uuid> = units.into_iter().map(|unit| unit.as_uuid()).chain([org]).collect();
    Ok(Some(Units::These(units.into_iter().collect())))
}

impl ProductService {
    /// Đóng ảnh của mọi thứ không được trưng bày hôm nay mà còn mở: danh mục thì ngay, hàng thì xếp job (`closing::SettleGoods`). Chạy lại bao
    /// nhiêu lần cũng được.
    pub(crate) async fn close_undisplayed(&self, tenant: &TenantContext) -> Result<(), Error> {
        let shop = self.shops.of(tenant).await?;
        let found = undisplayed(&tenant.db().read_latest(), tenant, &shop, None).await?;
        if found.roots.is_empty() {
            return Ok(());
        }
        let transaction = tenant.db().begin_write().await?;
        for root in found.roots {
            closing::queue_goods(&transaction, tenant, SettleGoods::open_ones(root)).await?;
        }
        transaction.commit().await?;
        for id in found.categories {
            self.images.settle_branch(tenant, Actor::system(), id).await?;
        }
        Ok(())
    }
}
