//! Hàng, dịch vụ luật cấm khuyến mại mà nhóm hàng của `catalog` không nói được (bia từ 15 độ, vé xổ số, khám chữa bệnh và giáo dục công lập, thứ chưa được phép lưu hành): gói luật có danh
//! sách loại và ngày hiệu lực (`law/vn.json`, `declared`), cửa hàng khai món nào thuộc loại nào trong cài đặt của nút.
//!
//! Khác các cài đặt khác, lời khai CỘNG lại từ nút lên gốc chứ nút gần không thắng nút xa: một món bị cấm thì cấm, nút dưới không gỡ được. Nó cũng đi theo món hàng: hàng của chi nhánh bán ở
//! nút gốc thì lời khai của chi nhánh vẫn tính.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use catalog::api::{MAX_IDS, ProductInfo};
use modules_common::scope;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::Settings;
use crate::law::{self, Basis};
use crate::programs::{TARGET_KINDS, Target, from_json};
use crate::service::PromotionService;
use crate::text;

/// Số lời khai của một nút.
const ENTRIES_MAX: usize = 500;
/// Chưa khai gì.
pub(crate) const NONE: &str = "[]";

/// Một lời khai: `target` thuộc loại `reason` của gói luật.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Restricted {
    pub reason: String,
    #[serde(flatten)]
    pub target: Target,
}

/// Mọi lời khai của các dòng `rows`, không trùng, theo thứ tự cố định.
pub(crate) fn all_in<'a>(
    rows: impl IntoIterator<Item = &'a Settings>,
) -> Result<Vec<Restricted>, Error> {
    let mut found = BTreeSet::new();
    for row in rows {
        found.extend(from_json::<Vec<Restricted>>(&row.restricted_goods)?);
    }
    Ok(found.into_iter().collect())
}

/// Dạng lưu: không trùng, theo thứ tự cố định.
pub(crate) fn to_text(entries: &[Restricted]) -> Result<String, Error> {
    serde_json::to_string(&entries.iter().collect::<BTreeSet<_>>()).map_err(Error::internal)
}

/// Kiểm phần không cần hỏi ai: loại có trong gói luật, `kind` đúng, không quá nhiều.
pub(crate) fn check(entries: &[Restricted], problems: &mut Vec<FieldError>) -> Result<(), Error> {
    let field = "restricted_goods";
    if entries.len() > ENTRIES_MAX {
        let problem = FieldError::new(field, "length", "must have at most {max} entries");
        problems.push(problem.with_param("max", ENTRIES_MAX));
        return Ok(());
    }
    let reasons = law::ban_codes()?;
    for (at, one) in entries.iter().enumerate() {
        text::choice(&format!("{field}.{at}.reason"), &one.reason, &reasons, problems);
        text::choice(&format!("{field}.{at}.kind"), &one.target.kind, TARGET_KINDS, problems);
    }
    Ok(())
}

/// Lời khai của cả khách: nút khai → thứ bị cấm → căn cứ, chỉ những loại đang bị cấm vào ngày hỏi.
struct Declared(BTreeMap<Uuid, BTreeMap<Uuid, &'static Basis>>);

impl Declared {
    fn of(
        &self,
        units: &BTreeSet<Uuid>,
        ids: impl Iterator<Item = Uuid> + Clone,
    ) -> Option<&'static Basis> {
        let mut here = self.0.iter().filter(|(unit, _)| units.contains(unit));
        here.find_map(|(_, known)| ids.clone().find_map(|id| known.get(&id).copied()))
    }
}

/// Mọi thứ một lời khai có thể nêu để nói tới biến thể `variant` của `product`.
fn names(variant: Uuid, product: &ProductInfo) -> impl Iterator<Item = Uuid> + Clone + '_ {
    let categories = product.category_ids_with_parents.iter().copied();
    [variant, product.id].into_iter().chain(product.brand_id).chain(categories)
}

impl PromotionService {
    async fn declared(&self, tenant: &TenantContext, day: Date) -> Result<Declared, Error> {
        let mut found: BTreeMap<Uuid, BTreeMap<Uuid, &'static Basis>> = BTreeMap::new();
        if self.config.law {
            let read = tenant.db().read_latest();
            let find = read.find::<Settings>();
            for row in find.filter(Settings::RESTRICTED_GOODS.ne(NONE.to_owned())).all().await? {
                for one in all_in([&row])? {
                    if let Some(basis) = law::ban(&one.reason, day)? {
                        found.entry(row.org_id).or_default().insert(one.target.id, basis);
                    }
                }
            }
        }
        Ok(Declared(found))
    }

