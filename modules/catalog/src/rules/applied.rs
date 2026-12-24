//! Quy tắc nào áp dụng cho sản phẩm nào: gói luật theo loại hàng và nhóm của danh mục, cộng quy tắc của cửa hàng. Chỉ GOM lại; đạt hay
//! chưa do `readiness::evaluate` xét.
//!
//! Quy tắc chỉ cộng dồn: danh mục nào của sản phẩm (hay danh mục trên nó) có quy tắc thì đều áp dụng, nên thêm nhóm, thêm quy tắc chỉ
//! làm chặt hơn.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use autoxide_kernel::db::{AcceptedBy, Cond, Executor, Queries, Tenant};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, TimeZone, Timestamp};
use uuid::Uuid;

use super::entity::{CategoryGroup, Rule};
use super::pack::{self, Group, LawRule, Names, Require, When};
use crate::config::Shop;
use crate::documents::entity::Document;
use crate::products::{Kind, ProductFull};
use crate::{documents, options, scope, tree};

/// Ngày hôm nay ở Việt Nam: quy tắc và hạn giấy tờ tính theo ngày dương lịch ở đó (UTC+7, không đổi giờ mùa).
pub(crate) fn today() -> Date {
    day_of(Timestamp::now())
}

pub(crate) fn day_of(at: Timestamp) -> Date {
    TimeZone::fixed(7 * 3600).map_or_else(|| at.date_utc(), |zone| at.date_in(&zone))
}

/// Năm cuối mà một ngày ghi xuống được. PostgreSQL nhận 31/12/9999 nhưng core không đọc lại được (`docs/CORE-REQUESTS.md`), và một dòng như
/// vậy làm hỏng mọi câu đọc bảng đó, cả câu xoá nó. "Mãi mãi" thì bỏ trống.
const LAST_YEAR: i16 = 2200;

/// Báo khi `day` xa quá mức ghi xuống được, hay trước năm 1900 (gõ nhầm năm).
pub(crate) fn check_day(field: &'static str, day: Option<Date>, problems: &mut Vec<FieldError>) {
    if day.is_some_and(|day| !(1900..=LAST_YEAR).contains(&day.year())) {
        problems.push(
            FieldError::new(
                field,
                "range",
                "must be from the year 1900 to {year}; leave it out for no end",
            )
            .with_param("year", i64::from(LAST_YEAR)),
        );
    }
}

/// Căn cứ của một điều phải đáp ứng.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Basis {
    /// Văn bản (mã nguồn trong gói) và điều khoản.
    Law { source: String, article: String },
    /// Quy tắc của cửa hàng, và lý do người đặt ghi.
    Shop { rule_id: Uuid, reason: String },
}

/// Một điều sản phẩm phải đáp ứng để được bán.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Duty {
    /// Mã quy tắc trong gói, hay ID quy tắc của cửa hàng.
    pub code: String,
    pub names: Names,
    pub basis: Basis,
    pub from: Date,
    pub to: Option<Date>,
    /// Hàng được miễn ghi nhãn thì bỏ qua.
    pub label: bool,
    pub require: Require,
}

impl Duty {
    pub(crate) fn of_law(rule: &LawRule) -> Duty {
        Duty {
            code: rule.code.clone(),
            names: rule.names.clone(),
            basis: Basis::Law { source: rule.source.clone(), article: rule.article.clone() },
            from: rule.from,
            to: rule.to,
            label: rule.label,
            require: rule.require.clone(),
        }
    }

    pub(crate) fn of_shop(rule: &Rule) -> Result<Duty, Error> {
        Ok(Duty {
            code: rule.id.to_string(),
            names: ["vi", "en"].map(|locale| (locale.to_owned(), rule.reason.clone())).into(),
            basis: Basis::Shop { rule_id: rule.id, reason: rule.reason.clone() },
            from: rule.effective_from,
            to: rule.effective_to,
            label: false,
            require: options::from_json(&rule.detail)?,
        })
    }

    pub(crate) fn is_law(&self) -> bool {
        matches!(self.basis, Basis::Law { .. })
    }

