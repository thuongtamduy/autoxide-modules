//! Quy tắc của chương trình: soạn trước cho một ngày sắp tới, tới ngày thì có hiệu lực và không sửa được nữa.
//!
//! Vì sao không sửa quy tắc đang chạy: người mua đã tham gia theo nó (NĐ 81/2018/NĐ-CP Điều 18 khoản 3, Điều 22). Muốn đổi thì lập phiên bản cho ngày sau; điểm đã có giữ nguyên giá trị và
//! hạn, đơn đã đặt tính theo quy tắc của ngày đặt.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{AcceptedBy, Handle, Queries as _, Tenant, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::version;
use modules_common::scope;
use uuid::Uuid;

use super::entity::{Program, Tier, Version, basis};
use super::{law, plan, promises};
use crate::events::{LoyaltyChanged, version_subject};
use crate::law::today;
use crate::permissions::LOYALTY_MANAGE;
use crate::service::CustomerService;
use crate::text::{self, finish, next_version};

pub(crate) const NAME_MAX: usize = 200;
const TERMS_MAX: usize = 20_000;
const BENEFITS_MAX: usize = 2_000;
const REASON_MAX: usize = 1_000;
const TIER_NAME_MAX: usize = 100;
/// Số hạng tối đa.
pub(crate) const TIERS_MAX: usize = 10;
/// Số phiên bản đang chờ tới ngày.
const PLANNED_MAX: i64 = 20;
const AMOUNT_MAX: i64 = 1_000_000_000_000;
const MONTHS_MAX: i32 = 120;

/// Quy tắc của một ngày: phiên bản và các hạng của nó, hạng thấp trước.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rules {
    pub version: Version,
    pub tiers: Vec<Tier>,
}

impl Rules {
    pub(crate) fn tier(&self, id: Option<Uuid>) -> Option<&Tier> {
        self.tiers.iter().find(|tier| Some(tier.tier_id) == id)
    }

    /// Ngày `day` chương trình chưa ngừng: nhận người mới, và đơn đặt hôm đó tích điểm.
    pub(crate) fn open_on(&self, day: Date) -> bool {
        day <= self.version.ends_on
    }

    /// Tên chương trình theo ngôn ngữ của người mua.
    pub(crate) fn name(&self, locale: Option<&str>) -> &str {
        let english = locale.is_some_and(|locale| locale.starts_with("en"));
        self.version.name_en.as_deref().filter(|_| english).unwrap_or(&self.version.name)
    }
}

/// Một hạng gửi lên.
#[derive(Debug, Clone, Default)]
pub(crate) struct TierInput {
    /// Hạng của một phiên bản trước mà hạng này nối tiếp; `None`: hạng mới.
    pub id: Option<Uuid>,
    pub name: String,
    pub name_en: Option<String>,
    pub threshold: i64,
    pub earn_percent: Option<i32>,
    pub price_list_id: Option<Uuid>,
    pub benefits: Option<String>,
    pub benefits_en: Option<String>,
}

/// Quy tắc gửi lên.
#[derive(Debug, Clone, Default)]
pub(crate) struct VersionInput {
    pub starts_on: Date,
    pub ends_on: Date,
    pub name: String,
    pub name_en: Option<String>,
    pub terms: String,
    pub terms_en: Option<String>,
    pub seller_name: String,
    pub seller_address: String,
    pub seller_phone: String,
    pub area: String,
    pub currency: String,
    pub earn_points: i64,
    pub earn_per_minor: i64,
    pub point_value_minor: i64,
    pub min_redeem_points: i64,
    pub max_redeem_percent: i32,
    pub expiry_months: Option<i32>,
    pub tier_basis: String,
    pub tier_months: i32,
    pub tier_keep_months: i32,
    pub worse_reason: Option<String>,
    pub tiers: Vec<TierInput>,
}

pub(crate) fn version_not_found(id: Uuid) -> Error {
    Error::not_found("customers.loyalty_version_not_found", "There are no loyalty rules `{id}`.")
        .with_param("id", id)
}

