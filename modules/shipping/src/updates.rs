//! Hộp cập nhật: điều hãng báo, hay một dòng của file nhập. Ghi lại TRƯỚC (một tin một dòng, theo khoá của tin), rồi mới làm theo; nên nhận hai lần vẫn là một, sai thứ tự vẫn ra đúng
//! trạng thái (`steps.rs`), và máy chủ dừng giữa chừng thì job làm nốt.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Queries as _, TenantKey, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use modules_common::scope;
use uuid::Uuid;

use crate::api::{CarrierUpdate, ParcelStatus as Status};
use crate::carriers::IMPORT;
use crate::entity::{Parcel, Update, update_state};
use crate::errors::is_refusal;
use crate::moves::{Outcome, Right, Step, lock_parcel};
use crate::people::UPDATE_DAYS;
use crate::permissions::SHIPPING_READ;
use crate::service::{CARRIER, ShippingService, Who, micros};
use crate::steps::{REASONS, is_over};
use crate::text::{AMOUNT_MAX, foreign, tracking_key};
use crate::webhooks::homes_of;

const PLACE_MAX: usize = 200;
pub(crate) const EVENT_MAX: usize = 200;
/// Tin về một mã chưa ai biết (hãng báo trước cả khi trả lời lệnh đặt) chờ chừng này rồi thôi.
const UNKNOWN_DAYS: i64 = 3;
/// Mã `problem` của một tin không kiện nào nhận.
pub(crate) const UNKNOWN: &str = "shipping.tracking_code_unknown";

/// Khách này nhận một tin khi nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wanted {
    /// Có kiện mang mã đó do chính hãng trả lời.
    Given,
    /// Có kiện mang mã đó, kể cả người gõ.
    Known,
    /// Luôn giữ lại, chờ có kiện mang mã đó.
    Any,
}

/// Khách đã làm gì với một tin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Taken {
    /// Không có kiện như [`Wanted`] đòi.
    No,
    /// Đã ghi lại.
    Done,
    /// Kiện ở đây, nhưng khách đang chỉ đọc.
    Held,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UpdateFilter {
    pub org_id: Option<Uuid>,
    pub state: Option<String>,
    pub parcel_id: Option<Uuid>,
}