    pub(crate) fn applies_on(&self, day: Date) -> bool {
        self.from <= day && self.to.is_none_or(|to| day <= to)
    }
}

/// Một nội dung nhãn chỉ bắt buộc khi hàng có nó: nhắc người bán, không chặn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Advice {
    pub article: String,
    pub text: String,
    pub fields: Vec<String>,
}

/// Mọi thứ cần để xét một sản phẩm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Conditions {
    pub today: Date,
    pub duties: Vec<Duty>,
    /// Mã các nhóm hàng áp dụng, gồm cả nhóm được gồm.
    pub groups: BTreeSet<String>,
    pub advice: Vec<Advice>,
    /// Lý do được miễn ghi nhãn, khi có và còn trong gói.
    pub exemption: Option<String>,
    /// Giấy tờ của sản phẩm và giấy tờ chung của nút nó, kể cả đã hết hạn hay chưa ai xác nhận.
    pub documents: Vec<Document>,
}

/// Phần của một sản phẩm mà quy tắc dựa vào.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Subject<'a> {
    pub id: Uuid,
    pub org: Uuid,
    pub kind: &'a str,
    pub categories: &'a [Uuid],
    pub exemption: Option<&'a str>,
}

impl<'a> From<&'a ProductFull> for Subject<'a> {
    fn from(full: &'a ProductFull) -> Self {
        Subject {
            id: full.product.id,
            org: full.product.org_id,
            kind: &full.product.kind,
            categories: &full.category_ids,
            exemption: full.product.label_exemption.as_deref(),
        }
    }
}

/// Điều kiện của một sản phẩm, hôm nay.
pub(crate) async fn one<D>(
    db: &D,
    tenant: &TenantContext,
    shop: &Shop,
    full: &ProductFull,
) -> Result<Conditions, Error>
where
    D: Queries + Executor,
    Tenant: AcceptedBy<D::Access>,
{
    let mut found = load(db, tenant, shop, &[Subject::from(full)]).await?;
    found.remove(&full.product.id).ok_or_else(|| Error::internal("no conditions of a product"))
}

