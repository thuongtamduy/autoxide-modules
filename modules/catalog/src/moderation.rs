//! Khai trường nhập của module cho bộ quét nội dung (hợp đồng `autoxide_kernel::content` của core; bộ quét là module `moderation`): trường nào được quét, trường nào không và vì sao; và nạp chữ, ảnh của từng
//! loại bản ghi. Thêm trường nhập mới thì khai ở [`FIELDS`]: test `khai_du_moi_truong_nhap` đỏ khi thiếu.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::content::{ContentField, ContentKind, ContentRecord, ContentSource, Want};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::attributes::entity::{Attribute, AttributeValue};
use crate::collections::entity::{Collection, CollectionText};
use crate::config::{Shop, Shops};
use crate::entity::{Brand, Category, CategoryText, Product, ProductImage, ProductText, Variant};
use crate::options::{Choice, Names, OptionValue, ProductOption, from_json};
use crate::permissions::CATALOG_READ;
use crate::restrictions::Hidden;
use crate::rules::display::undisplayed;
use crate::tree;
use crate::variants_warranty::Warranty;

pub(crate) struct Declared {
    /// Gói luật của cửa hàng: thứ luật cấm trưng bày thì website không hiện.
    pub shops: Shops,
}

pub(crate) const PRODUCT: &str = "catalog.product";
const CATEGORY: &str = "catalog.category";
const BRAND: &str = "catalog.brand";
const COLLECTION: &str = "catalog.collection";
const ATTRIBUTE: &str = "catalog.attribute";

pub(crate) const KINDS: &[ContentKind] = &[
    // Vào thùng rác thì `load` không trả sản phẩm nữa, nên mục đóng; lấy ra thì quét lại.
    ContentKind::new(
        PRODUCT,
        "product",
        "/api/v1/catalog/products/{id}",
        CATALOG_READ.permission(),
    )
    .changed_by(&[
        "catalog.product_created",
        "catalog.product_updated",
        // Mở bán, ngừng bán, ẩn, bỏ ẩn: đổi điều ai cũng thấy hay không, tức là được gửi ra ngoài hay không. Ẩn, bỏ ẩn thì nghe event của chính
        // sản phẩm, không nghe event của lệnh: bộ quét tìm bản ghi theo chủ đề (`restrictions/events.rs`).
        "catalog.product_status_changed",
        "catalog.product_visibility_changed",
        "catalog.product_deleted",
        "catalog.product_restored",
        "catalog.variant_created",
        "catalog.variant_updated",
        "catalog.variant_deleted",
        "catalog.attribute_values_changed",
    ])
    .removed_by(&["catalog.product_purged"]),
    ContentKind::new(
        CATEGORY,
        "category",
        "/api/v1/catalog/categories/{id}",
        CATALOG_READ.permission(),
    )
    .changed_by(&[
        "catalog.category_created",
        "catalog.category_updated",
        "catalog.category_visibility_changed",
    ])
    .removed_by(&["catalog.category_deleted"]),
    ContentKind::new(BRAND, "brand", "/api/v1/catalog/brands/{id}", CATALOG_READ.permission())
        .changed_by(&["catalog.brand_created", "catalog.brand_updated"])
        .removed_by(&["catalog.brand_deleted"]),
    ContentKind::new(
        COLLECTION,
        "collection",
        "/api/v1/catalog/collections/{id}",
        CATALOG_READ.permission(),
    )
    .changed_by(&["catalog.collection_created", "catalog.collection_updated"])
    .removed_by(&["catalog.collection_deleted"]),
    ContentKind::new(
        ATTRIBUTE,
        "attribute",
        "/api/v1/catalog/attributes/{id}",
        CATALOG_READ.permission(),
    )
    .changed_by(&["catalog.attribute_created", "catalog.attribute_updated"])
    .removed_by(&["catalog.attribute_deleted"]),
];

