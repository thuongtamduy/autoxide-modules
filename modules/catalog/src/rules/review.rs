//! Quy tắc tuổi cần người xem lại: cửa hàng tự đòi mua hàng phải từ 18 tuổi mà không nói gì về tiền mặt. Hàng đó có thể là rượu, bia chưa xếp vào nhóm
//! của gói luật: bán trên mạng thì không được nhận tiền mặt (Luật 44/2019/QH14 Điều 16 khoản 4). Chỉ NÊU RA, không chặn: hàng 18+ khác không
//! bị cấm tiền mặt, và chương trình không đoán được hàng là gì.
//!
//! Tính trong bộ nhớ: mỗi khách tối đa 500 quy tắc (`service.rs`), và chỉ tải khi có quy tắc tuổi như thế.

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::db::{AcceptedBy, Col, Executor, Queries, Tenant};
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::tenancy::{CallerScope, TenantContext};
use uuid::Uuid;

use super::applied::{Duty, today};
use super::entity::{CategoryGroup, Rule};
use super::pack::{self, Require};
use crate::config::Shops;
use crate::entity::Category;
use crate::permissions::CATALOG_READ;
use crate::{scope, tree};

/// Tuổi được mua rượu, bia.
const ADULT: i32 = 18;

/// ID các quy tắc tuổi đang áp dụng mà cần xem lại. Bỏ qua quy tắc nào: có quy tắc `no_cash` phủ hết hàng của nó, hay danh mục của nó (hoặc danh mục
/// trên) nằm trong một nhóm luật đã tự đòi tuổi: nhóm ấy nói luôn được nhận tiền mặt không.
pub(crate) async fn to_review<D>(
    db: &D,
    tenant: &TenantContext,
    shops: &Shops,
) -> Result<BTreeSet<Uuid>, Error>
where
    D: Queries + Executor + Sync,
    Tenant: AcceptedBy<D::Access>,
{
    // Gói luật tắt: máy chủ không bán gì ở Việt Nam.
    if !shops.of(tenant).await?.law {
        return Ok(BTreeSet::new());
    }
    let (mut adult, mut cashless) = (Vec::new(), Vec::new());
    let today = today();
    let kinds = ["min_age", "no_cash"].map(str::to_owned);
    for rule in db.find::<Rule>().filter(Rule::KIND.is_in(kinds)).all().await? {
        let duty = Duty::of_shop(&rule)?;
        match duty.require {
            _ if !duty.applies_on(today) => {}
            Require::MinAge { years } if years >= ADULT => adult.push(rule),
            Require::NoCash => cashless.push(rule),
            _ => {}
        }
    }
    if adult.is_empty() {
        return Ok(BTreeSet::new());
    }
    let known = tree::with_ancestors(db, adult.iter().filter_map(|rule| rule.category_id)).await?;
    let groups = db.find::<CategoryGroup>();
    let groups = groups.filter(CategoryGroup::CATEGORY_ID.is_in(known.keys().copied()));
    let groups = groups.all().await?;
    let law = pack::law()?;
    let sets_age = |row: &&CategoryGroup| {
        let rules = law.with_included([row.group_code.as_str()]);
        let mut rules = rules.into_iter().flat_map(|group| &group.rules);
        rules.any(|rule| {
            matches!(rule.require, Require::MinAge { .. }) && Duty::of_law(rule).applies_on(today)
        })
    };
    let groups: Vec<&CategoryGroup> = groups.iter().filter(sets_age).collect();

    let mut units: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    let mut found = BTreeSet::new();
    for rule in adult {
        // `entry` không dùng được: tính giá trị cần `await`.
        #[allow(clippy::map_entry)]
        if !units.contains_key(&rule.org_id) {
            let chain = scope::chain(db, tenant, rule.org_id).await?;
            units.insert(rule.org_id, chain.into_iter().collect());
        }
        let of_unit = |org: &Uuid| units.get(&rule.org_id).is_some_and(|chain| chain.contains(org));
        let above = above(&known, rule.category_id);
        let covered = cashless.iter().any(|other| {
            of_unit(&other.org_id) && other.category_id.is_none_or(|one| above.contains(&one))
        });
        let classified =
            groups.iter().any(|row| of_unit(&row.org_id) && above.contains(&row.category_id));
        if !covered && !classified {
            found.insert(rule.id);
        }
    }
    Ok(found)
}

/// Danh mục `start` và các danh mục trên nó. Cây đứt (sau khi tách khách) thì dừng ở chỗ đứt.
fn above(known: &HashMap<Uuid, Category>, start: Option<Uuid>) -> HashSet<Uuid> {
    // Quy tắc còn đó mà danh mục đã mất thì vẫn so được với quy tắc khác của đúng danh mục ấy.
    let mut above: HashSet<Uuid> = start.into_iter().collect();
    let mut next = start.and_then(|id| known.get(&id)).and_then(|row| row.parent_id);
    while let Some(id) = next.filter(|id| above.insert(*id)) {
        next = known.get(&id).and_then(|row| row.parent_id);
    }
    above
}

/// Số liệu tổng quan: đúng số dòng `GET /rules?review=true` trả cho cùng người gọi.
pub(super) struct ToReview(pub(super) Shops);

// `#[async_trait]`: core gọi nguồn qua `dyn FigureSource`.
#[autoxide_kernel::async_trait]
impl FigureSource for ToReview {
    fn figure(&self) -> Figure {
        Figure::count(
            "catalog.rules_to_review",
            "Age rules of 18 or more that do not say whether cash is allowed",
            CATALOG_READ.permission(),
        )
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let allowed = scope.filter(Rule::ORG_ID, None::<Col<Rule, Uuid>>)?;
        let read = scope.tenant().db().read();
        let rules = to_review(&read, scope.tenant(), &self.0).await?;
        let count = match rules.is_empty() {
            true => 0,
            false => {
                let find = read.find::<Rule>().filter(allowed);
                find.filter(Rule::ID.is_in(rules)).count().await?
            }
        };
        Ok(FigureValue::Count(count))
    }
}
