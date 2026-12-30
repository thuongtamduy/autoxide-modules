//! Tham gia chương trình: đồng ý với điều lệ, tuổi, số giấy tờ tuỳ thân.
//!
//! Tham gia là một việc riêng, không tự có khi mua hàng: luật đòi cửa hàng xác nhận khách tham gia và cho họ biết điều kiện lúc bắt đầu (NĐ 81/2018/NĐ-CP Điều 14).
//! Tuổi hỏi TRƯỚC khi ghi bất cứ gì (NĐ 330/2026/NĐ-CP Điều 60). Ngày sinh gửi lên chỉ để tính tuổi, không giữ: chỉ nhớ người này đủ tuổi mua rượu, bia từ ngày nào.
//!
//! Số giấy tờ được mã hoá bằng khoá của server, buộc vào khách thuê và ID khách: chép dòng sang khách khác thì không mở được. Đổi ID khách (gộp hồ sơ) phải mã hoá lại.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::secret::{Sealer, SecretKey};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use super::entity::Member;
use super::law::{self, ADULT, CHILD};
use super::members::{
    Membership, member_of, no_program, not_a_member, own_customer, replace_member,
};
use super::program::rules_on;
use crate::entity::{Customer, source};
use crate::law::today;
use crate::own::account;
use crate::permissions::CUSTOMERS_WRITE;
use crate::service::{CustomerService, by_person, lock_for_write};
use crate::text::{self, finish, next_version};

/// Việc của khoá mã hoá số giấy tờ. Đổi chữ này là mất mọi số đã giữ.
pub(crate) const PURPOSE: &str = "customers.identity_number";

/// Điều người tham gia gửi lên.
#[derive(Clone)]
pub(crate) struct Joining {
    /// Đã đọc điều lệ và đồng ý.
    pub agreed: bool,
    pub birth_date: Option<Date>,
    pub identity_number: Option<String>,
}

text::hides_personal_data!(Joining, agreed);

/// Người mới, đã kiểm phần không cần database.
pub(crate) struct Newcomer {
    /// [`crate::entity::source`]: ai cho vào.
    pub via: &'static str,
    /// Ngày sinh do nhân viên nói: tin đúng ngày đó, kể cả khi người này từng khai mình nhỏ tuổi hơn.
    pub sure: bool,
    pub birth_date: Option<Date>,
    /// Người nhập file đã xác nhận ai trong đó cũng đủ tuổi: không biết ngày sinh thì vẫn nhận.
    pub vouched: bool,
    pub identity: Option<Identity>,
    /// Chưa có số giấy tờ thì không nhận.
    pub needs_identity: bool,
}

/// Số giấy tờ đã chuẩn hoá, kèm khoá để mã hoá nó. Khoá phải đọc TRƯỚC transaction: lần đầu nó có thể ghi database bằng kết nối riêng.
#[derive(Clone)]
pub(crate) struct Identity {
    number: String,
    sealer: Sealer,
}

impl Identity {
    /// (chữ đã mã hoá, bốn ký tự cuối) cho dòng của khách `customer`.
    fn sealed(&self, tenant: TenantId, customer: Uuid) -> Result<(String, String), Error> {
        let number = &self.number;
        let sealed = self.sealer.seal(tenant, PURPOSE, &customer.to_string(), number.as_bytes())?;
        // Chỉ nhận chữ và số ASCII nên cắt theo byte không đứt ký tự nào.
        Ok((sealed, number[number.len().saturating_sub(4)..].to_owned()))
    }
}

/// Số giấy tờ của `member`, đã giải mã.
pub(crate) fn opened(
    sealer: &Sealer,
    tenant: TenantId,
    member: &Member,
) -> Result<Option<String>, Error> {
    let Some(sealed) = &member.identity_number else { return Ok(None) };
    let row = member.customer_id.to_string();
    let bytes = sealer.open(tenant, PURPOSE, &row, sealed)?;
    String::from_utf8(bytes.to_vec()).map(Some).map_err(Error::internal)
}

/// Số giấy tờ của `member`, mã hoá lại cho dòng của khách `target`.
pub(crate) fn resealed(
    sealer: &Sealer,
    tenant: TenantId,
    member: &Member,
    target: Uuid,
) -> Result<Option<String>, Error> {
    let Some(number) = opened(sealer, tenant, member)? else { return Ok(None) };
    sealer.seal(tenant, PURPOSE, &target.to_string(), number.as_bytes()).map(Some)
}

