//! Thứ người mua thấy của một sản phẩm hay danh mục, thành hai khối JSON: dữ liệu nhãn ([`ProductVersionLabel`]) và phần còn lại ([`ProductVersionContent`],
//! [`CategoryVersionContent`]). Tách đôi vì hạn giữ khác nhau (`law.rs`).
//!
//! - CHỮ được chép nguyên văn, kể cả tên thương hiệu, tên thuộc tính, câu cảnh báo: chúng nằm ở bảng khác và đổi mà không đổi sản phẩm.
//! - Giá KHÔNG nằm ở đây: sổ lịch sử giá đã giữ (`read.rs` ghép lại). Ảnh chỉ có ID file.
//! - Tên người đứng tên giấy tờ không nằm ở đây mà ở [`DocumentHolder`].
//! - Thêm thứ gì vào trang công khai của sản phẩm thì thêm vào đây. Trường mới phải có `#[serde(default)]`: bản cũ không có nó.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::entity::DocumentHolder;
use crate::attributes::definitions::AttributeFull;
use crate::attributes::public::{every_definition, words};
use crate::categories::CategoryFull;
use crate::config::Shop;
use crate::digital::PublicDownloadResponse;
use crate::documents::entity::Document;
use crate::entity::Brand;
use crate::options::Names;
use crate::products::ProductFull;
use crate::rules::shown::{self, Shown};
use crate::scope;
use crate::seo::edit::Alts;
use crate::variants_facts::Facts;
use crate::variants_label;

/// One line of the mandatory label, as buyers read it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogVersionLabelLine {
    /// For this variant only; `null`: for the whole product.
    pub variant_id: Option<Uuid>,
    /// Such as `xuat-xu` (origin) or `don-vi-chiu-trach-nhiem` (who is responsible for the goods).
    pub code: String,
    /// Name of the line, by language.
    pub names: Names,
    /// Its text, by language.
    pub texts: Names,
}

/// A document the law has shops publish, as buyers saw it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogVersionDocument {
    pub document_id: Uuid,
    pub kind: String,
    pub number: String,
    pub issuer: String,
    /// Id of the record with the name of its holder; `null`: none was stated.
    pub holder_id: Option<Uuid>,
    pub issued_on: Option<Date>,
    pub expires_on: Option<Date>,
}

/// What the law wants on the label or told to buyers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct ProductVersionLabel {
    /// Name of the product, by language.
    pub names: Names,
    pub lines: Vec<CatalogVersionLabelLine>,
    /// Sentences shown word for word, such as warnings, by language.
    pub statements: Vec<Names>,
    pub min_age: Option<i32>,
    /// Visitors stated their name and age before they saw it.
    // Vắng khi `false`: bản đã đăng của hàng khác giữ nguyên từng chữ, nên không hàng nào bị ghi một bản mới vì hai trường này.
    #[serde(default, skip_serializing_if = "is_false")]
    pub age_declaration: bool,
    /// An order placed online could not be paid in cash.
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_cash: bool,
    pub max_per_order: Option<i64>,
    /// Code of the reason the law frees the goods from labels.
    pub exemption: Option<String>,
    pub documents: Vec<CatalogVersionDocument>,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl ProductVersionLabel {
    /// ID các dòng [`DocumentHolder`] mà giấy tờ trong nhãn trỏ tới.
    pub(crate) fn holders(&self) -> impl Iterator<Item = Uuid> {
        self.documents.iter().filter_map(|one| one.holder_id)
    }
}

/// The texts of a page in one language.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogVersionTexts {
    pub name: String,
    pub slug: String,
    pub summary: String,
    pub description: String,
    pub unit: String,
    pub meta_title: String,
    pub meta_description: String,
    /// Address search engines were told to index instead; empty: its own. `{slug}` stands for its slug.
    #[serde(default)]
    pub canonical_url: String,
    /// Search engines were told not to index the page.
    #[serde(default)]
    pub noindex: bool,
    /// AI disclosure: `none`, `ai_assisted` or `ai_generated`.
    pub ai_label: String,
    pub ai_reviewed: bool,
}

