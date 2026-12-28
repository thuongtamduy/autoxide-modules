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
use crate::errors::{busy, is_refusal, parcel_not_found};
use crate::moves::{Outcome, Right, Step, lock_parcel};
use crate::people::UPDATE_DAYS;
use crate::permissions::SHIPPING_READ;
use crate::service::{CARRIER, ShippingService, Who, micros};
use crate::steps::{REASONS, is_over, status_of};
use crate::text::{AMOUNT_MAX, foreign, ids, ids_of, tracking_key};
use crate::webhooks::{ASK_WAIT, Spread};

const PLACE_MAX: usize = 200;
pub(crate) const EVENT_MAX: usize = 200;
/// Tin về một mã chưa ai biết (hãng báo trước cả khi trả lời lệnh đặt) chờ chừng này rồi thôi.
const UNKNOWN_DAYS: i64 = 3;
/// Tin chưa biết của kiện nào mà chờ quá chừng này thì báo cửa hàng, và đếm vào số liệu tổng quan: có thể là tiền đã thu mà chưa vào đơn nào.
const UNDECIDED_SHOWN: Duration = Duration::from_days(1);
/// Mã `problem` của một tin không kiện nào nhận.
pub(crate) const UNKNOWN: &str = "shipping.tracking_code_unknown";
/// Mã `problem` của một tin mà trước đây đã đưa sang khách khác, đang chờ hay đã thôi chờ: chỉ làm khi mọi khách trả lời là chưa ai làm nó.
const HANDED_OVER: &str = "shipping.update_handed_over";
/// Chưa biết chắc tin nói về kiện nào: có khách chưa trả lời, hay hai tài khoản có cùng mã. Ghi ngay khi bắt đầu chờ, để người xem thấy.
const UNDECIDED: &str = "shipping.update_undecided";
/// Tin kể chuyện cũ hơn sổ tin: không còn biết nó đã làm chưa, nên người xem phải quyết.
const TOO_OLD: &str = "shipping.update_too_old";
/// Hãng báo một số tiền không có thật (âm, quá lớn): phần còn lại của tin vẫn làm, còn tiền thì người phải hỏi hãng.
const AMOUNT_UNREADABLE: &str = "shipping.update_amount_unreadable";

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

/// Ai đang nói: hãng nào, và chữ ký của họ nói được về những tài khoản nào.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Voice<'a> {
    pub carrier: &'a str,
    /// Những khách mà bên gửi nắm tài khoản, khách ghi trong địa chỉ đứng đầu.
    pub homes: &'a [Uuid],
}

/// Một tin đã có khách bắt tay làm cho một kiện: dòng của nó, và các tài khoản nó nói được lúc đó.
pub(crate) struct Begun {
    pub row: Uuid,
    pub homes: Vec<Uuid>,
}

/// Mã do hãng trả thì đã rõ tin về kiện đó là của tài khoản nào.
fn account_of(parcel: &Parcel) -> Option<Uuid> {
    parcel.booked_in.filter(|_| parcel.code_given)
}

/// `homes`: các tài khoản một dòng nói được, đã biết là có chung với tin đang tới.
fn same(homes: &[Uuid], parcel: Option<&Parcel>) -> bool {
    parcel.and_then(account_of).is_none_or(|account| homes.contains(&account))
}

/// `homes` có đủ mọi tài khoản của `wanted`.
pub(crate) fn covers(homes: &[Uuid], wanted: &[Uuid]) -> bool {
    wanted.iter().all(|home| homes.contains(home))
}

/// Lúc chuyện trong tin xảy ra thì kiện đã xong quá lâu để hãng còn nói về nó. So với lúc đó, không với lúc đang làm: tin chờ bao lâu thì câu trả lời cũng không đổi.
pub(crate) fn is_past(parcel: &Parcel, said: &CarrierUpdate) -> bool {
    let old = said.at.min(Timestamp::now()) - Duration::from_days(UPDATE_DAYS);
    is_over(parcel) && parcel.closed_at.is_some_and(|at| at < old)
}

/// Những tài khoản mà vận đơn của kiện có thể đặt bằng.
fn accounts_of(parcel: &Parcel) -> Vec<Uuid> {
    let typed = parcel.code_homes.as_deref().filter(|_| !parcel.code_given);
    typed.map_or_else(|| parcel.booked_in.into_iter().collect(), ids_of)
}