/// Mở số giấy tờ khi xuất dữ liệu cá nhân. Không có khoá thì báo lỗi: thà vậy còn hơn đưa một bản xuất thiếu mà không ai biết.
pub(crate) async fn opened_with(
    secrets: Option<&SecretKey>,
    tenant: TenantId,
    member: &Member,
) -> Result<Option<String>, Error> {
    if member.identity_number.is_none() {
        return Ok(None);
    }
    let secrets = secrets.ok_or_else(|| Error::internal("the server published no secret key"))?;
    opened(&secrets.sealer().await?, tenant, member)
}

/// Số giấy tờ gõ vào: chữ và số, không khoảng trắng.
fn number(raw: Option<&str>, allowed: bool) -> Result<Option<String>, Error> {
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

/// Ngày người sinh `born` đủ `years` tuổi. Sinh 29/02 thì đủ tuổi vào 28/02 của năm không nhuận.
fn grown(born: Date, years: i32) -> Option<Date> {
    born.checked_add_months(years * 12)
}

/// Từ ngày nào người sinh `born` đủ tuổi mua rượu, bia; chưa đủ tuổi tham gia thì từ chối.
/// `member`: người này đang là hội viên, nên câu trả lời phải nói việc cần làm.
pub(super) fn adult_on(born: Date, today: Date, member: bool) -> Result<Date, Error> {
    let problem = if born > today || born.year() < 1900 {
        FieldError::new("birth_date", "date", "must be a past date written `YYYY-MM-DD`")
    } else {
        let least = law::age(CHILD, today)?;
        if grown(born, least).is_some_and(|day| day <= today) {
            let adult = grown(born, law::age(ADULT, today)?);
            // Người đã lớn thì chỉ nhớ "đã đủ tuổi", không nhớ ngày sinh.
            let adult = adult.ok_or_else(|| Error::internal("the law pack has an age too high"))?;
            return Ok(adult.max(today));
        }
        let problem = if member {
            FieldError::new(
                "birth_date",
                "child",
                "is that of a person under {age} who takes part already: a parent or guardian has to agree to keeping a child's data, \
                 which this shop does not collect here, so end their membership and erase their data",
            )
        } else {
            FieldError::new(
                "birth_date",
                "child",
                "is that of a person under {age}: a parent or guardian has to agree to keeping a child's data, which this shop does \
                 not collect here, so they cannot join yet",
            )
        };
        problem.with_param("age", least)
    };
    Err(Error::validation(vec![problem]))
}

/// Hai lời khai về một người, mỗi lời là ngày họ đủ tuổi mua rượu, bia: tin lời nói họ nhỏ tuổi hơn. Cả hai cùng nói đã đủ tuổi thì giữ `known`.
pub(super) fn younger(known: Option<Date>, told: Option<Date>, today: Date) -> Option<Date> {
    match (known, told) {
        (Some(known), Some(told)) if known.max(told) > today => Some(known.max(told)),
        (known, told) => known.or(told),
    }
}

/// Ngày sinh ở hồ sơ `customer` (dòng đã khoá) vừa đổi thành `born`: tuổi của hội viên đổi theo. `sure`: nhân viên ghi, tin đúng ngày đó; không thì chỉ tin khi nó nói người này
/// nhỏ tuổi hơn điều đã biết. Hồ sơ không nhận ngày sinh của trẻ em nên ở đây không phải xét.
pub(crate) async fn follow_birth_date(
    transaction: &TenantTx,
    customer: Uuid,
    born: Option<Date>,
    sure: bool,
) -> Result<(), Error> {
    let Some(born) = born else { return Ok(()) };
    let Some(member) = member_of(transaction, customer).await? else { return Ok(()) };
    let today = today();
    let adult = grown(born, law::age(ADULT, today)?).map(|day| day.max(today));
    let adult = if sure { adult } else { younger(member.adult_on, adult, today) };
    // Người đã rời chỉ được nhớ là CHƯA đủ tuổi.
    let adult = adult.filter(|day| member.left_at.is_none() || *day > today);
    if adult == member.adult_on {
        return Ok(());
    }
    let after = Member { adult_on: adult, updated_at: next_version(member.updated_at), ..member };
    replace_member(transaction, &after).await
}

/// Biết chắc người này hôm nay chưa đủ tuổi mua rượu, bia: theo ngày sinh ở hồ sơ, hay điều họ từng khai lúc tham gia (kể cả khi đã rời).
pub(crate) fn known_minor(
    born: Option<Date>,
    member: Option<&Member>,
    today: Date,
) -> Result<bool, Error> {
    let years = law::age(ADULT, today)?;
    let days = [born.and_then(|born| grown(born, years)), member.and_then(|one| one.adult_on)];
    Ok(days.into_iter().flatten().any(|day| day > today))
}

impl CustomerService {
    /// Người đã rời mà nay đủ tuổi: quên tuổi của họ.
    pub(crate) async fn forget_ages(&self, tenant: &TenantContext) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let update = transaction.update::<Member>().set(Member::ADULT_ON, None);
        let update = update.filter(Member::LEFT_AT.is_not_null());
        update.filter(Member::ADULT_ON.lte(Some(today()))).exec().await?;
        transaction.commit().await
    }

    /// Người mới tham gia có phải đưa số giấy tờ không, và phải đủ bao nhiêu tuổi: để trang web hỏi đúng.
    pub(crate) async fn joining_needs(&self, tenant: &TenantContext) -> Result<(bool, i32), Error> {
        Ok((self.settings.identity_number(tenant).await?, law::age(CHILD, today())?))
    }

    /// Nhân viên cho khách tham gia. Đã tham gia rồi thì không đổi gì, trừ tuổi và số giấy tờ nếu có gửi.
    pub(crate) async fn enrol(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        joining: Joining,
    ) -> Result<Membership, Error> {
        self.open(tenant, principal, id).await?;
        let newcomer = &self.newcomer(tenant, source::STAFF, by_person(principal), joining).await?;
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let write = &CUSTOMERS_WRITE;
            let customer = lock_for_write(&transaction, principal, write, id, None).await?;
            let actor = Actor::from(principal);
            self.join(&transaction, tenant, &actor, &customer, newcomer).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await?;
        self.membership(tenant, id).await?.ok_or_else(|| not_a_member(id))
    }

    pub(crate) async fn join_myself(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        joining: Joining,
    ) -> Result<Membership, Error> {
        let account = account(principal)?;
        let newcomer = &self.newcomer(tenant, source::SELF, false, joining).await?;
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let customer = own_customer(&transaction, account).await?;
            let actor = Actor::from(principal);
            self.join(&transaction, tenant, &actor, &customer, newcomer).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await?;
        self.own_membership(tenant, principal).await
    }

    /// Nhân viên vừa nói ngày sinh đúng, mà hồ sơ đang ghi ngày khác: sửa luôn ở hồ sơ. Để ngày sai ở đó thì lần khai, lần gộp sau lại tin nó và khoá người lớn lại thành chưa đủ
    /// tuổi. Hồ sơ chưa có ngày sinh thì vẫn không ghi.
    async fn correct_birth_date(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: &Actor,
        customer: &Customer,
        told: Date,
    ) -> Result<(), Error> {
        if customer.birth_date.is_none_or(|known| known == told) {
            return Ok(());
        }
        transaction
            .update::<Customer>()
            .set(Customer::BIRTH_DATE, Some(told))
            .set(Customer::UPDATED_AT, next_version(customer.updated_at))
            .set(Customer::PROFILE_UPDATED_AT, next_version(customer.profile_updated_at))
            .filter(Customer::ID.eq(customer.id))
            .exec()
            .await?;
        let fields = vec!["birth_date".to_owned()];
        self.record_updated(transaction, tenant, *actor, customer, fields).await
    }

    async fn newcomer(
        &self,
        tenant: &TenantContext,
        via: &'static str,
        sure: bool,
        joining: Joining,
    ) -> Result<Newcomer, Error> {
        let Joining { agreed, birth_date, identity_number } = joining;
        if !agreed {
            return Err(Error::validation(vec![FieldError::new(
                "agreed",
                "required",
                "must be `true`: the customer has read the terms and wants to take part",
            )]));
        }
        let needs_identity = self.settings.identity_number(tenant).await?;
        let identity = match number(identity_number.as_deref(), needs_identity)? {
            Some(number) => Some(Identity { number, sealer: self.secrets.sealer().await? }),
            None => None,
        };
        Ok(Newcomer { via, sure, birth_date, vouched: false, identity, needs_identity })
    }

    /// Cho `customer` (dòng đã khoá) tham gia, và xét hạng ngay: hạng đầu có thể có từ 0 đồng.
    pub(crate) async fn join(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: &Actor,
        customer: &Customer,
        newcomer: &Newcomer,
    ) -> Result<(), Error> {
        let known = member_of(transaction, customer.id).await?;
        let (now, today) = (Timestamp::now(), today());
        // Nhân viên gửi ngày sinh thì tin đúng ngày đó. Người mua (hay AI agent) gửi thì ngày ở hồ sơ, hay tuổi khai lần trước (kể cả trước khi rời), mà nhỏ hơn thì tin bên nhỏ hơn. Ngày
        // sinh đã có ở hồ sơ thì không hỏi lại.
        let told = newcomer.birth_date.filter(|_| newcomer.sure);
        let born = told.or(newcomer.birth_date.max(customer.birth_date));
        let member = known.as_ref().is_some_and(|member| member.left_at.is_none());
        let adult = born.map(|born| adult_on(born, today, member)).transpose()?;
        let before = known.as_ref().and_then(|member| member.adult_on);
        let adult = if told.is_some() { adult } else { younger(before, adult, today) };
        if let Some(told) = told {
            self.correct_birth_date(transaction, tenant, actor, customer, told).await?;
        }
        let paper = newcomer.identity.as_ref();
        let paper = paper.map(|paper| paper.sealed(tenant.id(), customer.id)).transpose()?;
        let (identity_number, identity_end) = paper.unzip();
        if let Some(member) = known.as_ref().filter(|member| member.left_at.is_none()) {
            let mut after = member.clone();
            if identity_number.is_some() {
                (after.identity_number, after.identity_end) = (identity_number, identity_end);
            }
            after.adult_on = adult;
            return if after == *member {
                Ok(())
            } else {
                replace_member(transaction, &after).await
            };
        }
        let rules = rules_on(transaction, today).await?.ok_or_else(no_program)?;
        // Chương trình đã ngừng thì không nhận người mới. Đang là hội viên thì ở trên: gửi lại lệnh vẫn được.
        if !rules.open_on(today) {
            return Err(no_program());
        }
        let mut problems = Vec::new();
        if adult.is_none() && !newcomer.vouched {
            problems.push(FieldError::new(
                "birth_date",
                "required",
                "is needed to make sure the person is old enough to join; it is not kept",
            ));
        }
        if identity_number.is_none() && newcomer.needs_identity {
            problems.push(FieldError::new(
                "identity_number",
                "required",
                "is needed: trade law puts it among what a loyalty card shows; an administrator can turn it off when the \
                 programme is not of that kind",
            ));
        }
        finish(problems)?;
        let member = match known {
            // Vào lại: nợ điểm cũ còn đó. Hạng xét lại trên chi tiêu trong kỳ, kể cả đơn trước lúc rời.
            Some(member) => Member {
                joined_at: now,
                counts_from: now,
                era: Uuid::now_v7(),
                facts_at: now.max(member.facts_at),
                joined_via: newcomer.via.to_owned(),
                left_at: None,
                identity_number,
                identity_end,
                adult_on: adult,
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
                facts_at: now,
                joined_via: newcomer.via.to_owned(),
                left_at: None,
                identity_number,
                identity_end,
                adult_on: adult,
                points: 0,
                tier_id: None,
                tier_since: None,
                tier_until: None,
                earned_tier: None,
                earned_until: None,
                given_tier: None,
                given_until: None,
                reviewed_version: None,
                updated_at: now,
            },
        };
        replace_member(transaction, &member).await?;
        self.tell_member(transaction, tenant, actor, customer, "joined").await?;
        self.review_member(transaction, tenant, customer, member, &rules, today).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chi_nho_nguoi_chua_du_tuoi() {
        let day = |year, month, day| Date::new(year, month, day).unwrap();
        let today = day(2026, 12, 28);
        // Đã đủ 18: không nhớ gì về ngày sinh.
        assert_eq!(adult_on(day(1990, 3, 4), today, false).unwrap(), today);
        assert_eq!(adult_on(day(2008, 12, 28), today, false).unwrap(), today);
        assert_eq!(adult_on(day(2010, 12, 28), today, false).unwrap(), day(2028, 12, 28));
        for (born, code) in [
            (day(2010, 12, 29), "birth_date:child"),
            (day(2027, 1, 1), "birth_date:date"),
            (day(1899, 1, 1), "birth_date:date"),
        ] {
            let error = adult_on(born, today, false).unwrap_err();
            let found = &error.fields()[0];
            assert_eq!(format!("{}:{}", found.field, found.code), code);
        }
    }
}
