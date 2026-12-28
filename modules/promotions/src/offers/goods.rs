//! Hàng trong giỏ như phép tính cần: thuộc danh mục, thương hiệu nào, và luật có cho khuyến mại không.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use catalog::api::MAX_IDS;
use modules_money::{RuleBook, TaxTreatment};
use uuid::Uuid;

use super::Line;
use crate::engine::Item;
use crate::law;
use crate::service::PromotionService;

/// Mức thuế, chỉ để chia đồng lẻ như `orders` chia. Chưa biết thì như không chịu thuế, cũng như ở đó.
fn tax(category: Option<&str>, day: Date) -> TaxTreatment {
    let known = category.and_then(|category| {
        RuleBook::vietnam().and_then(|book| book.treatment_on(category, day)).ok()
    });
    known.unwrap_or(TaxTreatment::NotSubject)
}

impl PromotionService {
    /// Hàng của giỏ. `young`: các nhóm hàng không được khuyến mại cho riêng người mua này. `with_parts`: kèm những gì combo chứa, để xét hàng bị loại trừ.
    pub(super) async fn items(
        &self,
        tenant: &TenantContext,
        lines: &[Line],
        young: &[String],
        with_parts: bool,
        day: Date,
    ) -> Result<Vec<Item>, Error> {
        let tags = self.tags(tenant, lines.iter().map(|line| line.product_id)).await?;
        let inside = match with_parts {
            true => self.inside(tenant, lines.iter().map(|line| line.variant_id)).await?,
            false => HashMap::new(),
        };
        let variants = lines.iter().map(|line| line.variant_id);
        let banned = self.not_promotable(tenant, variants, young, day).await?;
        let items = lines.iter().map(|line| {
            let mut own = tags.get(&line.product_id).cloned().unwrap_or_default();
            own.insert(line.variant_id);
            Item {
                variant_id: line.variant_id,
                product_id: line.product_id,
                quantity: line.quantity,
                amount: line.amount,
                normal: line.before.map_or(line.amount, |before| before.max(line.amount)),
                market: line.everyone,
                from_price_list: line.from_price_list,
                tax: tax(line.tax_category.as_deref(), day),
                // Hàng vừa bị xoá thì không biết nó là gì: không khuyến mại.
                promotable: tags.contains_key(&line.product_id)
                    && !banned.contains(&line.variant_id),
                tags: own,
                inside: inside.get(&line.variant_id).cloned().unwrap_or_default(),
            }
        });
        Ok(items.collect())
    }

    /// Mọi thứ một chương trình có thể nêu để nói tới từng sản phẩm: chính nó, danh mục (kể cả danh mục cha), thương hiệu.
    async fn tags(
        &self,
        tenant: &TenantContext,
        products: impl IntoIterator<Item = Uuid>,
    ) -> Result<HashMap<Uuid, BTreeSet<Uuid>>, Error> {
        let mut tags = HashMap::new();
        let products: BTreeSet<Uuid> = products.into_iter().collect();
        let products: Vec<Uuid> = products.into_iter().collect();
        for ids in products.chunks(MAX_IDS) {
            for info in self.catalog.products(tenant, ids).await? {
                let mut own: BTreeSet<Uuid> = info.category_ids_with_parents.into_iter().collect();
                own.extend(info.brand_id);
                own.insert(info.id);
                tags.insert(info.id, own);
            }
        }
        Ok(tags)
    }

    /// Như [`tags`](Self::tags), của mọi món trong từng combo.
    async fn inside(
        &self,
        tenant: &TenantContext,
        variants: impl IntoIterator<Item = Uuid>,
    ) -> Result<HashMap<Uuid, BTreeSet<Uuid>>, Error> {
        let variants: BTreeSet<Uuid> = variants.into_iter().collect();
        let variants: Vec<Uuid> = variants.into_iter().collect();
        let mut sets = Vec::new();
        for ids in variants.chunks(MAX_IDS) {
            sets.extend(self.catalog.bundle_components(tenant, ids).await?);
        }
        let parts: BTreeSet<Uuid> =
            sets.iter().flat_map(|set| &set.components).map(|part| part.variant_id).collect();
        let parts: Vec<Uuid> = parts.into_iter().collect();
        let mut product_of = HashMap::new();
        for ids in parts.chunks(MAX_IDS) {
            let found = self.catalog.variants(tenant, ids, None).await?;
            product_of.extend(found.into_iter().map(|info| (info.id, info.product_id)));
        }
        let tags = self.tags(tenant, product_of.values().copied()).await?;
        let of_set = |set: &catalog::api::BundleInfo| {
            let mut own = BTreeSet::new();
            for part in &set.components {
                own.insert(part.variant_id);
                let product = product_of.get(&part.variant_id);
                own.extend(product.and_then(|id| tags.get(id)).into_iter().flatten());
            }
            own
        };
        Ok(sets.iter().map(|set| (set.variant_id, of_set(set))).collect())
    }

    /// Biến thể mà luật không cho khuyến mại vào ngày `day` (`young`: thêm các nhóm này, vì người mua chưa đủ tuổi); combo có một món như vậy cũng thế.
    pub(crate) async fn not_promotable(
        &self,
        tenant: &TenantContext,
        variants: impl IntoIterator<Item = Uuid>,
        young: &[String],
        day: Date,
    ) -> Result<BTreeSet<Uuid>, Error> {
        let mut found = BTreeSet::new();
        if !self.config.law {
            return Ok(found);
        }
        let mut groups = law::banned_groups(day)?;
        groups.extend(young.iter().map(String::as_str));
        let ids: BTreeSet<Uuid> = variants.into_iter().collect();
        let ids: Vec<Uuid> = ids.into_iter().collect();
        for ids in ids.chunks(MAX_IDS) {
            for one in self.catalog.sale_conditions(tenant, ids, None).await? {
                if one.groups.iter().any(|group| groups.contains(group.as_str())) {
                    found.insert(one.variant_id);
                }
            }
        }
        Ok(found)
    }
}