/// Kiện mang mã hãng trả từ lúc nào: lúc biết câu trả lời, có thể rất lâu sau khi lập.
pub(crate) fn code_since(parcel: &Parcel) -> Timestamp {
    parcel.code_at.unwrap_or(parcel.booking_at)
}

/// Phần chung của các tài khoản một tin nói được với các tài khoản của kiện.
pub(crate) fn shared(homes: &[Uuid], parcel: &Parcel) -> Vec<Uuid> {
    let mut accounts = accounts_of(parcel);
    accounts.retain(|account| homes.contains(account));
    accounts
}

/// Các tài khoản mà tin `row` có thể là của chúng, khi nó đã tới `parcel`. `None`: không có gì để ghi lại (dòng của file nhập).
fn told_by(row: &Update, parcel: &Parcel) -> Option<String> {
    let homes = shared(&ids_of(&row.homes), parcel);
    (!homes.is_empty()).then(|| ids(&homes))
}

fn meet(one: &[Uuid], two: &[Uuid]) -> bool {
    one.iter().any(|home| two.contains(home))
}

/// Dòng đang chờ mà một lượt đưa tin xuất phát từ đó, và khách nắm nó.
#[derive(Clone, Copy)]
pub(crate) struct Source<'a> {
    pub tenant: &'a TenantContext,
    pub row: Uuid,
}

