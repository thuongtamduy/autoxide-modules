//! Điều kiện bán mà người mua và `orders` phải biết: được bán không, tuổi, số lượng, câu cảnh báo, nội dung nhãn, giấy tờ luật buộc
//! công khai. MỘT chỗ gom cho trang công khai và `api::Catalog::sale_conditions`.
//!
//! - Tính theo ngày của lúc hỏi, không chờ job đầu ngày: hàng vừa bị cấm từ hôm nay thì `allowed` là `false` ngay.
//! - Combo mang điều kiện của mọi món trong nó: tuổi cao nhất, đủ mọi câu cảnh báo, số combo tối đa theo món bị giới hạn chặt nhất.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::db::{AcceptedBy, Executor, Queries, Tenant};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use uuid::Uuid;

use super::applied::{self, Conditions, Subject};
use super::pack::{self, Names, Require};
use crate::attributes::definitions::AttributeFull;
use crate::attributes::public::{every_definition, words};
use crate::attributes::values;
use crate::bundles::BundleItem;
use crate::config::Shop;
use crate::documents::entity::Document;
use crate::entity::{Product, Variant};
use crate::products::{Kind, ProductFull, assemble};
use crate::readiness::evaluate::{self, Problem, says_something};
use crate::restrictions::Hidden;
use crate::variants_label;

/// Một nội dung nhãn đã điền.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LabelLine {
    /// Riêng của biến thể này; `None`: của cả sản phẩm.
    pub variant_id: Option<Uuid>,
    pub code: String,
    pub said: Said,
}

/// Nội dung nhãn lấy từ đâu.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Said {
    /// Định nghĩa của thuộc tính và giá trị JSON, để đọc theo ngôn ngữ của người hỏi.
    Attribute { attribute: Box<AttributeFull>, value: serde_json::Value },
    /// Cột riêng (`variants_label.rs`): tên của nội dung trong gói luật, và chữ theo ngôn ngữ.
    Column { names: Names, texts: Names },
}

impl LabelLine {
    pub(crate) fn names(&self) -> &Names {
        match &self.said {
            Said::Attribute { attribute, .. } => &attribute.names,
            Said::Column { names, .. } => names,
        }
    }

    /// Bằng chữ, một dòng.
    pub(crate) fn text(&self, locale: &str, fallback: &str) -> Option<String> {
        let (attribute, value) = match &self.said {
            Said::Attribute { attribute, value } => (attribute, value),
            Said::Column { texts, .. } => {
                return texts.get(locale).or_else(|| texts.get(fallback)).cloned();
            }
        };
        let value = words(attribute, value, locale, fallback)?;
        let plain = |value: &serde_json::Value| {
            value.as_str().map_or_else(|| value.to_string(), str::to_owned)
        };
        let units = &attribute.units;
        let unit = units.get(locale).or_else(|| units.get(fallback)).cloned().unwrap_or_default();
        let text = match value.as_array() {
            Some(many) => many.iter().map(plain).collect::<Vec<_>>().join(", "),
            None => plain(&value),
        };
        Some(format!("{text} {unit}").trim().to_owned())
    }
}

/// Điều kiện của một sản phẩm, cho người mua.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Shown {
    /// Hôm nay không bị cấm bán, không bị ẩn vì lý do pháp lý, không có giấy tờ bắt buộc nào vừa hết hạn. Thiếu thông tin mà còn trong hạn bổ sung thì vẫn `true`:
    /// hàng đó còn đang bán hay không là việc của trạng thái.
    pub allowed: bool,
    pub min_age: Option<i32>,
    pub age_declaration: bool,
    pub no_cash: bool,
    /// Số lượng tối đa của SẢN PHẨM (mọi biến thể cộng lại) trong một đơn.
    pub max_per_order: Option<i64>,
    pub statements: Vec<Names>,
    pub label: Vec<LabelLine>,
    pub documents: Vec<Document>,
    pub exemption: Option<String>,
    /// Từ ngày này không được bán nữa, khi quy tắc đã định trước.
    pub prohibited_from: Option<Date>,
    /// Mã nhóm hàng của gói luật, gồm cả nhóm được gồm; combo: của mọi món.
    pub groups: BTreeSet<String>,
}