fn started() -> Error {
    Error::conflict(
        "customers.loyalty_version_started",
        "These rules are in force since their first day, and members rely on them. Write new rules for a later day.",
    )
}

fn range(field: &str, value: i64, min: i64, max: i64, problems: &mut Vec<FieldError>) {
    if !(min..=max).contains(&value) {
        let problem = FieldError::new(field, "range", "must be {min} to {max}");
        problems.push(problem.with_param("min", min).with_param("max", max));
    }
}

/// Chữ tuỳ chọn; trống là không có.
fn optional(
    field: &str,
    raw: Option<&str>,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let raw = raw.filter(|raw| !raw.trim().is_empty())?;
    Some(text::paragraphs(field, raw, 1, max, problems))
}

impl VersionInput {
    /// Kiểm mọi thứ không cần database. `today`: ngày ở Việt Nam. `first`: khách thuê chưa có quy tắc nào.
    fn check(mut self, today: Date, first: bool) -> Result<VersionInput, Error> {
        let mut found = Vec::new();
        let problems = &mut found;
        self.name = text::line("name", &self.name, 1, NAME_MAX, problems);
        self.name_en = optional("name_en", self.name_en.as_deref(), NAME_MAX, problems);
        self.terms = text::paragraphs("terms", &self.terms, 1, TERMS_MAX, problems);
        self.terms_en = optional("terms_en", self.terms_en.as_deref(), TERMS_MAX, problems);
        self.seller_name = text::line("seller_name", &self.seller_name, 1, 200, problems);
        self.seller_address = text::line("seller_address", &self.seller_address, 1, 300, problems);
        let phone = text::phone("seller_phone", &self.seller_phone, problems);
        if phone.is_none() && self.seller_phone.trim().is_empty() {
            problems.push(FieldError::new("seller_phone", "required", "is required"));
        }
        self.seller_phone = phone.unwrap_or_default();
        self.area = text::line("area", &self.area, 1, 300, problems);
        match Currency::parse(self.currency.trim()) {
            Ok(currency) => self.currency = currency.code().to_owned(),
            Err(_) => problems.push(FieldError::new(
                "currency",
                "choice",
                "must be an ISO 4217 code such as `VND`",
            )),
        }
        // Quy tắc đầu tiên bắt đầu ngay hôm nay được; sau đó thì hôm nay đã có quy tắc, và đơn của hôm nay đã tính theo nó.
        let soon = self.starts_on > today || (first && self.starts_on == today);
        if !soon || self.starts_on.year() > 9_000 {
            problems.push(FieldError::new(
                "starts_on",
                "date",
                "must be a day after today; the very first rules may start today",
            ));
        }
        if self.ends_on < self.starts_on || self.ends_on.year() > 9_000 {
            problems.push(FieldError::new("ends_on", "date", "must be a day from `starts_on` on"));
        }
        range("earn_points", self.earn_points, 0, 1_000_000, problems);
        range("earn_per_minor", self.earn_per_minor, 1, AMOUNT_MAX, problems);
        range("point_value_minor", self.point_value_minor, 1, 1_000_000_000, problems);
        range("min_redeem_points", self.min_redeem_points, 1, 1_000_000_000, problems);
        range("max_redeem_percent", self.max_redeem_percent.into(), 0, 100, problems);
        if let Some(months) = self.expiry_months {
            range("expiry_months", months.into(), 1, MONTHS_MAX.into(), problems);
        }
        if !basis::ALL.contains(&self.tier_basis.as_str()) {
            problems.push(FieldError::new("tier_basis", "choice", "must be `spend` or `points`"));
        }
        range("tier_months", self.tier_months.into(), 1, MONTHS_MAX.into(), problems);
        range("tier_keep_months", self.tier_keep_months.into(), 0, MONTHS_MAX.into(), problems);
        let why = self.worse_reason.as_deref();
        self.worse_reason = optional("worse_reason", why, REASON_MAX, problems);
        self.check_tiers(problems);
        if problems.is_empty() {
            self.check_law(problems)?;
        }
        finish(found)?;
        Ok(self)
    }

