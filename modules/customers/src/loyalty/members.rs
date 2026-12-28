//! Hội viên: xem, rời, điều chỉnh điểm bằng tay. Tham gia ở `joining.rs`, hạng ở `tiers.rs`, gộp hai hồ sơ ở `joined.rs`.
//!
//! Chi tiêu, hạng của một người chỉ được theo dõi để làm đúng điều họ đã nhận khi tham gia.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AcceptedBy, Handle, Queries as _, Tenant, TenantTx, sum};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use super::book::{Book, Note};
use super::entity::{Bucket, Entry, Member, Tier, TierChange, kind, never};
use super::orders::expiry;
use super::plan::redeem;
use super::program::{Rules, rules_on};
use super::purse::Slot;
use super::tiers::measure;
use crate::entity::Customer;
use crate::events::MemberChanged;
use crate::law::today;
use crate::own::{account, no_profile};
use crate::permissions::{CUSTOMERS_READ, LOYALTY_ADJUST};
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
    /// Cửa hàng thu số giấy tờ mà người này chưa đưa (sang từ hệ thống cũ, hay tham gia lúc chưa thu).
    pub lacks_identity: bool,
}

impl Membership {
    pub(crate) fn tier(&self) -> Option<&Tier> {
        self.rules.as_ref()?.tier(self.member.tier_id)
    }

    /// Hạng kế trên hạng đang giữ, khi chương trình còn chạy.
    pub(crate) fn next_tier(&self) -> Option<&Tier> {
        let rank = self.tier().map_or(0, |tier| tier.rank);
        self.rules
            .as_ref()
            .filter(|rules| rules.open_on(today()))?
            .tiers
            .iter()
            .find(|tier| tier.rank > rank)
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

pub(super) async fn member_of<D>(db: &D, customer: Uuid) -> Result<Option<Member>, Error>
where
    D: Handle,
    Tenant: AcceptedBy<D::Access>,
{
    db.find::<Member>().filter(Member::CUSTOMER_ID.eq(customer)).one().await
}

/// Ghi chú bắt buộc của một lệnh do người làm.
pub(super) fn required_note(raw: &str, problems: &mut Vec<FieldError>) -> String {
    text::paragraphs("note", raw, 1, NOTE_MAX, problems)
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
        let lacks_identity =
            member.identity_number.is_none() && self.settings.identity_number(tenant).await?;
        let found =
            Membership { member, rules, worth_minor, next_expiry, measured, lacks_identity };
        Ok(Some(found))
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
        let mut found = find.page_keyed(Member::CUSTOMER_ID, |one| one.customer_id, page).await?;
        let ids: Vec<Uuid> = found.data.iter().map(|member| member.customer_id).collect();
        // Điểm vừa quá hạn mà lượt đầu ngày chưa bỏ: như khi xem từng người ([`Self::membership`]).
        let late = read.find::<Bucket>().filter(Bucket::CUSTOMER_ID.is_in(ids.clone()));
        let late = late.filter(Bucket::POINTS.gt(0)).filter(Bucket::EXPIRES_ON.lt(today()));
        let late = late.select((Bucket::CUSTOMER_ID, sum::<Bucket>(Bucket::POINTS)));
        let late = late.group_by(Bucket::CUSTOMER_ID).all().await?;
        let late: HashMap<Uuid, i64> = late.into_iter().collect();
        for member in &mut found.data {
            member.points -= late.get(&member.customer_id).copied().unwrap_or_default();
        }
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

    pub(super) async fn tell_member(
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
        book.leave();
        let (change, member) = book.close().await?;
        let told = (change, member.points);
        self.tell_points(transaction, tenant, *actor, customer, told, None).await?;
        let rules = rules_on(transaction, today).await?;
        let member = self.drop_tier(transaction, tenant, actor, customer, member, rules.as_ref());
        let member = member.await?;
        let member = Member {
            left_at: Some(Timestamp::now()),
            identity_number: None,
            identity_end: None,
            // Chưa đủ tuổi thì nhớ tới ngày đủ tuổi (`forget_ages`): không thì rời rồi vào lại là khai được tuổi khác.
            adult_on: member.adult_on.filter(|day| *day > today),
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
                return same_entry(known, input, about);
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
            book.give(kind, &slot, points, about);
        } else {
            let plan = redeem(&book.purse.held, &version.currency, today, -points, i64::MAX);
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
}

fn own_not_member() -> Error {
    Error::not_found(
        "customers.not_taking_part",
        "You do not take part in the loyalty programme of this shop.",
    )
}

pub(super) async fn own_customer(transaction: &TenantTx, account: Uuid) -> Result<Customer, Error> {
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
pub(super) async fn replace_member(transaction: &TenantTx, member: &Member) -> Result<(), Error> {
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

/// Dòng đã ghi bằng khoá này phải là đúng lệnh này: khác số điểm, lý do hay ghi chú là hai việc khác nhau, và sổ chỉ có việc đầu.
fn same_entry(known: Entry, input: &Adjustment, about: &Note) -> Result<Entry, Error> {
    if known.points == input.points && known.reason == about.reason && known.note == about.note {
        return Ok(known);
    }
    Err(Error::conflict(
        "customers.points_key_reused",
        "This `key` already made another change of the points of this customer: other points, another reason or note. Use a new key for a new change.",
    ))
}
