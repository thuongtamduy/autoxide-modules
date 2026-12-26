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
    pub(super) async fn items(
        &self,
        tenant: &TenantContext,
        lines: &[Line],
        day: Date,
    ) -> Result<Vec<Item>, Error> {
        let mut tags: HashMap<Uuid, BTreeSet<Uuid>> = HashMap::new();
        let products: BTreeSet<Uuid> = lines.iter().map(|line| line.product_id).collect();
        let products: Vec<Uuid> = products.into_iter().collect();
        for ids in products.chunks(MAX_IDS) {
            for info in self.catalog.products(tenant, ids).await? {
                let mut own: BTreeSet<Uuid> = info.category_ids_with_parents.into_iter().collect();
                own.extend(info.brand_id);
                own.insert(info.id);
                tags.insert(info.id, own);
            }
        }
        let banned = self.not_promotable(tenant, lines.iter().map(|line| line.variant_id), day);
        let banned = banned.await?;
        let items = lines.iter().map(|line| {
            let mut own = tags.get(&line.product_id).cloned().unwrap_or_default();
            own.insert(line.variant_id);
            Item {
                variant_id: line.variant_id,
                product_id: line.product_id,
                quantity: line.quantity,
                amount: line.amount,
                // Giá của bảng giá là giá thường của nhóm đó, không phải một đợt giảm.
                normal: line
                    .before
                    .filter(|_| !line.from_price_list)
                    .map_or(line.amount, |before| before.max(line.amount)),
                from_price_list: line.from_price_list,
                tax: tax(line.tax_category.as_deref(), day),
                // Hàng vừa bị xoá thì không biết nó là gì: không khuyến mại.
                promotable: tags.contains_key(&line.product_id)
                    && !banned.contains(&line.variant_id),
                tags: own,
            }
        });
        Ok(items.collect())
    }

    /// Biến thể mà luật không cho khuyến mại vào ngày `day`; combo có một món như vậy cũng thế.
    pub(crate) async fn not_promotable(
        &self,
        tenant: &TenantContext,
        variants: impl IntoIterator<Item = Uuid>,
        day: Date,
    ) -> Result<BTreeSet<Uuid>, Error> {
        let mut found = BTreeSet::new();
        if !self.config.law {
            return Ok(found);
        }
        let groups = law::banned_groups(day)?;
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