impl Shown {
    fn of(
        full: &ProductFull,
        conditions: &Conditions,
        definitions: &HashMap<Uuid, AttributeFull>,
    ) -> Result<Shown, Error> {
        let today = conditions.today;
        let mut shown = Shown {
            allowed: !evaluate::problems(full, conditions, today).iter().any(Problem::at_once),
            exemption: conditions.exemption.clone(),
            groups: conditions.groups.clone(),
            ..Shown::default()
        };
        let mut wanted: Vec<&String> = Vec::new();
        let mut kinds: BTreeSet<&String> = BTreeSet::new();
        for duty in &conditions.duties {
            if let (Require::Ban { .. }, true) = (&duty.require, duty.from > today) {
                shown.prohibited_from =
                    Some(shown.prohibited_from.map_or(duty.from, |known| known.min(duty.from)));
            }
            if !duty.applies_on(today) {
                continue;
            }
            match &duty.require {
                Require::MinAge { years } => shown.min_age = shown.min_age.max(Some(*years)),
                Require::AgeDeclaration => shown.age_declaration = true,
                Require::NoCash => shown.no_cash = true,
                Require::MaxPerOrder { quantity } => {
                    shown.max_per_order =
                        Some(shown.max_per_order.map_or(*quantity, |known| known.min(*quantity)));
                }
                Require::Statement { texts } if !shown.statements.contains(texts) => {
                    shown.statements.push(texts.clone());
                }
                // Chỉ nội dung luật đòi; thuộc tính quy tắc của cửa hàng đòi thì theo cờ `visible` của nó.
                Require::Attribute { fields } if duty.is_law() => wanted.extend(fields),
                // Quy tắc của cửa hàng không làm giấy tờ thành công khai.
                Require::Document { kind, public: true } if duty.is_law() => {
                    kinds.insert(kind);
                }
                _ => {}
            }
        }
        wanted.extend(conditions.advice.iter().flat_map(|advice| &advice.fields));
        let mut seen = BTreeSet::new();
        for code in wanted.into_iter().filter(|code| seen.insert(*code)) {
            for (variant_id, texts) in variants_label::lines(full, code) {
                let names = field_names(code)?;
                let said = Said::Column { names, texts };
                shown.label.push(LabelLine { variant_id, code: code.clone(), said });
            }
            let of_code = full.attributes.iter().filter(|value| value.row.code == *code);
            // Cột nói rồi thì thuộc tính cùng mã không hiện nữa.
            let of_code =
                of_code.filter(|value| !variants_label::superseded(full, value.row.owner_id, code));
            for value in of_code.filter(|value| says_something(value)) {
                let owner = value.row.owner_id;
                let active =
                    |id: Uuid| full.variants.iter().any(|one| one.row.id == id && one.row.active);
                let Some(attribute) = definitions.get(&value.row.attribute_id) else { continue };
                if owner == full.product.id || active(owner) {
                    shown.label.push(LabelLine {
                        variant_id: (owner != full.product.id).then_some(owner),
                        code: code.clone(),
                        said: Said::Attribute {
                            attribute: Box::new(attribute.clone()),
                            value: value.value.clone(),
                        },
                    });
                }
            }
        }
        let public = conditions.documents.iter();
        let public = public.filter(|one| kinds.contains(&one.kind) && one.valid_on(today));
        shown.documents = public.cloned().collect();
        Ok(shown)
    }