    fn check_tiers(&mut self, problems: &mut Vec<FieldError>) {
        if self.tiers.len() > TIERS_MAX {
            let problem = FieldError::new("tiers", "length", "must have at most {max} tiers");
            problems.push(problem.with_param("max", TIERS_MAX));
            return;
        }
        let mut names = BTreeSet::new();
        let mut ids = BTreeSet::new();
        let mut before: Option<i64> = None;
        for (at, tier) in self.tiers.iter_mut().enumerate() {
            let field = |name: &str| format!("tiers.{at}.{name}");
            tier.name = text::line(&field("name"), &tier.name, 1, TIER_NAME_MAX, problems);
            let english = tier.name_en.as_deref();
            tier.name_en = optional(&field("name_en"), english, TIER_NAME_MAX, problems);
            let words = tier.benefits.as_deref();
            tier.benefits = optional(&field("benefits"), words, BENEFITS_MAX, problems);
            let words = tier.benefits_en.as_deref();
            tier.benefits_en = optional(&field("benefits_en"), words, BENEFITS_MAX, problems);
            range(&field("threshold"), tier.threshold, 0, i64::from(i32::MAX) * 1_000, problems);
            let percent = tier.earn_percent.unwrap_or(100);
            range(&field("earn_percent"), percent.into(), 100, 1_000, problems);
            if before.is_some_and(|before| tier.threshold <= before) {
                problems.push(FieldError::new(
                    field("threshold"),
                    "order",
                    "must be higher than that of the tier before it: list the lowest tier first",
                ));
            }
            before = Some(tier.threshold);
            if !names.insert(autoxide_kernel::search::normalize(&tier.name)) {
                problems.push(FieldError::new(
                    field("name"),
                    "repeated",
                    "is used by another tier",
                ));
            }
            if tier.id.is_some_and(|id| !ids.insert(id)) {
                problems.push(FieldError::new(
                    field("tier_id"),
                    "repeated",
                    "is used by another tier",
                ));
            }
        }
    }

    /// Cả chương trình không được trả lại quá hạn mức của luật trên tiền hàng, ở hạng tích nhanh nhất.
    fn check_law(&self, problems: &mut Vec<FieldError>) -> Result<(), Error> {
        let fastest = self.tiers.iter().filter_map(|tier| tier.earn_percent).max();
        let fastest = fastest.unwrap_or(100).max(100);
        let given = plan::given_back(
            self.earn_points,
            self.earn_per_minor,
            self.point_value_minor,
            fastest,
        )?;
        let most = law::share(law::PROGRAM, self.starts_on)?;
        if given > most {
            let percent = most.numerator() * 100 / most.denominator();
            let problem = FieldError::new(
                "earn_points",
                "law",
                "give back more than {percent}% of what members pay, in the fastest tier: the law does not allow it (Circular 39/2025/TT-BCT, Article 3)",
            );
            problems.push(problem.with_param("percent", percent));
        }
        Ok(())
    }
}

/// Quy tắc có hiệu lực vào ngày `day`: phiên bản bắt đầu gần nhất.
pub(crate) async fn rules_on<D>(db: &D, day: Date) -> Result<Option<Rules>, Error>
where
    D: Handle,
    Tenant: AcceptedBy<D::Access>,
{
    let find = db.find::<Version>().filter(Version::STARTS_ON.lte(day));
    let Some(version) = find.order_desc(Version::STARTS_ON).limit(1).one().await? else {
        return Ok(None);
    };
    let tiers = tiers_of(db, &[version.id]).await?.remove(&version.id).unwrap_or_default();
    Ok(Some(Rules { version, tiers }))
}