/// A picture that was shown: a file of the core file service, which does not keep the file itself for old versions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogVersionImage {
    pub file_id: Uuid,
    /// What it shows, by language.
    pub alts: Names,
}

/// An attribute that was shown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogVersionAttribute {
    pub variant_id: Option<Uuid>,
    pub code: String,
    pub names: Names,
    pub texts: Names,
}

/// A variant that was shown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogVersionVariant {
    pub id: Uuid,
    pub sku: String,
    pub barcode: Option<String>,
    /// The value it has of each option, by their codes.
    pub options: BTreeMap<String, String>,
    pub image_file_id: Option<Uuid>,
    pub weight_grams: Option<i32>,
    pub length_mm: Option<i32>,
    pub width_mm: Option<i32>,
    pub height_mm: Option<i32>,
    /// Its net content in words, by language; empty: not stated.
    #[serde(default)]
    pub net_content: Names,
    /// How long it keeps from the date of manufacture, in words, by language; empty: not stated.
    #[serde(default)]
    pub shelf_life: Names,
    /// What the page said its buyer gets to download, for the kind `digital`. Never which files.
    #[serde(default)]
    pub download: Option<PublicDownloadResponse>,
    /// What it contains, when it is one of a bundle.
    pub components: Vec<CatalogVersionComponent>,
}

/// A component of a bundle: read the versions of its own product for its name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogVersionComponent {
    pub variant_id: Uuid,
    pub sku: Option<String>,
    pub quantity: i32,
}

/// One value of an option, with its names by language.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogVersionOptionValue {
    pub code: String,
    pub names: Names,
}

/// An option of the product, with its names by language.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogVersionOption {
    pub code: String,
    pub names: Names,
    pub values: Vec<CatalogVersionOptionValue>,
}

/// The texts of a warranty in one language.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogVersionWarrantyTexts {
    pub place: String,
    pub conditions: String,
    pub exclusions: String,
}

/// The warranty that was shown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogVersionWarranty {
    /// How long, in words, by language; empty: the page said that there is none.
    pub term: Names,
    /// It ran from the `purchase`, the `delivery` or the `activation`.
    pub starts: Option<String>,
    /// By language.
    pub texts: BTreeMap<String, CatalogVersionWarrantyTexts>,
}

/// The rest of the product page.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct ProductVersionContent {
    /// `active` (on sale) or `inactive` (its page said it is no longer sold).
    pub status: String,
    pub kind: String,
    /// Name of its brand.
    pub brand: Option<String>,
    pub category_ids: Vec<Uuid>,
    /// By language.
    pub texts: BTreeMap<String, CatalogVersionTexts>,
    pub images: Vec<CatalogVersionImage>,
    pub options: Vec<CatalogVersionOption>,
    pub attributes: Vec<CatalogVersionAttribute>,
    /// Only the active ones: the others were not shown.
    pub variants: Vec<CatalogVersionVariant>,
    /// `null`: the seller stated nothing about one.
    #[serde(default)]
    pub warranty: Option<CatalogVersionWarranty>,
}

/// A category page.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct CategoryVersionContent {
    /// Its own flag. It is shown only when every category above it is visible too.
    pub visible: bool,
    pub parent_id: Option<Uuid>,
    /// By language; `summary` and `unit` are always empty.
    pub texts: BTreeMap<String, CatalogVersionTexts>,
    pub image: Option<CatalogVersionImage>,
}

/// Mọi ngôn ngữ của sản phẩm, và tiếng Việt (nhãn luôn phải có).
fn languages(full: &ProductFull) -> Vec<String> {
    let mut all: Vec<String> = full.texts.iter().map(|text| text.locale.clone()).collect();
    if !all.iter().any(|one| one == "vi") {
        all.push("vi".to_owned());
    }
    all
}