/// Khách đã làm gì với một tin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Taken {
    /// Đã ghi lại, ở dòng này.
    Done(Uuid),
    /// Kiện ở đây, nhưng khách đang chỉ đọc, hay lệnh khác vừa giành tin: lượt sau xem lại từ đầu.
    Held,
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
    /// Các kiện ở khách `tenant` mà bên nắm tài khoản của các khách `homes` ở hãng `carrier` có thể đang nói tới bằng mã này, kiện còn đi trước, rồi tới kiện mới hơn.
    pub(crate) async fn parcels_booked(
        &self,
        tenant: &TenantContext,
        carrier: &str,
        homes: &[Uuid],
        key: &str,
        wanted: Wanted,
    ) -> Result<Vec<Parcel>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Parcel>().filter(Parcel::TRACKING_KEY.eq(Some(key.to_owned())));
        let find = find.filter(Parcel::CARRIER.eq(Some(carrier.to_owned())));
        let find = find.filter(Parcel::CODE_GIVEN.eq(wanted == Wanted::Given));
        // Hãng đã nói mã đó là của kiện khác, có thể đang ở một khách không hỏi được lúc này.
        let find = find.filter(Parcel::CODE_LOST.eq(false));
        // Cùng một mã chỉ có vài kiện, nên tài khoản thì lọc ở đây.
        let mut rows = find.all().await?;
        rows.retain(|row| !shared(homes, row).is_empty());
        if wanted != Wanted::Given {
            let gone = wanted == Wanted::Gone;
            rows.retain(|row| (status_of(row) == Status::Cancelled) == gone);
        }
        rows.sort_by_key(|row| std::cmp::Reverse((!is_over(row), row.id)));
        Ok(rows)
    }

    /// Khách `tenant` có kiện nào đặt bằng tài khoản của `homes` mang một trong các mã `keys`.
    pub(crate) async fn parcels_of(
        &self,
        tenant: &TenantContext,
        carrier: &str,
        homes: &[Uuid],
        keys: &[String],
    ) -> Result<bool, Error> {
        let read = tenant.db().read_latest();
        let keys = keys.iter().map(|key| Some(key.clone()));
        let find = read.find::<Parcel>().filter(Parcel::TRACKING_KEY.is_in(keys));
        let find = find.filter(Parcel::CARRIER.eq(Some(carrier.to_owned())));
        let rows = find.filter(Parcel::CODE_LOST.eq(false)).all().await?;
        Ok(rows.iter().any(|row| !shared(homes, row).is_empty()))
    }

    /// Các dòng của chính tin này mà khách `tenant` đã bắt tay làm cho kiện của họ, và dòng nào còn dở (máy chủ dừng giữa chừng).
    pub(crate) async fn begun(
        &self,
        tenant: &TenantContext,
        voice: Voice<'_>,
        said: &CarrierUpdate,
    ) -> Result<Vec<(Begun, bool)>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Update>().filter(of_message(voice.carrier, said));
        let rows = find.filter(Update::PARCEL_ID.is_not_null()).order_asc(Update::ID).all().await?;
        let rows = rows.into_iter().filter(|row| says(row, said)).map(|row| {
            let waiting = row.state == update_state::WAITING;
            (Begun { row: row.id, homes: ids_of(&row.homes) }, waiting)
        });
        Ok(rows.filter(|(begun, _)| meet(&begun.homes, voice.homes)).collect())
    }

    /// Ghi tin lại trước, rồi làm theo nó cho `parcel`. Dòng ghi ở đây CHƯA thuộc kiện nào: chỉ lúc bắt tay làm nó mới gắn vào kiện ([`claim`]).
    ///
    /// Hai lượt cùng đưa một tin tới hai kiện ở hai khách (hãng vừa trả mã đó cho kiện kia) thì khoá kiện không cản được nhau. Chỗ giành duy nhất là dòng `from`: kiện cùng khách thì gắn chính dòng đó, kiện ở khách
    /// khác thì ghi dòng ở đó rồi phải đóng được dòng `from` mới làm ([`hand_over`]).
    pub(crate) async fn record(
        &self,
        from: Source<'_>,
        tenant: &TenantContext,
        voice: Voice<'_>,
        said: &CarrierUpdate,
        parcel: &Parcel,
    ) -> Result<Taken, Error> {
        match self.directory.ensure_writable(tenant).await {
            Err(error) if is_refusal(&error) || error.code() == "tenant_read_only" => {
                return Ok(Taken::Held);
            }
            other => other?,
        }
        let here = from.tenant.id() == tenant.id();
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            // Khoá kiện trước: kiện vừa sang khách khác thì lệnh này không để lại dòng nào mồ côi.
            lock_parcel(&transaction, parcel.id).await?;
            lock_message(&transaction, &name_of(voice.carrier, said)).await?;
            // Lượt khác đã xong dòng này: ghi nữa là mở lại một tin đã đi rồi.
            if here && !waits(&transaction, from.row).await? {
                return Ok(from.row);
            }
            let id = match here {
                true => note(&transaction, tenant, voice, said, Some(parcel)).await?,
                false => note_there(&transaction, tenant, voice, said, parcel).await?,
            };
            transaction.commit().await?;
            Ok(id)
        };
        let id = tenant.db().write_with_retry(work).await?;
        if !here && !hand_over(from, voice.carrier, said).await? {
            take_back(from, tenant, id).await?;
            return Ok(Taken::Held);
        }
        // Đã ghi lại rồi nên hỏng ở đây thì job làm tiếp.
        if let Err(error) = self.work_for(tenant, id, Some(parcel.clone())).await {
            tracing::warn!(code = error.code(), "an update of a parcel is worked on later");
        }
        Ok(Taken::Done(id))
    }

    /// Lúc khách này thôi chờ tin `said`: bỏ vì không ai biết mã của nó, hay đưa nó sang khách khác. Hãng gửi lại đúng tin đó thì là nhờ xét lại, không phải là gửi trùng. `None`: tin mới, đang chờ, hay đã làm ở đây.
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
        let first = first.filter(|known| matches!(rank(known), Rank::Dropped | Rank::Forwarded));
        Ok(first.and_then(|known| known.done_at).map(|at| at.as_unix_micros()))
    }

    /// Làm nốt cập nhật `id`, nếu nó còn chờ và đã gắn vào một kiện.
    pub(crate) async fn work_on(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        self.work_for(tenant, id, None).await
    }

    /// Làm theo cập nhật `id` nếu nó còn chờ. `found`: kiện vừa tìm thấy cho nó.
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
            // Kiện vừa theo nhánh của nó sang khách khác: tin còn nguyên, lượt sau đưa nó theo.
            Err(error) if row.parcel_id.is_none() && error.code() == parcel_not_found().code() => {
                return Err(error);
            }
            Err(error) if is_refusal(&error) && error.code() != "shipping.parcel_busy" => {
                (update_state::REFUSED, Some(error.code().to_owned()))
            }
            Err(error) => return Err(error),
        };
        // Có một số tiền phải hỏi hãng thì điều đó nói trước: việc bị từ chối đã thấy ở `state`.
        let problem = if unreadable(&row) { Some(AMOUNT_UNREADABLE.to_owned()) } else { problem };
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
        // Khách này có khi không nắm tài khoản nào trong đó (kiện sang đây khi tách, tin tới sau): chữ ký đã kiểm lúc nhận, nên tin vẫn nói được về đúng những tài khoản đã ghi.
        let homes = &ids_of(&row.homes);
        let voice = Voice { carrier: &row.source, homes };
        let said = &said_again(&row);
        let handed = row.problem.as_deref() == Some(HANDED_OVER);
        let from = Source { tenant, row: id };
        let (days, why) = match self.spread(from, voice, said, handed).await? {
            // Kiện là của chính dòng này thì nó tự đóng khi làm được.
            Spread::Done(done) if done == id => return Ok(()),
            // Sang dòng khác (ở khách kia, hay của tài khoản kia) thì dòng này xong.
            Spread::Done(_) => {
                return self.close_update(tenant, &row, None, update_state::APPLIED, None).await;
            }
            Spread::Old => (0, TOO_OLD),
            Spread::Waits => (UPDATE_DAYS, UNDECIDED),
            Spread::Nowhere => (UNKNOWN_DAYS, UNKNOWN),
        };
        // Bỏ rồi vẫn phải nhớ là từng đưa sang khách khác: hãng gửi lại thì luật "chờ đủ mọi khách" còn nguyên. Tin quá cũ thì gửi lại vẫn là quá cũ, không cần nhớ.
        let why = if handed && why != TOO_OLD { HANDED_OVER } else { why };
        if days == 0 || row.created_at < Timestamp::now() - Duration::from_days(days) {
            return self.close_update(tenant, &row, None, update_state::REFUSED, Some(why)).await;
        }
        // Mọi khách đã trả lời, chỉ là chưa ai có mã đó: lý do cũ không còn đúng. Tin có tiền mà mãi không ai có mã thì phần lớn là người gõ nhầm mã: nói ra trước khi bỏ nó, để cửa hàng còn kịp sửa.
        let shown = row.collected_minor.is_some_and(|sum| sum > 0)
            && row.created_at < Timestamp::now() - UNDECIDED_SHOWN;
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
                // Tin không đổi gì ở kiện thì tới đây mới gắn vào nó.
                if let Some(homes) = told_by(row, parcel) {
                    update = update.set(Update::HOMES, homes);
                }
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
                    // Có người đang chờ lệnh đặt: một khách khác không trả lời thì phần còn lại để job.
                    if start.elapsed() >= ASK_WAIT {
                        break;
                    }
                    last = last.and(Box::pin(self.work_or_forward(tenant, row.id)).await);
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