impl ShippingService {
    /// Kiện có mã do hãng trả lời thắng kiện có mã người gõ. Kiện mà bên nắm tài khoản của các khách `homes` ở hãng `carrier` nói tới bằng mã này; khách đứng trước được tìm trước.
    async fn parcel_booked(
        &self,
        tenant: &TenantContext,
        carrier: &str,
        homes: &[Uuid],
        key: &str,
    ) -> Result<Option<Parcel>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Parcel>().filter(Parcel::TRACKING_KEY.eq(Some(key.to_owned())));
        let find = find.filter(Parcel::CARRIER.eq(Some(carrier.to_owned())));
        let wanted = homes.iter().copied().map(Some);
        let rows = find.filter(Parcel::BOOKED_IN.is_in(wanted)).all().await?;
        // Mã hãng trả thắng mã người gõ; giữa các mã người gõ thì kiện còn đi, rồi kiện mới nhất.
        let rank = |row: &&Parcel| (row.code_given, !is_over(row), row.id);
        let of = |home: &Uuid, given: bool| {
            let mine = |row: &&Parcel| row.booked_in == Some(*home) && row.code_given == given;
            rows.iter().filter(mine).max_by_key(rank)
        };
        let find = |given: bool| homes.iter().find_map(|home| of(home, given));
        Ok(find(true).or_else(|| find(false)).cloned())
    }

    /// Nhận tin `said` của hãng tại khách `tenant`. `homes`: những khách mà bên gửi nắm tài khoản, khách ghi trong địa chỉ đứng đầu. Xem [`Taken`].
    pub(crate) async fn receive(
        &self,
        tenant: &TenantContext,
        carrier: &str,
        homes: &[Uuid],
        said: &CarrierUpdate,
        wanted: Wanted,
    ) -> Result<Taken, Error> {
        let key = tracking_key(&said.tracking_code);
        let event = said.event_id.trim();
        let parcel = self.parcel_booked(tenant, carrier, homes, &key).await?;
        let mine = match wanted {
            Wanted::Given => parcel.as_ref().is_some_and(|parcel| parcel.code_given),
            Wanted::Known => parcel.is_some(),
            Wanted::Any => true,
        };
        if !mine {
            return Ok(Taken::No);
        }
        match self.directory.ensure_writable(tenant).await {
            Err(error) if is_refusal(&error) || error.code() == "tenant_read_only" => {
                return Ok(Taken::Held);
            }
            other => other?,
        }
        let now = Timestamp::now();
        // Giờ của hãng lệch về tương lai (hay ghi nhầm múi giờ) thì lấy lúc nhận: chuyện đã báo thì đã xảy ra.
        let happened_at = micros(said.at.min(now));
        let row = Update {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: parcel.as_ref().map_or_else(|| scope::root(tenant), |parcel| parcel.org_id),
            space: tenant.id().as_uuid(),
            home: parcel
                .as_ref()
                .and_then(|parcel| parcel.booked_in)
                .or_else(|| homes.first().copied())
                .unwrap_or_else(|| tenant.id().as_uuid()),
            source: carrier.to_owned(),
            event_key: event.to_owned(),
            parcel_id: parcel.as_ref().map(|parcel| parcel.id),
            tracking_key: key.clone(),
            status: said.status.map(|status| status.as_str().to_owned()),
            happened_at,
            reason: reason_of(said),
            place: foreign(said.place.as_deref(), PLACE_MAX),
            collected_minor: said.collected_minor.filter(|sum| (0..=AMOUNT_MAX).contains(sum)),
            restock: None,
            note: None,
            state: update_state::WAITING.to_owned(),
            problem: None,
            created_by: None,
            created_by_kind: CARRIER.to_owned(),
            created_at: now,
            done_at: None,
        };
        let (row, parcel_id) = (&row, parcel.map(|parcel| parcel.id));
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            // Khoá kiện trước: kiện vừa sang khách khác thì lệnh này không để lại dòng nào mồ côi.
            if let Some(parcel) = parcel_id {
                lock_parcel(&transaction, parcel).await?;
            }
            let find = transaction.find::<Update>();
            let find = find.filter(Update::EVENT_KEY.eq(row.event_key.clone()));
            // Không xét `space`: hai khách đã gộp có thể mỗi bên từng nhận tin này. Có xét `home`: hai tài khoản ở hãng có thể trùng cả mã tin lẫn mã vận đơn.
            let find = find.filter(Update::SOURCE.eq(row.source.clone()));
            let find = find.filter(Update::HOME.eq(row.home));
            let known =
                find.filter(Update::TRACKING_KEY.eq(row.tracking_key.clone())).one().await?;
            if let Some(known) = known {
                return Ok(known.id);
            }
            transaction.insert(row.clone()).exec().await?;
            transaction.commit().await?;
            Ok(row.id)
        };
        let id = match tenant.db().write_with_retry(work).await {
            Ok(id) => id,
            // Hai máy chủ nhận cùng một tin cùng lúc: bên kia đã ghi và đang làm.
            Err(error) if is_unique_violation(&error) => return Ok(Taken::Done),
            Err(error) => return Err(error),
        };
        // Đã ghi lại rồi nên hỏng ở đây không phải lỗi của hãng: job làm tiếp.
        if let Err(error) = self.work_on(tenant, id).await {
            tracing::warn!(code = error.code(), "an update of a parcel is worked on later");
        }
        Ok(Taken::Done)
    }

    /// Làm theo cập nhật `id`, nếu nó còn chờ.
    pub(crate) async fn work_on(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Update>().filter(Update::ID.eq(id));
        let Some(row) = find.one().await? else { return Ok(()) };
        if row.state != update_state::WAITING {
            return Ok(());
        }
        let parcel = match row.parcel_id {
            Some(parcel) => Some(self.read_parcel(tenant, parcel).await?),
            None => {
                let homes = homes_for(tenant, row.home).await?;
                self.parcel_booked(tenant, &row.source, &homes, &row.tracking_key).await?
            }
        };
        let Some(parcel) = parcel else { return Ok(()) };
        let who = Who::recorded(row.created_by, &row.created_by_kind);
        let answer = self.follow_update(tenant, &who, &parcel, &row).await;
        let (state, problem) = match answer {
            Ok(Outcome::Late) => (update_state::LATE, None),
            Ok(_) => (update_state::APPLIED, None),
            Err(error) if is_refusal(&error) && error.code() != "shipping.parcel_busy" => {
                (update_state::REFUSED, Some(error.code().to_owned()))
            }
            Err(error) => return Err(error),
        };
        self.close_update(tenant, &row, Some(&parcel), state, problem.as_deref()).await
    }

    /// Việc của job với tin `id` đang chờ: làm theo nó, hay đưa nó tới khách đang giữ kiện (khách đó vừa hết tạm nghỉ, vừa hết chỉ đọc), hay thôi chờ.
    pub(crate) async fn work_or_forward(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        self.work_on(tenant, id).await?;
        let read = tenant.db().read_latest();
        let find = read.find::<Update>().filter(Update::ID.eq(id));
        let find = find.filter(Update::STATE.eq(update_state::WAITING.to_owned()));
        let Some(row) = find.filter(Update::PARCEL_ID.is_null()).one().await? else {
            return Ok(());
        };
        let homes = homes_for(tenant, row.home).await?;
        // Chỉ bên nắm tài khoản mới nói được về kiện ở khách khác.
        let blocked = if homes.contains(&tenant.id().as_uuid()) {
            let said = &said_again(&row);
            let mut spread = self.spread(&row.source, &homes, vec![said], Wanted::Given).await?;
            if !spread.left.is_empty() {
                let blocked = spread.blocked;
                spread = self.spread(&row.source, &homes, spread.left, Wanted::Known).await?;
                spread.blocked |= blocked;
            }
            if spread.left.is_empty() && spread.held.is_empty() {
                return self.close_update(tenant, &row, None, update_state::APPLIED, None).await;
            }
            spread.blocked || !spread.held.is_empty()
        } else {
            false
        };
        let days = if blocked { UPDATE_DAYS } else { UNKNOWN_DAYS };
        if row.created_at < Timestamp::now() - Duration::from_days(days) {
            self.close_update(tenant, &row, None, update_state::REFUSED, Some(UNKNOWN)).await?;
        }
        Ok(())
    }

    async fn follow_update(
        &self,
        tenant: &TenantContext,
        who: &Who,
        parcel: &Parcel,
        row: &Update,
    ) -> Result<Outcome, Error> {
        let status = row.status.as_deref().and_then(Status::parse);
        // Hãng nói "chờ lấy", "đã huỷ" thì không phải là một bước: huỷ kiện là lệnh của cửa hàng.
        let silent = [Status::Waiting, Status::Ready, Status::Cancelled];
        let status = status.filter(|status| row.source == IMPORT || !silent.contains(status));
        let Some(status) = status else {
            if let Some(collected) = row.collected_minor {
                self.told_cash(tenant, who, parcel.id, collected, row.happened_at).await?;
                return Ok(Outcome::Moved);
            }
            return Ok(Outcome::Same);
        };
        let step = Step {
            reason: row.reason.clone(),
            place: row.place.clone(),
            note: row.note.clone(),
            collected_minor: row.collected_minor,
            restock: row.restock,
            strict: row.source == IMPORT,
            ..Step::new(status, row.happened_at)
        };
        let (_, outcome) = self.advance(tenant, who, Right::System, parcel.id, &step).await?;
        Ok(outcome)
    }

    /// Hãng chỉ báo tiền đã thu, không báo kiện đi đâu.
    async fn told_cash(
        &self,
        tenant: &TenantContext,
        who: &Who,
        parcel: Uuid,
        collected: i64,
        at: Timestamp,
    ) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let parcel = lock_parcel(&transaction, parcel).await?;
            self.report_cash(&transaction, tenant, who, &parcel, collected, at).await?;
            transaction.commit().await?;
            Ok(parcel)
        };
        let parcel = tenant.db().write_with_retry(work).await?;
        self.post_cash_of(tenant, &parcel).await;
        Ok(())
    }

    async fn close_update(
        &self,
        tenant: &TenantContext,
        row: &Update,
        parcel: Option<&Parcel>,
        state: &str,
        problem: Option<&str>,
    ) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let mut update = transaction.update::<Update>();
            update = update
                .set(Update::STATE, state.to_owned())
                .set(Update::PROBLEM, problem.map(str::to_owned))
                .set(Update::DONE_AT, Some(Timestamp::now()));
            if let Some(parcel) = parcel {
                update = update.set(Update::PARCEL_ID, Some(parcel.id));
                update = update.set(Update::ORG_ID, parcel.org_id);
            }
            let waiting = Update::STATE.eq(update_state::WAITING.to_owned());
            update.filter(Update::ID.eq(row.id)).filter(waiting).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Làm nốt mọi tin đang chờ về mã `key`, cũ trước. Lỗi thì job làm tiếp.
    pub(crate) async fn work_waiting(&self, tenant: &TenantContext, key: &str) {
        let read = tenant.db().read_latest();
        let find = read.find::<Update>().filter(Update::TRACKING_KEY.eq(key.to_owned()));
        let find = find.filter(Update::STATE.eq(update_state::WAITING.to_owned()));
        let rows = find.order_asc(Update::HAPPENED_AT).limit(100).all().await;
        let worked = match rows {
            Ok(rows) => {
                let mut last = Ok(());
                for row in rows {
                    last = last.and(self.work_on(tenant, row.id).await);
                }
                last
            }
            Err(error) => Err(error),
        };
        if let Err(error) = worked {
            tracing::warn!(code = error.code(), "waiting updates of a parcel are worked on later");
        }
    }

    pub(crate) async fn list_updates(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &UpdateFilter,
        page: &PageRequest,
    ) -> Result<Page<Update>, Error> {
        let no_owner: Option<Col<Update, Uuid>> = None;
        let mut wanted: Cond<Update> = Cond::all();
        if let Some(org) = filter.org_id {
            wanted = wanted.with(Update::ORG_ID.eq(org));
        }
        if let Some(state) = &filter.state {
            wanted = wanted.with(Update::STATE.eq(state.clone()));
        }
        if let Some(parcel) = filter.parcel_id {
            wanted = wanted.with(Update::PARCEL_ID.eq(Some(parcel)));
        }
        let read = tenant.db().read_latest();
        let find = read.find::<Update>();
        let find = find.filter(principal.scope(&SHIPPING_READ, Update::ORG_ID, no_owner)?);
        find.filter(wanted).page(Update::ID, page).await
    }
}

