//! Combo (sản phẩm loại `bundle`): mỗi biến thể của nó gồm những biến thể nào của sản phẩm khác, mỗi thứ bao nhiêu.
//!
//! - Thành phần là một phần của khối sản phẩm combo: sửa qua `ProductService::edit`, cùng phiên bản.
//! - Combo không chứa combo: đặt thành phần giữ khoá chia sẻ trên sản phẩm của thành phần, đổi loại giữ khoá ghi trên chính nó, nên hai
//!   lệnh cùng lúc không lách được.
//! - **Còn bán được hay không thì TÍNH lúc đọc**, không ghi vào combo: thành phần ngừng bán thì combo tự hết mua được ở mọi nơi (danh
//!   sách, `VariantInfo::sellable`), bán lại thì combo tự bán lại. Ghi trạng thái sang combo thì một lệnh ngừng bán phải sửa mọi
//!   combo của mọi nhánh, và không biết lúc nào mở lại.
//! - Dòng trỏ tới thứ đã mất (xoá hẳn, ở lại khách cũ sau lượt tách) được GIỮ: combo thiếu một món thì không được bán, chứ không lặng lẽ
//!   thành combo ít món hơn.
//! - Giá combo là giá niêm yết của nó, không cộng từ các món. Chia tiền đã thu của combo về từng món (hoá đơn, trả một món): `split.rs`.

mod entity;
mod events;
mod http;
pub(crate) mod public;
mod service;
pub(crate) mod split;
#[cfg(test)]
mod tests;
mod tools;

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{
    AcceptedBy, Cond, Executor, Queries, RecordInfo, Sub, Tenant, TenantRead, TenantTx,
};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId, root_of};
use uuid::Uuid;

pub(crate) use entity::BundleItem;
pub(crate) use http::ComponentResponse;

use crate::categories::fail_if;
use crate::entity::{Product, Variant};
use crate::products::{Kind, ProductFull, Status};
use crate::restrictions::Hidden;
use crate::{Core, scope};
use events::{BundleComponentsChanged, BundleSnapshot, ComponentSnapshot};

/// Số thành phần tối đa của một biến thể combo.
pub(crate) const COMPONENTS_MAX: usize = 20;
/// Số lượng tối đa của một thành phần.
const QUANTITY_MAX: i32 = 1_000;
/// Số biến thể combo mỗi câu đọc.
const VARIANTS_PER_QUERY: usize = 5_000;

/// Khai thêm vào manifest: record, event.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest.records([RecordInfo::of::<BundleItem>()]).events(events::all())
}

/// Đăng ký route, tool MCP.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    context.tools(tools::all(&core.products))?;
    context.routes(http::routes(core.products.clone()))
}

/// Thành phần gửi lên, chưa kiểm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ComponentInput {
    pub variant_id: Uuid,
    pub quantity: i32,
}

/// Một thành phần của một biến thể combo, và tình trạng của nó lúc đọc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Component {
    pub row: BundleItem,
    /// `None`: biến thể không còn (xoá, trong thùng rác, hay ở khách khác sau lượt tách).
    pub part: Option<Part>,
}

impl Component {
    pub(crate) fn sellable(&self) -> bool {
        self.part.as_ref().is_some_and(|part| part.sellable)
    }
}

/// Biến thể làm thành phần.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    pub product_id: Uuid,
    pub sku: String,
    /// Sản phẩm của nó đang bán và nó đang bật: cùng nghĩa với `VariantInfo::sellable`.
    pub sellable: bool,
    /// Nút của sản phẩm.
    pub org_id: Uuid,
    /// Sản phẩm từng mở bán: tên, ảnh của nó đã từng công khai.
    pub published: bool,
}

