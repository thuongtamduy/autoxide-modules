//! Hỏi `catalog` về biến thể: có thật không, có tồn không, theo lô không, tên gì. Luôn hỏi theo lô ID và TRƯỚC khi mở transaction ghi.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use catalog::api::{Catalog, MAX_IDS, ShelfLife, VariantInfo};
use modules_common::scope;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::errors::variant_not_found;
use crate::permissions::INVENTORY_WRITE;

/// Loại hàng có tồn.
const PHYSICAL: &str = "physical";
const BUNDLE: &str = "bundle";

/// What the catalog calls a variant now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
pub(crate) struct GoodsName {
    pub sku: String,
    /// Name of the product, in the default language of the catalog.
    pub name: String,
    /// Options of the variant, such as `Red / M`; empty when it has none.
    pub label: String,
    /// What one of it is, such as a piece or a box; empty when not set.
    pub unit: String,
}

/// Điều kho cần biết về một biến thể có tồn.
#[derive(Debug, Clone)]
pub(crate) struct Traits {
    pub sku: String,
    pub track_lots: bool,
    pub track_expiry: bool,
    pub shelf_life: Option<ShelfLife>,
}

impl Traits {
    /// Của hàng mà `catalog` không biết: gọi bằng ID, chưa thấy lô nào.
    pub(crate) fn unknown(id: Uuid) -> Self {
        Traits { sku: id.to_string(), track_lots: false, track_expiry: false, shelf_life: None }
    }
}

impl From<&VariantInfo> for Traits {
    fn from(info: &VariantInfo) -> Self {
        Traits {
            sku: info.sku.clone(),
            track_lots: info.track_lots,
            track_expiry: info.track_expiry,
            shelf_life: info.shelf_life.clone(),
        }
    }
}

/// Các biến thể đã hỏi, theo ID.
#[derive(Debug, Default)]
pub(crate) struct Goods {
    asked: BTreeSet<Uuid>,
    known: HashMap<Uuid, VariantInfo>,
    /// Hàng đang nằm trong kho mà `catalog` ở khách này không có: sản phẩm của nút trên ở lại khách cũ khi nhánh tách ra. Theo lô hay không thì nhìn
    /// các lô đang có. Chỉ lệnh lấy hàng ra, đếm, sửa sổ nhận nó.
    left: HashMap<Uuid, Traits>,
    /// Hàng đã có sổ ở kho mà lệnh đang làm: đưa ra, đếm, sửa sổ được cả khi sản phẩm của nó nay thuộc nút khác (dời nút, gộp vào chỗ khác, hàng hoàn về
    /// kho không bán nó).
    here: HashSet<Uuid>,
}

/// Thứ phải giữ hay trừ của các dòng đã nêu, sau khi tách combo.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Needs {
    /// Biến thể có tồn → số lượng.
    pub stocked: BTreeMap<Uuid, i64>,
    /// Biến thể bên gọi nêu mà không có gì để giữ: hàng số, dịch vụ.
    pub untracked: Vec<Uuid>,
}

