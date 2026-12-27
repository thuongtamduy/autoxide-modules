//! Tiền thu hộ: chỉ GHI NHẬN. Người giao thu của người mua rồi chuyển cho cửa hàng; module không giữ, không chuyển, không tính nợ với hãng.
//!
//! Số hãng báo thành MỘT khoản đã trả của đơn, qua cổng của `orders` (`Orders::collected`), với khoá là ID dòng này: hãng báo lại, job chạy lại hay máy chủ dừng giữa chừng vẫn là
//! một khoản. Dòng nào lệch (`odd`) thì chờ người đối soát.

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Col, Cond, Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use modules_common::scope;
use orders::api::CollectedCash;
use uuid::Uuid;

use crate::api::ParcelStatus as Status;
use crate::entity::{Cash, Parcel, cash_state};
use crate::errors::{cash_not_allowed, cash_not_found, is_refusal};
use crate::events::{CashChanged, CashSnapshot};
use crate::moves::{clean_again, lock_parcel};
use crate::permissions::{SHIPPING_CASH, SHIPPING_READ};
use crate::service::{ShippingService, UNIT, Who, next_version};
use crate::steps::status_of;
use crate::text::{self, AMOUNT_MAX};

const NOTE_MAX: usize = 500;
/// Mã `problem`: hãng báo một số khác với số đã ghi.
pub(crate) const REPORTED_TWICE: &str = "shipping.cash_reported_twice";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CashFilter {
    pub org_id: Option<Uuid>,
    pub state: Option<String>,
    pub parcel_id: Option<Uuid>,
    pub odd: bool,
}

fn row_of(parcel: &Parcel, expected: i64, now: Timestamp) -> Cash {
    Cash {
        id: Uuid::now_v7(),
        tenant_id: parcel.tenant_id,
        org_id: parcel.org_id,
        parcel_id: parcel.id,
        order_id: parcel.order_id,
        parcel_number: parcel.number.clone(),
        state: cash_state::OPEN.to_owned(),
        currency: parcel.currency.clone(),
        expected_minor: expected,
        collected_minor: None,
        other_minor: None,
        collected_at: None,
        payment_id: None,
        problem: None,
        odd: false,
        checked_by: None,
        checked_at: None,
        check_note: None,
        reported_by: None,
        reported_by_kind: None,
        created_at: now,
        updated_at: now,
    }
}

async fn save(transaction: &TenantTx, after: &Cash) -> Result<(), Error> {
    let update = transaction.update::<Cash>();
    let update = update
        .set(Cash::STATE, after.state.clone())
        .set(Cash::EXPECTED_MINOR, after.expected_minor)
        .set(Cash::COLLECTED_MINOR, after.collected_minor)
        .set(Cash::OTHER_MINOR, after.other_minor)
        .set(Cash::COLLECTED_AT, after.collected_at)
        .set(Cash::PAYMENT_ID, after.payment_id)
        .set(Cash::PROBLEM, after.problem.clone())
        .set(Cash::ODD, after.odd)
        .set(Cash::CHECKED_BY, after.checked_by)
        .set(Cash::CHECKED_AT, after.checked_at)
        .set(Cash::CHECK_NOTE, after.check_note.clone())
        .set(Cash::REPORTED_BY, after.reported_by)
        .set(Cash::REPORTED_BY_KIND, after.reported_by_kind.clone())
        .set(Cash::UPDATED_AT, after.updated_at);
    update.filter(Cash::ID.eq(after.id)).exec().await.map(drop)
}

/// Dòng tiền của kiện, đã khoá (kiện khoá trước nó).
pub(crate) async fn lock_of(transaction: &TenantTx, parcel: Uuid) -> Result<Option<Cash>, Error> {
    let find = transaction.find::<Cash>().filter(Cash::PARCEL_ID.eq(parcel));
    find.for_update().one().await
}