/// Biến thể `ids` lúc này. Ba truy vấn; biến thể trong thùng rác thì không có. Món đang bị ẩn vì lý do pháp lý ở mọi website thì không bán được.
async fn parts<D: Queries + Sync>(
    db: &D,
    tenant: TenantId,
    ids: BTreeSet<Uuid>,
) -> Result<HashMap<Uuid, Part>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let hidden = Hidden::at(db, tenant, None).await?;
    let find = db.find::<Variant>().filter(Variant::ID.is_in(ids));
    let columns = (Variant::ID, Variant::PRODUCT_ID, Variant::SKU, Variant::ACTIVE);
    let rows = find.select(columns).all().await?;
    let products: BTreeSet<Uuid> = rows.iter().map(|(_, product, ..)| *product).collect();
    let find = db.find::<Product>().filter(Product::ID.is_in(products));
    let columns =
        (Product::ID, Product::ORG_ID, Product::STATUS, Product::KIND, Product::FIRST_ACTIVE_AT);
    let found = find.select(columns).all().await?;
    let found = found.into_iter().map(|(id, org, status, kind, first)| {
        // Combo trong combo không bán được: không đặt được, nhưng gộp hai khách có thể ra nó (khách kia đã đổi loại hàng ở nút trên).
        let whole = kind != Kind::Bundle.as_str();
        (id, (org, status == Status::Active.as_str() && whole, first))
    });
    let found: HashMap<Uuid, _> = found.collect();
    let parts = rows.into_iter().filter_map(|(id, product_id, sku, active)| {
        let (org_id, selling, first) = found.get(&product_id)?;
        let sellable = active && *selling && !hidden.ordered(product_id);
        let published = first.is_some();
        Some((id, Part { product_id, sku, sellable, org_id: *org_id, published }))
    });
    Ok(parts.collect())
}

/// Các cặp (nút của combo, nút của món) trong `pairs` mà combo KHÔNG còn dùng được món: món phải ở nút của combo hay nút trên. Đã kiểm lúc đặt
/// món, nhưng một nhánh dời chỗ trong cây thì nút trên của nó đổi. Thường không truy vấn gì; không thì một câu.
async fn out_of_reach<D: Queries + Executor + Sync>(
    db: &D,
    tenant: TenantId,
    pairs: impl IntoIterator<Item = (Uuid, Uuid)>,
) -> Result<BTreeSet<(Uuid, Uuid)>, Error> {
    let root = root_of(tenant).as_uuid();
    let mut doubtful: BTreeSet<(Uuid, Uuid)> =
        pairs.into_iter().filter(|(own, part)| own != part && *part != root).collect();
    if doubtful.is_empty() {
        return Ok(doubtful);
    }
    let units: BTreeSet<Uuid> = doubtful.iter().map(|(own, _)| *own).collect();
    let units: Vec<OrgId> = units.into_iter().map(OrgId::from_uuid).collect();
    for (own, above) in OrgTree::ancestors_of(db, tenant, &units).await? {
        doubtful.remove(&(own.as_uuid(), above.as_uuid()));
    }
    Ok(doubtful)
}

/// Thành phần của sản phẩm `product`, theo biến thể rồi thứ tự đã đặt. Không truy vấn khi nó không phải combo.
pub(crate) async fn of_product<D: Queries + Executor + Sync>(
    db: &D,
    product: &Product,
) -> Result<Vec<Component>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    if product.kind != Kind::Bundle.as_str() {
        return Ok(Vec::new());
    }
    let find = db.find::<BundleItem>().filter(BundleItem::PRODUCT_ID.eq(product.id));
    let find = find.order_asc(BundleItem::VARIANT_ID).order_asc(BundleItem::SORT_ORDER);
    let rows = find.all().await?;
    let tenant = TenantId::from_uuid(product.tenant_id.as_uuid());
    let mut parts = parts(db, tenant, rows.iter().map(|row| row.component_id).collect()).await?;
    let org = product.org_id;
    let away = out_of_reach(db, tenant, parts.values().map(|part| (org, part.org_id))).await?;
    // Nằm ngoài tầm với thì như đã mất.
    parts.retain(|_, part| !away.contains(&(org, part.org_id)));
    // Một biến thể có thể nằm trong nhiều cỡ của cùng combo, nên chép chứ không lấy ra.
    let components = rows.into_iter().map(|row| {
        let part = parts.get_mut(&row.component_id).cloned();
        Component { row, part }
    });
    Ok(components.collect())
}

