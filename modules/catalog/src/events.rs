//! Event module phát, dạng `{"before": …, "after": …}`, ghi CÙNG transaction với thay đổi nó kể. Không mang mô tả sản phẩm (dài);
//! không có dữ liệu cá nhân.

use autoxide_kernel::event::{Change, Delivered, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

/// A name and slug in one language.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct NameSnapshot {
    pub locale: String,
    pub name: String,
    pub slug: String,
    /// AI label of the texts in this language: `none`, `ai_assisted` or `ai_generated`.
    pub ai_label: String,
}

/// A category, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct CategorySnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub sort_order: i32,
    /// `false`: hidden from the website, with everything below it.
    pub visible: bool,
    pub names: Vec<NameSnapshot>,
}

/// A brand, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct BrandSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub name: String,
    pub slug: String,
}

/// A product, as events tell it. Its variants and prices have events of their own.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ProductSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    /// `physical`, `digital`, `service` or `bundle`.
    pub kind: String,
    /// `draft`, `active` (on sale) or `inactive`.
    pub status: String,
    pub brand_id: Option<Uuid>,
    pub tax_category: Option<String>,
    /// Ids of its categories, the main one first.
    pub category_ids: Vec<Uuid>,
    /// Ids of its variants.
    pub variant_ids: Vec<Uuid>,
    /// Ids of the files of its pictures, in order.
    pub image_file_ids: Vec<Uuid>,
    pub names: Vec<NameSnapshot>,
}

/// A list price, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct PriceSnapshot {
    /// ISO 4217 code.
    pub currency: String,
    /// In the smallest unit of the currency.
    pub amount_minor: i64,
    pub compare_at_minor: Option<i64>,
    pub tax_included: bool,
}

/// A variant, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct VariantSnapshot {
    /// Unit of the organization tree (website) of its product.
    pub org_id: Uuid,
    pub product_id: Uuid,
    pub variant_id: Uuid,
    pub sku: String,
    pub barcode: Option<String>,
    /// The value it has of each option, by their codes: `color=red|size=m`; empty without options.
    pub options: String,
    pub active: bool,
    /// A warehouse records the lot number, the serial number of each item, the expiry date.
    pub track_lots: bool,
    pub track_serials: bool,
    pub track_expiry: bool,
    pub prices: Vec<PriceSnapshot>,
}

/// The list price of a variant in one currency, as `catalog.price_changed` tells it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct VariantPriceSnapshot {
    /// Unit of the organization tree (website) of its product.
    pub org_id: Uuid,
    pub product_id: Uuid,
    pub variant_id: Uuid,
    pub price: PriceSnapshot,
}

