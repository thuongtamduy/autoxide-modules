//! Xếp danh mục vào nhóm của gói luật, và quy tắc riêng của cửa hàng. Luật nằm ở đây; `http.rs` và tool MCP chỉ gọi vào.
//!
//! - Quy tắc của gói luật không có trong database nên không lệnh nào ở đây nới được chúng.
//! - Xếp nhóm, đặt và bỏ quy tắc đều phải do một NGƯỜI có `catalog.manage` làm: nhóm hàng là lời khai của người chịu trách nhiệm (NĐ
//!   37/2026/NĐ-CP Điều 42 khoản 1 điểm d), còn bỏ quy tắc của cửa hàng là nới nó.
//! - Đổi gì thì hàng đang bán được xét lại trong vài phút (`readiness::job::recheck_soon`).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Event, Outbox};
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use super::applied::{check_day, today};
use super::display::undisplayed;
use super::entity::{CategoryGroup, Rule};
use super::events::{
    CategoryGroupsChanged, CategoryGroupsSnapshot, RuleCreated, RuleDeleted, RuleSnapshot,
};
use super::leaving::Labelled;
use super::pack::{self, Names, Require, When};
use super::review::to_review;
use crate::attributes::definitions::{AttributeService, Kind, NewAttribute};
use crate::attributes::entity::Attribute;
use crate::categories::{self, fail_if};
use crate::config::{Shops, canonical, is_locale};
use crate::entity::Category;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ};
use crate::readiness::{job::recheck_soon, require_person};
use crate::{closing, options, scope, text, tree};

/// Số nhóm tối đa của một danh mục, số quy tắc tối đa của một khách: mỗi lần xét một sản phẩm đọc hết chúng.
const GROUPS_MAX: usize = 10;
const RULES_MAX: i64 = 500;
const REASON_MAX: usize = 500;
const STATEMENT_MAX: usize = 1000;
const QUANTITY_MAX: i64 = 1_000_000;

/// "Không có cột chủ" cho `Principal::scope`.
const NO_OWNER: Option<Col<Rule, Uuid>> = None;

/// Quy tắc mới của cửa hàng, chưa kiểm.
#[derive(Debug, Clone)]
pub(crate) struct NewRule {
    pub org_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    pub require: Require,
    pub reason: String,
    pub from: Option<Date>,
    pub to: Option<Date>,
}

/// Quy tắc của một danh mục: nhóm luật và quy tắc cửa hàng, của nó và của các danh mục trên nó.
pub(crate) struct CategoryRules {
    pub groups: Vec<CategoryGroup>,
    pub rules: Vec<Rule>,
}

pub(crate) struct RuleService {
    outbox: Outbox,
    jobs: JobQueue,
    shops: Shops,
    attributes: AttributeService,
}

impl RuleService {
    pub(crate) fn new(
        outbox: Outbox,
        jobs: JobQueue,
        shops: Shops,
        attributes: AttributeService,
    ) -> Self {
        RuleService { outbox, jobs, shops, attributes }
    }

    /// Quy tắc áp cho sản phẩm của nút `org` nằm trong danh mục `id`: của nút đó và các nút trên. `org` vắng: nút của danh mục. Cần đọc
    /// được `org`; quy tắc của nút trên áp cho mình nên thấy được dù không đọc được nút trên.
    pub(crate) async fn of_category(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        org: Option<Uuid>,
    ) -> Result<CategoryRules, Error> {
        let read = tenant.db().read_latest();
        let known = tree::with_ancestors(&read, [id]).await?;
        let category = known.get(&id).ok_or_else(|| categories::not_found(id))?;
        let org = org.unwrap_or(category.org_id);
        scope::read(principal, &read, org, || categories::not_found(id)).await?;
        let ids: Vec<Uuid> = known.keys().copied().collect();
        let units = scope::chain(&read, tenant, org).await?;
        if !units.contains(&category.org_id) {
            return Err(categories::not_found(id));
        }
        let find = read.find::<CategoryGroup>();
        let find = find.filter(CategoryGroup::CATEGORY_ID.is_in(ids.iter().copied()));
        let find = find.filter(CategoryGroup::ORG_ID.is_in(units.iter().copied()));
        let mut groups = find.order_asc(CategoryGroup::ID).all().await?;
        // Sau khi tách khách có thể có hai dòng nói cùng một điều.
        let mut seen = HashSet::new();
        groups.retain(|row| seen.insert((row.category_id, row.org_id, row.group_code.clone())));
        let of_these = Cond::any()
            .with(Rule::CATEGORY_ID.is_null())
            .with(Rule::CATEGORY_ID.is_in(ids.into_iter().map(Some)));
        let find = read.find::<Rule>().filter(of_these).filter(Rule::ORG_ID.is_in(units));
        let rules = find.order_asc(Rule::ID).all().await?;
        Ok(CategoryRules { groups, rules })
    }