pub(crate) const FIELDS: &[ContentField] = &[
    ContentField::outside(PRODUCT, "name", &["ProductTextRequest.name"]),
    ContentField::outside(PRODUCT, "summary", &["ProductTextRequest.summary"]),
    ContentField::outside(PRODUCT, "description", &["ProductTextRequest.description"]),
    ContentField::outside(PRODUCT, "unit", &["ProductTextRequest.unit"]),
    ContentField::outside(PRODUCT, "meta_title", &["SetCatalogSeoRequest.meta_title"]),
    ContentField::outside(PRODUCT, "meta_description", &["SetCatalogSeoRequest.meta_description"]),
    ContentField::outside(PRODUCT, "options", &["OptionRequest.names", "OptionValueRequest.names"]),
    ContentField::outside(PRODUCT, "attributes", &["SetAttributesRequest.values"]),
    ContentField::outside(
        PRODUCT,
        "warranty",
        &[
            "WarrantyTextRequest.place",
            "WarrantyTextRequest.conditions",
            "WarrantyTextRequest.exclusions",
        ],
    ),
    ContentField::outside(PRODUCT, "images", &["SetImagesRequest.file_ids"]),
    ContentField::outside(PRODUCT, "image_alts", &["SetImageAltsRequest.alts"]),
    ContentField::here(PRODUCT, "sku", &["VariantRequest.sku", "UpdateVariantRequest.sku"]),
    ContentField::outside(CATEGORY, "name", &["CategoryTextRequest.name"]),
    ContentField::outside(CATEGORY, "description", &["CategoryTextRequest.description"]),
    ContentField::outside(CATEGORY, "meta_title", &["SetCatalogSeoRequest.meta_title"]),
    ContentField::outside(CATEGORY, "meta_description", &["SetCatalogSeoRequest.meta_description"]),
    ContentField::outside(CATEGORY, "image", &["SetCategoryImageRequest.file_id"]),
    ContentField::outside(CATEGORY, "image_alts", &["SetCategoryImageRequest.alts"]),
    ContentField::outside(BRAND, "name", &["CreateBrandRequest.name", "UpdateBrandRequest.name"]),
    ContentField::outside(BRAND, "logo", &["SetBrandLogoRequest.file_id"]),
    ContentField::outside(COLLECTION, "name", &["CollectionTextRequest.name"]),
    ContentField::outside(COLLECTION, "description", &["CollectionTextRequest.description"]),
    ContentField::outside(COLLECTION, "meta_title", &["CollectionTextRequest.meta_title"]),
    ContentField::outside(
        COLLECTION,
        "meta_description",
        &["CollectionTextRequest.meta_description"],
    ),
    ContentField::outside(
        ATTRIBUTE,
        "names",
        &["CreateAttributeRequest.names", "UpdateAttributeRequest.names"],
    ),
    ContentField::outside(
        ATTRIBUTE,
        "units",
        &["CreateAttributeRequest.units", "UpdateAttributeRequest.units"],
    ),
    ContentField::outside(ATTRIBUTE, "choices", &["AttributeChoiceRequest.names"]),
    ContentField::never(
        "Typed but not saved: looked through when someone asks what it seems to be, by `POST /catalog/products/group-suggestions`.",
        &[
            "ProductDraftText.description",
            "ProductDraftText.locale",
            "ProductDraftText.name",
            "ProductDraftText.summary",
        ],
    ),
    ContentField::never(
        "A code, a language, a currency, a unit of measure or a fixed choice: not text people write.",
        &[
            "AttributeChoiceRequest.code",
            "CatalogTermRequest.unit",
            "ChangeTaxCategoriesRequest.from",
            "ChangeTaxCategoriesRequest.to",
            "CategoryTextRequest.ai_label",
            "CategoryTextRequest.locale",
            "CheckCatalogAddressesRequest.site",
            "CollectionRulesRequest.attributes",
            "CollectionTextRequest.ai_label",
            "CollectionTextRequest.locale",
            "CreateAttributeRequest.code",
            "CreateDocumentRequest.kind",
            "CreateProductRequest.tax_category",
            "CreateRuleRequest.attribute",
            "CreateRuleRequest.document_kind",
            "LabelExemptionRequest.reason",
            "LookupVariantsRequest.codes",
            "LookupVariantsRequest.locale",
            "NetContentRequest.unit",
            "OptionRequest.code",
            "OptionValueRequest.code",
            "PrepareAttributesRequest.groups",
            "PriceChangesRequest.currency",
            "PriceItemRequest.change_percent",
            "PriceRequest.currency",
            "ProductTextRequest.ai_label",
            "ProductTextRequest.locale",
            "RestrictCatalogRequest.channel",
            "SetCategoryGroupsRequest.groups",
            "SetDownloadTermsRequest.updates",
            "SetWarrantyRequest.starts",
            "UpdateCategoryRequest.remove_locales",
            "UpdateCollectionRequest.remove_locales",
            "UpdateProductRequest.remove_locales",
            "UpdateProductRequest.tax_category",
            "UpdateVariantRequest.barcode",
            "UpdateVariantRequest.options",
            "VariantRequest.barcode",
            "VariantRequest.options",
            "WarrantyTextRequest.locale",
        ],
    ),
    // Địa chỉ không dấu: `qua-sung` không phân biệt được với `súng`. Tên bên cạnh nó đã được quét.
    ContentField::never(
        "An address, often made from the name next to it, which is read: it has no accents, so words in it cannot be told apart.",
        &[
            "CategoryTextRequest.slug",
            "CheckCatalogAddressesRequest.brand_prefix",
            "CheckCatalogAddressesRequest.category_prefix",
            "CheckCatalogAddressesRequest.collection_prefix",
            "CheckCatalogAddressesRequest.product_prefix",
            "CollectionTextRequest.slug",
            "CreateBrandRequest.slug",
            "ProductTextRequest.slug",
            "SetCatalogSeoRequest.canonical_url",
            "UpdateBrandRequest.slug",
        ],
    ),
    ContentField::never(
        "Papers of the business and of people: numbers, holders and scans may be personal data.",
        &[
            "CreateDocumentRequest.file_id",
            "CreateDocumentRequest.holder",
            "CreateDocumentRequest.issuer",
            "CreateDocumentRequest.note",
            "CreateDocumentRequest.number",
            "UpdateDocumentRequest.file_id",
            "UpdateDocumentRequest.holder",
            "UpdateDocumentRequest.issuer",
            "UpdateDocumentRequest.note",
            "UpdateDocumentRequest.number",
        ],
    ),
    ContentField::never(
        "The record of a legal duty: it names banned goods and quotes authorities and people on purpose.",
        &[
            "CreateRuleRequest.reason",
            "CreateRuleRequest.statement",
            "EraseCatalogEvidenceRequest.erase_reason",
            "EraseHolderRequest.erase_reason",
            "LiftCatalogRestrictionRequest.lift_basis",
            "LiftCatalogRestrictionRequest.lift_reason",
            "RestrictCatalogRequest.authority",
            "RestrictCatalogRequest.basis",
            "RestrictCatalogRequest.note",
            "RestrictCatalogRequest.reason",
            "RestrictCatalogRequest.reference",
        ],
    ),
    ContentField::never(
        "For staff only, never shown to buyers: names of price lists and words that help the search.",
        &["CreatePriceListRequest.name", "SynonymsRequest.terms", "UpdatePriceListRequest.name"],
    ),
    ContentField::never(
        "One of the pictures of the product, which are read already.",
        &["UpdateVariantRequest.image_file_id"],
    ),
    ContentField::never(
        "A file sold to buyers (a book, a program): neither text nor a picture on a page.",
        &["AddDigitalFileRequest.file_id"],
    ),
];

