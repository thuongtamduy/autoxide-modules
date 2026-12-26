//! Chia tiền của một combo về từng món, cho `orders` / `finance` (`api::Catalog::split_bundles`): hoá đơn combo gồm món khác thuế suất, và trả
//! lại một món. Trọng số là giá bán lẻ của món tại nút bán, lúc hỏi, nhân số lượng; phần chia không mất đồng nào (`Money::allocate`).

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Queries as _, TenantLatest};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;
use modules_money::Money;
use uuid::Uuid;

use crate::api::{BundleAmount, BundleInfo, BundlePart, BundleParts};
use crate::entity::{Price, Product, Variant};
use crate::price_plans::resolve::{Listed, Place, prices_at};
use crate::taxes::unexpected;

/// Số ID mỗi câu đọc.
const IDS_PER_QUERY: usize = 5_000;

/// Giá bán lẻ của một món, để làm trọng số.
struct Alone {
    amount_minor: i64,
    tax_included: bool,
    with_tax_minor: Option<i64>,
}

/// Phần của từng món trong mỗi số tiền `amounts`, cùng thứ tự. Combo không chia được (chưa có món, một món không có giá ở đây, hay mọi món
/// giá 0) thì bỏ ra: không có gì để nói phần nào của ai.
pub(crate) async fn split(
    read: &TenantLatest<'_>,
    place: Place,
    currency: Currency,
    amounts: &[BundleAmount],
    contents: Vec<BundleInfo>,
    now: Timestamp,
) -> Result<Vec<BundleParts>, Error> {
    let parts = contents.iter().flat_map(|one| one.components.iter().map(|part| part.variant_id));
    let ids: Vec<Uuid> = parts.collect::<BTreeSet<Uuid>>().into_iter().collect();
    let (mut categories, mut alone) = (HashMap::new(), HashMap::new());
    for ids in ids.chunks(IDS_PER_QUERY) {
        let of = Variant::ID.is_in(ids.iter().copied());
        let find = read.find::<Variant>().filter(of);
        let variants: HashMap<Uuid, Uuid> =
            find.select((Variant::ID, Variant::PRODUCT_ID)).all().await?.into_iter().collect();
        let of = Product::ID.is_in(variants.values().copied().collect::<BTreeSet<Uuid>>());
        let find = read.find::<Product>().filter(of);
        let find = find.select((Product::ID, Product::ORG_ID, Product::TAX_CATEGORY));
        let products: Vec<(Uuid, Uuid, Option<String>)> = find.all().await?;
        let products: HashMap<Uuid, (Uuid, Option<String>)> =
            products.into_iter().map(|(id, org, category)| (id, (org, category))).collect();
        let find = read.find::<Price>().filter(Price::VARIANT_ID.is_in(ids.iter().copied()));
        let rows = find.filter(Price::CURRENCY.eq(currency.code().to_owned())).all().await?;
        let listed = rows.iter().filter_map(|price| {
            let (org, category) = products.get(variants.get(&price.variant_id)?)?;
            Some(Listed { product_org: *org, tax_category: category.as_deref(), price })
        });
        let listed: Vec<Listed<'_>> = listed.collect();
        let prices = prices_at(read, &place, currency, None, &listed, now).await?;
        for one in &listed {
            let id = one.price.variant_id;
            categories.insert(id, one.tax_category.map(str::to_owned));
            if let Some(charged) = prices.of(id) {
                let offer = &charged.offer;
                let price = Alone {
                    amount_minor: offer.amount_minor,
                    tax_included: offer.tax_included,
                    with_tax_minor: offer.with_tax_minor,
                };
                alone.insert(id, price);
            }
        }
    }
    let contents: HashMap<Uuid, BundleInfo> =
        contents.into_iter().map(|one| (one.variant_id, one)).collect();
    let mut found = Vec::with_capacity(amounts.len());
    for asked in amounts {
        let Some(bundle) = contents.get(&asked.variant_id) else { continue };
        let Some(weights) = weights(bundle, &alone, currency)? else { continue };
        let whole = Money::new(asked.amount_minor, currency);
        let shares = whole.allocate(&weights).map_err(unexpected)?;
        let parts = bundle.components.iter().zip(shares).map(|(component, share)| BundlePart {
            variant_id: component.variant_id,
            quantity: component.quantity,
            amount_minor: share.minor(),
            tax_category: categories.get(&component.variant_id).cloned().flatten(),
        });
        found.push(BundleParts { variant_id: asked.variant_id, parts: parts.collect() });
    }
    Ok(found)
}

/// Trọng số của từng món: giá lẻ × số lượng, cùng một cách gồm thuế. `None`: thiếu giá của một món, hay mọi món giá 0.
fn weights(
    bundle: &BundleInfo,
    alone: &HashMap<Uuid, Alone>,
    currency: Currency,
) -> Result<Option<Vec<i64>>, Error> {
    let prices = bundle.components.iter().map(|one| alone.get(&one.variant_id));
    let Some(prices) = prices.collect::<Option<Vec<&Alone>>>() else { return Ok(None) };
    let same = prices.windows(2).all(|two| two[0].tax_included == two[1].tax_included);
    let mut weights = Vec::with_capacity(prices.len());
    for (component, price) in bundle.components.iter().zip(prices) {
        let one = if same { Some(price.amount_minor) } else { price.with_tax_minor };
        let Some(one) = one else { return Ok(None) };
        let all = Money::new(one, currency).times(i64::from(component.quantity));
        weights.push(all.map_err(unexpected)?.minor());
    }
    Ok(weights.iter().any(|weight| *weight > 0).then_some(weights))
}
