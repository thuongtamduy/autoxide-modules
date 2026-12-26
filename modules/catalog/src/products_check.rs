//! Kiểm dữ liệu vào của sản phẩm và biến thể (không chạm database), và chuyển chúng thành dòng.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::ai_label::AiLabel;
use crate::api::DigitalUpdates;
use crate::categories::{NAME_MAX, check_locales};
use crate::codes;
use crate::config::Shop;
use crate::entity::{Price, ProductText, Variant};
use crate::options::{self, ProductOption};
use crate::prices::{self, Amount};
use crate::products::{
    DESCRIPTION_MAX, SUMMARY_MAX, Size, TextInput, UNIT_MAX, VariantFull, VariantInput,
};
use crate::search::finder;
use crate::{text, variants_facts};

const TAX_CATEGORY_MAX: usize = 50;
/// 10 tấn, 100 mét: chặn gõ nhầm đơn vị.
const WEIGHT_MAX: i32 = 10_000_000;
const LENGTH_MAX: i32 = 100_000;

/// Chữ đã kiểm. `auto_slug`: slug làm từ tên, được thêm hậu tố khi trùng.
#[derive(Debug, Clone)]
pub(crate) struct CheckedText {
    pub row: ProductText,
    pub auto_slug: bool,
    /// Nhãn AI người gọi đặt.
    pub asked: Option<AiLabel>,
}

/// Kiểm chữ gửi lên cho sản phẩm `product_id`; ngôn ngữ đã có thì trường vắng giữ nguyên.
pub(crate) fn texts(
    inputs: &[TextInput],
    existing: &[ProductText],
    tenant_id: TenantKey,
    product_id: Uuid,
    problems: &mut Vec<FieldError>,
) -> Vec<CheckedText> {
    if inputs.is_empty() && existing.is_empty() {
        problems.push(FieldError::new("translations", "required", "needs at least one language"));
    }
    let locales = check_locales(inputs.iter().map(|input| input.locale.as_str()), problems);
    let checked = inputs.iter().zip(locales).map(|(input, locale)| {
        let current = existing.iter().find(|text| text.locale == locale);
        let name = text::line("translations.name", &input.name, 1, NAME_MAX, problems);
        let given = input.slug.as_deref().or(current.map(|current| current.slug.as_str()));
        let slug = text::slug("translations.slug", given, &name, problems);
        let or_kept = |given: &Option<String>, kept: fn(&ProductText) -> &String| {
            given.clone().or(current.map(kept).cloned()).unwrap_or_default()
        };
        let summary = or_kept(&input.summary, |text| &text.summary);
        let summary = text::paragraphs("translations.summary", &summary, SUMMARY_MAX, problems);
        let description = or_kept(&input.description, |text| &text.description);
        let description =
            text::paragraphs("translations.description", &description, DESCRIPTION_MAX, problems);
        let unit = or_kept(&input.unit, |text| &text.unit);
        let unit = text::line("translations.unit", &unit, 0, UNIT_MAX, problems);
        let asked = AiLabel::check(input.ai_label.as_deref(), problems);
        let row = ProductText {
            // Cùng dòng khi sửa: chữ không đổi thì hai dòng bằng nhau.
            id: current.map_or_else(Uuid::now_v7, |current| current.id),
            tenant_id,
            product_id,
            locale,
            // Chữ không đổi thì dòng không đổi; đổi thì `search::sync` tính sau khi biết thương hiệu và mã.
            search_folded: current
                .filter(|text| text.name == name && text.summary == summary)
                .map(|text| text.search_folded.clone())
                .unwrap_or_default(),
            name,
            slug,
            summary,
            description,
            unit,
            meta_title: current.map(|text| text.meta_title.clone()).unwrap_or_default(),
            meta_description: current.map(|text| text.meta_description.clone()).unwrap_or_default(),
            canonical_url: current.map(|text| text.canonical_url.clone()).unwrap_or_default(),
            noindex: current.is_some_and(|text| text.noindex),
            ai_label: current
                .map_or_else(|| AiLabel::None.as_str().to_owned(), |text| text.ai_label.clone()),
            ai_reviewed: current.is_some_and(|text| text.ai_reviewed),
            deleted_at: None,
            deleted_by: None,
        };
        CheckedText { row, auto_slug: given.is_none(), asked }
    });
    checked.collect()
}

/// Ngôn ngữ mới phải đang bật; ngôn ngữ đã có thì sửa được cả khi khách vừa tắt nó.
pub(crate) fn ensure_enabled(
    shop: &Shop,
    texts: &[CheckedText],
    existing: &[ProductText],
) -> Result<(), Error> {
    let refused = texts
        .iter()
        .map(|text| &text.row.locale)
        .find(|locale| !shop.allows(locale) && !existing.iter().any(|old| old.locale == **locale));
    refused.map_or(Ok(()), |locale| Err(shop.not_allowed(locale)))
}

/// Như [`ensure_enabled`], cho tên tuỳ chọn và giá trị.
pub(crate) fn ensure_options_enabled(
    shop: &Shop,
    given: &[options::ProductOption],
    existing: &[options::ProductOption],
) -> Result<(), Error> {
    let known = options::locales(existing);
    let given = options::locales(given);
    let refused = given.iter().find(|locale| !shop.allows(locale) && !known.contains(*locale));
    refused.map_or(Ok(()), |locale| Err(shop.not_allowed(locale)))
}

