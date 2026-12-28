//! Một lệnh sửa có đổi thứ mà phần khác chép lại hay không: giá theo giờ, bản đã đăng, khoá tìm.

use std::collections::BTreeSet;

use crate::products::ProductFull;

/// Lệnh sửa có đổi thứ quyết giá người mua thấy: đang bán hay không, biến thể nào đang bật, giá niêm yết, món của combo (combo có món ngoài tầm với
/// thì không có dòng giá: `bundles::with_part_away`).
pub(crate) fn prices_changed(before: &ProductFull, after: &ProductFull) -> bool {
    let of = |full: &ProductFull| {
        let on = full.variants.iter().filter(|variant| variant.row.active);
        let mut on: Vec<_> = on.map(|one| (one.row.id, one.prices.clone())).collect();
        on.sort_by_key(|(id, _)| *id);
        let parts = full.components.iter().map(|one| (one.row.variant_id, one.row.component_id));
        (full.is_active(), on, parts.collect::<BTreeSet<_>>())
    };
    (before.is_active() || after.is_active()) && of(before) != of(after)
}

/// Phần của sản phẩm mà bản đã đăng giữ (`versions/snapshot.rs`): giá và gợi ý thì không.
pub(crate) fn seen(full: &ProductFull) -> impl PartialEq {
    let variants: Vec<_> = full.variants.iter().map(|one| one.row.clone()).collect();
    let components: Vec<_> = full.components.iter().map(|one| one.row.clone()).collect();
    (
        (full.product.clone(), full.options.clone(), full.texts.clone(), variants),
        (full.category_ids.clone(), full.image_file_ids.clone(), full.image_alts.clone()),
        (full.attributes.clone(), components, full.digital.clone()),
    )
}

/// Những gì khoá tìm của website chép từ sản phẩm.
pub(crate) fn searched(full: &ProductFull) -> impl PartialEq {
    let on = full.variants.iter().filter(|variant| variant.row.active);
    let mut codes: Vec<_> = on.map(|one| (one.row.sku.clone(), one.row.barcode.clone())).collect();
    codes.sort_unstable();
    let texts = full.texts.iter().map(|one| (one.locale.clone(), one.search_folded.clone()));
    (full.product.brand_id, codes, texts.collect::<Vec<_>>())
}