/// Các biến thể combo trong `variants` (biến thể, nút của combo) đang thiếu hàng để bán: có thành phần không bán được, hay thuộc `hidden` (thứ bị
/// ẩn ở website đang hỏi). Tối đa năm truy vấn cho mỗi lô.
pub(crate) async fn broken<D: Queries + Executor + Sync>(
    db: &D,
    tenant: TenantId,
    variants: &HashMap<Uuid, Uuid>,
    hidden: &Hidden,
) -> Result<BTreeSet<Uuid>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let mut broken = BTreeSet::new();
    let ids: Vec<Uuid> = variants.keys().copied().collect();
    for chunk in ids.chunks(VARIANTS_PER_QUERY) {
        let find = db.find::<BundleItem>();
        let find = find.filter(BundleItem::VARIANT_ID.is_in(chunk.iter().copied()));
        let rows = find.select((BundleItem::VARIANT_ID, BundleItem::COMPONENT_ID)).all().await?;
        let parts =
            parts(db, tenant, rows.iter().map(|(_, component)| *component).collect()).await?;
        let closed = hidden.among(db, parts.values().map(|part| part.product_id)).await?;
        let pair = |variant: &Uuid, component: &Uuid| {
            Some((*variants.get(variant)?, parts.get(component)?.org_id))
        };
        let pairs = rows.iter().filter_map(|(variant, component)| pair(variant, component));
        let away = out_of_reach(db, tenant, pairs).await?;
        let filled: BTreeSet<Uuid> = rows.iter().map(|(variant, _)| *variant).collect();
        broken.extend(chunk.iter().filter(|id| !filled.contains(id)));
        let lost = rows.into_iter().filter(|(variant, component)| {
            let near = pair(variant, component).is_some_and(|pair| !away.contains(&pair));
            let sellable = |part: &Part| part.sellable && !closed.contains(&part.product_id);
            !(near && parts.get(component).is_some_and(sellable))
        });
        broken.extend(lost.map(|(variant, _)| variant));
    }
    Ok(broken)
}

/// Các biến thể combo trong `variants` (biến thể, nút của combo) có món ở ngoài tầm với của combo ([`out_of_reach`]).
pub(crate) async fn with_part_away<D: Queries + Executor + Sync>(
    db: &D,
    tenant: TenantId,
    variants: &HashMap<Uuid, Uuid>,
) -> Result<BTreeSet<Uuid>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let mut found = BTreeSet::new();
    let ids: Vec<Uuid> = variants.keys().copied().collect();
    for chunk in ids.chunks(VARIANTS_PER_QUERY) {
        let find = db.find::<BundleItem>();
        let find = find.filter(BundleItem::VARIANT_ID.is_in(chunk.iter().copied()));
        let rows = find.select((BundleItem::VARIANT_ID, BundleItem::COMPONENT_ID)).all().await?;
        let parts =
            parts(db, tenant, rows.iter().map(|(_, component)| *component).collect()).await?;
        let pairs = rows.into_iter().filter_map(|(variant, component)| {
            Some((variant, (*variants.get(&variant)?, parts.get(&component)?.org_id)))
        });
        let pairs: Vec<(Uuid, (Uuid, Uuid))> = pairs.collect();
        let away = out_of_reach(db, tenant, pairs.iter().map(|(_, pair)| *pair)).await?;
        found.extend(pairs.into_iter().filter(|(_, pair)| away.contains(pair)).map(|(id, _)| id));
    }
    Ok(found)
}

/// Các biến thể combo trong `variants` có món thuộc `hidden`. Không truy vấn khi không gì bị ẩn.
pub(crate) async fn with_hidden_part<D: Queries + Sync>(
    db: &D,
    variants: impl IntoIterator<Item = Uuid>,
    hidden: &Hidden,
) -> Result<BTreeSet<Uuid>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let Some(closed) = hidden.closed_products(db) else { return Ok(BTreeSet::new()) };
    let closed = db.sub(Product::ID).filter(closed);
    let own = db.sub(Variant::ID).filter(Variant::PRODUCT_ID.exists_in(closed, Product::ID));
    let find = db.find::<BundleItem>().filter(BundleItem::VARIANT_ID.is_in(variants));
    let find = find.filter(BundleItem::COMPONENT_ID.in_sub(own));
    let rows = find.select((BundleItem::VARIANT_ID,)).all().await?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// Biến thể có một thành phần không bán được, trong SQL: cùng luật với [`broken`]. `hidden`: thứ bị ẩn ở website đó. `units`: các nút website