#[autoxide_kernel::async_trait]
impl ContentSource for Declared {
    async fn load(
        &self,
        tenant: &TenantContext,
        kind: &str,
        ids: &[Uuid],
        want: Want,
    ) -> Result<Vec<ContentRecord>, Error> {
        let pictures = want == Want::TextsAndPictures;
        let shop = self.shops.of(tenant).await?;
        let mut records = match kind {
            PRODUCT => products(tenant, &shop, ids, pictures).await?,
            CATEGORY => categories(tenant, &shop, ids, pictures).await?,
            BRAND => brands(tenant, ids, pictures).await?,
            COLLECTION => collections(tenant, ids).await?,
            ATTRIBUTE => attributes(tenant, &shop, ids).await?,
            _ => Vec::new(),
        };
        // Website chỉ phục vụ các ngôn ngữ đang bật; chữ của ngôn ngữ đã tắt vẫn còn trong database.
        for record in &mut records {
            let texts = record.texts.iter_mut();
            texts
                .filter(|text| text.locale.as_ref().is_some_and(|locale| !shop.allows(locale)))
                .for_each(|text| text.public = false);
            // Trang của ba loại này chỉ có ở ngôn ngữ mà nó có tên.
            if [PRODUCT, CATEGORY, COLLECTION].contains(&kind) {
                record.public &=
                    record.texts.iter().any(|text| text.field == "name" && text.public);
            }
        }
        Ok(records)
    }

