//! Sửa một biến thể trong lượt sửa sản phẩm: thêm, đổi, bỏ, đặt giá niêm yết.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use uuid::Uuid;

use super::{VariantChanges, Work, position};
use crate::attributes::values;
use crate::categories::fail_if;
use crate::entity::Variant;
use crate::events::{VariantCreated, VariantDeleted, VariantUpdated};
use crate::price_plans::ledger::ListChange;
use crate::prices;
use crate::products::{
    ProductFull, ProductService, Size, VARIANTS_MAX, VariantInput, ensure_never_on_sale,
};
use crate::products_new::too_many_variants;
use crate::products_write::{self as write, Clash};
use crate::{bundles, codes, digital, options, products_check as check, stock, variants_facts};

impl ProductService {
    pub(super) async fn add_variant(
        &self,
        work: &Work<'_>,
        full: &mut ProductFull,
        input: VariantInput,
    ) -> Result<(), Clash> {
        let mut problems = Vec::new();
        if full.variants.len() >= VARIANTS_MAX {
            problems.push(too_many_variants());
        }
        let product = &full.product;
        let currency = work.shop.currency;
        let variant = check::variant(
            input,
            &full.options,
            product.tenant_id,
            product.id,
            currency,
            &mut problems,
        )?;
        fail_if(problems)?;
        full.variants.push(variant.clone());
        check::ensure_distinct(&full.variants)?;
        write::ensure_codes_distinct(&full.variants)?;
        write::insert_variant(work.transaction, &variant).await?;
        self.ledger(work).open(&full.product, &variant.prices).await?;
        let change = Change::created(full.variant_snapshot(&variant));
        self.record(work, full, &VariantCreated(change)).await?;
        Ok(())
    }

    pub(super) async fn change_variant(
        &self,
        work: &Work<'_>,
        full: &mut ProductFull,
        variant_id: Uuid,
        changes: VariantChanges,
    ) -> Result<(), Clash> {
        let at = position(full, variant_id)?;
        let before = full.variants[at].clone();
        let mut after = before.clone();
        let row = &mut after.row;
        let mut problems = Vec::new();
        if let Some(sku) = &changes.sku {
            row.sku = codes::sku(Some(sku), variant_id, &mut problems);
            row.sku_key = codes::sku_key(&row.sku);
        }
        if let Some(barcode) = changes.barcode {
            row.barcode = codes::barcode(barcode.as_deref(), &mut problems);
        }
        if let Some(choice) = changes.choice {
            options::check_choice(&full.options, &choice, &mut problems);
            row.options = options::to_json(&choice)?;
            row.option_key = options::key(&choice);
            after.choice = choice;
        }
        row.active = changes.active.unwrap_or(row.active);
        for (field, given) in [
            (&mut row.weight_grams, changes.weight_grams),
            (&mut row.length_mm, changes.length_mm),
            (&mut row.width_mm, changes.width_mm),
            (&mut row.height_mm, changes.height_mm),
        ] {
            *field = given.unwrap_or(*field);
        }
        let size = Size {
            weight_grams: row.weight_grams,
            length_mm: row.length_mm,
            width_mm: row.width_mm,
            height_mm: row.height_mm,
        };
        check::size(size, &mut problems);
        variants_facts::apply(row, &changes.facts, &mut problems);
        if let Some(image) = changes.image_file_id {
            if image.is_some_and(|file| !full.image_file_ids.contains(&file)) {
                problems.push(FieldError::new(
                    "image_file_id",
                    "not_found",
                    "must be one of the pictures of the product",
                ));
            }
            row.image_file_id = image;
        }
        fail_if(problems)?;
        if after == before {
            return Ok(());
        }
        full.variants[at] = after.clone();
        check::ensure_distinct(&full.variants)?;
        write::ensure_codes_distinct(&full.variants)?;
        let row = after.row.clone();
        work.transaction
            .update::<Variant>()
            .set(Variant::SKU, row.sku)
            .set(Variant::SKU_KEY, row.sku_key)
            .set(Variant::BARCODE, row.barcode)
            .set(Variant::OPTIONS, row.options)
            .set(Variant::OPTION_KEY, row.option_key)
            .set(Variant::ACTIVE, row.active)
            .set(Variant::IMAGE_FILE_ID, row.image_file_id)
            .set(Variant::WEIGHT_GRAMS, row.weight_grams)
            .set(Variant::LENGTH_MM, row.length_mm)
            .set(Variant::WIDTH_MM, row.width_mm)
            .set(Variant::HEIGHT_MM, row.height_mm)
            .set(Variant::NET_VALUE, row.net_value)
            .set(Variant::NET_UNIT, row.net_unit)
            .set(Variant::NET_COUNT, row.net_count)
            .set(Variant::SHELF_LIFE_VALUE, row.shelf_life_value)
            .set(Variant::SHELF_LIFE_UNIT, row.shelf_life_unit)
            .set(Variant::TRACK_LOTS, row.track_lots)
            .set(Variant::TRACK_SERIALS, row.track_serials)
            .set(Variant::TRACK_EXPIRY, row.track_expiry)
            .filter(Variant::ID.eq(variant_id))
            .exec()
            .await
            .map_err(write::codes_clash([&after]))?;
        let change = Change::updated(full.variant_snapshot(&before), full.variant_snapshot(&after));
        self.record(work, full, &VariantUpdated(change)).await?;
        Ok(())
    }

    pub(super) async fn remove_variant(
        &self,
        work: &Work<'_>,
        full: &mut ProductFull,
        variant_id: Uuid,
    ) -> Result<(), Error> {
        ensure_never_on_sale(&full.product)?;
        let at = position(full, variant_id)?;
        let gone = full.variants.remove(at);
        write::delete_variants(work.transaction, vec![variant_id]).await?;
        values::drop_variant(work.transaction, full, variant_id).await?;
        bundles::drop_variant(work.transaction, full, variant_id).await?;
        digital::drop_variant(work.transaction, work.tenant, full, variant_id).await?;
        // Sau khi xoá biến thể: xem `stock::erase`.
        stock::erase(work.transaction, &[variant_id]).await?;
        let change = Change::deleted(full.variant_snapshot(&gone));
        self.record(work, full, &VariantDeleted(change)).await
    }

    /// Đặt (`amount`) hay bỏ (`None`) giá niêm yết của biến thể trong `currency`.
    pub(super) async fn change_price(
        &self,
        work: &Work<'_>,
        full: &mut ProductFull,
        variant_id: Uuid,
        currency: Currency,
        amount: Option<prices::Amount>,
    ) -> Result<(), Error> {
        let at = position(full, variant_id)?;
        let before = full.variants[at].price_in(currency).cloned();
        let ledger = self.ledger(work);
        let product = &full.product;
        let change = ListChange { product, variant_id, before: before.as_ref(), amount };
        let after = ledger.set_list_prices(currency, &[change], None).await?;
        let prices = &mut full.variants[at].prices;
        prices.retain(|price| price.currency != currency.code());
        prices.extend(after.into_iter().flatten());
        prices.sort_by(|a, b| a.currency.cmp(&b.currency));
        Ok(())
    }
}