/// Nhãn nhóm thuế viết đúng dạng; trống là bỏ. Có trong bảng thuế hay không: `taxes::check_known`.
pub(crate) fn tax_category(
    field: &'static str,
    given: &str,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let given = given.trim();
    let known =
        |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-');
    if given.len() > TAX_CATEGORY_MAX || !given.bytes().all(known) {
        problems.push(
            FieldError::new(
                field,
                "format",
                "must be at most {tax_category_max} lower-case letters a-z, digits, `.`, `_` or `-`",
            )
            .with_param("tax_category_max", TAX_CATEGORY_MAX),
        );
    }
    (!given.is_empty()).then(|| given.to_owned())
}

/// Danh sách ID: không lặp, không quá `max`.
pub(crate) fn ids(field: &'static str, ids: &[Uuid], max: usize, problems: &mut Vec<FieldError>) {
    if ids.len() > max {
        problems.push(
            FieldError::new(field, "length", "must have at most {max} entries")
                .with_param("max", max),
        );
    }
    let mut sorted = ids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.len() != ids.len() {
        problems.push(FieldError::new(field, "duplicate", "lists the same id twice"));
    }
}

pub(crate) fn size(size: Size, problems: &mut Vec<FieldError>) {
    let mut range = |field: &'static str, value: Option<i32>, max: i32| {
        if value.is_some_and(|value| !(1..=max).contains(&value)) {
            problems
                .push(FieldError::new(field, "range", "must be 1 to {max}").with_param("max", max));
        }
    };
    range("variants.weight_grams", size.weight_grams, WEIGHT_MAX);
    range("variants.length_mm", size.length_mm, LENGTH_MAX);
    range("variants.width_mm", size.width_mm, LENGTH_MAX);
    range("variants.height_mm", size.height_mm, LENGTH_MAX);
}

/// Biến thể mới của sản phẩm `product_id`, kèm giá.
pub(crate) fn variant(
    input: VariantInput,
    options: &[ProductOption],
    tenant_id: TenantKey,
    product_id: Uuid,
    selling: Currency,
    problems: &mut Vec<FieldError>,
) -> Result<VariantFull, Error> {
    let id = Uuid::now_v7();
    let sku = codes::sku(input.sku.as_deref(), id, problems);
    let barcode = codes::barcode(input.barcode.as_deref(), problems);
    options::check_choice(options, &input.choice, problems);
    size(input.size, problems);
    let prices = input.price.iter().map(|price| {
        let amount = prices::check(price, selling, problems);
        price_row(tenant_id, id, amount)
    });
    let prices = prices.collect();
    let mut row = Variant {
        id,
        tenant_id,
        product_id,
        sku_key: codes::sku_key(&sku),
        sku,
        barcode,
        options: options::to_json(&input.choice)?,
        option_key: options::key(&input.choice),
        active: input.active,
        image_file_id: None,
        weight_grams: input.size.weight_grams,
        length_mm: input.size.length_mm,
        width_mm: input.size.width_mm,
        height_mm: input.size.height_mm,
        net_value: None,
        net_unit: None,
        net_count: None,
        shelf_life_value: None,
        shelf_life_unit: None,
        track_lots: false,
        track_serials: false,
        track_expiry: false,
        download_max: None,
        download_days: None,
        download_updates: DigitalUpdates::NewerVersions.as_str().to_owned(),
        deleted_at: None,
        deleted_by: None,
    };
    variants_facts::apply(&mut row, &input.facts, problems);
    Ok(VariantFull { row, choice: input.choice, prices })
}

pub(crate) fn price_row(tenant_id: TenantKey, variant_id: Uuid, amount: Amount) -> Price {
    Price {
        id: Uuid::now_v7(),
        tenant_id,
        variant_id,
        currency: amount.currency.code().to_owned(),
        amount_minor: amount.amount_minor,
        compare_at_minor: amount.compare_at_minor,
        tax_included: amount.tax_included,
        applies_from: Some(Timestamp::now()),
    }
}

/// Hai biến thể của `variants` không cùng tổ hợp tuỳ chọn; không tuỳ chọn nào thì chỉ có một biến thể.
pub(crate) fn ensure_distinct(variants: &[VariantFull]) -> Result<(), Error> {
    let mut keys: Vec<&str> = variants.iter().map(|full| full.row.option_key.as_str()).collect();
    keys.sort_unstable();
    match keys.windows(2).find(|pair| pair[0] == pair[1]) {
        None => Ok(()),
        Some(pair) => Err(combination_taken(pair[0])),
    }
}

pub(crate) fn combination_taken(key: &str) -> Error {
    Error::conflict(
        "catalog.option_combination_taken",
        "Two variants of the product would have the same options (`{options}`). A product without options has one \
         variant only.",
    )
    .with_param("options", key)
}

/// Khoá của tìm kiếm chung: cùng những thứ [`search_column`] chép, tách theo từ.
pub(crate) fn search_key(texts: &[ProductText], variants: &[VariantFull]) -> String {
    let names = texts.iter().map(|text| text.name.as_str());
    let codes = variants.iter().flat_map(|variant| {
        [Some(variant.row.sku.as_str()), variant.row.barcode.as_deref()].into_iter().flatten()
    });
    finder::product_key(names, codes)
}

/// Cột tìm kiếm của trang quản trị: tên mọi ngôn ngữ, SKU, mã vạch.
pub(crate) fn search_column(texts: &[ProductText], variants: &[VariantFull]) -> String {
    let names = texts.iter().map(|text| text.name.as_str());
    let codes = variants.iter().flat_map(|variant| {
        [variant.row.sku.as_str(), variant.row.barcode.as_deref().unwrap_or_default()]
    });
    text::folded(names.chain(codes))
}
