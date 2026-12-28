//! Hỏi `catalog` về thứ người ta muốn mua: bán được không, giá bao nhiêu, thuế nào, combo gồm gì. Giá LUÔN từ đây, không bao giờ từ client. Gọi trước mọi
//! transaction ghi.

use std::collections::{BTreeMap, HashMap};

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use catalog::api::{
    BundleAmount, BundleSplitQuery, ListPrice, MAX_IDS, PriceQuery, SaleConditions, VariantInfo,
};
use inventory::api::{Availability, StockQuery};
use modules_common::scope;
use uuid::Uuid;

use crate::cart::Buyer;
use crate::entity::line_kind;
use crate::service::OrderService;
use crate::totals::{self, Draft, DraftLine, PART_QUANTITY_MAX};

/// Số dòng tối đa của một giỏ, một đơn.
pub(crate) const LINES_MAX: usize = 100;
/// Số lượng tối đa của một dòng.
pub(crate) const QUANTITY_MAX: i64 = 100_000;

/// Nơi bán: nút của website, và các nút có hàng hiện ở đó (`None`: mọi nút).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub org_id: Uuid,
    pub units: Option<Vec<Uuid>>,
}

/// Vì sao một dòng không mua được.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Obstacle {
    /// Không có, hay website này không bán.
    Gone,
    NotOnSale,
    NoPrice,
    /// Luật hay cửa hàng cấm bán hôm nay.
    Prohibited,
    /// Quá số tối đa mỗi đơn.
    TooMany,
    /// Loại hàng module chưa bán được (hàng số).
    NotSupported,
    OutOfStock,
}

impl Obstacle {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Obstacle::Gone => "gone",
            Obstacle::NotOnSale => "not_on_sale",
            Obstacle::NoPrice => "no_price",
            Obstacle::Prohibited => "prohibited",
            Obstacle::TooMany => "too_many",
            Obstacle::NotSupported => "not_supported",
            Obstacle::OutOfStock => "out_of_stock",
        }
    }

    /// Lỗi của biến thể `id`. Mỗi câu viết thẳng ở đây để `locales/vi.json` có bản dịch của nó.
    fn problem(self, id: Uuid) -> FieldError {
        let (id, code) = (id.to_string(), self.as_str());
        match self {
            Obstacle::Gone => FieldError::new(id, code, "is not sold here"),
            Obstacle::NotOnSale => FieldError::new(id, code, "is not on sale now"),
            Obstacle::NoPrice => FieldError::new(id, code, "has no price now"),
            Obstacle::Prohibited => FieldError::new(id, code, "may not be sold now"),
            Obstacle::TooMany => FieldError::new(id, code, "is more than one order may have"),
            Obstacle::NotSupported => FieldError::new(id, code, "cannot be ordered here yet"),
            Obstacle::OutOfStock => FieldError::new(id, code, "is not in stock in this quantity"),
        }
    }
}

/// Một phần của dòng: thứ thật sự giao, một mức thuế.
#[derive(Debug, Clone)]
pub(crate) struct PricedPart {
    pub variant_id: Uuid,
    pub product_id: Uuid,
    pub kind: String,
    pub sku: String,
    pub name: String,
    pub label: String,
    pub unit: String,
    pub quantity: i64,
    pub tax_category: Option<String>,
    /// Gồm thuế hay chưa theo dòng.
    pub amount_minor: i64,
}

/// Một dòng người ta muốn mua, với mọi thứ `catalog` nói lúc này.
#[derive(Debug, Clone)]
pub(crate) struct PricedLine {
    pub variant_id: Uuid,
    pub quantity: i64,
    /// `None`: không có gì để nói về nó (hàng không còn, hay bị ẩn).
    pub info: Option<VariantInfo>,
    pub price: Option<ListPrice>,
    pub conditions: Option<SaleConditions>,
    pub obstacle: Option<Obstacle>,
    /// Rỗng khi dòng không mua được.
    pub parts: Vec<PricedPart>,
    /// Giá mọi người trả cho cả dòng.
    pub ceiling_minor: Option<i64>,
}

