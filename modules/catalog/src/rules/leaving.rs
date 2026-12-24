//! Xoá, dời, rút nhóm một danh mục mà không để hàng ĐANG BÁN ra khỏi luật. Đổi danh mục của từng sản phẩm thì qua điều kiện bán
//! (`ProductService::edit`); lệnh trên danh mục đổi quy tắc của mọi hàng bên trong mà không chạm sản phẩm nào, nên phải tự kiểm ở đây.
//!
//! - Xoá: không được khi còn hàng đang bán theo quy tắc của danh mục trên nó.
//! - Dời, rút nhóm: không được làm hàng đang bán thôi thuộc nhóm nhãn ([`Labelled`]). Chuyển sang một nhóm nhãn khác thì được: đó là lời
//!   khai của người làm, như khi họ đổi danh mục của chính sản phẩm.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use super::entity::{CategoryGroup, Rule};
use super::pack;
use crate::entity::{Category, Product, ProductCategory};
use crate::products::{Kind, Status};
use crate::readiness::require_person;
use crate::{scope, tree};

/// Số sản phẩm mỗi lượt đọc.
const BATCH: u64 = if cfg!(test) { 2 } else { 500 };

/// Ra khỏi danh mục có quy tắc thì chỉ một người chuyển được.
pub(crate) async fn ensure_may_leave(
    transaction: &TenantTx,
    principal: &Principal,
    left: Vec<Uuid>,
) -> Result<(), Error> {
    if !left.is_empty() && has_rules(transaction, left).await? {
        return require_person(principal);
    }
    Ok(())
}

/// Danh mục `id` nằm dưới `above` sắp bị xoá: hàng bên trong ra khỏi mọi quy tắc của `above`.
pub(crate) async fn ensure_may_drop(
    transaction: &TenantTx,
    principal: &Principal,
    id: Uuid,
    above: Vec<Uuid>,
) -> Result<(), Error> {
    if has_rules(transaction, vec![id]).await? {
        return Err(Error::conflict(
            "catalog.category_has_rules",
            "The category is in groups of the law pack or has rules of the shop; a person must take them off first.",
        ));
    }
    if above.is_empty() || !has_rules(transaction, above).await? {
        return Ok(());
    }
    require_person(principal)?;
    let linked = transaction.sub(ProductCategory::ID).filter(ProductCategory::CATEGORY_ID.eq(id));
    let selling = transaction
        .find::<Product>()
        .filter(Product::STATUS.eq(Status::Active.as_str().to_owned()))
        .filter(Product::ID.exists_in(linked, ProductCategory::PRODUCT_ID));
    if selling.exists().await? { Err(on_sale()) } else { Ok(()) }
}

fn on_sale() -> Error {
    Error::conflict(
        "catalog.category_on_sale",
        "Products on sale are in this category, and this would take them out of rules they follow. Put them in another category, or \
         stop selling them, first.",
    )
}

async fn has_rules(transaction: &TenantTx, ids: Vec<Uuid>) -> Result<bool, Error> {
    let of_groups = CategoryGroup::CATEGORY_ID.is_in(ids.clone());
    if transaction.find::<CategoryGroup>().filter(of_groups).exists().await? {
        return Ok(true);
    }
    let of_rules = Rule::CATEGORY_ID.is_in(ids.into_iter().map(Some));
    transaction.find::<Rule>().filter(of_rules).exists().await
}

/// Danh mục nào đang thuộc nhóm nhãn, tính riêng cho từng nút có hàng đang bán dưới một danh mục: nhóm do nhánh này đặt không cứu được hàng
/// của nhánh khác. Chụp trước khi đổi ([`before`](Self::before)), rồi so sau khi đổi.
pub(crate) struct Labelled(Vec<Unit>);

struct Unit {
    org: Uuid,
    /// Nó và các nút trên nó.
    chain: HashSet<Uuid>,
    labelled: HashSet<Uuid>,
}