/// Hai máy chủ nhận hay đưa cùng một tin cùng lúc: bên sau thấy dòng của bên trước. Khoá theo tên tin, không theo dòng: dòng có thể chưa có.
async fn lock_message(transaction: &TenantTx, name: &str) -> Result<(), Error> {
    transaction.lock_key(&format!("shipping.update:{name}")).await
}

fn name_of(carrier: &str, said: &CarrierUpdate) -> String {
    format!("{carrier}:{}:{}", said.event_id.trim(), tracking_key(&said.tracking_code))
}

/// Dòng `id` còn chờ, chưa kiện nào nhận.
fn unclaimed(id: Uuid) -> Cond<Update> {
    let waiting = Update::STATE.eq(update_state::WAITING.to_owned());
    Cond::all().with(Update::ID.eq(id)).with(waiting).with(Update::PARCEL_ID.is_null())
}

/// Dòng `id` còn là việc của khách này: đang chờ, dù đã gắn vào kiện hay chưa.
async fn waits(transaction: &TenantTx, id: Uuid) -> Result<bool, Error> {
    let find = transaction.find::<Update>().filter(Update::ID.eq(id));
    find.filter(Update::STATE.eq(update_state::WAITING.to_owned())).exists().await
}

/// Tin đã ghi ở khách khác: đóng dòng `from`. `false`: lượt khác đã giành nó trước.
async fn hand_over(from: Source<'_>, carrier: &str, said: &CarrierUpdate) -> Result<bool, Error> {
    let name = &name_of(carrier, said);
    let work = move || async move {
        let transaction = from.tenant.db().begin_write().await?;
        lock_message(&transaction, name).await?;
        let update = transaction.update::<Update>();
        let update = update.set(Update::STATE, update_state::APPLIED.to_owned());
        let update = update.set(Update::PROBLEM, None).set(Update::DONE_AT, Some(Timestamp::now()));
        let closed = update.filter(unclaimed(from.row)).exec().await?;
        transaction.commit().await?;
        Ok(closed == 1)
    };
    from.tenant.db().write_with_retry(work).await
}