impl PricedLine {
    pub(crate) fn draft(&self) -> DraftLine {
        DraftLine {
            price_includes_tax: self.price.as_ref().is_none_or(|price| price.tax_included),
            ceiling_minor: self.ceiling_minor,
            parts: self
                .parts
                .iter()
                .map(|part| Draft {
                    amount_minor: part.amount_minor,
                    tax_category: part.tax_category.clone(),
                })
                .collect(),
        }
    }
}

/// Thứ phải lấy từ kho của các dòng: biến thể → số lượng, combo đã tách.
pub(crate) fn stocked<'a>(
    parts: impl IntoIterator<Item = (&'a str, Option<Uuid>, i64)>,
) -> BTreeMap<Uuid, i64> {
    let mut goods = BTreeMap::new();
    for (kind, variant_id, quantity) in parts {
        if let (line_kind::PHYSICAL, Some(id)) = (kind, variant_id) {
            let total: &mut i64 = goods.entry(id).or_default();
            *total = total.saturating_add(quantity);
        }
    }
    goods
}

/// Lỗi 409 nêu từng dòng không mua được, theo vị trí của nó trong `lines`.
pub(crate) fn refuse(lines: &[PricedLine]) -> Result<(), Error> {
    let problems = lines.iter().filter_map(|line| Some(line.obstacle?.problem(line.variant_id)));
    let problems: Vec<FieldError> = problems.collect();
    if problems.is_empty() {
        return Ok(());
    }
    let error = Error::conflict(
        "orders.lines_not_sellable",
        "Some lines cannot be ordered now; `errors` names each by its variant.",
    );
    Err(problems.into_iter().fold(error, Error::with_field))
}

impl OrderService {
    /// Mọi điều về các dòng `wanted` khi bán ở `place`, đúng thứ tự đưa vào. Số câu hỏi không theo số dòng.
    pub(crate) async fn price(
        &self,
        tenant: &TenantContext,
        place: &Place,
        currency: Currency,
        buyer: &Buyer,
        locale: Option<&str>,
        wanted: &[(Uuid, i64)],
    ) -> Result<Vec<PricedLine>, Error> {
        let catalog = self.catalog.as_ref();
        let ids: Vec<Uuid> = wanted.iter().map(|(id, _)| *id).collect();
        let infos: HashMap<Uuid, VariantInfo> = catalog
            .variants(tenant, &ids, locale)
            .await?
            .into_iter()
            .map(|info| (info.id, info))
            .collect();
        let conditions: HashMap<Uuid, SaleConditions> = catalog
            .sale_conditions(tenant, &ids, locale)
            .await?
            .into_iter()
            .map(|one| (one.variant_id, one))
            .collect();
        // Website của cả khách bán mỗi hàng theo giá của nút hàng đó; website của một nút theo giá của nút mình.
        let root = scope::root(tenant);
        let mut groups: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
        for info in infos.values() {
            let org = if place.org_id == root { info.org_id } else { place.org_id };
            groups.entry(org).or_default().push(info.id);
        }
        let (mut everyone, mut prices) = (HashMap::new(), HashMap::new());
        for (org, ids) in &groups {
            let query = PriceQuery::new(OrgId::from_uuid(*org), currency, ids);
            for price in catalog.list_prices(tenant, query).await? {
                everyone.insert(price.variant_id, price);
            }
            if let Some(list) = buyer.price_list() {
                for price in catalog.list_prices(tenant, query.for_price_list(list)).await? {
                    prices.insert(price.variant_id, price);
                }
            }
        }
        let mut per_product: HashMap<Uuid, i64> = HashMap::new();
        for (id, quantity) in wanted {
            if let Some(info) = infos.get(id) {
                let total = per_product.entry(info.product_id).or_default();
                *total = total.saturating_add(*quantity);
            }
        }
        let mut lines = Vec::with_capacity(wanted.len());
        for (id, quantity) in wanted {
            let shown = infos.get(id).filter(|info| {
                !info.restricted
                    && place.units.as_ref().is_none_or(|units| units.contains(&info.org_id))
            });
            let public = everyone.get(id).copied();
            let rules = conditions.get(id);
            let own = prices.get(id).copied();
            let own = own.filter(|_| rules.is_some_and(|rules| buyer.has_own_price(&rules.groups)));
            let mut price = own.or(public);
            // Giá của hạng hội viên là quyền lợi của một chương trình khuyến mại: giá trước khuyến mại là giá mọi người đang trả. Mọi hạn mức của luật đo từ đó, kể cả
            // khi đợt giảm chung rẻ hơn giá hạng: lúc đó `catalog` vẫn lấy giá hạng làm giá lâu dài của người này.
            if let (Some(own), Some(public)) = (&mut price, public.filter(|one| one.tax_included))
                && buyer.has_reward_prices()
            {
                let usual = public.regular_minor.unwrap_or(public.amount_minor);
                own.regular_minor = own.regular_minor.max(Some(usual.max(public.amount_minor)));
            }
            let limit = rules.and_then(|rules| rules.max_per_order);
            let ordered = shown.and_then(|info| per_product.get(&info.product_id)).copied();
            let obstacle = match shown {
                None => Some(Obstacle::Gone),
                Some(info) if info.kind == line_kind::DIGITAL => Some(Obstacle::NotSupported),
                Some(info) if !info.sellable => Some(Obstacle::NotOnSale),
                Some(_) if rules.is_none_or(|rules| !rules.allowed) => Some(Obstacle::Prohibited),
                Some(_) if price.is_none() => Some(Obstacle::NoPrice),
                Some(_) if limit.zip(ordered).is_some_and(|(limit, ordered)| ordered > limit) => {
                    Some(Obstacle::TooMany)
                }
                Some(_) => None,
            };
            // Giá mọi người đã gồm thuế thì mới là trần được: khác cách gồm thuế thì `catalog` đã không cho giá sỉ thắng.
            let ceiling = public.filter(|price| price.tax_included);
            let ceiling =
                ceiling.map(|price| totals::times(currency, price.amount_minor, *quantity));
            lines.push(PricedLine {
                variant_id: *id,
                quantity: *quantity,
                info: shown.cloned(),
                price,
                conditions: rules.cloned().filter(|_| shown.is_some()),
                obstacle,
                parts: Vec::new(),
                ceiling_minor: ceiling.transpose()?,
            });
        }
        self.take_apart(tenant, place, currency, locale, &mut lines).await?;
        Ok(lines)
    }

