//! Hội viên: tham gia, rời, xem, điều chỉnh điểm và hạng bằng tay, gộp hai hồ sơ.
//!
//! Tham gia là một việc riêng, không tự có khi mua hàng: luật đòi cửa hàng xác nhận khách tham gia và cho họ biết điều kiện lúc bắt đầu (NĐ 81/2018/NĐ-CP Điều 14), và chi tiêu, hạng của một người
//! chỉ được theo dõi để làm đúng điều họ đã nhận.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AcceptedBy, Handle, Queries as _, Tenant, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Duration, Timestamp};
use uuid::Uuid;

use super::book::{self, Book, Note, Slot};
use super::entity::{
    Bucket, Entry, Member, PointsOrder, PointsUse, Tier, TierChange, cause, kind, never,
};
use super::orders::expiry;
use super::plan::redeem;
use super::program::{Rules, rules_on};
use super::tiers::{NewTier, measure};
use crate::entity::{Customer, source};
use crate::events::MemberChanged;
use crate::law::today;
use crate::own::{account, no_profile};
use crate::permissions::{CUSTOMERS_READ, CUSTOMERS_WRITE, LOYALTY_ADJUST};
use crate::scope;
use crate::service::{CustomerService, lock_for_write, readable};
use crate::text::{self, finish, next_version};

const NOTE_MAX: usize = 500;
/// Số điểm tối đa của một lần điều chỉnh tay.
pub(crate) const ADJUST_MAX: i64 = 100_000_000;
/// Vì sao điều chỉnh.
pub(crate) const REASONS: [&str; 4] = ["correction", "goodwill", "compensation", "other"];
const KEY_MAX: usize = 100;

/// Một hội viên như người xem cần: số dư, giá trị, hạng, và còn bao nhiêu nữa thì lên hạng.
#[derive(Clone)]
pub(crate) struct Membership {
    pub member: Member,
    pub rules: Option<Rules>,
    /// Tiền mà điểm đang có bớt được, theo tiền tệ của chương trình.
    pub worth_minor: i64,
    /// Ngăn hết hạn sớm nhất: (ngày cuối dùng được, số điểm).
    pub next_expiry: Option<(Date, i64)>,
    /// Chi tiêu hay điểm trong kỳ, theo cách chương trình xét hạng.
    pub measured: i64,
}

impl Membership {
    pub(crate) fn tier(&self) -> Option<&Tier> {
        self.rules.as_ref()?.tier(self.member.tier_id)
    }

    /// Hạng kế trên hạng đang giữ.
    pub(crate) fn next_tier(&self) -> Option<&Tier> {
        let rank = self.tier().map_or(0, |tier| tier.rank);
        self.rules.as_ref()?.tiers.iter().find(|tier| tier.rank > rank)
    }
}

/// Lệnh điều chỉnh điểm.
#[derive(Debug, Clone)]
pub(crate) struct Adjustment {
    /// Gửi lại cùng khoá không ghi lần hai.
    pub key: String,
    /// Dương: thêm; âm: bớt.
    pub points: i64,
    pub reason: String,
    pub note: String,
}

/// Lệnh đặt hạng.
#[derive(Debug, Clone)]
pub(crate) struct TierChoice {
    /// `None`: bỏ hạng đã đặt, xét lại theo quy tắc.
    pub tier_id: Option<Uuid>,
    /// Giữ tới hết ngày này.
    pub until: Option<Date>,
    pub note: String,
}

pub(crate) fn no_program() -> Error {
    Error::conflict(
        "customers.no_loyalty_program",
        "This shop has no loyalty programme now: its rules have to be written first.",
    )
}

pub(crate) fn not_a_member(id: Uuid) -> Error {
    Error::not_found(
        "customers.not_a_member",
        "The customer `{id}` is not a member of the loyalty programme.",
    )
    .with_param("id", id)
}

fn not_enough(there: i64) -> Error {
    Error::conflict("customers.not_enough_points", "The customer has only {points} points to take.")
        .with_param("points", there)
}