    /// Thêm điều kiện của một món mà combo có `quantity` cái.
    fn add_part(&mut self, part: &Shown, quantity: i64) {
        self.allowed &= part.allowed;
        self.groups.extend(part.groups.iter().cloned());
        self.min_age = self.min_age.max(part.min_age);
        self.age_declaration |= part.age_declaration;
        self.no_cash |= part.no_cash;
        // Món chỉ được 5 cái mỗi đơn mà combo có 2 thì tối đa 2 combo; không đủ một combo thì không bán được.
        let sets = part.max_per_order.map(|most| most / quantity.max(1));
        self.allowed &= sets != Some(0);
        self.max_per_order = match (self.max_per_order, sets) {
            (Some(one), Some(other)) => Some(one.min(other)),
            (one, other) => one.or(other),
        };
        for texts in &part.statements {
            if !self.statements.contains(texts) {
                self.statements.push(texts.clone());
            }
        }
        self.prohibited_from = match (self.prohibited_from, part.prohibited_from) {
            (Some(one), Some(other)) => Some(one.min(other)),
            (one, other) => one.or(other),
        };
    }
}

/// Tên của nội dung nhãn `code` trong gói luật.
fn field_names(code: &str) -> Result<Names, Error> {
    Ok(pack::law()?.field(code).map(|field| field.names.clone()).unwrap_or_default())
}

/// Điều kiện của các sản phẩm `products`, theo ID. Thuộc tính và món của combo tự đọc, nên khối đọc theo lô cũng được. Số truy vấn
/// không theo số sản phẩm.
pub(crate) async fn of_products<D>(
    db: &D,
    tenant: &TenantContext,
    shop: &Shop,
    products: &[ProductFull],
) -> Result<HashMap<Uuid, Shown>, Error>
where
    D: Queries + Executor,
    Tenant: AcceptedBy<D::Access>,
{
    let bundles = products.iter().filter(|full| full.product.kind == Kind::Bundle.as_str());
    let bundles: Vec<Uuid> = bundles.map(|full| full.product.id).collect();
    let parts = parts_of(db, &bundles).await?;
    let have: BTreeSet<Uuid> = products.iter().map(|full| full.product.id).collect();
    let more: BTreeSet<Uuid> = parts.iter().map(|part| part.product_id).collect();
    let more: Vec<Uuid> = more.difference(&have).copied().collect();
    let mut all: Vec<ProductFull> = products.to_vec();
    if !more.is_empty() {
        let rows = db.find::<Product>().filter(Product::ID.is_in(more)).all().await?;
        all.extend(assemble(db, rows).await?);
    }
    let ids = all.iter().map(|full| full.product.id).collect();
    let mut attributes = values::of_products(db, ids).await?;
    for full in &mut all {
        full.attributes = attributes.remove(&full.product.id).unwrap_or_default();
    }
    let subjects: Vec<Subject<'_>> = all.iter().map(Subject::from).collect();
    let conditions = applied::load(db, tenant, shop, &subjects).await?;
    let values: Vec<_> = all.iter().flat_map(|full| full.attributes.iter().cloned()).collect();
    let definitions = every_definition(db, &values).await?;
    let definitions: HashMap<Uuid, AttributeFull> =
        definitions.into_iter().map(|one| (one.row.id, one)).collect();
    // Bị ẩn ở mọi website vì lý do pháp lý thì không được bán, và combo có nó cũng vậy (`add_part`).
    let hidden = Hidden::at(db, tenant.id(), None).await?;
    let mut found: HashMap<Uuid, Shown> = HashMap::new();
    for full in &all {
        if let Some(conditions) = conditions.get(&full.product.id) {
            let mut shown = Shown::of(full, conditions, &definitions)?;
            shown.allowed &= !hidden.ordered(full.product.id);
            found.insert(full.product.id, shown);
        }
    }
    for part in parts {
        let Some(shown) = found.get(&part.product_id).cloned() else { continue };
        if let Some(bundle) = found.get_mut(&part.bundle_id) {
            bundle.add_part(&shown, part.quantity);
        }
    }
    found.retain(|id, _| have.contains(id));
    Ok(found)
}

/// Sản phẩm của một món trong combo; biến thể của cùng sản phẩm trong một biến thể combo thì cộng lại, các biến thể combo thì lấy số lớn
/// nhất.
struct PartOf {
    bundle_id: Uuid,
    product_id: Uuid,
    quantity: i64,
}