/// Điều kiện của các sản phẩm `subjects`, theo ID, kèm giấy tờ của chúng. Số truy vấn không theo số sản phẩm.
pub(crate) async fn load<D>(
    db: &D,
    tenant: &TenantContext,
    shop: &Shop,
    subjects: &[Subject<'_>],
) -> Result<HashMap<Uuid, Conditions>, Error>
where
    D: Queries + Executor,
    Tenant: AcceptedBy<D::Access>,
{
    let (mut found, chains) = gather(db, tenant, shop, subjects).await?;
    documents::attach(db, &chains, subjects, &mut found).await?;
    Ok(found)
}

/// Như [`load`] nhưng không đọc giấy tờ: cho danh sách, nơi chỉ cần tuổi và số lượng.
pub(crate) async fn without_documents<D>(
    db: &D,
    tenant: &TenantContext,
    shop: &Shop,
    subjects: &[Subject<'_>],
) -> Result<HashMap<Uuid, Conditions>, Error>
where
    D: Queries + Executor,
    Tenant: AcceptedBy<D::Access>,
{
    Ok(gather(db, tenant, shop, subjects).await?.0)
}

/// Nút → nó và các nút trên.
pub(crate) type Chains = BTreeMap<Uuid, Vec<Uuid>>;

/// Quy tắc của từng sản phẩm. Một câu cho mỗi NÚT khác nhau và mỗi cấp danh mục, còn lại không theo số sản phẩm.
async fn gather<D>(
    db: &D,
    tenant: &TenantContext,
    shop: &Shop,
    subjects: &[Subject<'_>],
) -> Result<(HashMap<Uuid, Conditions>, Chains), Error>
where
    D: Queries + Executor,
    Tenant: AcceptedBy<D::Access>,
{
    let mut found = HashMap::new();
    let mut chains = Chains::new();
    if subjects.is_empty() {
        return Ok((found, chains));
    }
    let known = tree::with_ancestors(db, subjects.iter().flat_map(|one| one.categories.to_vec()));
    let known = known.await?;
    let categories: BTreeSet<Uuid> = known.keys().copied().collect();
    for subject in subjects {
        // `entry` không dùng được: tính giá trị cần `await`.
        #[allow(clippy::map_entry)]
        if !chains.contains_key(&subject.org) {
            chains.insert(subject.org, scope::chain(db, tenant, subject.org).await?);
        }
    }
    let units: BTreeSet<Uuid> = chains.values().flatten().copied().collect();
    let of_groups = if shop.law && !categories.is_empty() {
        let find = db.find::<CategoryGroup>();
        let find = find.filter(CategoryGroup::CATEGORY_ID.is_in(categories.iter().copied()));
        find.filter(CategoryGroup::ORG_ID.is_in(units.iter().copied())).all().await?
    } else {
        Vec::new()
    };
    let of_category = Rule::CATEGORY_ID.is_in(categories.iter().copied().map(Some));
    let rules = db.find::<Rule>().filter(Rule::ORG_ID.is_in(units.iter().copied()));
    let rules = rules
        .filter(Cond::any().with(Rule::CATEGORY_ID.is_null()).with(of_category))
        .order_asc(Rule::ID)
        .all()
        .await?;
    let today = today();
    for subject in subjects {
        let chain: HashSet<Uuid> =
            chains.get(&subject.org).into_iter().flatten().copied().collect();
        // Đi lên từ từng danh mục của sản phẩm; cây đứt (sau khi tách khách) thì dừng ở chỗ đứt.
        let mut above: HashSet<Uuid> = HashSet::new();
        for start in subject.categories {
            let mut next = Some(*start);
            while let Some(row) = next.and_then(|id| known.get(&id)) {
                if !above.insert(row.id) {
                    break;
                }
                next = row.parent_id;
            }
        }
        let mut conditions = Conditions {
            today,
            duties: Vec::new(),
            groups: BTreeSet::new(),
            advice: Vec::new(),
            exemption: None,
            documents: Vec::new(),
        };
        if shop.law {
            let mine = of_groups
                .iter()
                .filter(|row| above.contains(&row.category_id) && chain.contains(&row.org_id));
            of_law(subject, mine.map(|row| row.group_code.as_str()), &mut conditions)?;
        }
        for rule in rules.iter().filter(|rule| chain.contains(&rule.org_id)) {
            if rule.category_id.is_none_or(|category| above.contains(&category)) {
                conditions.duties.push(Duty::of_shop(rule)?);
            }
        }
        found.insert(subject.id, conditions);
    }
    Ok((found, chains))
}

/// Thêm quy tắc của gói luật vào `conditions`.
fn of_law<'a>(
    subject: &Subject<'_>,
    codes: impl Iterator<Item = &'a str>,
    conditions: &mut Conditions,
) -> Result<(), Error> {
    let law = pack::law()?;
    let groups = law.with_included(codes);
    conditions.exemption =
        subject.exemption.filter(|code| law.exemption(code).is_some()).map(str::to_owned);
    if subject.kind == Kind::Physical.as_str() {
        conditions.duties.extend(law.goods.iter().map(Duty::of_law));
        if !groups.iter().any(|group| group.classifies) {
            conditions.duties.push(Duty::of_law(&law.classification));
        }
    }
    for group in groups {
        conditions.groups.insert(group.code.clone());
        conditions.duties.extend(group.rules.iter().map(Duty::of_law));
        if conditions.exemption.is_none() {
            conditions.advice.extend(advice(group));
        }
    }
    Ok(())
}

fn advice(group: &Group) -> impl Iterator<Item = Advice> {
    let number = group.number.unwrap_or_default();
    group.items.iter().filter(|item| item.when == When::IfAny).map(move |item| Advice {
        article: format!("Phụ lục I, nhóm {number}, điểm {}", item.point),
        text: item.text.clone(),
        fields: item.fields.clone(),
    })
}