fn by_language<T>(languages: &[String], text: impl Fn(&str) -> Option<T>) -> BTreeMap<String, T> {
    languages.iter().filter_map(|one| Some((one.clone(), text(one)?))).collect()
}

/// Chữ đọc được của một giá trị thuộc tính.
fn plain(value: &serde_json::Value) -> String {
    let one =
        |value: &serde_json::Value| value.as_str().map_or_else(|| value.to_string(), str::to_owned);
    match value.as_array() {
        Some(many) => many.iter().map(one).collect::<Vec<_>>().join(", "),
        None => one(value),
    }
}

fn label(full: &ProductFull, shown: &Shown, holders: &HashMap<Uuid, Uuid>) -> ProductVersionLabel {
    let languages = languages(full);
    let lines = shown.label.iter().map(|line| CatalogVersionLabelLine {
        variant_id: line.variant_id,
        code: line.code.clone(),
        names: line.names().clone(),
        texts: by_language(&languages, |locale| line.text(locale, "vi")),
    });
    let documents = shown.documents.iter().map(|one| CatalogVersionDocument {
        document_id: one.id,
        kind: one.kind.clone(),
        number: one.number.clone(),
        issuer: one.issuer.clone(),
        holder_id: holders.get(&one.id).copied(),
        issued_on: one.issued_on,
        expires_on: one.expires_on,
    });
    ProductVersionLabel {
        names: full.texts.iter().map(|text| (text.locale.clone(), text.name.clone())).collect(),
        lines: lines.collect(),
        statements: shown.statements.clone(),
        min_age: shown.min_age,
        age_declaration: shown.age_declaration,
        no_cash: shown.no_cash,
        max_per_order: shown.max_per_order,
        exemption: shown.exemption.clone(),
        documents: documents.collect(),
    }
}

fn image(file_id: Uuid, alts: Option<&Alts>) -> CatalogVersionImage {
    let alts = alts.into_iter().flatten();
    CatalogVersionImage {
        file_id,
        alts: alts.map(|(locale, alt)| (locale.clone(), alt.clone())).collect(),
    }
}