    /// Chia từng dòng mua được thành các phần: hàng thường một phần, combo mỗi món một phần theo `split_bundles`.
    async fn take_apart(
        &self,
        tenant: &TenantContext,
        place: &Place,
        currency: Currency,
        locale: Option<&str>,
        lines: &mut [PricedLine],
    ) -> Result<(), Error> {
        let catalog = self.catalog.as_ref();
        let root = scope::root(tenant);
        let mut bundles: BTreeMap<Uuid, Vec<(usize, BundleAmount)>> = BTreeMap::new();
        for (at, line) in lines.iter_mut().enumerate() {
            let (None, Some(info), Some(price)) = (line.obstacle, &line.info, &line.price) else {
                continue;
            };
            let amount = totals::times(currency, price.amount_minor, line.quantity)?;
            if info.kind == line_kind::BUNDLE {
                let org = if place.org_id == root { info.org_id } else { place.org_id };
                let asked = BundleAmount { variant_id: info.id, amount_minor: amount };
                bundles.entry(org).or_default().push((at, asked));
                continue;
            }
            line.parts = vec![PricedPart {
                variant_id: info.id,
                product_id: info.product_id,
                kind: info.kind.clone(),
                sku: info.sku.clone(),
                name: info.name.clone(),
                label: info.label.clone(),
                unit: info.unit.clone(),
                quantity: line.quantity,
                tax_category: info.tax_category.clone(),
                amount_minor: amount,
            }];
        }
        // Trần mỗi đơn của từng SẢN PHẨM; hàng mua lẻ đã hỏi, món trong combo hỏi thêm ở dưới.
        let mut limits: HashMap<Uuid, i64> = HashMap::new();
        for line in lines.iter().filter(|line| line.obstacle.is_none()) {
            if let (Some(info), Some(rules)) = (&line.info, &line.conditions) {
                limits.extend(rules.max_per_order.map(|limit| (info.product_id, limit)));
            }
        }
        for (org, asked) in bundles {
            let amounts: Vec<BundleAmount> = asked.iter().map(|(_, amount)| *amount).collect();
            let query = BundleSplitQuery::new(OrgId::from_uuid(org), currency, &amounts);
            // Combo không chia được (một món không có giá lẻ) thì vắng mặt trong câu trả lời, nên ghép lại theo ID.
            let split: HashMap<Uuid, _> = catalog
                .split_bundles(tenant, query)
                .await?
                .into_iter()
                .map(|one| (one.variant_id, one.parts))
                .collect();
            let inside: Vec<Uuid> = split.values().flatten().map(|part| part.variant_id).collect();
            let mut names: HashMap<Uuid, VariantInfo> = HashMap::new();
            for ids in inside.chunks(MAX_IDS) {
                let found = catalog.variants(tenant, ids, locale).await?;
                names.extend(found.into_iter().map(|info| (info.id, info)));
                for rules in catalog.sale_conditions(tenant, ids, locale).await? {
                    limits.extend(rules.max_per_order.map(|limit| (rules.product_id, limit)));
                }
            }
            for (at, _) in asked {
                let line = &mut lines[at];
                let parts = split.get(&line.variant_id).and_then(|parts| {
                    let named = parts.iter().map(|part| Some((part, names.get(&part.variant_id)?)));
                    named.collect::<Option<Vec<_>>>()
                });
                let Some(parts) = parts else {
                    line.obstacle = Some(Obstacle::NoPrice);
                    continue;
                };
                if parts.iter().any(|(_, info)| info.kind == line_kind::DIGITAL) {
                    line.obstacle = Some(Obstacle::NotSupported);
                    continue;
                }
                let count = line.quantity;
                line.parts = parts
                    .into_iter()
                    .map(|(part, info)| PricedPart {
                        variant_id: part.variant_id,
                        product_id: info.product_id,
                        kind: info.kind.clone(),
                        sku: info.sku.clone(),
                        name: info.name.clone(),
                        label: info.label.clone(),
                        unit: info.unit.clone(),
                        quantity: i64::from(part.quantity).saturating_mul(count),
                        tax_category: part.tax_category.clone(),
                        amount_minor: part.amount_minor,
                    })
                    .collect();
            }
        }
        // Trần đếm cả hàng mua lẻ lẫn hàng nằm trong combo, của mọi dòng cộng lại.
        let mut ordered: HashMap<Uuid, i64> = HashMap::new();
        for part in lines.iter().filter(|line| line.obstacle.is_none()).flat_map(|line| &line.parts)
        {
            let total = ordered.entry(part.product_id).or_default();
            *total = total.saturating_add(part.quantity);
        }
        let over = |part: &PricedPart| {
            let limit = limits.get(&part.product_id).copied().unwrap_or(i64::MAX);
            let total = ordered.get(&part.product_id).copied().unwrap_or_default();
            part.quantity > PART_QUANTITY_MAX || total > limit
        };
        for line in lines {
            if line.obstacle.is_none() && line.parts.iter().any(over) {
                line.obstacle = Some(Obstacle::TooMany);
            }
        }
        Ok(())
    }

    /// Đánh dấu dòng không đủ hàng. Chỉ để nói trước cho người mua: lúc đặt, lệnh giữ hàng mới quyết.
    pub(crate) async fn look_at_stock(
        &self,
        tenant: &TenantContext,
        place: &Place,
        lines: &mut [PricedLine],
    ) -> Result<(), Error> {
        let ids: Vec<Uuid> = lines
            .iter()
            .filter(|line| line.obstacle.is_none())
            .map(|line| line.variant_id)
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let query = StockQuery::new(OrgId::from_uuid(place.org_id), &ids);
        let stock: HashMap<Uuid, Availability> = self
            .inventory
            .availability(tenant, query)
            .await?
            .into_iter()
            .map(|one| (one.variant_id, one))
            .collect();
        for line in lines.iter_mut().filter(|line| line.obstacle.is_none()) {
            if stock.get(&line.variant_id).is_some_and(|one| !one.can_sell(line.quantity)) {
                line.obstacle = Some(Obstacle::OutOfStock);
            }
        }
        Ok(())
    }
}