impl Labelled {
    /// Trước khi đổi danh mục `id`.
    pub(crate) async fn before(
        transaction: &TenantTx,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Labelled, Error> {
        let inside = tree::subtree(transaction, id, false).await?;
        let mut units = Vec::new();
        let mut last = Uuid::nil();
        loop {
            // Mỗi vòng một nút: số vòng theo số nút có hàng đang bán ở đây, không theo số sản phẩm.
            let find = transaction.find::<Product>().filter(selling_in(transaction, &inside));
            let find = find.filter(Product::ORG_ID.gt(last));
            let find = find.order_asc(Product::ORG_ID).limit(1).select((Product::ORG_ID,));
            let Some((org,)) = find.all().await?.pop() else { break };
            let chain = scope::chain(transaction, tenant, org).await?.into_iter().collect();
            units.push(Unit { org, chain, labelled: HashSet::new() });
            last = org;
        }
        if !units.is_empty() {
            let now = Snapshot::read(transaction).await?;
            for unit in &mut units {
                unit.labelled = now.labelled_for(&unit.chain);
            }
        }
        Ok(Labelled(units))
    }

    /// Sau khi đổi: hàng đang bán nào vừa mất nhóm nhãn cuối cùng thì từ chối.
    pub(crate) async fn ensure_kept(self, transaction: &TenantTx) -> Result<(), Error> {
        if self.0.is_empty() {
            return Ok(());
        }
        let now = Snapshot::read(transaction).await?;
        for unit in self.0 {
            let labelled = now.labelled_for(&unit.chain);
            let lost: Vec<Uuid> = unit.labelled.difference(&labelled).copied().collect();
            if !lost.is_empty() && any_left_out(transaction, unit.org, &lost, &labelled).await? {
                return Err(on_sale());
            }
        }
        Ok(())
    }
}

/// Hàng đang bán cần nhãn, trong một trong các danh mục `ids`.
fn selling_in(transaction: &TenantTx, ids: &[Uuid]) -> Cond<Product> {
    let linked = transaction.sub(ProductCategory::ID);
    let linked = linked.filter(ProductCategory::CATEGORY_ID.is_in(ids.iter().copied()));
    Cond::all()
        .with(Product::STATUS.eq(Status::Active.as_str().to_owned()))
        .with(Product::KIND.eq(Kind::Physical.as_str().to_owned()))
        .with(Product::ID.exists_in(linked, ProductCategory::PRODUCT_ID))
}

/// Có hàng đang bán của nút `org` trong `lost` mà không danh mục nào của nó thuộc `labelled`.
async fn any_left_out(
    transaction: &TenantTx,
    org: Uuid,
    lost: &[Uuid],
    labelled: &HashSet<Uuid>,
) -> Result<bool, Error> {
    let mut after = Uuid::nil();
    loop {
        let find = transaction.find::<Product>().filter(selling_in(transaction, lost));
        let find = find.filter(Product::ORG_ID.eq(org));
        let find = find.filter(Product::ID.gt(after)).order_asc(Product::ID).limit(BATCH);
        let ids: Vec<Uuid> =
            find.select((Product::ID,)).all().await?.into_iter().map(|(id,)| id).collect();
        let Some(last) = ids.last().copied() else { return Ok(false) };
        let links = transaction.find::<ProductCategory>();
        let links = links.filter(ProductCategory::PRODUCT_ID.is_in(ids.iter().copied()));
        let links = links.select((ProductCategory::PRODUCT_ID, ProductCategory::CATEGORY_ID));
        let links = links.all().await?.into_iter();
        let kept: HashSet<Uuid> =
            links.filter(|(_, category)| labelled.contains(category)).map(|(id, _)| id).collect();
        if ids.iter().any(|id| !kept.contains(id)) {
            return Ok(true);
        }
        after = last;
    }
}

/// Cây danh mục và mọi nhóm nhãn của khách, lúc này.
struct Snapshot {
    parents: HashMap<Uuid, Option<Uuid>>,
    /// (danh mục, nút đã đặt).
    grouped: Vec<(Uuid, Uuid)>,
}

impl Snapshot {
    async fn read(transaction: &TenantTx) -> Result<Snapshot, Error> {
        let rows = transaction.find::<Category>().select((Category::ID, Category::PARENT_ID));
        let parents = rows.all().await?.into_iter().collect();
        let columns =
            (CategoryGroup::CATEGORY_ID, CategoryGroup::ORG_ID, CategoryGroup::GROUP_CODE);
        let rows = transaction.find::<CategoryGroup>().select(columns).all().await?;
        let law = pack::law()?;
        let labels = |code: &str| law.with_included([code]).iter().any(|group| group.classifies);
        let grouped = rows.into_iter().filter(|(_, _, code)| labels(code));
        Ok(Snapshot { parents, grouped: grouped.map(|(id, org, _)| (id, org)).collect() })
    }

    /// Danh mục thuộc nhóm nhãn đối với hàng của nút có `chain`: tự nó, hay một danh mục trên nó.
    fn labelled_for(&self, chain: &HashSet<Uuid>) -> HashSet<Uuid> {
        let own: HashSet<Uuid> =
            self.grouped.iter().filter(|(_, org)| chain.contains(org)).map(|(id, _)| *id).collect();
        let labelled = |start: Uuid| {
            // Tối đa `READ_DEPTH` cấp; dữ liệu hỏng thành vòng thì cũng dừng.
            let above =
                std::iter::successors(Some(start), |id| self.parents.get(id).copied().flatten());
            above.take(tree::READ_DEPTH + 1).any(|id| own.contains(&id))
        };
        self.parents.keys().copied().filter(|id| labelled(*id)).collect()
    }
}
