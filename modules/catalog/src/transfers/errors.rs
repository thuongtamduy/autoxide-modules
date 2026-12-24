//! Lỗi của một dòng file nhập: gắn vào đúng CỘT, kèm câu nói cách sửa. Khung nhập của core ghi mỗi lỗi trường thành một
//! dòng (dòng, cột, mã, câu), nên lỗi của service (tên trường của REST) được đổi sang tên cột ở đây.

use autoxide_kernel::error::{Error, FieldError};

/// Một lỗi của một dòng. Nhận `FieldError` dựng tại chỗ để luật của core thấy câu chữ (bản dịch).
pub(super) fn bad(problem: FieldError) -> Error {
    Error::validation(vec![problem])
}

/// Tên trường của REST → tên cột.
fn column_of_field(field: &str) -> &str {
    match field {
        "variants.sku" => "sku",
        "variants.barcode" => "barcode",
        "variants.price" | "price.amount_minor" => "price",
        "price.compare_at_minor" => "compare_at_price",
        "variants.price.tax_included" => "tax_included",
        "price.currency" => "currency",
        "variants.weight_grams" => "weight_grams",
        "variants.length_mm" => "length_mm",
        "variants.width_mm" => "width_mm",
        "variants.height_mm" => "height_mm",
        "variants.net_content" => "net_content",
        "variants.shelf_life" => "shelf_life",
        "variants.track_expiry" => "tracking",
        "warranty.place" => "warranty_place",
        "warranty.conditions" => "warranty_conditions",
        "warranty.exclusions" => "warranty_exclusions",
        other if other.starts_with("warranty.") => "warranty",
        "brand_id" => "brand",
        "category_ids" => "categories",
        "parent_id" => "parent",
        "variants.options" => "option1",
        "variants" => "sku",
        other if other.starts_with("options") => "option1",
        other => other.strip_prefix("translations.").unwrap_or(other),
    }
}

/// Lỗi không nói trường nào (quyền, trùng) thuộc cột nào, theo mã.
fn column_of_code(code: &str) -> Option<&'static str> {
    Some(match code {
        "catalog.sku_taken" => "sku",
        "catalog.barcode_taken" => "barcode",
        "catalog.slug_taken" | "catalog.category_slug_taken" => "slug",
        "catalog.brand_slug_taken" => "brand",
        "catalog.option_combination_taken" | "catalog.option_value_in_use" => "option1",
        "catalog.physical_only" => "kind",
        "catalog.locale_not_allowed" => "locale",
        "catalog.category_cycle" | "catalog.category_too_deep" => "parent",
        "org_required" | "org_frozen" | "org_out_of_scope" => "org_id",
        _ => return None,
    })
}

/// Lỗi của service thành lỗi theo cột. Lỗi của server (5xx) giữ nguyên để job chạy lại.
pub(super) fn located(error: Error) -> Error {
    if error.kind().status() >= 500 {
        return error;
    }
    if !error.fields().is_empty() {
        let fields = error.fields().iter().map(|field| {
            let mut field = field.clone();
            field.field = column_of_field(&field.field).to_owned();
            field
        });
        return Error::validation(fields.collect());
    }
    match column_of_code(error.code()) {
        Some(column) => at_column(column, error),
        None => error,
    }
}

/// Gắn lỗi không có trường vào `column`, giữ mã và câu của nó.
pub(super) fn at_column(column: &'static str, error: Error) -> Error {
    if error.kind().status() >= 500 || !error.fields().is_empty() {
        return located(error);
    }
    let code = error.code().to_owned();
    let message = error.message();
    let field = FieldError::new(column, code, "{detail}").with_param("detail", message);
    error.with_field(field)
}