impl ShippingService {
    async fn cash_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: Option<&Cash>,
        after: &Cash,
    ) -> Result<(), Error> {
        let new = CashSnapshot::of(after);
        let change = match before {
            Some(before) => Change::updated(CashSnapshot::of(before), new),
            None => Change::created(new),
        };
        let subject = Some(format!("shipping.cash:{}", after.id));
        self.outbox.record(transaction, tenant, who.actor, subject, &CashChanged(change)).await
    }

    /// Dòng tiền của một kiện mới.
    pub(crate) async fn open_cash(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        parcel: &Parcel,
    ) -> Result<(), Error> {
        if parcel.cash_minor == 0 {
            return Ok(());
        }
        let row = row_of(parcel, parcel.cash_minor, parcel.created_at);
        transaction.insert(row.clone()).exec().await?;
        self.cash_event(transaction, tenant, who, None, &row).await
    }

    /// Số phải thu đổi trước khi hàng đi (người mua trả trước, cửa hàng bớt giá).
    pub(crate) async fn expect_cash(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        parcel: &Parcel,
    ) -> Result<(), Error> {
        let Some(before) = lock_of(transaction, parcel.id).await? else {
            return self.open_cash(transaction, tenant, who, parcel).await;
        };
        if ![cash_state::OPEN, cash_state::VOID].contains(&before.state.as_str()) {
            return Ok(());
        }
        let state = if parcel.cash_minor == 0 { cash_state::VOID } else { cash_state::OPEN };
        let after = Cash {
            state: state.to_owned(),
            expected_minor: parcel.cash_minor,
            updated_at: next_version(before.updated_at),
            ..before.clone()
        };
        save(transaction, &after).await?;
        self.cash_event(transaction, tenant, who, Some(&before), &after).await
    }

    /// Kiện không tới tay người mua: không thu gì nữa. Số đã thu thật thì vẫn còn đó.
    pub(crate) async fn void_cash(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        parcel: &Parcel,
    ) -> Result<(), Error> {
        let Some(before) = lock_of(transaction, parcel.id).await? else { return Ok(()) };
        if before.state != cash_state::OPEN {
            return Ok(());
        }
        let after = Cash {
            state: cash_state::VOID.to_owned(),
            updated_at: next_version(before.updated_at),
            ..before.clone()
        };
        save(transaction, &after).await?;
        self.cash_event(transaction, tenant, who, Some(&before), &after).await
    }

    /// Có người báo đã thu `collected` của kiện đang khoá. Lần báo đầu tiên thắng; báo lại đúng số đó thì không thêm gì, báo số khác thì đánh dấu để người xem.
    pub(crate) async fn report_cash(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        parcel: &Parcel,
        collected: i64,
        at: Timestamp,
    ) -> Result<(), Error> {
        let known = lock_of(transaction, parcel.id).await?;
        // "Tới giờ thu được 0 đồng" khi hàng chưa tới nơi là chưa thu, không phải là đã thu xong 0 đồng.
        if collected == 0 && who.user_id.is_none() && status_of(parcel) != Status::Delivered {
            return Ok(());
        }
        // Kiện không phải thu gì mà hãng báo 0 đồng thì không có gì để ghi.
        if known.is_none() && collected == 0 {
            return Ok(());
        }
        let fresh = known.is_none();
        let before = known.unwrap_or_else(|| row_of(parcel, 0, Timestamp::now()));
        let mut after = Cash { updated_at: next_version(before.updated_at), ..before.clone() };
        let waits = [cash_state::OPEN, cash_state::REFUSED, cash_state::VOID];
        if waits.contains(&before.state.as_str()) {
            // Hãng nhắc lại số đã bị đơn từ chối thì thôi; người ghi lại nó là vừa gỡ xong chỗ vướng ở đơn, nên thử lại.
            let refused_again = before.state == cash_state::REFUSED
                && before.collected_minor == Some(collected)
                && who.user_id.is_none();
            if refused_again {
                return Ok(());
            }
            let state = if collected > 0 { cash_state::TO_RECORD } else { cash_state::RECORDED };
            after.state = state.to_owned();
            after.collected_minor = Some(collected);
            after.collected_at = Some(at);
            after.reported_by = who.user_id;
            after.reported_by_kind = Some(who.kind.clone());
            // Đơn đã từ chối một số khác mà hãng báo: số mới vẫn được thử, nhưng hai số khác nhau thì phải có người hỏi hãng số nào đúng.
            let other = before.state == cash_state::REFUSED
                && before.collected_minor != Some(collected)
                && who.user_id.is_none();
            after.other_minor = before.collected_minor.filter(|_| other);
            after.problem = other.then(|| REPORTED_TWICE.to_owned());
            // Kiện đã huỷ, đã về hay mất thì đáng lẽ không thu đồng nào.
            let ends = [Status::Cancelled, Status::Returned, Status::Lost];
            let ended = ends.contains(&status_of(parcel));
            let wrong = collected != before.expected_minor || (ended && collected > 0);
            after.odd = other || wrong;
            (after.checked_at, after.checked_by, after.check_note) = (None, None, None);
        } else if before.collected_minor == Some(collected) {
            return Ok(());
        } else if before.checked_at.is_some() && before.other_minor == Some(collected) {
            // Người đối soát đã xem đúng chỗ lệch này rồi.
            return Ok(());
        } else {
            after.other_minor = Some(collected);
            (after.checked_at, after.checked_by, after.check_note) = (None, None, None);
            after.problem = Some(REPORTED_TWICE.to_owned());
            after.odd = true;
        }
        if fresh {
            transaction.insert(after.clone()).exec().await?;
            return self.cash_event(transaction, tenant, who, None, &after).await;
        }
        if after == (Cash { updated_at: after.updated_at, ..before.clone() }) {
            return Ok(());
        }
        save(transaction, &after).await?;
        self.cash_event(transaction, tenant, who, Some(&before), &after).await
    }

    /// Ghi vào đơn số tiền của kiện vừa được báo. Không được thì job làm tiếp: việc của kiện đã xong rồi.
    pub(crate) async fn post_cash_of(&self, tenant: &TenantContext, parcel: &Parcel) {
        let read = tenant.db().read_latest();
        let find = read.find::<Cash>().filter(Cash::PARCEL_ID.eq(parcel.id));
        let find = find.filter(Cash::STATE.eq(cash_state::TO_RECORD.to_owned()));
        let posted = match find.one().await {
            Ok(Some(row)) => self.post_cash(tenant, row.id).await.map(drop),
            Ok(None) => return,
            Err(error) => Err(error),
        };
        if let Err(error) = posted {
            tracing::warn!(code = error.code(), "cash of a parcel is recorded later");
        }
    }

    /// Ghi khoản `id` vào đơn. Đơn từ chối (nhân viên đã ghi tay chính tiền này, số vượt quá số còn nợ) thì khoản chờ người đối soát, không ghi chồng.
    pub(crate) async fn post_cash(&self, tenant: &TenantContext, id: Uuid) -> Result<Cash, Error> {
        let read = tenant.db().read_latest();
        let seen = read.find::<Cash>().filter(Cash::ID.eq(id)).one().await?;
        let seen = seen.ok_or_else(cash_not_found)?;
        let amount = seen.collected_minor.unwrap_or(0);
        if seen.state != cash_state::TO_RECORD || amount == 0 {
            return Ok(seen);
        }
        let kind = seen.reported_by_kind.clone().unwrap_or_default();
        let who = &Who::recorded(seen.reported_by, &kind);
        let currency = Currency::parse(&seen.currency).map_err(Error::internal)?;
        let (key, note) = (format!("shipping:{id}"), seen.parcel_number.clone());
        let cash = CollectedCash::new(&key, amount, currency).with_note(&note);
        let answer = self.orders.collected(tenant, who.actor, seen.order_id, cash).await;
        let (state, payment_id, problem) = match answer {
            Ok(payment) => (cash_state::RECORDED, Some(payment), None),
            Err(error) if is_refusal(&error) => {
                (cash_state::REFUSED, None, Some(error.code().to_owned()))
            }
            Err(error) => return Err(error),
        };
        let (problem, parcel) = (&problem, seen.parcel_id);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            lock_parcel(&transaction, parcel).await?;
            let before = lock_of(&transaction, parcel).await?.ok_or_else(cash_not_found)?;
            if before.state != cash_state::TO_RECORD {
                return Ok(before);
            }
            let after = Cash {
                state: state.to_owned(),
                payment_id,
                odd: before.odd || problem.is_some(),
                problem: problem.clone().or(before.problem.clone()),
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            save(&transaction, &after).await?;
            self.cash_event(&transaction, tenant, who, Some(&before), &after).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    pub(crate) async fn list_cash(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &CashFilter,
        page: &PageRequest,
    ) -> Result<Page<Cash>, Error> {
        let no_owner: Option<Col<Cash, Uuid>> = None;
        let mut wanted: Cond<Cash> = Cond::all();
        if let Some(org) = filter.org_id {
            wanted = wanted.with(Cash::ORG_ID.eq(org));
        }
        if let Some(state) = &filter.state {
            wanted = wanted.with(Cash::STATE.eq(state.clone()));
        }
        if let Some(parcel) = filter.parcel_id {
            wanted = wanted.with(Cash::PARCEL_ID.eq(parcel));
        }
        if filter.odd {
            wanted = wanted.with(Cash::ODD.eq(true));
        }
        let read = tenant.db().read_latest();
        let find = read.find::<Cash>();
        let find = find.filter(principal.scope(&SHIPPING_READ, Cash::ORG_ID, no_owner)?);
        find.filter(wanted).page(Cash::ID, page).await
    }

    pub(crate) async fn get_cash(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Cash, Error> {
        let read = tenant.db().read_latest();
        let row = read.find::<Cash>().filter(Cash::ID.eq(id)).one().await?;
        let row = row.ok_or_else(cash_not_found)?;
        scope::read(principal, &read, &SHIPPING_READ, row.org_id, cash_not_found).await?;
        Ok(row)
    }

    /// Nhân viên ghi số người giao đã thu: cho cửa hàng tự giao, hay hãng không tự báo.
    pub(crate) async fn record_cash(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        collected: i64,
        at: Option<Timestamp>,
    ) -> Result<Cash, Error> {
        let now = Timestamp::now();
        let mut problems = Vec::new();
        text::range("collected_minor", collected, 0, AMOUNT_MAX, &mut problems);
        if at.is_some_and(|at| at > now) {
            problems.push(FieldError::new("at", "future", "must not be in the future"));
        }
        text::finish(problems)?;
        let seen = self.get_cash(tenant, principal, id).await?;
        if collected > 0 && !self.order_of(tenant, seen.order_id).await?.cash_allowed {
            return Err(cash_not_allowed());
        }
        let who = &Who::staff(principal);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let parcel = lock_parcel(&transaction, seen.parcel_id).await?;
            let hidden = cash_not_found;
            let org = parcel.org_id;
            UNIT.require_write_at(principal, &transaction, &SHIPPING_CASH, org, hidden).await?;
            let before = lock_of(&transaction, parcel.id).await?.ok_or_else(cash_not_found)?;
            let known = before.collected_minor == Some(collected);
            let done = [cash_state::RECORDED, cash_state::TO_RECORD];
            if done.contains(&before.state.as_str()) && !known {
                return Err(Error::conflict(
                    "shipping.cash_already_recorded",
                    "Cash of this parcel is already recorded with another amount. If that was wrong, reverse the payment in the order and record the right one there.",
                ));
            }
            if parcel.picked_up_at.is_none() {
                return Err(crate::errors::wrong_status(&parcel));
            }
            let at = at.unwrap_or(now);
            self.report_cash(&transaction, tenant, who, &parcel, collected, at).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        self.post_cash(tenant, id).await
    }

    /// Người đối soát đã xem chỗ lệch: thôi nhắc nữa. Không đổi con số nào.
    pub(crate) async fn check_cash(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        note: &str,
        expected: Option<Timestamp>,
    ) -> Result<Cash, Error> {
        let mut problems = Vec::new();
        let note = &text::line("note", note, NOTE_MAX, &mut problems);
        text::finish(problems)?;
        let seen = self.get_cash(tenant, principal, id).await?;
        let who = &Who::staff(principal);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let parcel = lock_parcel(&transaction, seen.parcel_id).await?;
            let hidden = cash_not_found;
            let org = parcel.org_id;
            UNIT.require_write_at(principal, &transaction, &SHIPPING_CASH, org, hidden).await?;
            let before = lock_of(&transaction, parcel.id).await?.ok_or_else(cash_not_found)?;
            if expected.is_some_and(|expected| expected != before.updated_at) {
                return Err(version::changed());
            }
            let after = Cash {
                odd: false,
                checked_by: who.user_id,
                checked_at: Some(Timestamp::now()),
                check_note: Some(note.clone()),
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            save(&transaction, &after).await?;
            clean_again(&transaction, parcel.id).await?;
            self.cash_event(&transaction, tenant, who, Some(&before), &after).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }
}