    /// Đặt các nhóm của danh mục `id` cho sản phẩm của nút `org` (thay cả danh sách của nút đó). `org` vắng: nút của danh mục.
    pub(crate) async fn set_groups(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        org: Option<Uuid>,
        groups: &[String],
    ) -> Result<CategoryRules, Error> {
        require_person(principal)?;
        let law = pack::law()?;
        let wanted: BTreeSet<&str> = groups.iter().map(String::as_str).collect();
        let mut problems = Vec::new();
        if wanted.len() > GROUPS_MAX {
            problems.push(
                FieldError::new("groups", "length", "must have at most {max} entries")
                    .with_param("max", GROUPS_MAX),
            );
        }
        if wanted.iter().any(|code| law.group(code).is_none()) {
            problems.push(FieldError::new(
                "groups",
                "not_found",
                "must be codes of groups of the law pack",
            ));
        }
        fail_if(problems)?;
        let attempt = || self.set_groups_once(tenant, principal, id, org, &wanted);
        tenant.db().write_with_retry(attempt).await?;
        self.of_category(tenant, principal, id, org).await
    }

    async fn set_groups_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        org: Option<Uuid>,
        wanted: &BTreeSet<&str>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá cả cây, như lệnh dời và xoá danh mục: hàng đang bán có thể nằm ở hai danh mục, và hai người cùng lúc rút nhóm của hai danh mục đó
        // thì mỗi người vẫn thấy nhóm kia còn.
        tree::lock(&transaction).await?;
        let category = usable_category(&transaction, tenant, id, org).await?;
        let category = category.ok_or_else(|| categories::not_found(id))?;
        let org = org.unwrap_or(category.org_id);
        let hidden = || categories::not_found(id);
        scope::write(principal, &transaction, &CATALOG_MANAGE, org, hidden).await?;
        let mine = || {
            Cond::all().with(CategoryGroup::CATEGORY_ID.eq(id)).with(CategoryGroup::ORG_ID.eq(org))
        };
        let find = transaction.find::<CategoryGroup>().filter(mine());
        let before = find.order_asc(CategoryGroup::GROUP_CODE).all().await?;
        let mut before: Vec<String> = before.into_iter().map(|row| row.group_code).collect();
        before.dedup();
        let after: Vec<String> = wanted.iter().map(|code| (*code).to_owned()).collect();
        if before == after {
            return transaction.rollback().await;
        }
        let labelled = Labelled::before(&transaction, tenant, id).await?;
        let shop = self.shops.of(tenant).await?;
        let banned = undisplayed(&transaction, tenant, &shop, None).await?;
        transaction.delete::<CategoryGroup>().filter(mine()).exec().await?;
        let rows = after.iter().map(|code| CategoryGroup {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            category_id: id,
            group_code: code.clone(),
            created_at: Timestamp::now(),
        });
        let rows: Vec<CategoryGroup> = rows.collect();
        if !rows.is_empty() {
            transaction.insert_many(rows).exec().await?;
        }
        labelled.ensure_kept(&transaction).await?;
        // Ra khỏi nhóm luật cấm trưng bày: ảnh mở lại. Vào nhóm đó thì lượt kiểm ngay sau đây đóng.
        let still = undisplayed(&transaction, tenant, &shop, None).await?;
        if banned != still && banned.roots.contains(&id) {
            closing::queue_goods(&transaction, tenant, closing::SettleGoods::all(id)).await?;
        }
        for category in banned.categories.difference(&still.categories) {
            closing::queue_category(&transaction, tenant, *category).await?;
        }
        let tell = |groups| CategoryGroupsSnapshot { org_id: org, category_id: id, groups };
        let event = CategoryGroupsChanged(Change::updated(tell(before), tell(after)));
        let subject = format!("catalog.category:{id}");
        self.record(&transaction, tenant, principal, subject, &event).await?;
        recheck_soon(&self.jobs, &transaction, tenant).await?;
        transaction.commit().await
    }

    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        new: NewRule,
    ) -> Result<Rule, Error> {
        require_person(principal)?;
        let mut problems = Vec::new();
        let require = check_require(new.require.clone(), &mut problems);
        let reason = text::line("reason", &new.reason, 1, REASON_MAX, &mut problems);
        let from = new.from.unwrap_or_else(today);
        check_day("effective_from", new.from, &mut problems);
        check_day("effective_to", new.to, &mut problems);
        if new.to.is_some_and(|to| to < from) {
            problems.push(FieldError::new("effective_to", "range", "must be later than the start"));
        }
        fail_if(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let missing = || {
            Error::validation(vec![FieldError::new(
                "category_id",
                "not_found",
                "must be the id of a category you can use",
            )])
        };
        let org = match (new.org_id, new.category_id) {
            (Some(org), _) => org,
            (None, Some(id)) => {
                let found = usable_category(&transaction, tenant, id, None).await?;
                let org = found.ok_or_else(missing)?.org_id;
                // Danh mục của nhánh khác thì báo như không có: câu 403 sẽ nói ra nút của nó.
                scope::write(principal, &transaction, &CATALOG_MANAGE, org, missing).await?;
                org
            }
            (None, None) => principal.default_unit(&transaction, &CATALOG_MANAGE).await?.as_uuid(),
        };
        principal.require_write_at(&transaction, &CATALOG_MANAGE, scope::target(org)).await?;
        if let Some(id) = new.category_id {
            usable_category(&transaction, tenant, id, Some(org)).await?.ok_or_else(missing)?;
        }
        transaction.lock_key("catalog.rules").await?;
        if transaction.find::<Rule>().count().await? >= RULES_MAX {
            return Err(Error::conflict(
                "catalog.rules_full",
                "A tenant can have at most {max} rules of its own; delete some first.",
            )
            .with_param("max", RULES_MAX));
        }
        let rule = Rule {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            category_id: new.category_id,
            kind: require.kind().to_owned(),
            detail: options::to_json(&require)?,
            reason,
            effective_from: from,
            effective_to: new.to,
            created_at: Timestamp::now(),
        };
        transaction.insert(rule.clone()).exec().await?;
        let event = RuleCreated(Change::created(snapshot(&rule)));
        let subject = format!("catalog.rule:{}", rule.id);
        self.record(&transaction, tenant, principal, subject, &event).await?;
        recheck_soon(&self.jobs, &transaction, tenant).await?;
        transaction.commit().await?;
        Ok(rule)
    }

    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        category_id: Option<Uuid>,
        review: bool,
        page: &PageRequest,
    ) -> Result<Page<Rule>, Error> {
        let scope = principal.scope(&CATALOG_READ, Rule::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        let mut find = read.find::<Rule>().filter(scope);
        if let Some(category) = category_id {
            find = find.filter(Rule::CATEGORY_ID.eq(Some(category)));
        }
        if review {
            find = find.filter(Rule::ID.is_in(to_review(&read, tenant, &self.shops).await?));
        }
        find.page(Rule::ID, page).await
    }

    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        require_person(principal)?;
        let transaction = tenant.db().begin_write().await?;
        let find = transaction.find::<Rule>().filter(Rule::ID.eq(id)).for_update();
        let rule = find.one().await?.ok_or_else(|| not_found(id))?;
        let org = rule.org_id;
        scope::write(principal, &transaction, &CATALOG_MANAGE, org, || not_found(id)).await?;
        transaction.delete::<Rule>().filter(Rule::ID.eq(id)).exec().await?;
        let event = RuleDeleted(Change::deleted(snapshot(&rule)));
        let subject = format!("catalog.rule:{id}");
        self.record(&transaction, tenant, principal, subject, &event).await?;
        // Bớt quy tắc thì hàng đang bị nhắc có thể hết thiếu.
        recheck_soon(&self.jobs, &transaction, tenant).await?;
        transaction.commit().await
    }

    /// Tạo các thuộc tính mà những nhóm `groups` hỏi tới và nút `org` chưa dùng được, kiểu chữ. Trả mã vừa tạo.
    pub(crate) async fn prepare_attributes(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        groups: &[String],
    ) -> Result<Vec<String>, Error> {
        let law = pack::law()?;
        if groups.iter().any(|code| law.group(code).is_none()) {
            return Err(Error::validation(vec![FieldError::new(
                "groups",
                "not_found",
                "must be codes of groups of the law pack",
            )]));
        }
        let mut wanted: Vec<&str> = Vec::new();
        let of_goods = law.goods.iter().filter_map(|rule| match &rule.require {
            Require::Attribute { fields } => Some(fields),
            _ => None,
        });
        let of_groups = law.with_included(groups.iter().map(String::as_str));
        let of_groups = of_groups.iter().flat_map(|group| {
            let rules = group.rules.iter().filter_map(|rule| match &rule.require {
                Require::Attribute { fields } => Some(fields),
                _ => None,
            });
            let optional = group.items.iter().filter(|item| item.when == When::IfAny);
            rules.chain(optional.map(|item| &item.fields))
        });
        for code in of_goods.chain(of_groups).flatten() {
            if !wanted.contains(&code.as_str()) {
                wanted.push(code);
            }
        }
        let read = tenant.db().read_latest();
        let org = match org {
            Some(org) => org,
            None => principal.default_unit(&read, &CATALOG_MANAGE).await?.as_uuid(),
        };
        principal.require_at(&read, &CATALOG_MANAGE, scope::target(org)).await?;
        let units = scope::chain(&read, tenant, org).await?;
        let find = read.find::<Attribute>().filter(Attribute::ORG_ID.is_in(units));
        let codes = wanted.iter().map(|code| (*code).to_owned());
        let have = find.filter(Attribute::CODE.is_in(codes)).select((Attribute::CODE,)).all();
        let have: HashSet<String> = have.await?.into_iter().map(|(code,)| code).collect();
        let shop = self.shops.of(tenant).await?;
        let mut created = Vec::new();
        let missing = wanted.into_iter().filter(|code| !have.contains(*code));
        for (field, sort_order) in missing.filter_map(|code| law.field(code)).zip(0..) {
            let names = field.names.iter().filter(|(locale, _)| shop.allows(locale));
            let new = NewAttribute {
                org_id: Some(org),
                code: Some(field.code.clone()),
                kind: Kind::Text,
                names: names.map(|(locale, name)| (locale.clone(), name.clone())).collect(),
                units: Names::new(),
                choices: Vec::new(),
                filterable: false,
                visible: true,
                sort_order,
            };
            // Lệnh khác vừa tạo nó: đúng thứ đang cần.
            match self.attributes.create(tenant, principal, new).await {
                Ok(_) => created.push(field.code.clone()),
                Err(error) if error.code() == "catalog.attribute_code_taken" => {}
                Err(error) => return Err(error),
            }
        }
        Ok(created)
    }

    async fn record<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        subject: String,
        event: &E,
    ) -> Result<(), Error> {
        let actor = Actor::from(principal);
        self.outbox.record(transaction, tenant, actor, Some(subject), event).await
    }
}