/// Khai một kiểu event `$name` tên `$event` mang `Change<$snapshot>`.
macro_rules! change_event {
    ($(#[$doc:meta])* $name:ident, $event:literal, $snapshot:ty) => {
        $(#[$doc])*
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $name(pub Change<$snapshot>);

        impl Event for $name {
            const NAME: &'static str = $event;
        }
    };
}

change_event!(
    /// Payload of `catalog.category_created`: `after` is the new category.
    CategoryCreated,
    "catalog.category_created",
    CategorySnapshot
);
change_event!(
    /// Payload of `catalog.category_updated`: the category `before` and `after` it was changed or moved.
    CategoryUpdated,
    "catalog.category_updated",
    CategorySnapshot
);
change_event!(
    /// Payload of `catalog.category_deleted`: `before` is the deleted category.
    CategoryDeleted,
    "catalog.category_deleted",
    CategorySnapshot
);
change_event!(
    /// Payload of `catalog.brand_created`: `after` is the new brand.
    BrandCreated,
    "catalog.brand_created",
    BrandSnapshot
);
change_event!(
    /// Payload of `catalog.brand_updated`: the brand `before` and `after` the change.
    BrandUpdated,
    "catalog.brand_updated",
    BrandSnapshot
);
change_event!(
    /// Payload of `catalog.brand_deleted`: `before` is the deleted brand.
    BrandDeleted,
    "catalog.brand_deleted",
    BrandSnapshot
);
change_event!(
    /// Payload of `catalog.product_created`: `after` is the new product.
    ProductCreated,
    "catalog.product_created",
    ProductSnapshot
);
change_event!(
    /// Payload of `catalog.product_updated`: the product `before` and `after` the change.
    ProductUpdated,
    "catalog.product_updated",
    ProductSnapshot
);
change_event!(
    /// Payload of `catalog.product_status_changed`: the product `before` and `after` it was put on sale or stopped.
    ProductStatusChanged,
    "catalog.product_status_changed",
    ProductSnapshot
);
change_event!(
    /// Payload of `catalog.product_deleted`: `before` is the product moved to the trash.
    ProductDeleted,
    "catalog.product_deleted",
    ProductSnapshot
);
change_event!(
    /// Payload of `catalog.product_restored`: `after` is the product, out of the trash.
    ProductRestored,
    "catalog.product_restored",
    ProductSnapshot
);
change_event!(
    /// Payload of `catalog.product_purged`: `before` is the product deleted for good.
    ProductPurged,
    "catalog.product_purged",
    ProductSnapshot
);
change_event!(
    /// Payload of `catalog.variant_created`: `after` is the new variant.
    VariantCreated,
    "catalog.variant_created",
    VariantSnapshot
);
change_event!(
    /// Payload of `catalog.variant_updated`: the variant `before` and `after` the change (its prices excepted).
    VariantUpdated,
    "catalog.variant_updated",
    VariantSnapshot
);
change_event!(
    /// Payload of `catalog.variant_deleted`: `before` is the variant deleted for good.
    VariantDeleted,
    "catalog.variant_deleted",
    VariantSnapshot
);
change_event!(
    /// Payload of `catalog.price_changed`: the list price `before` (absent: it had none) and `after` (absent: removed).
    PriceChanged,
    "catalog.price_changed",
    VariantPriceSnapshot
);

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<CategoryCreated>("A category was created.").about_unit(),
        EventInfo::of::<CategoryUpdated>("A category was changed or moved.").about_unit(),
        EventInfo::of::<CategoryDeleted>("A category was deleted.").about_unit(),
        EventInfo::of::<BrandCreated>("A brand was created.").about_unit(),
        EventInfo::of::<BrandUpdated>("A brand was changed.").about_unit(),
        EventInfo::of::<BrandDeleted>("A brand was deleted.").about_unit(),
        EventInfo::of::<ProductCreated>("A product was created, as a draft.").about_unit(),
        EventInfo::of::<ProductUpdated>(
            "The details, texts, options, categories or pictures of a product were changed.",
        )
        .about_unit(),
        EventInfo::of::<ProductStatusChanged>(
            "A product was put on sale, or its sale was stopped.",
        )
        .about_unit(),
        EventInfo::of::<ProductDeleted>("A product was moved to the trash.").about_unit(),
        EventInfo::of::<ProductRestored>("A product was restored from the trash.").about_unit(),
        EventInfo::of::<ProductPurged>("A product in the trash was deleted for good.").about_unit(),
        EventInfo::of::<VariantCreated>("A variant was created, with its prices.").about_unit(),
        EventInfo::of::<VariantUpdated>("A variant was changed (its prices excepted).")
            .about_unit(),
        EventInfo::of::<VariantDeleted>("A variant was deleted.").about_unit(),
        EventInfo::of::<PriceChanged>("The list price of a variant was set, changed or removed.")
            .about_unit(),
    ]
}

/// Subject của event về sản phẩm `id` (cả biến thể và giá của nó).
pub(crate) fn product_subject(id: Uuid) -> Option<String> {
    Some(format!("catalog.product:{id}"))
}

/// Sản phẩm mà event `event` của chính module nói tới.
pub(crate) fn product_of(event: &Delivered) -> Option<Uuid> {
    Uuid::try_parse(event.subject.as_deref()?.strip_prefix("catalog.product:")?).ok()
}