    async fn ids_after(
        &self,
        tenant: &TenantContext,
        kind: &str,
        after: Uuid,
        limit: u64,
    ) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        // Mỗi bảng một kiểu nên không gộp được thành một hàm chung mà vẫn giữ kiểm tên cột lúc biên dịch.
        macro_rules! ids {
            ($record:ty) => {
                read.find::<$record>()
                    .filter(<$record>::ID.gt(after))
                    .order_asc(<$record>::ID)
                    .limit(limit)
                    .select((<$record>::ID,))
                    .all()
                    .await?
            };
        }
        let ids: Vec<(Uuid,)> = match kind {
            PRODUCT => ids!(Product),
            CATEGORY => ids!(Category),
            BRAND => ids!(Brand),
            COLLECTION => ids!(Collection),
            ATTRIBUTE => ids!(Attribute),
            _ => Vec::new(),
        };
        Ok(ids.into_iter().map(|(id,)| id).collect())
    }
}

/// Tên theo ngôn ngữ, mỗi ngôn ngữ một đoạn.
fn names(record: &mut ContentRecord, field: &'static str, names: Names) {
    for (locale, name) in names {
        record.text(field, Some(&locale), name);
    }
}

/// Chữ gọi bản ghi: tên tiếng Việt, không có thì tên đầu tiên.
fn title<'a>(names: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let names: Vec<(&str, &str)> = names.collect();
    let vietnamese = names.iter().find(|(locale, _)| *locale == "vi");
    vietnamese.or(names.first()).map(|(_, name)| (*name).to_owned()).unwrap_or_default()
}

/// Thứ không hiện ở website của cả khách, hay đang có lệnh ẩn ở một website nào đó.
async fn hidden(tenant: &TenantContext, shop: &Shop) -> Result<Hidden, Error> {
    let read = tenant.db().read_latest();
    let mut law = undisplayed(&read, tenant, shop, None).await?;
    // Danh mục dùng chung mà chỉ một nhánh xếp vào nhóm bị cấm: website của nhánh đó không hiện nó.
    law.categories.extend(law.roots.iter().copied());
    Ok(Hidden::anywhere(&read).await?.and(law))
}