async fn member_of<D>(db: &D, customer: Uuid) -> Result<Option<Member>, Error>
where
    D: Handle,
    Tenant: AcceptedBy<D::Access>,
{
    db.find::<Member>().filter(Member::CUSTOMER_ID.eq(customer)).one().await
}

/// Ghi chú bắt buộc của một lệnh do người làm.
fn required_note(raw: &str, problems: &mut Vec<FieldError>) -> String {
    text::paragraphs("note", raw, 1, NOTE_MAX, problems)
}

/// Số giấy tờ tuỳ thân: chữ và số, không khoảng trắng.
fn identity(raw: Option<&str>, allowed: bool) -> Result<Option<String>, Error> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else { return Ok(None) };
    let number = raw.replace([' ', '-', '.'], "").to_uppercase();
    let fits = (6..=20).contains(&number.len());
    if allowed && fits && number.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Ok(Some(number));
    }
    let problem = if allowed {
        FieldError::new("identity_number", "format", "must be 6 to 20 letters and digits")
    } else {
        FieldError::new(
            "identity_number",
            "not_collected",
            "is not collected by this shop: an administrator has to turn it on first",
        )
    };
    Err(Error::validation(vec![problem]))
}

impl CustomerService {
    /// Mọi điều về hội viên `customer`; `None`: không tham gia, hay đã rời.
    pub(crate) async fn membership(
        &self,
        tenant: &TenantContext,
        customer: Uuid,
    ) -> Result<Option<Membership>, Error> {
        let read = tenant.db().read_latest();
        let member = member_of(&read, customer).await?.filter(|member| member.left_at.is_none());
        let Some(mut member) = member else { return Ok(None) };
        let today = today();
        let rules = rules_on(&read, today).await?;
        let find = read.find::<Bucket>().filter(Bucket::CUSTOMER_ID.eq(customer));
        let buckets = find.order_asc(Bucket::EXPIRES_ON).all().await?;
        // Điểm vừa quá hạn mà lượt đầu ngày chưa bỏ thì không khoe là còn.
        let live: Vec<&Bucket> =
            buckets.iter().filter(|one| one.points < 0 || one.expires_on >= today).collect();
        member.points = live.iter().map(|one| one.points).sum();
        let currency = rules.as_ref().map(|rules| rules.version.currency.as_str());
        let usable = |one: &&&Bucket| one.points > 0 && Some(one.currency.as_str()) == currency;
        let worth = live.iter().filter(usable);
        let worth = worth.map(|one| i128::from(one.points) * i128::from(one.value_minor)).sum();
        let worth: i128 = worth;
        let soonest = live.iter().find(|one| one.points > 0 && one.expires_on != never());
        let next_expiry = soonest.map(|first| {
            let same = live.iter().filter(|one| one.expires_on == first.expires_on);
            (first.expires_on, same.map(|one| one.points.max(0)).sum())
        });
        let measured = match &rules {
            Some(rules) => measure(&read, customer, rules, today).await?,
            None => 0,
        };
        let worth_minor = i64::try_from(worth).unwrap_or(i64::MAX);
        Ok(Some(Membership { member, rules, worth_minor, next_expiry, measured }))
    }