    /// Biến thể mà cửa hàng đã khai là luật cấm khuyến mại, khi bán ở nút `org`; combo có một món như vậy cũng thế. Không khai gì thì chỉ tốn một câu hỏi.
    pub(crate) async fn declared_variants(
        &self,
        tenant: &TenantContext,
        org: Uuid,
        variants: impl IntoIterator<Item = Uuid>,
        day: Date,
    ) -> Result<HashMap<Uuid, &'static Basis>, Error> {
        let declared = self.declared(tenant, day).await?;
        let wanted: BTreeSet<Uuid> = variants.into_iter().collect();
        if declared.0.is_empty() || wanted.is_empty() {
            return Ok(HashMap::new());
        }
        let wanted: Vec<Uuid> = wanted.into_iter().collect();
        let mut parts: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for ids in wanted.chunks(MAX_IDS) {
            for set in self.catalog.bundle_components(tenant, ids).await? {
                let inside = set.components.iter().map(|part| part.variant_id).collect();
                parts.insert(set.variant_id, inside);
            }
        }
        let every: BTreeSet<Uuid> =
            wanted.iter().chain(parts.values().flatten()).copied().collect();
        let every: Vec<Uuid> = every.into_iter().collect();
        let mut product_of = HashMap::new();
        for ids in every.chunks(MAX_IDS) {
            let found = self.catalog.variants(tenant, ids, None).await?;
            product_of.extend(found.into_iter().map(|info| (info.id, info.product_id)));
        }
        let products: BTreeSet<Uuid> = product_of.values().copied().collect();
        let products: Vec<Uuid> = products.into_iter().collect();
        let mut infos = HashMap::new();
        for ids in products.chunks(MAX_IDS) {
            let found = self.catalog.products(tenant, ids).await?;
            infos.extend(found.into_iter().map(|info| (info.id, info)));
        }
        let read = tenant.db().read_latest();
        let here: BTreeSet<Uuid> =
            scope::chain(&read, tenant, org).await?.into_iter().chain([org]).collect();
        // Nút nào khai ở ngoài nhánh đang bán thì chỉ nói được về hàng của chính nhánh nó.
        let mut units: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        let elsewhere = declared.0.keys().any(|unit| !here.contains(unit));
        for info in infos.values() {
            if units.contains_key(&info.org_id) {
                continue;
            }
            let mut own = here.clone();
            if elsewhere {
                own.extend(scope::chain(&read, tenant, info.org_id).await?);
            }
            units.insert(info.org_id, own);
        }
        let banned = |variant: &Uuid| {
            let info = infos.get(product_of.get(variant)?)?;
            declared.of(units.get(&info.org_id)?, names(*variant, info))
        };
        let found = wanted.iter().filter_map(|id| {
            let mut every = std::iter::once(id).chain(parts.get(id).into_iter().flatten());
            Some((*id, every.find_map(banned)?))
        });
        Ok(found.collect())
    }

    /// Những thứ trong `targets` mà một chương trình ở nút `org` nêu đích danh nhưng luật không cho khuyến mại vào ngày `day`. Sản phẩm, biến thể: theo nhóm hàng của `catalog` và lời khai của
    /// cửa hàng. Danh mục, thương hiệu: chỉ khi chính nó bị khai; hàng cấm nằm trong một danh mục khác thì tự bị bỏ qua lúc tính.
    pub(crate) async fn banned_targets(
        &self,
        tenant: &TenantContext,
        org: Uuid,
        targets: &BTreeSet<&Target>,
        day: Date,
    ) -> Result<BTreeMap<Target, &'static Basis>, Error> {
        let mut found = BTreeMap::new();
        if !self.config.law || targets.is_empty() {
            return Ok(found);
        }
        let of_kind = |kind: &'static str| targets.iter().filter(move |one| one.kind == kind);
        // Nhóm hàng là của sản phẩm nên một biến thể là đủ; lời khai có thể nêu riêng một biến thể, khi đó sản phẩm còn các biến thể khác vẫn được nêu.
        let mut stands: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
        let products: Vec<Uuid> = of_kind("product").map(|one| one.id).collect();
        for ids in products.chunks(MAX_IDS) {
            for info in self.catalog.products(tenant, ids).await? {
                stands.insert(info.id, info.variant_ids);
            }
        }
        stands.extend(of_kind("variant").map(|one| (one.id, vec![one.id])));
        let first: BTreeSet<Uuid> =
            stands.values().filter_map(|ids| ids.first().copied()).collect();
        let first: Vec<Uuid> = first.into_iter().collect();
        let mut grouped = HashMap::new();
        for ids in first.chunks(MAX_IDS) {
            for one in self.catalog.sale_conditions(tenant, ids, None).await? {
                if let Some(basis) = law::ban_of(&one.groups, day)? {
                    grouped.insert(one.variant_id, basis);
                }
            }
        }
        let every = stands.values().flatten().copied();
        let declared = self.declared_variants(tenant, org, every, day).await?;
        for target in targets.iter().filter(|one| stands.contains_key(&one.id)) {
            let own = stands.get(&target.id).map(Vec::as_slice).unwrap_or_default();
            let by_group = own.first().and_then(|id| grouped.get(id));
            let all = own.iter().all(|id| declared.contains_key(id));
            let by_shop = own.first().filter(|_| all).and_then(|id| declared.get(id));
            if let Some(basis) = by_group.or(by_shop) {
                found.insert((*target).clone(), *basis);
            }
        }
        let wide =
            || targets.iter().filter(|one| ["category", "brand"].contains(&one.kind.as_str()));
        if wide().next().is_some() {
            let declared = self.declared(tenant, day).await?;
            let read = tenant.db().read_latest();
            let units = scope::chain(&read, tenant, org).await?.into_iter().chain([org]).collect();
            for target in wide() {
                if let Some(basis) = declared.of(&units, std::iter::once(target.id)) {
                    found.insert((*target).clone(), basis);
                }
            }
        }
        Ok(found)
    }
}