async fn products(
    tenant: &TenantContext,
    shop: &Shop,
    ids: &[Uuid],
    pictures: bool,
) -> Result<Vec<ContentRecord>, Error> {
    let read = tenant.db().read_latest();
    let ids = || ids.iter().copied();
    let rows = read.find::<Product>().filter(Product::ID.is_in(ids())).all().await?;
    let texts = read.find::<ProductText>().filter(ProductText::PRODUCT_ID.is_in(ids()));
    let texts = texts.order_asc(ProductText::LOCALE).all().await?;
    let variants = read.find::<Variant>().filter(Variant::PRODUCT_ID.is_in(ids()));
    let variants = variants.order_asc(Variant::ID).all().await?;
    let images = read.find::<ProductImage>().filter(ProductImage::PRODUCT_ID.is_in(ids()));
    let images = images.order_asc(ProductImage::SORT_ORDER).all().await?;
    // Chỉ giá trị kiểu chữ: lựa chọn là mã, tên của nó thuộc định nghĩa thuộc tính.
    let values = read.find::<AttributeValue>().filter(AttributeValue::PRODUCT_ID.is_in(ids()));
    let values = values.filter(AttributeValue::KIND.eq("text".to_owned()));
    let values = values.order_asc(AttributeValue::ID).all().await?;
    // Định nghĩa không còn: `catalog` không hiện giá trị đó ở đâu, nên ở đây cũng không.
    let known = read.find::<Attribute>();
    let known = known.filter(Attribute::ID.is_in(values.iter().map(|value| value.attribute_id)));
    let known: Vec<(Uuid, bool)> = known.select((Attribute::ID, Attribute::VISIBLE)).all().await?;
    // Thuộc tính → website có hiện nó không.
    let known: HashMap<Uuid, bool> = known.into_iter().collect();
    let values =
        values.into_iter().filter(|value| known.contains_key(&value.attribute_id)).collect();
    // Có lệnh ẩn (kể cả chỉ ở một website) hay bị luật cấm trưng bày.
    let hidden = hidden(tenant, shop).await?.among(&read, ids()).await?;
    let mut texts = grouped(texts, |row| row.product_id);
    let mut variants = grouped(variants, |row| row.product_id);
    let mut images = grouped(images, |row| row.product_id);
    let mut values = grouped(values, |row| row.product_id);
    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        let texts = texts.remove(&row.id).unwrap_or_default();
        let name = title(texts.iter().map(|text| (text.locale.as_str(), text.name.as_str())));
        let public = row.status == "active" && !hidden.contains(&row.id);
        let mut record = ContentRecord::new(row.id, row.org_id, name, public);
        for text in texts {
            let locale = Some(text.locale.as_str());
            record.text("name", locale, text.name);
            record.text("summary", locale, text.summary);
            record.text("description", locale, text.description);
            record.text("unit", locale, text.unit);
            record.text("meta_title", locale, text.meta_title);
            record.text("meta_description", locale, text.meta_description);
        }
        // Website chỉ hiện biến thể đang bật, nên chỉ hiện giá trị tuỳ chọn và thuộc tính của chúng.
        let variants = variants.remove(&row.id).unwrap_or_default();
        let active: Vec<&Variant> = variants.iter().filter(|variant| variant.active).collect();
        let choices = active.iter().map(|variant| from_json::<Choice>(&variant.options));
        let choices = choices.collect::<Result<Vec<_>, _>>()?;
        for option in from_json::<Vec<ProductOption>>(&row.options)? {
            names(&mut record, "options", option.names);
            for value in option.values {
                let from = record.texts.len();
                names(&mut record, "options", value.names);
                let used = choices.iter().any(|one| one.get(&option.code) == Some(&value.code));
                record.texts[from..].iter_mut().for_each(|text| text.public = used);
            }
        }
        for value in values.remove(&row.id).unwrap_or_default() {
            let from = record.texts.len();
            names(&mut record, "attributes", from_json(&value.value)?);
            let sold = value.owner_id == row.id
                || active.iter().any(|variant| variant.id == value.owner_id);
            let shown = sold && known.get(&value.attribute_id).copied().unwrap_or_default();
            record.texts[from..].iter_mut().for_each(|text| text.public = shown);
        }
        if let Some(warranty) = Warranty::read(row.warranty.as_deref())? {
            for (locale, text) in warranty.texts {
                for part in [text.place, text.conditions, text.exclusions] {
                    record.text("warranty", Some(&locale), part);
                }
            }
        }
        for image in images.remove(&row.id).unwrap_or_default() {
            names(&mut record, "image_alts", from_json(&image.alts)?);
            if pictures {
                record.picture("images", image.file_id);
            }
        }
        for variant in variants {
            record.text("sku", None, variant.sku);
        }
        records.push(record);
    }
    Ok(records)
}