/// thấy, món ngoài đó là không bán được; `None` (website cả khách) thì không xét nút: sau khi dời
/// nhánh, combo có món ngoài tầm với không có dòng giá ([`with_part_away`]). Biến thể không phải combo thì không có dòng nào nên
/// không bao giờ khớp.
pub(crate) fn has_broken_part<D: Queries>(
    read: &D,
    units: Option<&[Uuid]>,
    hidden: &Hidden,
) -> Cond<Variant>
where
    Tenant: AcceptedBy<D::Access>,
{
    Variant::ID.exists_in(broken_parts(read, units, hidden), BundleItem::VARIANT_ID)
}

/// Các dòng thành phần không bán được: của [`has_broken_part`], cho bảng khác có ID biến thể.
pub(crate) fn broken_parts<D: Queries>(
    read: &D,
    units: Option<&[Uuid]>,
    hidden: &Hidden,
) -> Sub<BundleItem, Uuid>
where
    Tenant: AcceptedBy<D::Access>,
{
    let mut selling = read
        .sub(Product::ID)
        .filter(Product::STATUS.eq(Status::Active.as_str().to_owned()))
        .filter(Product::KIND.ne(Kind::Bundle.as_str().to_owned()));
    if let Some(units) = units {
        selling = selling.filter(Product::ORG_ID.is_in(units.to_vec()));
    }
    if let Some(open) = hidden.open_products(read) {
        selling = selling.filter(open);
    }
    let good = read
        .sub(Variant::ID)
        .filter(Variant::ACTIVE.eq(true))
        .filter(Variant::PRODUCT_ID.exists_in(selling, Product::ID));
    read.sub(BundleItem::ID).filter(!BundleItem::COMPONENT_ID.exists_in(good, Variant::ID))
}

/// Đổi loại của `full` sang `kind` được không. Loại `bundle` cố định từ lần mở bán đầu: đơn hàng và kho đã tính theo nó.
pub(crate) async fn ensure_kind(
    transaction: &TenantTx,
    full: &ProductFull,
    kind: Kind,
) -> Result<(), Error> {
    let was = full.product.kind == Kind::Bundle.as_str();
    let becomes = kind == Kind::Bundle;
    if was == becomes {
        return Ok(());
    }
    if full.product.first_active_at.is_some() {
        return Err(Error::conflict(
            "catalog.bundle_kind_fixed",
            "The product has been on sale, so it cannot become a bundle or stop being one; create another product.",
        ));
    }
    if was && !full.components.is_empty() {
        return Err(Error::conflict(
            "catalog.bundle_has_components",
            "The bundle still has components; remove them first.",
        ));
    }
    let own: Vec<Uuid> = full.variants.iter().map(|variant| variant.row.id).collect();
    let find = transaction.find::<BundleItem>().filter(BundleItem::COMPONENT_ID.is_in(own));
    if becomes && find.exists().await? {
        return Err(Error::conflict(
            "catalog.used_in_bundle",
            "A bundle contains this product, and a bundle cannot contain another one; take it out of that bundle first.",
        ));
    }
    Ok(())
}