impl Goods {
    pub(crate) async fn load(
        catalog: &dyn Catalog,
        tenant: &TenantContext,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Result<Self, Error> {
        let asked: BTreeSet<Uuid> = ids.into_iter().collect();
        let ids: Vec<Uuid> = asked.iter().copied().collect();
        let mut goods = HashMap::new();
        for ids in ids.chunks(MAX_IDS) {
            let found = catalog.variants(tenant, ids, None).await?;
            goods.extend(found.into_iter().map(|info| (info.id, info)));
        }
        Ok(Goods { asked, known: goods, ..Goods::default() })
    }

    pub(crate) fn one(info: VariantInfo) -> Self {
        Goods {
            asked: BTreeSet::from([info.id]),
            known: HashMap::from([(info.id, info)]),
            ..Goods::default()
        }
    }

    /// Thêm điều biết được từ các lô của một kho, theo biến thể.
    pub(crate) fn with_lots(mut self, lots: HashMap<Uuid, Traits>) -> Self {
        self.here = lots.keys().copied().collect();
        self.left = lots.into_iter().filter(|(id, _)| !self.known.contains_key(id)).collect();
        self
    }

    /// Để chuyển sang kho khác: có sổ ở kho này không cho hàng quyền vào kho kia, trừ khi kho kia cũng đang có sổ của nó (`there`).
    pub(crate) fn bound_for(mut self, there: &HashMap<Uuid, Traits>) -> Self {
        self.here.retain(|id| there.contains_key(id));
        self.left.retain(|id, _| there.contains_key(id));
        self
    }

    pub(crate) fn get(&self, id: Uuid) -> Option<&VariantInfo> {
        self.known.get(&id)
    }

    pub(crate) fn name(&self, id: Uuid) -> Option<GoodsName> {
        self.get(id).map(|info| GoodsName {
            sku: info.sku.clone(),
            name: info.name.clone(),
            label: info.label.clone(),
            unit: info.unit.clone(),
        })
    }

    /// Biến thể `id`, nếu nó có tồn được.
    pub(crate) fn stocked(&self, id: Uuid) -> Result<Traits, Error> {
        if let Some(left) = self.left.get(&id) {
            return Ok(left.clone());
        }
        let info = self.get(id).ok_or_else(|| variant_not_found(id))?;
        if info.kind != PHYSICAL {
            return Err(Error::conflict(
                "inventory.not_stocked",
                "The variant `{id}` has no stock of its own: only physical goods have. For a bundle, use what it contains.",
            )
            .with_param("id", id));
        }
        Ok(info.into())
    }

    /// Biến thể có thật, hay ít ra đang có sổ ở kho.
    pub(crate) fn is_there(&self, id: Uuid) -> bool {
        self.known.contains_key(&id) || self.left.contains_key(&id)
    }

    pub(crate) fn is_tracked(&self, id: Uuid) -> bool {
        self.get(id).is_some_and(|info| info.kind == PHYSICAL)
    }

    pub(crate) fn is_bundle(&self, id: Uuid) -> bool {
        self.get(id).is_some_and(|info| info.kind == BUNDLE)
    }

    /// Biến thể nào trong số đã hỏi mà nơi BÁN ở nút `org` không thấy ([`hidden`](Self::hidden)). Nút gốc bán cho cả khách, như website cả khách: hàng của chi nhánh nào
    /// cũng thấy.
    pub(crate) async fn hidden_at(
        &self,
        catalog: &dyn Catalog,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
    ) -> Result<BTreeSet<Uuid>, Error> {
        self.hidden(catalog, tenant, principal, org, org == scope::root(tenant)).await
    }

    /// Biến thể không có thật, không thuộc nút `org` hay nút trên (trừ khi `everywhere`), hay còn nháp ở nút khác (trừ với người làm được việc ở chính nút của hàng). Gọi
    /// TRƯỚC transaction: nó hỏi `catalog`.
    async fn hidden(
        &self,
        catalog: &dyn Catalog,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        everywhere: bool,
    ) -> Result<BTreeSet<Uuid>, Error> {
        let db = &tenant.db().read_latest();
        let chain = scope::chain(db, tenant, org).await?;
        let known = || self.known.values().filter(|info| !self.here.contains(&info.id));
        let doubtful = known().filter(|info| info.org_id != org && !info.sellable);
        let products: BTreeSet<Uuid> = doubtful.map(|info| info.product_id).collect();
        let products: Vec<Uuid> = products.into_iter().collect();
        let mut drafts = HashSet::new();
        // Quyền ở mỗi nút hỏi một lần, dù nút đó có bao nhiêu hàng nháp.
        let mut works_at: HashMap<Uuid, bool> = HashMap::new();
        for ids in products.chunks(MAX_IDS) {
            for product in catalog.products(tenant, ids).await? {
                if product.status != "draft" {
                    continue;
                }
                let works = match works_at.get(&product.org_id) {
                    Some(known) => *known,
                    None => {
                        let works =
                            scope::allows(principal, db, &INVENTORY_WRITE, product.org_id).await?;
                        works_at.insert(product.org_id, works);
                        works
                    }
                };
                if !works {
                    drafts.insert(product.id);
                }
            }
        }
        let hidden = known()
            .filter(|info| {
                !(everywhere || chain.contains(&info.org_id)) || drafts.contains(&info.product_id)
            })
            .map(|info| info.id);
        Ok(hidden.chain(self.asked.iter().copied().filter(|id| !self.is_there(*id))).collect())
    }

    /// Nơi BÁN ở nút `org` thấy được mọi biến thể đã hỏi. Không có thật, của nút khác, hay còn nháp: một câu trả lời, về ID nhỏ nhất trong số đó. Báo riêng từng loại thì
    /// hỏi hai ID một lúc là dò được ID có thật.
    pub(crate) async fn ensure_visible_at(
        &self,
        catalog: &dyn Catalog,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
    ) -> Result<(), Error> {
        refuse_hidden(&self.hidden_at(catalog, tenant, principal, org).await?)
    }

    /// KHO ở nút `org` nhận được mọi biến thể đã hỏi: của nút đó hay nút trên, và đều là hàng có tồn. Xét loại sau cùng: hàng của nút khác thì câu trả lời không nói nó là loại gì.
    pub(crate) async fn ensure_seen_at(
        &self,
        catalog: &dyn Catalog,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
    ) -> Result<(), Error> {
        refuse_hidden(&self.hidden(catalog, tenant, principal, org, false).await?)?;
        self.asked.iter().try_for_each(|id| self.stocked(*id).map(drop))
    }
}

fn refuse_hidden(hidden: &BTreeSet<Uuid>) -> Result<(), Error> {
    hidden.first().map_or(Ok(()), |id| Err(variant_not_found(*id)))
}

/// Món trong các combo thuộc `ids`, theo combo.
pub(crate) async fn bundles(
    catalog: &dyn Catalog,
    tenant: &TenantContext,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<(Uuid, i64)>>, Error> {
    let mut found = HashMap::new();
    for ids in ids.chunks(MAX_IDS) {
        for bundle in catalog.bundle_components(tenant, ids).await? {
            let parts = bundle.components.iter();
            let parts = parts.map(|part| (part.variant_id, i64::from(part.quantity))).collect();
            found.insert(bundle.variant_id, parts);
        }
    }
    Ok(found)
}

/// Tách `lines` thành thứ phải giữ: combo thành từng món, hàng số và dịch vụ thì không có gì để giữ.
pub(crate) async fn needs(
    catalog: &dyn Catalog,
    tenant: &TenantContext,
    lines: &BTreeMap<Uuid, i64>,
) -> Result<Needs, Error> {
    let goods = Goods::load(catalog, tenant, lines.keys().copied()).await?;
    if let Some(unknown) = lines.keys().find(|id| goods.get(**id).is_none()) {
        return Err(variant_not_found(*unknown));
    }
    let combos: Vec<Uuid> = lines.keys().copied().filter(|id| goods.is_bundle(*id)).collect();
    let combos = bundles(catalog, tenant, &combos).await?;
    let mut parts: Vec<(Uuid, i64)> = Vec::new();
    let mut needs = Needs::default();
    for (id, quantity) in lines {
        if goods.is_tracked(*id) {
            parts.push((*id, *quantity));
        } else if goods.is_bundle(*id) {
            let contents = combos.get(id).map(Vec::as_slice).unwrap_or_default();
            if contents.is_empty() {
                return Err(Error::conflict(
                    "inventory.bundle_empty",
                    "The bundle `{id}` contains nothing, so there is nothing to hold for it.",
                )
                .with_param("id", id));
            }
            for (part, each) in contents {
                // Tối đa 10^9 combo × 1000 mỗi món: vẫn xa trần của `i64`.
                parts.push((*part, each.saturating_mul(*quantity)));
            }
        } else {
            needs.untracked.push(*id);
        }
    }
    let inside = Goods::load(catalog, tenant, parts.iter().map(|(id, _)| *id)).await?;
    for (id, quantity) in parts {
        // Món trong combo có thể là dịch vụ hay hàng số; món đã bị xoá thì combo không giao được.
        if inside.get(id).is_none() {
            return Err(variant_not_found(id));
        }
        if inside.is_tracked(id) {
            let total = needs.stocked.entry(id).or_default();
            *total = total.saturating_add(quantity);
        }
    }
    Ok(needs)
}