fn content(
    full: &ProductFull,
    brand: Option<String>,
    attributes: &[AttributeFull],
) -> ProductVersionContent {
    let languages = languages(full);
    let texts = full.texts.iter().map(|text| {
        let shown = CatalogVersionTexts {
            name: text.name.clone(),
            slug: text.slug.clone(),
            summary: text.summary.clone(),
            description: text.description.clone(),
            unit: text.unit.clone(),
            meta_title: text.meta_title.clone(),
            meta_description: text.meta_description.clone(),
            canonical_url: text.canonical_url.clone(),
            noindex: text.noindex,
            ai_label: text.ai_label.clone(),
            ai_reviewed: text.ai_reviewed,
        };
        (text.locale.clone(), shown)
    });
    // Như trang công khai: giá trị chưa biến thể đang bật nào mang thì người mua không thấy.
    let used = |option: &str, value: &str| {
        let mut active = full.variants.iter().filter(|one| one.row.active);
        active.any(|one| one.choice.get(option).is_some_and(|chosen| chosen == value))
    };
    let options = full.options.iter().map(|option| CatalogVersionOption {
        code: option.code.clone(),
        names: option.names.clone(),
        values: option
            .values
            .iter()
            .filter(|value| used(&option.code, &value.code))
            .map(|value| CatalogVersionOptionValue {
                code: value.code.clone(),
                names: value.names.clone(),
            })
            .collect(),
    });
    let variants = full.variants.iter().filter(|one| one.row.active);
    let ids: Vec<Uuid> = variants.clone().map(|one| one.row.id).collect();
    let mut lines = Vec::new();
    for attribute in attributes {
        for value in full.attributes.iter().filter(|one| one.row.attribute_id == attribute.row.id) {
            let owner = value.row.owner_id;
            // Đã có cột nói thay (`variants_label.rs`) thì trang không hiện thuộc tính.
            if variants_label::superseded(full, owner, &attribute.row.code) {
                continue;
            }
            if owner != full.product.id && !ids.contains(&owner) {
                continue;
            }
            let text = |locale: &str| {
                let words = plain(&words(attribute, &value.value, locale, "vi")?);
                let units = &attribute.units;
                let unit = units.get(locale).or_else(|| units.get("vi")).cloned();
                Some(format!("{words} {}", unit.unwrap_or_default()).trim().to_owned())
            };
            lines.push(CatalogVersionAttribute {
                variant_id: (owner != full.product.id).then_some(owner),
                code: attribute.row.code.clone(),
                names: attribute.names.clone(),
                texts: by_language(&languages, text),
            });
        }
    }
    let variants = variants.map(|one| {
        let own = full.components.iter().filter(|item| item.row.variant_id == one.row.id);
        let components = own.map(|item| CatalogVersionComponent {
            variant_id: item.row.component_id,
            sku: item.part.as_ref().map(|part| part.sku.clone()),
            quantity: item.row.quantity,
        });
        let facts = Facts::of(&one.row);
        CatalogVersionVariant {
            id: one.row.id,
            sku: one.row.sku.clone(),
            barcode: one.row.barcode.clone(),
            options: one.choice.clone(),
            image_file_id: one.row.image_file_id,
            weight_grams: one.row.weight_grams,
            length_mm: one.row.length_mm,
            width_mm: one.row.width_mm,
            height_mm: one.row.height_mm,
            net_content: by_language(&languages, |locale| Some(facts.net?.words(locale))),
            shelf_life: by_language(&languages, |locale| Some(facts.shelf_life?.words(locale))),
            // Chỉ số file, dung lượng, điều kiện tải, như trang công khai: tên và ID file bán không vào đây (`ProductFull::digital`).
            download: PublicDownloadResponse::of(full, &one.row),
            components: components.collect(),
        }
    });
    let warranty = full.warranty.as_ref().map(|warranty| CatalogVersionWarranty {
        term: by_language(&languages, |locale| Some(warranty.term?.0.words(locale))),
        starts: warranty.term.map(|(_, starts)| starts.as_str().to_owned()),
        texts: warranty
            .texts
            .iter()
            .map(|(locale, text)| {
                let shown = CatalogVersionWarrantyTexts {
                    place: text.place.clone(),
                    conditions: text.conditions.clone(),
                    exclusions: text.exclusions.clone(),
                };
                (locale.clone(), shown)
            })
            .collect(),
    });
    let images = full.image_file_ids.iter().map(|id| image(*id, full.image_alts.get(id)));
    ProductVersionContent {
        status: full.product.status.clone(),
        kind: full.product.kind.clone(),
        brand,
        category_ids: full.category_ids.clone(),
        texts: texts.collect(),
        images: images.collect(),
        options: options.collect(),
        attributes: lines,
        variants: variants.collect(),
        warranty,
    }
}

/// Dòng [`DocumentHolder`] của từng giấy tờ có ghi người đứng tên: dùng lại dòng cùng tên, không có thì ghi thêm. Tên đã bị xoá theo yêu cầu
/// thì không ghi lại: giấy đó phải được sửa trước, và tới lúc đó nó hiện không kèm tên nào ở bản cũ.
async fn holders(
    transaction: &TenantTx,
    tenant: &TenantContext,
    documents: &[&Document],
) -> Result<HashMap<Uuid, Uuid>, Error> {
    let mut found = HashMap::new();
    let mut named: Vec<&&Document> =
        documents.iter().filter(|one| !one.holder.is_empty()).collect();
    if named.is_empty() {
        return Ok(found);
    }
    named.sort_by_key(|one| one.id);
    named.dedup_by_key(|one| one.id);
    let of_these = DocumentHolder::DOCUMENT_ID.is_in(named.iter().map(|one| one.id));
    let known = transaction.find::<DocumentHolder>().filter(of_these);
    // Hai lệnh cùng lúc có thể đã ghi hai dòng một tên: luôn lấy dòng đầu, không thì hai bản giống nhau trông như khác nhau.
    let known = known.order_asc(DocumentHolder::ID).all().await?;
    for document in named {
        let same = known.iter().find(|row| {
            row.document_id == document.id && row.erased_at.is_none() && row.name == document.holder
        });
        let id = match same {
            Some(row) => row.id,
            None => {
                let row = DocumentHolder {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    org_id: document.org_id,
                    document_id: document.id,
                    name: document.holder.clone(),
                    erased_at: None,
                    erase_reason: None,
                };
                let id = row.id;
                transaction.insert(row).exec().await?;
                id
            }
        };
        found.insert(document.id, id);
    }
    Ok(found)
}