async fn parts_of<D>(db: &D, bundles: &[Uuid]) -> Result<Vec<PartOf>, Error>
where
    D: Queries + Executor,
    Tenant: AcceptedBy<D::Access>,
{
    if bundles.is_empty() {
        return Ok(Vec::new());
    }
    let find = db.find::<BundleItem>();
    let items = find.filter(BundleItem::PRODUCT_ID.is_in(bundles.iter().copied())).all().await?;
    let find =
        db.find::<Variant>().filter(Variant::ID.is_in(items.iter().map(|one| one.component_id)));
    let owners = find.select((Variant::ID, Variant::PRODUCT_ID)).all().await?;
    let owners: HashMap<Uuid, Uuid> = owners.into_iter().collect();
    let mut per_variant: BTreeMap<(Uuid, Uuid, Uuid), i64> = BTreeMap::new();
    for item in items {
        // Món không còn thì combo đã không mua được (`bundles::broken`).
        let Some(product) = owners.get(&item.component_id) else { continue };
        *per_variant.entry((item.product_id, *product, item.variant_id)).or_default() +=
            i64::from(item.quantity);
    }
    let mut most: BTreeMap<(Uuid, Uuid), i64> = BTreeMap::new();
    for ((bundle, product, _), quantity) in per_variant {
        let known = most.entry((bundle, product)).or_default();
        *known = (*known).max(quantity);
    }
    let parts = most.into_iter().map(|((bundle_id, product_id), quantity)| PartOf {
        bundle_id,
        product_id,
        quantity,
    });
    Ok(parts.collect())
}

/// Điều website phải hỏi trước khi cho xem một sản phẩm.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct AgeGate {
    pub min_age: Option<i32>,
    /// Hỏi cả tên, trước khi cho xem hay tìm thấy.
    pub declaration: bool,
}

impl AgeGate {
    fn and(self, other: AgeGate) -> AgeGate {
        AgeGate {
            min_age: self.min_age.max(other.min_age),
            declaration: self.declaration || other.declaration,
        }
    }
}

/// Điều phải hỏi trước khi cho xem các sản phẩm `products`, cho danh sách công khai: website che hàng trước khi hỏi tuổi. Không phải hỏi gì thì vắng.
pub(crate) async fn age_gates<D>(
    db: &D,
    tenant: &TenantContext,
    shop: &Shop,
    products: &[ProductFull],
) -> Result<HashMap<Uuid, AgeGate>, Error>
where
    D: Queries + Executor,
    Tenant: AcceptedBy<D::Access>,
{
    let bundles = products.iter().filter(|full| full.product.kind == Kind::Bundle.as_str());
    let bundles: Vec<Uuid> = bundles.map(|full| full.product.id).collect();
    let parts = parts_of(db, &bundles).await?;
    let more: Vec<Uuid> = parts.iter().map(|part| part.product_id).collect();
    let mut all: Vec<ProductFull> = products.to_vec();
    if !more.is_empty() {
        let rows = db.find::<Product>().filter(Product::ID.is_in(more)).all().await?;
        all.extend(assemble(db, rows).await?);
    }
    let subjects: Vec<Subject<'_>> = all.iter().map(Subject::from).collect();
    let conditions = applied::without_documents(db, tenant, shop, &subjects).await?;
    let gate = |conditions: &Conditions| {
        let duties = conditions.duties.iter().filter(|duty| duty.applies_on(conditions.today));
        let asked = duties.map(|duty| match &duty.require {
            Require::MinAge { years } => AgeGate { min_age: Some(*years), declaration: false },
            Require::AgeDeclaration => AgeGate { min_age: None, declaration: true },
            _ => AgeGate::default(),
        });
        asked.fold(AgeGate::default(), AgeGate::and)
    };
    let mut gates: HashMap<Uuid, AgeGate> =
        conditions.iter().map(|(id, one)| (*id, gate(one))).collect();
    for part in parts {
        if let Some(inside) = gates.get(&part.product_id).copied() {
            let known = gates.entry(part.bundle_id).or_default();
            *known = known.and(inside);
        }
    }
    gates.retain(|_, gate| *gate != AgeGate::default());
    Ok(gates)
}
