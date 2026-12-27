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
use crate::steps::{REASONS, is_over, status_of};
use crate::text::{AMOUNT_MAX, foreign, tracking_key};
use crate::webhooks::homes_of;

const PLACE_MAX: usize = 200;
pub(crate) const EVENT_MAX: usize = 200;
/// Tin về một mã chưa ai biết (hãng báo trước cả khi trả lời lệnh đặt) chờ chừng này rồi thôi.
const UNKNOWN_DAYS: i64 = 3;
/// Mã `problem` của một tin không kiện nào nhận.
pub(crate) const UNKNOWN: &str = "shipping.tracking_code_unknown";

/// Kiện nào mang mã của một tin. Xét lần lượt ([`Wanted::ALL`]) và ở MỌI khách trước khi sang mức sau, nên mã thật luôn thắng mã gõ nhầm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wanted {
    /// Mã do chính hãng trả lời.
    Given,
    /// Mã người gõ, kiện chưa huỷ.
    Typed,
    /// Mã người gõ ở kiện đã huỷ: không ai khác nhận mã đó nên hãng đang nói về nó.
    Gone,
}

impl Wanted {
    pub(crate) const ALL: [Wanted; 3] = [Wanted::Given, Wanted::Typed, Wanted::Gone];
}

/// Khách đã làm gì với một tin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Taken {
    /// Không có kiện như thế.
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
    /// Kiện mà bên nắm tài khoản của các khách `homes` ở hãng `carrier` nói tới bằng mã này; khách đứng trước được tìm trước.
    pub(crate) async fn parcel_booked(
        &self,
        tenant: &TenantContext,
        carrier: &str,
        homes: &[Uuid],
        key: &str,
        wanted: Wanted,
    ) -> Result<Option<Parcel>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Parcel>().filter(Parcel::TRACKING_KEY.eq(Some(key.to_owned())));
        let find = find.filter(Parcel::CARRIER.eq(Some(carrier.to_owned())));
        let find = find.filter(Parcel::CODE_GIVEN.eq(wanted == Wanted::Given));
        // Hãng đã nói mã đó là của kiện khác, có thể đang ở một khách không hỏi được lúc này.
        let find = find.filter(Parcel::CODE_LOST.eq(false));
        let accounts = homes.iter().copied().map(Some);
        let mut rows = find.filter(Parcel::BOOKED_IN.is_in(accounts)).all().await?;
        if wanted != Wanted::Given {
            let gone = wanted == Wanted::Gone;
            rows.retain(|row| (status_of(row) == Status::Cancelled) == gone);
        }
        let of = |home: &Uuid| {
            let mine = rows.iter().filter(|row| row.booked_in == Some(*home));
            mine.max_by_key(|row| (!is_over(row), row.id))
        };
        Ok(homes.iter().find_map(of).cloned())
    }

    /// Đưa tin `said` tới kiện như `wanted` ở khách `tenant`, nếu có. `homes`: những khách mà bên gửi nắm tài khoản, khách ghi trong địa chỉ đứng đầu.
    pub(crate) async fn receive(
        &self,
        tenant: &TenantContext,
        carrier: &str,
        homes: &[Uuid],
        said: &CarrierUpdate,
        wanted: Wanted,
    ) -> Result<Taken, Error> {
        let key = tracking_key(&said.tracking_code);
        let found = self.parcel_booked(tenant, carrier, homes, &key, wanted).await?;
        let Some(parcel) = found else { return Ok(Taken::No) };
        self.record(tenant, carrier, homes, said, Some(parcel)).await
    }

    /// Giữ tin ở khách nắm tài khoản, khi chưa kiện nào nhận được nó: job đưa đi sau ([`Self::work_or_forward`]).
    pub(crate) async fn keep(
        &self,
        tenant: &TenantContext,
        carrier: &str,
        homes: &[Uuid],
        said: &CarrierUpdate,
    ) -> Result<Taken, Error> {
        self.record(tenant, carrier, homes, said, None).await
    }

    /// Ghi tin lại trước, rồi làm theo nó cho `parcel`.
    async fn record(
        &self,
        tenant: &TenantContext,
        carrier: &str,
        homes: &[Uuid],
        said: &CarrierUpdate,
        parcel: Option<Parcel>,
    ) -> Result<Taken, Error> {
        let key = tracking_key(&said.tracking_code);
        let event = said.event_id.trim();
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
        let (row, parcel_id) = (&row, parcel.as_ref().map(|parcel| parcel.id));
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
                // Tin đang chờ mà nay có kiện mang mã của nó: từ đây nó là tin của kiện này, làm chưa được thì lượt sau làm. Tin đã bỏ vì không ai biết mã mà hãng gửi lại thì cũng vậy: chưa ai
                // từng làm theo nó. Tin đã làm, hay đã bị từ chối vì lẽ khác, thì để yên.
                let waiting = known.state == update_state::WAITING;
                let dropped = known.state == update_state::REFUSED
                    && known.problem.as_deref() == Some(UNKNOWN);
                let news = dropped || (waiting && known.parcel_id != parcel_id);
                if let Some(parcel) = parcel_id.filter(|_| news) {
                    let update = transaction.update::<Update>();
                    let update = update
                        .set(Update::PARCEL_ID, Some(parcel))
                        .set(Update::ORG_ID, row.org_id)
                        .set(Update::STATE, update_state::WAITING.to_owned())
                        .set(Update::PROBLEM, None)
                        .set(Update::DONE_AT, None);
                    let update = update.filter(Update::ID.eq(known.id));
                    update.filter(Update::STATE.eq(known.state.clone())).exec().await?;
                    transaction.commit().await?;
                }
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
        let worked = match parcel {
            Some(parcel) => self.work_for(tenant, id, Some(parcel)).await,
            None => Ok(()),
        };
        if let Err(error) = worked {
            tracing::warn!(code = error.code(), "an update of a parcel is worked on later");
        }
        Ok(Taken::Done)
    }

    /// Làm theo cập nhật `id`, nếu nó còn chờ và đã biết nó nói về kiện nào.
    pub(crate) async fn work_on(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        self.work_for(tenant, id, None).await
    }

    /// `found`: kiện vừa tìm thấy cho tin đó.
    async fn work_for(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        found: Option<Parcel>,
    ) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Update>().filter(Update::ID.eq(id));
        let Some(row) = find.one().await? else { return Ok(()) };
        if row.state != update_state::WAITING {
            return Ok(());
        }
        let bound = match row.parcel_id {
            Some(parcel) if found.is_none() => self.still_of(tenant, &row, parcel).await?,
            _ => None,
        };
        let parcel = match found.or(bound) {
            Some(parcel) => Some(parcel),
            // Hãng vừa trả lời lệnh đặt: tin về mã đó đã tới trước. Mã người gõ thì phải hỏi mọi khách trước đã.
            None => {
                let (homes, code) = (homes_for(tenant, &row).await?, &row.tracking_key);
                let given = Wanted::Given;
                self.parcel_booked(tenant, &row.source, &homes, code, given).await?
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

    /// Kiện mà tin đang chờ này đã được gắn vào, nếu tin vẫn là của nó. Trong lúc chờ, người ta có thể đã sửa mã gõ nhầm, hay hãng đã nói mã đó là của kiện khác: tin theo MÃ, nên khi đó gỡ ra
    /// để tìm lại từ đầu.
    async fn still_of(
        &self,
        tenant: &TenantContext,
        row: &Update,
        parcel: Uuid,
    ) -> Result<Option<Parcel>, Error> {
        let parcel = self.read_parcel(tenant, parcel).await?;
        // Dòng của file nhập nêu đích danh kiện, không phải nêu mã. Kiện đã huỷ thì nhả mã người gõ ra.
        let holds = parcel.code_given || status_of(&parcel) != Status::Cancelled;
        let named = parcel.tracking_key.as_deref() == Some(row.tracking_key.as_str());
        if row.source == IMPORT || (named && holds && !parcel.code_lost) {
            return Ok(Some(parcel));
        }
        let (parcel, root) = (parcel.id, scope::root(tenant));
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<Update>();
            let update = update.set(Update::PARCEL_ID, None).set(Update::ORG_ID, root);
            let update = update.filter(Update::ID.eq(row.id));
            let update = update.filter(Update::STATE.eq(update_state::WAITING.to_owned()));
            update.filter(Update::PARCEL_ID.eq(Some(parcel))).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        Ok(None)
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
        let homes = homes_for(tenant, &row).await?;
        // Chỉ bên nắm tài khoản mới nói được về kiện ở khách khác.
        let mut blocked = false;
        if holds(tenant, row.home).await? {
            let said = &said_again(&row);
            let spread = self.spread(&row.source, &homes, vec![said]).await?;
            if spread.left.is_empty() && spread.held.is_empty() {
                // Sang một dòng khác (ở khách kia, hay của tài khoản kia) thì dòng này xong; nếu kiện là của chính dòng này thì nó tự đóng khi làm được.
                let read = tenant.db().read_latest();
                let mine = read.find::<Update>().filter(Update::ID.eq(id));
                let taken = mine.filter(Update::PARCEL_ID.is_not_null()).exists().await?;
                if taken {
                    return Ok(());
                }
                return self.close_update(tenant, &row, None, update_state::APPLIED, None).await;
            }
            blocked = spread.blocked || !spread.held.is_empty();
        }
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

/// Khách này có nắm tài khoản của `home` ở hãng không.
async fn holds(tenant: &TenantContext, home: Uuid) -> Result<bool, Error> {
    Ok(home == tenant.id().as_uuid() || homes_of(tenant).await?.contains(&home))
}

/// Tài khoản mà một tin đang chờ nói được. Nhận ở chính khách này thì chữ ký đã kiểm bằng khoá của nó: mọi tài khoản nó nắm. Nhận ở khách khác rồi sang đây theo lượt gộp thì chữ ký là của khoá cũ: chỉ
/// tài khoản cũ đó.
async fn homes_for(tenant: &TenantContext, row: &Update) -> Result<Vec<Uuid>, Error> {
    let own = tenant.id().as_uuid();
    let mut homes = vec![row.home];
    if row.space == own {
        homes.push(own);
        homes.extend(homes_of(tenant).await?);
    }
    Ok(homes)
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