async fn categories(
    tenant: &TenantContext,
    shop: &Shop,
    ids: &[Uuid],
    pictures: bool,
) -> Result<Vec<ContentRecord>, Error> {
    let read = tenant.db().read_latest();
    let ids = || ids.iter().copied();
    let rows = read.find::<Category>().filter(Category::ID.is_in(ids())).all().await?;
    let texts = read.find::<CategoryText>().filter(CategoryText::CATEGORY_ID.is_in(ids()));
    let texts = texts.order_asc(CategoryText::LOCALE).all().await?;
    let hidden = hidden(tenant, shop).await?;
    // Website chỉ hiện danh mục khi mọi danh mục trên nó cũng hiện.
    let known = tree::with_ancestors(&read, ids()).await?;
    let shown = |id: Uuid| {
        let path = tree::path(&known, id);
        path.is_some_and(|path| path.iter().all(|row| row.visible && !hidden.category(row.id)))
    };
    let mut texts = grouped(texts, |row| row.category_id);
    let records = rows.into_iter().map(|row| {
        let texts = texts.remove(&row.id).unwrap_or_default();
        let name = title(texts.iter().map(|text| (text.locale.as_str(), text.name.as_str())));
        let public = shown(row.id);
        let mut record = ContentRecord::new(row.id, row.org_id, name, public);
        for text in texts {
            let locale = Some(text.locale.as_str());
            record.text("name", locale, text.name);
            record.text("description", locale, text.description);
            record.text("meta_title", locale, text.meta_title);
            record.text("meta_description", locale, text.meta_description);
            record.text("image_alts", locale, text.image_alt);
        }
        if let (true, Some(image)) = (pictures, row.image_file_id) {
            record.picture("image", image);
        }
        record
    });
    Ok(records.collect())
}

async fn brands(
    tenant: &TenantContext,
    ids: &[Uuid],
    pictures: bool,
) -> Result<Vec<ContentRecord>, Error> {
    let read = tenant.db().read_latest();
    let rows = read.find::<Brand>().filter(Brand::ID.is_in(ids.iter().copied())).all().await?;
    let records = rows.into_iter().map(|row| {
        let mut record = ContentRecord::new(row.id, row.org_id, row.name.as_str(), true);
        record.text("name", None, row.name);
        if let (true, Some(logo)) = (pictures, row.logo_file_id) {
            record.picture("logo", logo);
        }
        record
    });
    Ok(records.collect())
}

async fn collections(tenant: &TenantContext, ids: &[Uuid]) -> Result<Vec<ContentRecord>, Error> {
    let read = tenant.db().read_latest();
    let ids = || ids.iter().copied();
    let rows = read.find::<Collection>().filter(Collection::ID.is_in(ids())).all().await?;
    let texts = read.find::<CollectionText>().filter(CollectionText::COLLECTION_ID.is_in(ids()));
    let texts = texts.order_asc(CollectionText::LOCALE).all().await?;
    let mut texts = grouped(texts, |row| row.collection_id);
    let now = Timestamp::now();
    let records = rows.into_iter().map(|row| {
        let texts = texts.remove(&row.id).unwrap_or_default();
        let name = title(texts.iter().map(|text| (text.locale.as_str(), text.name.as_str())));
        let public = row.visible
            && row.starts_at.is_none_or(|starts| starts <= now)
            && row.ends_at.is_none_or(|ends| ends > now);
        let mut record = ContentRecord::new(row.id, row.org_id, name, public);
        for text in texts {
            let locale = Some(text.locale.as_str());
            record.text("name", locale, text.name);
            record.text("description", locale, text.description);
            record.text("meta_title", locale, text.meta_title);
            record.text("meta_description", locale, text.meta_description);
        }
        record
    });
    Ok(records.collect())
}