/// Các sản phẩm `products` lúc này, theo ID. Số truy vấn không theo số sản phẩm. `transaction` vì tên người đứng tên giấy tờ có thể phải ghi
/// thêm một dòng.
pub(crate) async fn products(
    transaction: &TenantTx,
    tenant: &TenantContext,
    shop: &Shop,
    products: &[ProductFull],
) -> Result<HashMap<Uuid, (ProductVersionLabel, ProductVersionContent)>, Error> {
    let conditions = shown::of_products(transaction, tenant, shop, products).await?;
    let values: Vec<_> = products.iter().flat_map(|full| full.attributes.iter().cloned()).collect();
    let mut attributes = every_definition(transaction, &values).await?;
    attributes.retain(|one| one.row.visible);
    let brands = products.iter().filter_map(|full| full.product.brand_id);
    let brands = transaction.find::<Brand>().filter(Brand::ID.is_in(brands)).all().await?;
    let brands: HashMap<Uuid, Brand> = brands.into_iter().map(|one| (one.id, one)).collect();
    let documents: Vec<&Document> =
        conditions.values().flat_map(|shown| shown.documents.iter()).collect();
    let holders = holders(transaction, tenant, &documents).await?;
    let mut chains: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut found = HashMap::new();
    let nothing = Shown::default();
    for full in products {
        let org = full.product.org_id;
        if let Entry::Vacant(empty) = chains.entry(org) {
            empty.insert(scope::chain(transaction, tenant, org).await?);
        }
        // Thương hiệu, thuộc tính của nhánh khác (nút từng dời chỗ) thì website không hiện.
        let sees = |other: Uuid| chains.get(&org).is_some_and(|chain| chain.contains(&other));
        let brand = full.product.brand_id.and_then(|id| brands.get(&id));
        let brand = brand.filter(|brand| sees(brand.org_id)).map(|brand| brand.name.clone());
        let own: Vec<AttributeFull> =
            attributes.iter().filter(|one| sees(one.row.org_id)).cloned().collect();
        let shown = conditions.get(&full.product.id).unwrap_or(&nothing);
        found.insert(full.product.id, (label(full, shown, &holders), content(full, brand, &own)));
    }
    Ok(found)
}

pub(crate) fn category(full: &CategoryFull) -> CategoryVersionContent {
    let texts = full.texts.iter().map(|text| {
        let shown = CatalogVersionTexts {
            name: text.name.clone(),
            slug: text.slug.clone(),
            description: text.description.clone(),
            meta_title: text.meta_title.clone(),
            meta_description: text.meta_description.clone(),
            canonical_url: text.canonical_url.clone(),
            noindex: text.noindex,
            ai_label: text.ai_label.clone(),
            ..CatalogVersionTexts::default()
        };
        (text.locale.clone(), shown)
    });
    let alts = full.texts.iter().filter(|text| !text.image_alt.is_empty());
    let alts: Names = alts.map(|text| (text.locale.clone(), text.image_alt.clone())).collect();
    let row = &full.category;
    CategoryVersionContent {
        visible: row.visible,
        parent_id: row.parent_id,
        texts: texts.collect(),
        image: row.image_file_id.map(|file_id| CatalogVersionImage { file_id, alts }),
    }
}