/// Không giành được dòng `from`. Một kiện ở khách đó đã nhận tin thì dòng `id` vừa ghi ở `tenant` thừa: đóng nó. Còn tin đã sang khách nào đó thì để nguyên: dòng này có thể chính là dòng lượt kia đang làm, và lượt sau
/// xem lại nó từ đầu.
async fn take_back(from: Source<'_>, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
    let read = from.tenant.db().read_latest();
    let find = read.find::<Update>().filter(Update::ID.eq(from.row));
    if !find.filter(Update::PARCEL_ID.is_not_null()).exists().await? {
        return Ok(());
    }
    let work = move || async move {
        let transaction = tenant.db().begin_write().await?;
        let update = transaction.update::<Update>();
        let update = update.set(Update::STATE, update_state::APPLIED.to_owned());
        let update = update.set(Update::PROBLEM, None).set(Update::DONE_AT, Some(Timestamp::now()));
        update.filter(unclaimed(id)).exec().await?;
        transaction.commit().await
    };
    tenant.db().write_with_retry(work).await
}

/// [`note`] ở một khách khác khách đang nắm tin. Máy chủ dừng trước khi dòng gốc đóng thì dòng này là một bản thừa mà không ai biết: đánh dấu ngay, để sau này nó chỉ được làm khi mọi khách trả lời là chưa ai làm tin đó.
pub(crate) async fn note_there(
    transaction: &TenantTx,
    tenant: &TenantContext,
    voice: Voice<'_>,
    said: &CarrierUpdate,
    parcel: &Parcel,
) -> Result<Uuid, Error> {
    let id = note(transaction, tenant, voice, said, Some(parcel)).await?;
    let update = transaction.update::<Update>();
    let update = update.set(Update::PROBLEM, Some(HANDED_OVER.to_owned()));
    update.filter(unclaimed(id)).exec().await?;
    Ok(id)
}

/// Ghi lại tin `said` ở khách `tenant`, trong transaction đang mở. `parcel`: kiện vừa tìm thấy cho nó, đã khoá; `None`: khách nắm tài khoản vừa nhận tin, chưa tìm kiện. Đã có dòng cho chính tin này thì trả dòng đó, và dòng nào
/// đang đóng mà chưa ai làm thì mở lại.
pub(crate) async fn note(
    transaction: &TenantTx,
    tenant: &TenantContext,
    voice: Voice<'_>,
    said: &CarrierUpdate,
    parcel: Option<&Parcel>,
) -> Result<Uuid, Error> {
    let now = Timestamp::now();
    let row = Update {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: scope::root(tenant),
        homes: match parcel.and_then(account_of) {
            Some(account) => ids(&[account]),
            None => ids(voice.homes),
        },
        source: voice.carrier.to_owned(),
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
    // Không dùng index duy nhất: hai khách có thể mỗi bên giữ một bản, và vẫn phải gộp được.
    lock_message(transaction, &name_of(voice.carrier, said)).await?;
    let known = transaction.find::<Update>().filter(of_message(voice.carrier, said));
    let mut known = known.all().await?;
    known.retain(|known| {
        let homes = ids_of(&known.homes);
        // Chưa tìm kiện mà dòng đã làm chỉ nói về vài tài khoản của người ký: có thể tin này là của tài khoản còn lại, trùng số. Ghi một dòng chờ để tìm kiện rồi mới biết (`ShippingService::spread`).
        let all = match (rank(known), parcel) {
            (Rank::Begun, Some(parcel)) => covers(&homes, &shared(voice.homes, parcel)),
            (Rank::Begun, None) => covers(&homes, voice.homes),
            // Dòng chờ nói được về nhiều tài khoản hơn thì có thể là tin giống hệt của tài khoản kia: tin tới địa chỉ nói rõ hơn có dòng riêng.
            _ => covers(voice.homes, &homes),
        };
        all && meet(&homes, voice.homes) && same(&homes, parcel) && says(known, said)
    });
    let Some(known) = known.into_iter().min_by_key(|known| (rank(known), known.id)) else {
        let id = row.id;
        transaction.insert(row).exec().await?;
        return Ok(id);
    };
    let rank = rank(&known);
    if rank == Rank::Begun {
        return Ok(known.id);
    }
    // Lần này đã rõ tài khoản, hay chữ ký nói được về nhiều tài khoản hơn (vừa gộp thêm khách), thì dòng đang chờ cũng vậy.
    let mut homes = ids_of(&row.homes);
    if parcel.and_then(account_of).is_none() {
        let more = ids_of(&known.homes).into_iter();
        homes.extend(more.filter(|home| !voice.homes.contains(home)));
    }
    let mut update = transaction.update::<Update>().set(Update::HOMES, ids(&homes));
    if rank != Rank::Waiting {
        // Chưa ai ở đây từng làm theo tin này: nó bị bỏ vì không ai biết mã, hay từng đưa sang một khách mà nay không nói là đã làm. Hãng đã nhắc lại (hay khách đó đưa nó trở lại) thì nó chờ tiếp, hạn chờ tính lại
        // từ lần nhắc này. Từng đưa đi thì phải nhớ: khách đã nhận nó có thể đang không trả lời được, và làm lần nữa ở đây là ghi tiền hai lần.
        let problem = (rank == Rank::Forwarded || known.problem.as_deref() == Some(HANDED_OVER))
            .then(|| HANDED_OVER.to_owned());
        update = update
            .set(Update::CREATED_AT, now)
            .set(Update::STATE, update_state::WAITING.to_owned())
            .set(Update::PROBLEM, problem)
            .set(Update::DONE_AT, None)
            .set(Update::TOLD_AT, None);
    }
    let update = update.filter(Update::ID.eq(known.id));
    update.filter(Update::STATE.eq(known.state)).exec().await?;
    Ok(known.id)
}

/// Một tin đã ghi lại đang ở đâu; dòng đứng trước nói thay cho dòng đứng sau khi một khách có nhiều dòng của cùng một tin (tách rồi gộp về).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    /// Đã bắt tay làm cho một kiện, hay làm xong.
    Begun,
    Waiting,
    /// Bỏ vì không ai biết mã của nó.
    Dropped,
    /// Đã sang một dòng khác.
    Forwarded,
}