    /// Một trang hội viên, hồ sơ mới nhất trước.
    pub(crate) async fn list_members(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        tier_id: Option<Uuid>,
        org_id: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<Member>, Error> {
        let read = tenant.db().read_latest();
        let seen = scope::within(principal, &CUSTOMERS_READ, Customer::ORG_ID)?;
        let mut seen = read.sub(Customer::ID).filter(seen);
        if let Some(org) = org_id {
            seen = seen.filter(Customer::ORG_ID.eq(org));
        }
        let find = read.find::<Member>().filter(Member::LEFT_AT.is_null());
        let mut find = find.filter(Member::CUSTOMER_ID.exists_in(seen, Customer::ID));
        if let Some(tier) = tier_id {
            find = find.filter(Member::TIER_ID.eq(Some(tier)));
        }
        let found = find.page_keyed(Member::CUSTOMER_ID, |member| member.customer_id, page).await?;
        let ids: Vec<Uuid> = found.data.iter().map(|member| member.customer_id).collect();
        self.note_read(tenant, principal, "customers.member", &ids, &["points", "tier"]).await?;
        Ok(found)
    }

    /// Hội viên `id` cho nhân viên xem.
    pub(crate) async fn member(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Membership, Error> {
        let read = tenant.db().read_latest();
        readable(&read, principal, &CUSTOMERS_READ, id).await?;
        let found = self.membership(tenant, id).await?.ok_or_else(|| not_a_member(id))?;
        let mut fields = vec!["points", "tier"];
        if found.member.identity_number.is_some() {
            fields.push("identity_number");
        }
        self.note_read(tenant, principal, "customers.member", &[id], &fields).await?;
        Ok(found)
    }

    /// Nhân viên cho khách tham gia. Đã tham gia rồi thì không đổi gì, trừ số giấy tờ nếu có gửi.
    pub(crate) async fn enrol(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        agreed: bool,
        identity_number: Option<String>,
    ) -> Result<Membership, Error> {
        self.open(tenant, principal, id).await?;
        let identity = self.checked_joining(tenant, agreed, identity_number.as_deref()).await?;
        let identity = &identity;
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let write = &CUSTOMERS_WRITE;
            let customer = lock_for_write(&transaction, principal, write, id, None).await?;
            let actor = Actor::from(principal);
            let via = source::STAFF;
            self.join(&transaction, tenant, &actor, &customer, via, identity.clone()).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await?;
        self.membership(tenant, id).await?.ok_or_else(|| not_a_member(id))
    }

    async fn checked_joining(
        &self,
        tenant: &TenantContext,
        agreed: bool,
        identity_number: Option<&str>,
    ) -> Result<Option<String>, Error> {
        if !agreed {
            return Err(Error::validation(vec![FieldError::new(
                "agreed",
                "required",
                "must be `true`: the customer has read the terms and wants to take part",
            )]));
        }
        identity(identity_number, self.settings.identity_number(tenant).await?)
    }

    /// Cho `customer` (dòng đã khoá) tham gia, và xét hạng ngay: hạng đầu có thể có từ 0 đồng.
    pub(crate) async fn join(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: &Actor,
        customer: &Customer,
        via: &str,
        identity_number: Option<String>,
    ) -> Result<(), Error> {
        let known = member_of(transaction, customer.id).await?;
        let now = Timestamp::now();
        let known = match known {
            Some(member) if member.left_at.is_none() => {
                if identity_number.is_some() && identity_number != member.identity_number {
                    let update = transaction.update::<Member>();
                    let update = update.set(Member::IDENTITY_NUMBER, identity_number);
                    update.filter(Member::CUSTOMER_ID.eq(customer.id)).exec().await?;
                }
                return Ok(());
            }
            known => known,
        };
        let today = today();
        let rules = rules_on(transaction, today).await?.ok_or_else(no_program)?;
        // Chương trình đã ngừng thì không nhận người mới. Đang là hội viên thì ở trên: gửi lại lệnh vẫn được.
        if !rules.open_on(today) {
            return Err(no_program());
        }
        let member = match known {
            // Vào lại: nợ điểm cũ còn đó. Hạng xét lại trên chi tiêu trong kỳ, kể cả đơn trước lúc rời.
            Some(member) => Member {
                joined_at: now,
                counts_from: now,
                era: Uuid::now_v7(),
                joined_via: via.to_owned(),
                left_at: None,
                identity_number,
                reviewed_version: None,
                updated_at: next_version(member.updated_at),
                ..member
            },
            None => Member {
                tenant_id: TenantKey::new(tenant.id()),
                customer_id: customer.id,
                joined_at: now,
                counts_from: now,
                era: Uuid::now_v7(),
                joined_via: via.to_owned(),
                left_at: None,
                identity_number,
                points: 0,
                tier_id: None,
                tier_since: None,
                tier_until: None,
                tier_fixed: false,
                reviewed_version: None,
                updated_at: now,
            },
        };
        replace_member(transaction, &member).await?;
        self.tell_member(transaction, tenant, actor, customer, "joined").await?;
        self.review_member(transaction, tenant, customer, member, &rules, today).await?;
        Ok(())
    }

    async fn tell_member(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: &Actor,
        customer: &Customer,
        change: &str,
    ) -> Result<(), Error> {
        let (org_id, customer_id) = (customer.org_id, customer.id);
        let event = MemberChanged { org_id, customer_id, change: change.to_owned() };
        self.record(transaction, tenant, *actor, customer.id, &event).await
    }

    /// Nhân viên cho khách rời chương trình theo yêu cầu của họ: mọi điểm mất.
    pub(crate) async fn dismiss(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let right = &LOYALTY_ADJUST;
            let customer = lock_for_write(&transaction, principal, right, id, None).await?;
            self.leave(&transaction, tenant, &Actor::from(principal), &customer).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }

    async fn leave(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: &Actor,
        customer: &Customer,
    ) -> Result<(), Error> {
        let today = today();
        let book = Book::open(transaction, tenant, actor, customer.id, today).await?;
        let Some(mut book) = book.filter(|book| book.member.left_at.is_none()) else {
            return Err(not_a_member(customer.id));
        };
        book.forfeit();
        let (change, member) = book.close().await?;
        let told = (change, member.points);
        self.tell_points(transaction, tenant, *actor, customer, told, None).await?;
        let member = match rules_on(transaction, today).await? {
            Some(rules) if member.tier_id.is_some() => {
                let new = NewTier { cause: cause::LEFT, ..NewTier::default() };
                self.set_tier(transaction, tenant, actor, customer, member, &rules, new).await?
            }
            _ => Member { tier_id: None, tier_since: None, tier_until: None, ..member },
        };
        let member = Member {
            left_at: Some(Timestamp::now()),
            identity_number: None,
            tier_fixed: false,
            updated_at: next_version(member.updated_at),
            ..member
        };
        replace_member(transaction, &member).await?;
        self.tell_member(transaction, tenant, actor, customer, "left").await
    }

    /// Thêm hay bớt điểm bằng tay. Gọi lại cùng khoá thì nhận dòng đã ghi.
    pub(crate) async fn adjust_points(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: &Adjustment,
    ) -> Result<Entry, Error> {
        let mut problems = Vec::new();
        let key = checked_key("key", &input.key, &mut problems);
        if input.points == 0 || !(-ADJUST_MAX..=ADJUST_MAX).contains(&input.points) {
            let problem =
                FieldError::new("points", "range", "must be 1 to {max}, or as many below 0");
            problems.push(problem.with_param("max", ADJUST_MAX));
        }
        if !REASONS.contains(&input.reason.as_str()) {
            problems.push(FieldError::new(
                "reason",
                "choice",
                "must be `correction`, `goodwill`, `compensation` or `other`",
            ));
        }
        let note = required_note(&input.note, &mut problems);
        finish(problems)?;
        let about = &Note {
            order_id: None,
            reason: Some(input.reason.clone()),
            note: Some(note),
            request_key: Some(format!("adjust:{key}")),
        };
        let (key, points) = (&format!("adjust:{key}"), input.points);
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let right = &LOYALTY_ADJUST;
            let customer = lock_for_write(&transaction, principal, right, id, None).await?;
            if let Some(known) = entry_of_key(&transaction, id, key).await? {
                return same_entry(known, points);
            }
            let actor = Actor::from(principal);
            let line = self
                .move_points(&transaction, tenant, &actor, &customer, kind::ADJUST, points, about)
                .await?;
            transaction.commit().await?;
            Ok(line)
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Một dòng sổ do người ghi: điều chỉnh, hay số dư mang sang. Khách đã khoá.
    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn move_points(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: &Actor,
        customer: &Customer,
        kind: &str,
        points: i64,
        about: &Note,
    ) -> Result<Entry, Error> {
        let today = today();
        let rules = rules_on(transaction, today).await?.ok_or_else(no_program)?;
        let book = Book::open(transaction, tenant, actor, customer.id, today).await?;
        let Some(mut book) = book.filter(|book| book.member.left_at.is_none()) else {
            return Err(not_a_member(customer.id));
        };
        let version = &rules.version;
        if points > 0 {
            let slot = Slot {
                era: book.member.era,
                value_minor: version.point_value_minor,
                currency: version.currency.clone(),
                expires_on: expiry(today, version.expiry_months),
            };
            book.grant(kind, &slot, points, about);
        } else {
            let plan = redeem(&book.buckets, &version.currency, today, -points, i64::MAX);
            if plan.points != -points {
                return Err(not_enough(plan.points));
            }
            book.take(kind, &plan, about);
        }
        let line = book.written(kind).ok_or_else(|| Error::internal("no line was written"))?;
        let (change, member) = book.close().await?;
        let told = (change, member.points);
        self.tell_points(transaction, tenant, *actor, customer, told, None).await?;
        Ok(line)
    }

    /// Nhân viên đặt hạng tới một ngày, hay bỏ hạng đã đặt để xét lại theo quy tắc.
    pub(crate) async fn choose_tier(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: &TierChoice,
    ) -> Result<Membership, Error> {
        self.open(tenant, principal, id).await?;
        let today = today();
        let mut problems = Vec::new();
        let note = &required_note(&input.note, &mut problems);
        let far = today.checked_add_months(120).unwrap_or(today);
        if input.tier_id.is_some() && input.until.is_none_or(|day| day < today || day > far) {
            problems.push(FieldError::new(
                "until",
                "date",
                "must be a day from today on, within 10 years",
            ));
        }
        finish(problems)?;
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let right = &LOYALTY_ADJUST;
            let customer = lock_for_write(&transaction, principal, right, id, None).await?;
            let rules = rules_on(&transaction, today).await?.ok_or_else(no_program)?;
            let member = member_of(&transaction, id).await?;
            let member = member.filter(|member| member.left_at.is_none());
            let member = member.ok_or_else(|| not_a_member(id))?;
            let tier = rules.tier(input.tier_id);
            if input.tier_id.is_some() && tier.is_none() {
                return Err(Error::validation(vec![FieldError::new(
                    "tier_id",
                    "not_found",
                    "is not a tier of the rules in force",
                )]));
            }
            let actor = Actor::from(principal);
            let new = NewTier {
                tier,
                until: input.until.filter(|_| tier.is_some()),
                fixed: tier.is_some(),
                cause: cause::STAFF,
                measured: None,
                note: Some(note.clone()),
            };
            let member =
                self.set_tier(&transaction, tenant, &actor, &customer, member, &rules, new).await?;
            // Bỏ hạng đã đặt thì xét lại ngay: họ nhận đúng hạng đã đạt. Đặt hạng thấp hơn mức đã đạt thì quy tắc đưa lên lại, vì hạng là điều đã hứa.
            self.review_member(&transaction, tenant, &customer, member, &rules, today).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await?;
        self.membership(tenant, id).await?.ok_or_else(|| not_a_member(id))
    }

    /// Sổ điểm của khách `id` cho nhân viên, mới nhất trước.
    pub(crate) async fn points_of(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Entry>, Error> {
        let read = tenant.db().read_latest();
        readable(&read, principal, &CUSTOMERS_READ, id).await?;
        self.note_read(tenant, principal, "customers.member", &[id], &["points"]).await?;
        entries(tenant, id, page).await
    }

    /// Lịch sử hạng của khách `id` cho nhân viên, mới nhất trước.
    pub(crate) async fn tier_changes_of(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<TierChange>, Error> {
        let read = tenant.db().read_latest();
        readable(&read, principal, &CUSTOMERS_READ, id).await?;
        self.note_read(tenant, principal, "customers.member", &[id], &["tier"]).await?;
        let find = read.find::<TierChange>().filter(TierChange::CUSTOMER_ID.eq(id));
        find.page(TierChange::ID, page).await
    }

    // ---- Phần của chính người mua ----

    pub(crate) async fn own_membership(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Membership, Error> {
        let customer = self.own_profile(tenant, principal).await?;
        self.membership(tenant, customer.id).await?.ok_or_else(own_not_member)
    }

    pub(crate) async fn join_myself(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        agreed: bool,
        identity_number: Option<String>,
    ) -> Result<Membership, Error> {
        let account = account(principal)?;
        let identity = &self.checked_joining(tenant, agreed, identity_number.as_deref()).await?;
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let customer = own_customer(&transaction, account).await?;
            let actor = Actor::from(principal);
            let via = source::SELF;
            self.join(&transaction, tenant, &actor, &customer, via, identity.clone()).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await?;
        self.own_membership(tenant, principal).await
    }

    pub(crate) async fn leave_myself(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<(), Error> {
        let account = account(principal)?;
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let customer = own_customer(&transaction, account).await?;
            let left = self.leave(&transaction, tenant, &Actor::from(principal), &customer).await;
            left.map_err(|error| match error.code() {
                "customers.not_a_member" => own_not_member(),
                _ => error,
            })?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }

    pub(crate) async fn own_points(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Entry>, Error> {
        let customer = self.own_profile(tenant, principal).await?;
        entries(tenant, customer.id, page).await
    }

    /// Gộp phần chương trình của `source` vào `target` (hai dòng khách đã khoá, trước khi xoá nguồn): điểm cộng lại, nợ bù trừ, giữ hạng cao hơn, đơn và lịch sử theo sang.
    pub(crate) async fn merge_members(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: &Actor,
        source: Uuid,
        target: &Customer,
    ) -> Result<(), Error> {
        let theirs = member_of(transaction, source).await?;
        let own = member_of(transaction, target.id).await?;
        // Từ nay đơn của cả hai mang một ID khách, nên không còn biết đơn cũ nào chưa có trong sổ là của người lúc đó chưa tham gia.
        // Cộng một tích tắc: đơn đặt cùng lúc với lượt gộp cũng là đơn cũ.
        let now = Timestamp::now() + Duration::from_micros(1);
        let Some(theirs) = theirs else {
            if own.is_some() {
                let update = transaction.update::<Member>().set(Member::COUNTS_FROM, now);
                update.filter(Member::CUSTOMER_ID.eq(target.id)).exec().await?;
            }
            return Ok(());
        };
        let today = today();
        let rules = rules_on(transaction, today).await?;
        // Cả hai đang tham gia thì điểm của hai bên là một: phần của nguồn sang lần tham gia của đích. Bên đã rời thì giữ lần của nó: điểm ở đó đã mất.
        let both = own.as_ref().filter(|own| own.left_at.is_none() && theirs.left_at.is_none());
        let eras = (theirs.era, both.map_or(theirs.era, |own| own.era));
        book::join(transaction, source, target.id, eras).await?;
        let update = transaction.update::<PointsOrder>().set(PointsOrder::ERA, eras.1);
        let update = update.filter(PointsOrder::CUSTOMER_ID.eq(source));
        update.filter(PointsOrder::ERA.eq(eras.0)).exec().await?;
        transaction
            .update::<PointsOrder>()
            .set(PointsOrder::CUSTOMER_ID, target.id)
            .filter(PointsOrder::CUSTOMER_ID.eq(source))
            .exec()
            .await?;
        transaction
            .update::<PointsUse>()
            .set(PointsUse::CUSTOMER_ID, target.id)
            .filter(PointsUse::CUSTOMER_ID.eq(source))
            .exec()
            .await?;
        transaction
            .update::<TierChange>()
            .set(TierChange::CUSTOMER_ID, target.id)
            .filter(TierChange::CUSTOMER_ID.eq(source))
            .exec()
            .await?;
        transaction.delete::<Member>().filter(Member::CUSTOMER_ID.eq(source)).exec().await?;
        let Some(own) = own else {
            // Chỉ nguồn là hội viên: dòng của nó sang nguyên vẹn.
            let moved = Member { customer_id: target.id, counts_from: now, ..theirs };
            transaction.insert(moved).exec().await?;
            return Ok(());
        };
        let rank = |member: &Member| {
            let tier = rules.as_ref().and_then(|rules| rules.tier(member.tier_id));
            (member.left_at.is_none(), tier.map_or(0, |tier| tier.rank), member.tier_until)
        };
        let better = if rank(&theirs) > rank(&own) { &theirs } else { &own };
        let (tier_id, tier_until, tier_fixed) =
            (better.tier_id, better.tier_until, better.tier_fixed);
        let merged = Member {
            joined_at: own.joined_at.min(theirs.joined_at),
            // Người đã rời mà mua hàng thì đơn đó không tính, và cũng không có trong sổ.
            counts_from: match own.left_at.is_none() && theirs.left_at.is_none() {
                true => own.counts_from.max(theirs.counts_from),
                false => now,
            },
            era: if own.left_at.is_some() { theirs.era } else { own.era },
            left_at: own.left_at.and(theirs.left_at),
            identity_number: own.identity_number.clone().or(theirs.identity_number.clone()),
            reviewed_version: None,
            updated_at: next_version(own.updated_at.max(theirs.updated_at)),
            ..own.clone()
        };
        replace_member(transaction, &merged).await?;
        let book = Book::open(transaction, tenant, actor, target.id, today).await?;
        let book = book.ok_or_else(|| Error::internal("a merged member is missing"))?;
        let (_, mut member) = book.close().await?;
        let Some(rules) = rules else { return Ok(()) };
        if member.left_at.is_some() {
            return Ok(());
        }
        if tier_id != member.tier_id || tier_until != member.tier_until {
            let new = NewTier {
                tier: rules.tier(tier_id),
                until: tier_until,
                fixed: tier_fixed,
                cause: cause::MERGED,
                ..NewTier::default()
            };
            member = self.set_tier(transaction, tenant, actor, target, member, &rules, new).await?;
        }
        // Chi tiêu của hai hồ sơ cộng lại có thể đủ một hạng cao hơn cả hai.
        self.review_member(transaction, tenant, target, member, &rules, today).await?;
        Ok(())
    }
}

fn own_not_member() -> Error {
    Error::not_found(
        "customers.not_taking_part",
        "You do not take part in the loyalty programme of this shop.",
    )
}

async fn own_customer(transaction: &TenantTx, account: Uuid) -> Result<Customer, Error> {
    let own = transaction.find::<Customer>().filter(Customer::USER_ID.eq(Some(account)));
    own.for_update().one().await?.ok_or_else(no_profile)
}

async fn entries(
    tenant: &TenantContext,
    customer: Uuid,
    page: &PageRequest,
) -> Result<Page<Entry>, Error> {
    let read = tenant.db().read_latest();
    read.find::<Entry>().filter(Entry::CUSTOMER_ID.eq(customer)).page(Entry::ID, page).await
}

/// Ghi `member` thay dòng đang có, hay thêm mới. Dòng khách đã khoá nên không ai chen vào giữa.
async fn replace_member(transaction: &TenantTx, member: &Member) -> Result<(), Error> {
    let delete = transaction.delete::<Member>();
    delete.filter(Member::CUSTOMER_ID.eq(member.customer_id)).exec().await?;
    transaction.insert(member.clone()).exec().await.map(drop)
}

/// Khoá chống ghi hai lần: chữ, số và vài dấu, để nằm được trong log và trong file.
pub(crate) fn checked_key(field: &str, raw: &str, problems: &mut Vec<FieldError>) -> String {
    let key = raw.trim();
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':');
    if key.is_empty() || key.len() > KEY_MAX || !key.chars().all(plain) {
        let problem = FieldError::new(
            field,
            "format",
            "must be 1 to {max} letters, digits, `-`, `_`, `.` or `:`",
        );
        problems.push(problem.with_param("max", KEY_MAX));
    }
    key.to_owned()
}

pub(crate) async fn entry_of_key(
    transaction: &TenantTx,
    customer: Uuid,
    key: &str,
) -> Result<Option<Entry>, Error> {
    let find = transaction.find::<Entry>().filter(Entry::CUSTOMER_ID.eq(customer));
    find.filter(Entry::REQUEST_KEY.eq(Some(key.to_owned()))).one().await
}

/// Dòng đã ghi bằng khoá này phải là đúng lệnh này.
pub(crate) fn same_entry(known: Entry, points: i64) -> Result<Entry, Error> {
    if known.points == points {
        return Ok(known);
    }
    Err(Error::conflict(
        "customers.points_key_reused",
        "This `key` already moved another number of points of this customer. Use a new key for a new change.",
    ))
}