/// Tài khoản mà một tin của `home`, đang nằm ở khách này, nói được: mọi tài khoản khách này nắm nếu `home` là một trong số đó, không thì chỉ `home`.
async fn homes_for(tenant: &TenantContext, home: Uuid) -> Result<Vec<Uuid>, Error> {
    let mut held = homes_of(tenant).await?;
    held.push(tenant.id().as_uuid());
    let more = if held.contains(&home) { held } else { Vec::new() };
    Ok(std::iter::once(home).chain(more).collect())
}

/// Tin đã ghi lại, như lúc hãng nói.
fn said_again(row: &Update) -> CarrierUpdate {
    let (event, code) = (row.event_key.clone(), row.tracking_key.clone());
    let mut said = CarrierUpdate::cash(event, code, 0, row.happened_at);
    said.status = row.status.as_deref().and_then(Status::parse);
    said.reason.clone_from(&row.reason);
    said.place.clone_from(&row.place);
    said.collected_minor = row.collected_minor;
    said
}

/// Lý do giao hỏng, theo bảng của module.
fn reason_of(said: &CarrierUpdate) -> Option<String> {
    if said.status != Some(Status::Failed) {
        return None;
    }
    let known = said.reason.as_deref().filter(|reason| REASONS.contains(reason));
    Some(known.unwrap_or("other").to_owned())
}