/// Thay cả danh sách thành phần của biến thể `variant_id` (đã xét là của `full`). `None`: không đổi gì.
pub(crate) async fn change(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    full: &mut ProductFull,
    variant_id: Uuid,
    given: &[ComponentInput],
) -> Result<Option<BundleComponentsChanged>, Error> {
    if full.product.kind != Kind::Bundle.as_str() {
        return Err(Error::conflict(
            "catalog.not_a_bundle",
            "Only a product of the kind `bundle` has components.",
        ));
    }
    check(given)?;
    let own = |full: &ProductFull| -> Vec<Component> {
        full.components.iter().filter(|one| one.row.variant_id == variant_id).cloned().collect()
    };
    let before = own(full);
    let same = before.iter().map(|one| (one.row.component_id, one.row.quantity));
    if same.eq(given.iter().map(|one| (one.variant_id, one.quantity))) {
        return Ok(None);
    }
    let kept: BTreeSet<Uuid> = before.iter().map(|one| one.row.component_id).collect();
    let org = full.product.org_id;
    let parts = lock_parts(transaction, tenant, principal, org, given, &kept).await?;
    // Combo từng mở bán có trang công khai, kể cả khi đang ngừng bán: món chưa từng bán mà vào đó là lộ hàng nháp.
    let draft = |id: Uuid| parts.get(&id).is_some_and(|part| !part.published);
    let exposed = full.product.first_active_at.is_some();
    if exposed && given.iter().any(|one| draft(one.variant_id) && !kept.contains(&one.variant_id)) {
        return Err(Error::validation(vec![FieldError::new(
            "components.variant_id",
            "never_on_sale",
            "lists a variant of a product that has never been on sale; put that product on sale first",
        )]));
    }
    let rows = given.iter().zip(0..).map(|(one, sort_order)| BundleItem {
        id: Uuid::now_v7(),
        tenant_id: full.product.tenant_id,
        product_id: full.product.id,
        variant_id,
        component_id: one.variant_id,
        quantity: one.quantity,
        sort_order,
    });
    let rows: Vec<BundleItem> = rows.collect();
    let old = BundleItem::VARIANT_ID.eq(variant_id);
    transaction.delete::<BundleItem>().filter(old).exec().await?;
    if !rows.is_empty() {
        transaction.insert_many(rows.clone()).exec().await?;
    }
    full.components.retain(|one| one.row.variant_id != variant_id);
    full.components.extend(rows.into_iter().map(|row| {
        let part = parts.get(&row.component_id).cloned();
        Component { row, part }
    }));
    full.components.sort_by_key(|one| (one.row.variant_id, one.row.sort_order));
    let tell = |components: &[Component]| BundleSnapshot {
        org_id: full.product.org_id,
        product_id: full.product.id,
        variant_id,
        components: components
            .iter()
            .map(|one| ComponentSnapshot {
                variant_id: one.row.component_id,
                quantity: one.row.quantity,
            })
            .collect(),
    };
    Ok(Some(BundleComponentsChanged(Change::updated(tell(&before), tell(&own(full))))))
}

fn check(given: &[ComponentInput]) -> Result<(), Error> {
    let mut problems = Vec::new();
    if given.len() > COMPONENTS_MAX {
        problems.push(
            FieldError::new("components", "length", "must have at most {max} entries")
                .with_param("max", COMPONENTS_MAX),
        );
    }
    let distinct: BTreeSet<Uuid> = given.iter().map(|one| one.variant_id).collect();
    if distinct.len() != given.len() {
        problems.push(FieldError::new("components", "duplicate", "lists the same id twice"));
    }
    if given.iter().any(|one| !(1..=QUANTITY_MAX).contains(&one.quantity)) {
        problems.push(
            FieldError::new("components.quantity", "range", "must be 1 to {max}")
                .with_param("max", QUANTITY_MAX),
        );
    }
    fail_if(problems)
}