/// Thuộc tính, và từng lựa chọn của nó, chỉ hiện ở website khi có hàng đang bán, không bị ẩn, mang nó. Giá trị riêng của một biến thể đang tắt thì không hiện. Hàng
/// đã ngừng bán tính là không công khai, như chính sản phẩm đó ([`products`]).
async fn attributes(
    tenant: &TenantContext,
    shop: &Shop,
    ids: &[Uuid],
) -> Result<Vec<ContentRecord>, Error> {
    let read = tenant.db().read_latest();
    let rows = read.find::<Attribute>().filter(Attribute::ID.is_in(ids.iter().copied()));
    let rows = rows.all().await?;
    let hidden = hidden(tenant, shop).await?;
    let on_sale = |of: Vec<Uuid>| {
        let mut selling = read.sub(Product::ID).filter(Product::STATUS.eq("active".to_owned()));
        if let Some(open) = hidden.open_products(&read) {
            selling = selling.filter(open);
        }
        let find = read.find::<AttributeValue>().filter(AttributeValue::ATTRIBUTE_ID.is_in(of));
        let off = read.sub(Variant::ID).filter(Variant::ACTIVE.eq(false));
        find.filter(AttributeValue::PRODUCT_ID.exists_in(selling, Product::ID))
            .filter(!AttributeValue::OWNER_ID.exists_in(off, Variant::ID))
    };
    let shown = rows.iter().filter(|row| row.visible).map(|row| row.id).collect();
    let used = on_sale(shown).select((AttributeValue::ATTRIBUTE_ID,));
    let used = used.group_by(AttributeValue::ATTRIBUTE_ID).all().await?;
    let used: HashSet<Uuid> = used.into_iter().map(|(id,)| id).collect();
    // Mỗi giá trị khác nhau một dòng, không theo số hàng. Chỉ kiểu có danh sách lựa chọn: chữ thì mỗi hàng một giá trị.
    let listed = |row: &&Attribute| used.contains(&row.id) && row.choices != "[]";
    let listed: Vec<Uuid> = rows.iter().filter(listed).map(|row| row.id).collect();
    let mut chosen: HashSet<(Uuid, String)> = HashSet::new();
    if !listed.is_empty() {
        let find = on_sale(listed).select((AttributeValue::ATTRIBUTE_ID, AttributeValue::VALUE));
        let find = find.group_by(AttributeValue::ATTRIBUTE_ID).group_by(AttributeValue::VALUE);
        for (id, value) in find.all().await? {
            match from_json::<serde_json::Value>(&value)? {
                serde_json::Value::String(code) => drop(chosen.insert((id, code))),
                serde_json::Value::Array(codes) => {
                    let codes = codes.iter().filter_map(|code| code.as_str());
                    chosen.extend(codes.map(|code| (id, code.to_owned())));
                }
                _ => {}
            }
        }
    }
    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        let of: Names = from_json(&row.names)?;
        let name = title(of.iter().map(|(locale, name)| (locale.as_str(), name.as_str())));
        let mut record =
            ContentRecord::new(row.id, row.org_id, name, row.visible && used.contains(&row.id));
        names(&mut record, "names", of);
        names(&mut record, "units", from_json(&row.units)?);
        for choice in from_json::<Vec<OptionValue>>(&row.choices)? {
            let from = record.texts.len();
            names(&mut record, "choices", choice.names);
            let shown = chosen.contains(&(row.id, choice.code));
            record.texts[from..].iter_mut().for_each(|text| text.public = shown);
        }
        records.push(record);
    }
    Ok(records)
}

fn grouped<T>(rows: Vec<T>, of: impl Fn(&T) -> Uuid) -> HashMap<Uuid, Vec<T>> {
    let mut groups: HashMap<Uuid, Vec<T>> = HashMap::new();
    for row in rows {
        groups.entry(of(&row)).or_default().push(row);
    }
    groups
}

#[cfg(test)]
mod public_tests;
#[cfg(test)]
mod tests;
