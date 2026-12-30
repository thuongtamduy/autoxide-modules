//! Hộp cập nhật: điều hãng báo, hay một dòng của file nhập. Ghi lại TRƯỚC (một tin một dòng, theo khoá của tin), rồi mới làm theo; nên nhận hai lần vẫn là một, sai thứ tự vẫn ra đúng
//! trạng thái (`steps.rs`), và máy chủ dừng giữa chừng thì job làm nốt.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use modules_common::scope;
use uuid::Uuid;

use crate::api::{CarrierUpdate, ParcelStatus as Status};
use crate::carriers::IMPORT;
use crate::entity::{Parcel, Update, update_state};
use crate::errors::{busy, is_refusal};
use crate::moves::{Outcome, Right, Step, lock_parcel};
use crate::people::UPDATE_DAYS;
use crate::permissions::SHIPPING_READ;
use crate::service::{CARRIER, ShippingService, Who, micros};
use crate::steps::{REASONS, is_over};
use crate::text::{AMOUNT_MAX, foreign, tracking_key};
use crate::webhooks::Followed;

const PLACE_MAX: usize = 200;
pub(crate) const EVENT_MAX: usize = 200;
/// Tin về một mã chưa ai biết (hãng báo trước cả khi trả lời lệnh đặt) chờ chừng này rồi thôi.
const UNKNOWN_DAYS: i64 = 3;
/// Tin chưa biết của kiện nào mà chờ quá chừng này thì báo cửa hàng, và đếm vào số liệu tổng quan: có thể là tiền đã thu mà chưa vào đơn nào.
const UNDECIDED_SHOWN: Duration = Duration::from_days(1);
/// Mã `problem` của một tin không kiện nào nhận.
pub(crate) const UNKNOWN: &str = "shipping.tracking_code_unknown";
/// Chưa biết chắc tin nói về kiện nào: hai đơn cùng mang mã đó, hay chuyện xảy ra trước khi kiện được lập. Ghi ngay khi bắt đầu chờ, để người xem thấy.
const UNDECIDED: &str = "shipping.update_undecided";
/// Tin kể chuyện cũ hơn sổ tin: không còn biết nó đã làm chưa, nên người xem phải quyết.
const TOO_OLD: &str = "shipping.update_too_old";
/// Hãng báo một số tiền không có thật (âm, quá lớn): phần còn lại của tin vẫn làm, còn tiền thì người phải hỏi hãng.
const AMOUNT_UNREADABLE: &str = "shipping.update_amount_unreadable";

/// Có người đang chờ lệnh đặt vận đơn: làm các tin đang chờ mã của nó lâu nhất chừng này, phần còn lại để job.
const WORK_WAIT: std::time::Duration = std::time::Duration::from_secs(4);

/// Kiện nào mang mã của một tin. Xét lần lượt ([`Wanted::ALL`]), nên mã thật luôn thắng mã gõ nhầm.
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