pub(super) async fn tiers_of<D>(
    db: &D,
    versions: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Tier>>, Error>
where
    D: Handle,
    Tenant: AcceptedBy<D::Access>,
{
    let find = db.find::<Tier>().filter(Tier::VERSION_ID.is_in(versions.iter().copied()));
    let mut found: HashMap<Uuid, Vec<Tier>> = HashMap::new();
    for tier in find.order_asc(Tier::RANK).all().await? {
        found.entry(tier.version_id).or_default().push(tier);
    }
    Ok(found)
}

/// Chỉ một lệnh đổi quy tắc chạy một lúc, và người gọi quản lý được cả khách thuê: chương trình là một cho mọi chi nhánh.
async fn begin(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
) -> Result<(), Error> {
    transaction.lock_key("customers.loyalty").await?;
    let root = scope::target(scope::root(tenant));
    let permission: &ScopedPermission = &LOYALTY_MANAGE;
    principal.require_write_at(transaction, permission, root).await
}

impl CustomerService {
    /// Quy tắc hôm nay, cho website.
    pub(crate) async fn public_rules(&self, tenant: &TenantContext) -> Result<Rules, Error> {
        rules_on(&tenant.db().read_latest(), today()).await?.ok_or_else(|| {
            Error::not_found(
                "customers.no_public_loyalty",
                "This shop has no loyalty programme now.",
            )
        })
    }

    /// Các phiên bản, mới lập trước. Ai đọc được khách ở đâu đó thì đọc được: quy tắc là điều công bố cho người mua.
    pub(crate) async fn list_versions(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<Rules>, Error> {
        let read = tenant.db().read_latest();
        let page = read.find::<Version>().page(Version::ID, page).await?;
        let ids: Vec<Uuid> = page.data.iter().map(|version| version.id).collect();
        let mut tiers = tiers_of(&read, &ids).await?;
        Ok(page
            .map(|version| Rules { tiers: tiers.remove(&version.id).unwrap_or_default(), version }))
    }

    pub(crate) async fn get_version(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Rules, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Version>().filter(Version::ID.eq(id));
        let version = find.one().await?.ok_or_else(|| version_not_found(id))?;
        let tiers = tiers_of(&read, &[id]).await?.remove(&id).unwrap_or_default();
        Ok(Rules { version, tiers })
    }

    /// Lập quy tắc cho một ngày sắp tới.
    pub(crate) async fn create_version(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: VersionInput,
    ) -> Result<Rules, Error> {
        let input = &input;
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            begin(&transaction, tenant, principal).await?;
            let today = today();
            let known = transaction.find::<Program>().one().await?;
            let first = !transaction.find::<Version>().exists().await?;
            let input = input.clone().check(today, first)?;
            let waiting = transaction.find::<Version>().filter(Version::STARTS_ON.gt(today));
            if waiting.count().await? >= PLANNED_MAX {
                return Err(Error::conflict(
                    "customers.too_many_loyalty_versions",
                    "At most {max} sets of rules can wait for their first day; delete one first.",
                )
                .with_param("max", PLANNED_MAX));
            }
            let now = Timestamp::now();
            let program_id = match known {
                Some(program) => program.id,
                None => {
                    let id = Uuid::now_v7();
                    let tenant_id = TenantKey::new(tenant.id());
                    let program = Program { id, tenant_id, created_at: now };
                    transaction.insert(program).exec().await?;
                    id
                }
            };
            let id = Uuid::now_v7();
            day_is_free(&transaction, input.starts_on, None).await?;
            known_tiers(&transaction, &input.tiers).await?;
            let version = Version {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                program_id,
                created_by: Some(principal.user_id()),
                created_by_kind: modules_common::caller::kind(principal).as_str().to_owned(),
                created_at: now,
                updated_at: now,
                ..row(&input)
            };
            let rules = Rules { version, tiers: tier_rows(tenant, id, &input.tiers)? };
            let rules = self.write_rules(&transaction, today, rules).await?;
            let version = &rules.version;
            self.tell_version(&transaction, tenant, principal, version, "created").await?;
            transaction.commit().await?;
            Ok(rules)
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Sửa quy tắc chưa tới ngày.
    pub(crate) async fn update_version(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: VersionInput,
        expected: Option<Timestamp>,
    ) -> Result<Rules, Error> {
        let input = &input;
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            begin(&transaction, tenant, principal).await?;
            let today = today();
            let before = planned(&transaction, today, id, expected).await?;
            let input = input.clone().check(today, false)?;
            day_is_free(&transaction, input.starts_on, Some(id)).await?;
            known_tiers(&transaction, &input.tiers).await?;
            let version = Version {
                id,
                tenant_id: before.tenant_id,
                program_id: before.program_id,
                created_by: before.created_by,
                created_by_kind: before.created_by_kind,
                created_at: before.created_at,
                updated_at: next_version(before.updated_at),
                ..row(&input)
            };
            let rules = Rules { version, tiers: tier_rows(tenant, id, &input.tiers)? };
            let rules = self.write_rules(&transaction, today, rules).await?;
            let version = &rules.version;
            self.tell_version(&transaction, tenant, principal, version, "updated").await?;
            transaction.commit().await?;
            Ok(rules)
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Bỏ quy tắc chưa tới ngày.
    pub(crate) async fn delete_version(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            begin(&transaction, tenant, principal).await?;
            let today = today();
            let version = planned(&transaction, today, id, expected).await?;
            promises::keep(&transaction, today, id, None).await?;
            transaction.delete::<Version>().filter(Version::ID.eq(id)).exec().await?;
            transaction.delete::<Tier>().filter(Tier::VERSION_ID.eq(id)).exec().await?;
            // Bộ cuối cùng: bỏ cả chương trình. Để lại dòng trống thì lúc gộp khách thuê nó thắng chương trình thật của bên kia.
            if !transaction.find::<Version>().exists().await? {
                transaction
                    .delete::<Program>()
                    .filter(Program::ID.eq(version.program_id))
                    .exec()
                    .await?;
            }
            self.tell_version(&transaction, tenant, principal, &version, "deleted").await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Ghi một bộ quy tắc, mới hay thay bộ cùng ID, sau khi biết nó và các bộ quanh nó giữ lời với hội viên.
    async fn write_rules(
        &self,
        transaction: &TenantTx,
        today: Date,
        rules: Rules,
    ) -> Result<Rules, Error> {
        let id = rules.version.id;
        let rules = promises::keep(transaction, today, id, Some(rules)).await?;
        let rules = rules.ok_or_else(|| Error::internal("the new loyalty rules are missing"))?;
        // Chưa ai dùng tới bộ cũ: thay cả dòng thì không sót cột nào.
        transaction.delete::<Version>().filter(Version::ID.eq(id)).exec().await?;
        transaction.delete::<Tier>().filter(Tier::VERSION_ID.eq(id)).exec().await?;
        transaction.insert_many(rules.tiers.clone()).exec().await?;
        transaction.insert(rules.version.clone()).exec().await?;
        Ok(rules)
    }

    async fn tell_version(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        version: &Version,
        change: &str,
    ) -> Result<(), Error> {
        let event = LoyaltyChanged {
            org_id: scope::root(tenant),
            version_id: version.id,
            change: change.to_owned(),
            starts_on: version.starts_on,
        };
        let (actor, subject) = (Actor::from(principal), version_subject(version.id));
        self.outbox.record(transaction, tenant, actor, subject, &event).await
    }
}

/// Phiên bản `id` chưa tới ngày (`today`: ngày mà mọi phép kiểm của lệnh này dùng, để lệnh rơi đúng nửa đêm không xét theo hai ngày) và đúng bản người gọi đã đọc.
async fn planned(
    transaction: &TenantTx,
    today: Date,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<Version, Error> {
    let find = transaction.find::<Version>().filter(Version::ID.eq(id)).for_update();
    let version = find.one().await?.ok_or_else(|| version_not_found(id))?;
    if version.starts_on <= today {
        return Err(started());
    }
    if expected.is_some_and(|expected| expected != version.updated_at) {
        return Err(version::changed());
    }
    Ok(version)
}

async fn day_is_free(transaction: &TenantTx, day: Date, except: Option<Uuid>) -> Result<(), Error> {
    let mut find = transaction.find::<Version>().filter(Version::STARTS_ON.eq(day));
    if let Some(id) = except {
        find = find.filter(Version::ID.ne(id));
    }
    if find.exists().await? {
        return Err(Error::conflict(
            "customers.loyalty_day_taken",
            "Other rules already start on {day}: change those instead.",
        )
        .with_param("day", day.format("%Y-%m-%d")));
    }
    Ok(())
}

/// Các cột do người soạn đặt; phần còn lại bên gọi điền.
fn row(input: &VersionInput) -> Version {
    let nobody = Timestamp::now();
    Version {
        id: Uuid::nil(),
        tenant_id: TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::nil())),
        program_id: Uuid::nil(),
        starts_on: input.starts_on,
        ends_on: input.ends_on,
        name: input.name.clone(),
        name_en: input.name_en.clone(),
        terms: input.terms.clone(),
        terms_en: input.terms_en.clone(),
        seller_name: input.seller_name.clone(),
        seller_address: input.seller_address.clone(),
        seller_phone: input.seller_phone.clone(),
        area: input.area.clone(),
        currency: input.currency.clone(),
        earn_points: input.earn_points,
        earn_per_minor: input.earn_per_minor,
        point_value_minor: input.point_value_minor,
        min_redeem_points: input.min_redeem_points,
        max_redeem_percent: input.max_redeem_percent,
        expiry_months: input.expiry_months,
        tier_basis: input.tier_basis.clone(),
        tier_months: input.tier_months,
        tier_keep_months: input.tier_keep_months,
        worse_reason: input.worse_reason.clone(),
        created_by: None,
        created_by_kind: String::new(),
        created_at: nobody,
        updated_at: nobody,
    }
}

/// Hạng nối tiếp hạng cũ thì ID đó phải có thật: gõ nhầm thì mọi người đang ở hạng cũ mất hạng.
async fn known_tiers(transaction: &TenantTx, input: &[TierInput]) -> Result<(), Error> {
    let wanted: Vec<Uuid> = input.iter().filter_map(|tier| tier.id).collect();
    let find = transaction.find::<Tier>().filter(Tier::TIER_ID.is_in(wanted));
    let known: BTreeSet<Uuid> = find.all().await?.into_iter().map(|tier| tier.tier_id).collect();
    let unknown = |tier: &TierInput| tier.id.is_some_and(|id| !known.contains(&id));
    let problems = input.iter().enumerate().filter(|(_, tier)| unknown(tier)).map(|(at, _)| {
        FieldError::new(
            format!("tiers.{at}.tier_id"),
            "not_found",
            "is not a tier of earlier rules: omit it for a new tier",
        )
    });
    finish(problems.collect())
}

fn tier_rows(
    tenant: &TenantContext,
    version: Uuid,
    input: &[TierInput],
) -> Result<Vec<Tier>, Error> {
    let mut tiers = Vec::with_capacity(input.len());
    for (at, tier) in input.iter().enumerate() {
        tiers.push(Tier {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            version_id: version,
            tier_id: tier.id.unwrap_or_else(Uuid::now_v7),
            rank: i32::try_from(at + 1).map_err(Error::internal)?,
            name: tier.name.clone(),
            name_en: tier.name_en.clone(),
            threshold: tier.threshold,
            earn_percent: tier.earn_percent.unwrap_or(100),
            price_list_id: tier.price_list_id,
            benefits: tier.benefits.clone(),
            benefits_en: tier.benefits_en.clone(),
        });
    }
    Ok(tiers)
}