/// Danh mục `id` mà sản phẩm của nút `org` dùng được (`None`: nút của chính nó), giữ khoá để nó không bị xoá giữa chừng, và để lệnh mở bán
/// một sản phẩm trong đó (khoá chia sẻ, `readiness::held`) chạy trước hay sau hẳn lệnh đổi quy tắc này.
async fn usable_category(
    transaction: &TenantTx,
    tenant: &TenantContext,
    id: Uuid,
    org: Option<Uuid>,
) -> Result<Option<Category>, Error> {
    let find = transaction.find::<Category>().filter(Category::ID.eq(id)).for_update();
    let Some(category) = find.one().await? else { return Ok(None) };
    let usable = match org {
        Some(org) if org != category.org_id => {
            scope::chain(transaction, tenant, org).await?.contains(&category.org_id)
        }
        _ => true,
    };
    Ok(usable.then_some(category))
}

fn check_require(require: Require, problems: &mut Vec<FieldError>) -> Require {
    let empty = Names::new();
    match require {
        Require::Attribute { fields } => {
            let mut check =
                |code: String| options::code("attribute", Some(code), &empty, 30, problems);
            Require::Attribute { fields: fields.into_iter().map(&mut check).collect() }
        }
        Require::Document { kind, public } => {
            let kind = options::code("document_kind", Some(kind), &empty, 60, problems);
            Require::Document { kind, public }
        }
        Require::Statement { texts } => {
            let mut checked = BTreeMap::new();
            for (locale, given) in texts {
                let locale = canonical(&locale);
                if !is_locale(&locale) {
                    problems.push(FieldError::new(
                        "statement",
                        "format",
                        "must be a language code such as `vi` or `en-US`",
                    ));
                }
                let given = text::line("statement", &given, 1, STATEMENT_MAX, problems);
                checked.insert(locale, given);
            }
            if !checked.contains_key("vi") {
                problems.push(FieldError::new(
                    "statement",
                    "required",
                    "needs a text in Vietnamese",
                ));
            }
            Require::Statement { texts: checked }
        }
        Require::MinAge { years } => {
            if !(1..=100).contains(&years) {
                problems.push(
                    FieldError::new("years", "range", "must be 1 to {max}").with_param("max", 100),
                );
            }
            Require::MinAge { years }
        }
        Require::MaxPerOrder { quantity } => {
            if !(1..=QUANTITY_MAX).contains(&quantity) {
                problems.push(
                    FieldError::new("quantity", "range", "must be 1 to {max}")
                        .with_param("max", QUANTITY_MAX),
                );
            }
            Require::MaxPerOrder { quantity }
        }
        other => other,
    }
}

fn snapshot(rule: &Rule) -> RuleSnapshot {
    RuleSnapshot {
        org_id: rule.org_id,
        category_id: rule.category_id,
        kind: rule.kind.clone(),
        reason: rule.reason.clone(),
        effective_from: rule.effective_from,
        effective_to: rule.effective_to,
    }
}

fn not_found(id: Uuid) -> Error {
    Error::not_found("catalog.rule_not_found", "There is no rule `{id}`.").with_param("id", id)
}