/// Các biến thể `given` dùng được trong combo ở nút `org`: của nút đó hay nút trên, và không phải combo. Của nhánh khác, hay hàng nháp của nút trên
/// mà người gọi không đọc được, thì báo y như không có; món đã nằm sẵn trong combo (`kept`) thì không xét lại điều sau, để còn sửa được combo.
/// Giữ khoá chia sẻ trên sản phẩm của chúng, để không cái nào thành combo giữa chừng.
async fn lock_parts(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    org: Uuid,
    given: &[ComponentInput],
    kept: &BTreeSet<Uuid>,
) -> Result<HashMap<Uuid, Part>, Error> {
    if given.is_empty() {
        return Ok(HashMap::new());
    }
    let of_given = || Variant::ID.is_in(given.iter().map(|one| one.variant_id));
    let find = transaction.find::<Variant>().filter(of_given());
    let products = find.select((Variant::PRODUCT_ID,)).all().await?;
    let products: BTreeSet<Uuid> = products.into_iter().map(|(id,)| id).collect();
    let chain = scope::chain(transaction, tenant, org).await?;
    let locked = transaction
        .find::<Product>()
        .filter(Product::ID.is_in(products))
        .filter(Product::ORG_ID.is_in(chain))
        .order_asc(Product::ID)
        .for_share()
        .all()
        .await?;
    let sold = |product: &Product| product.first_active_at.is_some();
    let rows = locked.iter().map(|product| (product.org_id, sold(product)));
    let unread = scope::unread_drafts(transaction, principal, org, rows).await?;
    // Đọc biến thể lại SAU khi khoá: nó có thể vừa bị xoá trong lúc chờ.
    let parts =
        parts(transaction, tenant.id(), given.iter().map(|one| one.variant_id).collect()).await?;
    let mut problems = Vec::new();
    let of = |one: &ComponentInput| {
        let part = parts.get(&one.variant_id)?;
        let seen = |product: &Product| {
            sold(product) || !unread.contains(&product.org_id) || kept.contains(&one.variant_id)
        };
        locked.iter().find(|product| product.id == part.product_id && seen(product))
    };
    if given.iter().any(|one| of(one).is_none()) {
        problems.push(FieldError::new(
            "components.variant_id",
            "not_found",
            "lists a variant that does not exist",
        ));
    }
    if given.iter().filter_map(of).any(|product| product.kind == Kind::Bundle.as_str()) {
        problems.push(FieldError::new(
            "components.variant_id",
            "bundle",
            "lists a variant of a bundle: a bundle cannot contain another",
        ));
    }
    fail_if(problems)?;
    Ok(parts)
}

/// Xoá thành phần của biến thể combo vừa bị xoá.
pub(crate) async fn drop_variant(
    transaction: &TenantTx,
    full: &mut ProductFull,
    variant_id: Uuid,
) -> Result<(), Error> {
    if full.components.iter().any(|one| one.row.variant_id == variant_id) {
        full.components.retain(|one| one.row.variant_id != variant_id);
        let of_variant = BundleItem::VARIANT_ID.eq(variant_id);
        transaction.delete::<BundleItem>().filter(of_variant).exec().await?;
    }
    Ok(())
}

/// Xoá thành phần của các combo `products` bị xoá hẳn. Combo KHÁC chứa hàng vừa xoá giữ dòng của nó (xem đầu file).
pub(crate) async fn erase(transaction: &TenantTx, products: &[Uuid]) -> Result<(), Error> {
    let of_products = BundleItem::PRODUCT_ID.is_in(products.to_vec());
    transaction.delete::<BundleItem>().filter(of_products).exec().await?;
    Ok(())
}

impl ProductFull {
    /// Món thuộc `hidden` (bị ẩn ở website đang hỏi) coi như không bán được ở đó.
    pub(crate) async fn without_hidden_parts(
        mut self,
        read: &TenantRead<'_>,
        hidden: &Hidden,
    ) -> Result<Self, Error> {
        let parts = self.components.iter().filter_map(|one| Some(one.part.as_ref()?.product_id));
        let closed = hidden.among(read, parts).await?;
        for part in self.components.iter_mut().filter_map(|one| one.part.as_mut()) {
            part.sellable &= !closed.contains(&part.product_id);
        }
        Ok(self)
    }

    /// Biến thể `variant_id` có đủ thành phần đang bán. Sản phẩm không phải combo: luôn đúng. Chỉ dùng với khối đọc bằng `assemble_one`.
    pub(crate) fn parts_sellable(&self, variant_id: Uuid) -> bool {
        if self.product.kind != Kind::Bundle.as_str() {
            return true;
        }
        let mut own = self.components.iter().filter(|one| one.row.variant_id == variant_id);
        let any = own.clone().next().is_some();
        any && own.all(Component::sellable)
    }

    /// Số biến thể đang bật mà chưa khai thành phần, và số có thành phần không bán được.
    pub(crate) fn unready_bundles(&self) -> (usize, usize) {
        if self.product.kind != Kind::Bundle.as_str() {
            return (0, 0);
        }
        let selling = self.variants.iter().filter(|variant| variant.row.active);
        let broken = selling.filter(|variant| !self.parts_sellable(variant.row.id));
        let empty = |id: Uuid| !self.components.iter().any(|one| one.row.variant_id == id);
        let (empty, lost): (Vec<_>, Vec<_>) = broken.partition(|variant| empty(variant.row.id));
        (empty.len(), lost.len())
    }
}