/// Lúc chuyện trong tin xảy ra thì kiện đã xong quá lâu để hãng còn nói về nó. So với lúc đó, không với lúc đang làm: tin chờ bao lâu thì câu trả lời cũng không đổi.
pub(crate) fn is_past(parcel: &Parcel, said: &CarrierUpdate) -> bool {
    let old = said.at.min(Timestamp::now()) - Duration::from_days(UPDATE_DAYS);
    is_over(parcel) && parcel.closed_at.is_some_and(|at| at < old)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UpdateFilter {
    pub org_id: Option<Uuid>,
    pub state: Option<String>,
    pub parcel_id: Option<Uuid>,
    /// Chỉ những tin cần người xem.
    pub problem: bool,
}

impl ShippingService {
    /// Dòng của chính tin `said` mà module đã bắt tay làm cho một kiện.
    pub(crate) async fn begun(
        &self,
        tenant: &TenantContext,
        carrier: &str,
        said: &CarrierUpdate,
    ) -> Result<Option<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Update>().filter(of_message(carrier, said));
        let rows = find.filter(Update::PARCEL_ID.is_not_null()).order_asc(Update::ID).all().await?;
        Ok(rows.into_iter().find(|row| says(row, said)).map(|row| row.id))
    }

    /// Lúc bỏ tin `said` vì không biết nó của kiện nào. Hãng gửi lại đúng tin đó thì là nhờ xét lại, không phải là gửi trùng. `None`: tin mới, đang chờ, hay đã làm.
    pub(crate) async fn asked_again(
        &self,
        tenant: &TenantContext,
        carrier: &str,
        said: &CarrierUpdate,
    ) -> Result<Option<i64>, Error> {
        let read = tenant.db().read_latest();
        let mut known = read.find::<Update>().filter(of_message(carrier, said)).all().await?;
        known.retain(|known| says(known, said));
        let first = known.into_iter().min_by_key(|known| (rank(known), known.id));
        let first = first.filter(|known| rank(known) == Rank::Dropped);
        Ok(first.and_then(|known| known.done_at).map(|at| at.as_unix_micros()))
    }

    /// Làm nốt cập nhật `id`, nếu nó còn chờ và đã gắn vào một kiện.
    pub(crate) async fn work_on(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        self.work_for(tenant, id, None).await
    }

    /// Làm theo cập nhật `id` nếu nó còn chờ. `found`: kiện vừa tìm thấy cho nó.
    pub(crate) async fn work_for(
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
        let parcel = match (row.parcel_id, found) {
            // Đã bắt tay làm cho kiện này thì làm nốt ở đúng kiện đó, dù mã của nó nay đã sửa.
            (Some(parcel), _) => self.read_parcel(tenant, parcel).await?,
            (None, Some(parcel)) => parcel,
            (None, None) => return Ok(()),
        };
        let who = Who::recorded(row.created_by, &row.created_by_kind);
        let answer = self.follow_update(tenant, &who, &parcel, &row).await;
        let (state, problem) = match answer {
            // Tin chỉ báo tiền mà số tiền không đọc được thì chưa làm được gì cả.
            Ok(_) if unreadable(&row) && row.status.is_none() => (update_state::REFUSED, None),
            Ok(Outcome::Late) => (update_state::LATE, None),
            Ok(_) => (update_state::APPLIED, None),
            Err(error) if is_refusal(&error) && error.code() != "shipping.parcel_busy" => {
                (update_state::REFUSED, Some(error.code().to_owned()))
            }
            Err(error) => return Err(error),
        };
        // Có một số tiền phải hỏi hãng thì điều đó nói trước: việc bị từ chối đã thấy ở `state`.
        let problem = if unreadable(&row) { Some(AMOUNT_UNREADABLE.to_owned()) } else { problem };
        self.close_update(tenant, &row, Some(&parcel), state, problem.as_deref()).await
    }

    /// Việc của job với tin `id` đang chờ: làm theo nó, tìm kiện cho nó, hay thôi chờ.
    pub(crate) async fn work_or_wait(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        self.work_on(tenant, id).await?;
        let read = tenant.db().read_latest();
        let find = read.find::<Update>().filter(Update::ID.eq(id));
        let find = find.filter(Update::STATE.eq(update_state::WAITING.to_owned()));
        let Some(row) = find.filter(Update::PARCEL_ID.is_null()).one().await? else {
            return Ok(());
        };
        let (days, why) = match self.follow_message(tenant, &row).await? {
            // Kiện là của chính dòng này thì nó tự đóng khi làm được.
            Followed::By(done) if done == id => return Ok(()),
            // Dòng khác của cùng một tin đã làm nó: dòng này xong.
            Followed::By(_) => {
                return self.close_update(tenant, &row, None, update_state::APPLIED, None).await;
            }
            Followed::Old => (0, TOO_OLD),
            Followed::Undecided => (UPDATE_DAYS, UNDECIDED),
            Followed::Nowhere => (UNKNOWN_DAYS, UNKNOWN),
        };
        // Tin có tiền thì chỉ bỏ sau khi cửa hàng đã được báo: máy chủ dừng lâu hơn hạn chờ thì lượt đầu tiên không được bỏ nó trong im lặng.
        let cash = row.collected_minor.is_some_and(|sum| sum > 0);
        let expired = days == 0 || row.created_at < Timestamp::now() - Duration::from_days(days);
        if expired && (!cash || row.told_at.is_some()) {
            return self.close_update(tenant, &row, None, update_state::REFUSED, Some(why)).await;
        }
        // Tin có tiền mà mãi không kiện nào có mã thì phần lớn là người gõ nhầm mã: nói ra trước khi bỏ nó, để cửa hàng còn kịp sửa.
        let shown = cash && row.created_at < Timestamp::now() - UNDECIDED_SHOWN;
        let now = (why != UNKNOWN || shown).then_some(why);
        if row.problem.as_deref() != now {
            let was = &row.problem;
            let work = move || async move {
                let transaction = tenant.db().begin_write().await?;
                let update = transaction.update::<Update>();
                let update = update.set(Update::PROBLEM, now.map(str::to_owned));
                let update = update.filter(Update::ID.eq(id));
                let update = update.filter(match was {
                    Some(was) => Update::PROBLEM.eq(Some(was.clone())),
                    None => Update::PROBLEM.is_null(),
                });
                let waiting = Update::STATE.eq(update_state::WAITING.to_owned());
                update.filter(waiting).exec().await?;
                transaction.commit().await
            };
            tenant.db().write_with_retry(work).await?;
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
            if let Some(collected) = collected(row) {
                self.told_cash(tenant, who, parcel.id, collected, row).await?;
                return Ok(Outcome::Moved);
            }
            return Ok(Outcome::Same);
        };
        let step = Step {
            reason: row.reason.clone(),
            place: row.place.clone(),
            note: row.note.clone(),
            collected_minor: collected(row),
            restock: row.restock,
            strict: row.source == IMPORT,
            told_by: Some(row.id),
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
        row: &Update,
    ) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let parcel = lock_parcel(&transaction, parcel).await?;
            claim(&transaction, row.id, &parcel).await?;
            let at = row.happened_at;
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
        let name = &format!("{}:{}:{}", row.source, row.event_key, row.tracking_key);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            if parcel.is_none() {
                // Cùng khoá với lượt đang ghi lại tin này: nó thấy dòng còn chờ thì dòng còn chờ tới khi nó xong.
                lock_message(&transaction, name).await?;
            }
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
            let mut update = update.filter(Update::ID.eq(row.id)).filter(waiting);
            if parcel.is_none() {
                // Lượt khác vừa bắt tay làm nó cho một kiện thì để lượt đó đóng.
                update = update.filter(Update::PARCEL_ID.is_null());
            }
            update.exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Làm nốt mọi tin đang chờ về mã `key`, cũ trước. Lỗi thì job làm tiếp.
    pub(crate) async fn work_waiting(&self, tenant: &TenantContext, key: &str) {
        let start = std::time::Instant::now();
        let read = tenant.db().read_latest();
        let find = read.find::<Update>().filter(Update::TRACKING_KEY.eq(key.to_owned()));
        let find = find.filter(Update::STATE.eq(update_state::WAITING.to_owned()));
        let rows = find.order_asc(Update::HAPPENED_AT).limit(100).all().await;
        let worked = match rows {
            Ok(rows) => {
                let mut last = Ok(());
                for row in rows {
                    if start.elapsed() >= WORK_WAIT {
                        break;
                    }
                    last = last.and(Box::pin(self.work_or_wait(tenant, row.id)).await);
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
        if filter.problem {
            wanted = wanted.with(Update::PROBLEM.is_not_null());
        }
        let read = tenant.db().read_latest();
        let find = read.find::<Update>();
        let find = find.filter(principal.scope(&SHIPPING_READ, Update::ORG_ID, no_owner)?);
        find.filter(wanted).page(Update::ID, page).await
    }
}

/// Hai máy chủ nhận hay làm cùng một tin cùng lúc: bên sau thấy dòng của bên trước. Khoá theo tên tin, không theo dòng: dòng có thể chưa có.
async fn lock_message(transaction: &TenantTx, name: &str) -> Result<(), Error> {
    transaction.lock_key(&format!("shipping.update:{name}")).await
}

fn name_of(carrier: &str, said: &CarrierUpdate) -> String {
    format!("{carrier}:{}:{}", said.event_id.trim(), tracking_key(&said.tracking_code))
}

/// Ghi lại tin `said` hãng vừa gửi, trong transaction đang mở; chưa tìm kiện của nó. Đã có dòng cho chính tin này thì trả dòng đó, và dòng đã bỏ mà chưa ai làm thì mở lại.
pub(crate) async fn note(
    transaction: &TenantTx,
    tenant: &TenantContext,
    carrier: &str,
    said: &CarrierUpdate,
) -> Result<Uuid, Error> {
    let now = Timestamp::now();
    lock_message(transaction, &name_of(carrier, said)).await?;
    let mut known = transaction.find::<Update>().filter(of_message(carrier, said)).all().await?;
    known.retain(|known| says(known, said));
    if let Some(known) = known.into_iter().min_by_key(|known| (rank(known), known.id)) {
        if rank(&known) == Rank::Dropped {
            // Chưa ai từng làm theo tin này: nó bị bỏ vì không biết nó của kiện nào. Hãng đã nhắc lại thì nó chờ tiếp, hạn chờ tính lại từ lần nhắc này.
            let update = transaction.update::<Update>();
            let update = update
                .set(Update::CREATED_AT, now)
                .set(Update::STATE, update_state::WAITING.to_owned())
                .set(Update::PROBLEM, None)
                .set(Update::DONE_AT, None)
                .set(Update::TOLD_AT, None);
            let update = update.filter(Update::ID.eq(known.id));
            update.filter(Update::STATE.eq(known.state)).exec().await?;
        }
        return Ok(known.id);
    }
    let row = Update {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: scope::root(tenant),
        source: carrier.to_owned(),
        event_key: said.event_id.trim().to_owned(),
        parcel_id: None,
        tracking_key: tracking_key(&said.tracking_code),
        status: said.status.map(|status| status.as_str().to_owned()),
        // Giờ của hãng lệch về tương lai (hay ghi nhầm múi giờ) thì lấy lúc nhận: chuyện đã báo thì đã xảy ra.
        happened_at: micros(said.at.min(now)),
        reason: reason_of(said),
        place: foreign(said.place.as_deref(), PLACE_MAX),
        collected_minor: amount_of(said),
        restock: None,
        note: None,
        state: update_state::WAITING.to_owned(),
        problem: None,
        created_by: None,
        created_by_kind: CARRIER.to_owned(),
        created_at: now,
        done_at: None,
        told_at: None,
    };
    let id = row.id;
    transaction.insert(row).exec().await?;
    Ok(id)
}

/// Một tin đã ghi lại đang ở đâu; database cũ có thể có nhiều dòng của cùng một tin, khi đó dòng đứng trước nói thay cho dòng đứng sau.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    /// Đã bắt tay làm cho một kiện, hay đã xong.
    Begun,
    Waiting,
    /// Bỏ vì không biết nó của kiện nào.
    Dropped,
}

fn rank(row: &Update) -> Rank {
    match row.state.as_str() {
        update_state::WAITING if row.parcel_id.is_none() => Rank::Waiting,
        update_state::REFUSED if row.parcel_id.is_none() => Rank::Dropped,
        _ => Rank::Begun,
    }
}

/// Ghi thay cho một số tiền không có thật (âm, quá lớn): cột không nhận số âm, mà dòng phải nhớ là hãng đã nói một số.
pub(crate) const NOT_AN_AMOUNT: i64 = i64::MAX;

fn amount_of(said: &CarrierUpdate) -> Option<i64> {
    let known = |sum: i64| if (0..=AMOUNT_MAX).contains(&sum) { sum } else { NOT_AN_AMOUNT };
    said.collected_minor.map(known)
}

/// Số tiền hãng báo, nếu là một số có thật.
fn collected(row: &Update) -> Option<i64> {
    row.collected_minor.filter(|sum| (0..=AMOUNT_MAX).contains(sum))
}

fn unreadable(row: &Update) -> bool {
    row.collected_minor.is_some() && collected(row).is_none()
}

/// Tin kể chuyện cũ hơn sổ tin (trừ đi vài ngày cho giờ của hãng lệch): nó có thể đã làm rồi mà dòng của nó đã dọn. Dòng dọn sau [`UPDATE_DAYS`] kể từ lúc làm, mà không tin nào được làm trước khi chuyện của nó xảy ra, nên tin mới hơn mốc này thì dòng chắc chắn còn.
pub(crate) fn forgotten(said: &CarrierUpdate) -> bool {
    said.at < Timestamp::now() - Duration::from_days(UPDATE_DAYS - 2)
}

/// Dòng `row` nói đúng điều `said` nói. Cùng số mà nói khác thì là một tin khác: hãng sửa lại điều đã báo.
fn says(row: &Update, said: &CarrierUpdate) -> bool {
    row.status.as_deref() == said.status.map(|status| status.as_str())
        && row.collected_minor == amount_of(said)
}

/// Tin chờ người xem đã quá [`UNDECIDED_SHOWN`]: chờ ít hơn thế thì phần lớn tự đi tiếp (người gói hàng vừa sửa mã gõ nhầm).
pub(crate) fn long_undecided() -> Cond<Update> {
    Cond::all()
        .with(Update::STATE.eq(update_state::WAITING.to_owned()))
        .with(Update::PROBLEM.is_not_null())
        .with(Update::CREATED_AT.lt(Timestamp::now() - UNDECIDED_SHOWN))
}

/// Mọi dòng cùng hãng, mã tin và mã vận đơn; còn phải xét [`says`] mới là cùng một tin.
fn of_message(carrier: &str, said: &CarrierUpdate) -> Cond<Update> {
    Cond::all()
        .with(Update::EVENT_KEY.eq(said.event_id.trim().to_owned()))
        .with(Update::TRACKING_KEY.eq(tracking_key(&said.tracking_code)))
        .with(Update::SOURCE.eq(carrier.to_owned()))
}

/// Bắt tay làm tin `id` cho `parcel`, trong chính transaction ghi điều đầu tiên theo tin đó và đang khoá kiện. Từ đây tin là của kiện này mãi mãi: người có sửa mã sau đó thì nó cũng không làm lần nữa ở kiện khác.
/// Tin đã sang tay lệnh khác, hay mã của kiện vừa đổi, thì là `busy`: lượt sau xem lại từ đầu.
pub(crate) async fn claim(transaction: &TenantTx, id: Uuid, parcel: &Parcel) -> Result<(), Error> {
    let find = transaction.find::<Update>().filter(Update::ID.eq(id));
    let row = find.for_update().one().await?.ok_or_else(busy)?;
    let ours = match row.parcel_id {
        Some(known) => known == parcel.id,
        None => {
            parcel.tracking_key.as_deref() == Some(row.tracking_key.as_str()) && !parcel.code_lost
        }
    };
    if row.state != update_state::WAITING || !ours {
        return Err(busy());
    }
    if row.parcel_id.is_none() {
        // Database cũ có thể có hai dòng của cùng một tin. Kiện đang khoá, nên dòng kia đã nhận kiện này thì ở đây thấy: lượt sau đóng dòng thừa, không ghi tiền hai lần.
        let find = transaction.find::<Update>().filter(of_message(&row.source, &said_again(&row)));
        let twins = find.filter(Update::PARCEL_ID.eq(Some(parcel.id))).all().await?;
        let same = |twin: &Update| {
            (&twin.status, twin.collected_minor) == (&row.status, row.collected_minor)
        };
        if twins.iter().any(same) {
            return Err(busy());
        }
        let update = transaction.update::<Update>();
        let update = update.set(Update::PARCEL_ID, Some(parcel.id));
        let update = update.set(Update::ORG_ID, parcel.org_id);
        update.filter(Update::ID.eq(id)).exec().await?;
    }
    Ok(())
}

/// Tin đã ghi lại, như lúc hãng nói.
pub(crate) fn said_again(row: &Update) -> CarrierUpdate {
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