fn rank(row: &Update) -> Rank {
    match row.state.as_str() {
        _ if row.parcel_id.is_some() => Rank::Begun,
        update_state::WAITING => Rank::Waiting,
        update_state::REFUSED => Rank::Dropped,
        _ => Rank::Forwarded,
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

/// Dòng `row` nói đúng điều `said` nói. Cùng số mà nói khác thì là một tin khác: của tài khoản khác trùng số, hay hãng sửa lại điều đã báo.
fn says(row: &Update, said: &CarrierUpdate) -> bool {
    row.status.as_deref() == said.status.map(|status| status.as_str())
        && row.collected_minor == amount_of(said)
}

/// Tin chờ người xem đã quá [`UNDECIDED_SHOWN`]: chờ ít hơn thế thì phần lớn tự đi tiếp (khách kia vừa hết bảo trì).
pub(crate) fn long_undecided() -> Cond<Update> {
    Cond::all()
        .with(Update::STATE.eq(update_state::WAITING.to_owned()))
        .with(Update::PROBLEM.is_not_null())
        .with(Update::CREATED_AT.lt(Timestamp::now() - UNDECIDED_SHOWN))
}

/// Mọi dòng cùng hãng, mã tin và mã vận đơn; còn phải xét [`says`] và tài khoản mới là cùng một tin.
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
        // Một tin tới hai địa chỉ có thể có hai dòng. Kiện đang khoá, nên dòng kia đã nhận kiện này thì ở đây thấy: lượt sau đóng dòng thừa.
        let find = transaction.find::<Update>().filter(of_message(&row.source, &said_again(&row)));
        let twins = find.filter(Update::PARCEL_ID.eq(Some(parcel.id))).all().await?;
        let homes = ids_of(&row.homes);
        if twins.iter().any(|twin| {
            meet(&ids_of(&twin.homes), &homes)
                && (&twin.status, twin.collected_minor) == (&row.status, row.collected_minor)
        }) {
            return Err(busy());
        }
        let update = transaction.update::<Update>();
        let update = update.set(Update::PARCEL_ID, Some(parcel.id));
        let mut update = update.set(Update::ORG_ID, parcel.org_id);
        // Từ đây tin là của tài khoản đã đặt kiện này, dù mã do hãng trả hay người gõ: tin trùng số của tài khoản khác không phải là nó.
        if let Some(homes) = told_by(&row, parcel) {
            update = update.set(Update::HOMES, homes);
        }
        update.filter(Update::ID.eq(id)).exec().await?;
    }
    Ok(())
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
