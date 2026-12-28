//! Tin hãng gửi về: `POST /shipping/webhooks/{hãng}/{token}`, địa chỉ do core cấp và giữ (`autoxide_kernel::inbound`), mỗi khách thuê một địa chỉ cho mỗi hãng.
//!
//! - Core tìm khách theo địa chỉ, giới hạn cỡ và nhịp, đi theo khách qua lượt tách / gộp, và nhớ tin đã nhận. Bộ nối kiểm chữ ký bằng khoá của khách đó ([`Receiver`]).
//! - Nhận là GHI LẠI, trong transaction của core, ở khách nắm tài khoản (`updates.rs`); làm theo là việc của job ngay sau đó. Kiện của tài khoản đó có thể đang ở khách khác (nhánh đã tách): [`ShippingService::spread`]
//!   tìm nó ở mọi khách dữ liệu đã sang. Chỉ kiện đặt bằng tài khoản mà khách này nắm (`Parcel::booked_in`, `entity::Account`) mới nghe tin, nên tài khoản của khách này không bao giờ nói được gì về kiện của khách kia.

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::inbound::{InboundAnswer, InboundCheck, InboundReceiver, InboundRequest};
use autoxide_kernel::job::EnqueueOptions;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{CrossTenant, LinkTenants, TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use modules_common::scope;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

use crate::api::{Carrier, CarrierUpdate, MessageCheck, ParcelStatus as Status};
use crate::entity::{Account, Parcel};
use crate::jobs::FollowUpdates;
use crate::service::{ShippingService, micros};
use crate::steps::{is_over, status_of};
use crate::text::tracking_key;
use crate::updates::{
    Begun, EVENT_MAX, Source, Taken, Voice, Wanted, code_since, covers, forgotten, is_past, note,
    shared,
};

/// Một request nêu nhiều hơn chừng này tin thì không phải là một tin nhắn, mà là một file.
const UPDATES_MAX: usize = 500;

/// Chờ các khách khác trả lời một câu hỏi phụ. Khách không trả lời kịp thì coi như đang tạm nghỉ.
pub(crate) const ASK_WAIT: std::time::Duration = std::time::Duration::from_secs(4);

/// Khách vừa để hết hạn chờ thì chừng này sau mới hỏi lại: mỗi tin chờ nó một lần thì vài chục tin là hết giờ của cả lượt job.
const HANGING: Duration = Duration::from_mins(1);

/// Các khách vừa không trả lời kịp, và lúc đó.
#[derive(Default)]
pub(crate) struct Hanging(std::sync::Mutex<HashMap<TenantId, Timestamp>>);

impl Hanging {
    fn since(&self, change: impl FnOnce(&mut HashMap<TenantId, Timestamp>) -> bool) -> bool {
        // Khoá bị "nhiễm độc" (một luồng panic lúc đang giữ) vẫn dùng được: bảng này sai thì chỉ là hỏi thừa một lần.
        change(&mut self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    /// Câu trả lời của khách `tenant` trong hạn chờ; `None`: nó lỗi hay không trả lời kịp. Chỉ bọc việc ĐỌC, vì hết giờ là cắt ngang.
    async fn ask<T>(
        &self,
        tenant: TenantId,
        ask: impl Future<Output = Result<T, Error>>,
    ) -> Option<T> {
        if self.since(|all| {
            all.get(&tenant).is_some_and(|at| (*at..*at + HANGING).contains(&Timestamp::now()))
        }) {
            return None;
        }
        let answer = tokio::time::timeout(ASK_WAIT, ask).await;
        self.since(|all| match answer {
            Ok(_) => all.remove(&tenant).is_some(),
            Err(_) => all.insert(tenant, Timestamp::now()).is_none(),
        });
        match answer {
            Ok(Ok(answer)) => Some(answer),
            Ok(Err(error)) => {
                tracing::warn!(code = error.code(), "a tenant did not answer about a parcel");
                None
            }
            Err(_) => {
                tracing::warn!("a tenant did not answer about a parcel in time");
                None
            }
        }
    }
}

/// Khách đã tách đi lâu hơn chừng này mà không trả lời thì thôi, không phải chờ: kiện đặt trước lúc tách nay đã xong từ lâu. Không thì một chi nhánh nghỉ hẳn làm mọi mã gõ tay của khách cũ chờ mãi.
const LEFT_DAYS: i64 = 180;

/// Đồng hồ của hãng chậm hơn máy chủ nhiều nhất chừng này.
const CLOCKS_DIFFER: Duration = Duration::from_mins(10);

/// Giờ trong tin sớm hơn chuyện thật nhiều nhất chừng này: có hãng chỉ báo ngày, có bộ nối đọc nhầm múi giờ.
const TOLD_BY_DAY: Duration = Duration::from_hours(24);

/// Mở khách ghi trong địa chỉ, và các khách dữ liệu của nó đã sang.
pub(crate) const RECEIVE: CrossTenant = CrossTenant::new(
    "shipping.receive_updates",
    "Open the tenant whose account at a carrier a parcel was booked with, and those its parcels went to in a split or merge.",
);

/// `home_token` luôn viết đúng dạng.
fn no_tenant() -> Error {
    Error::internal("a tenant could not be named to look for its parcels")
}

/// Dạng token nêu khách `home`, như `link_token` viết; phần sau dấu chấm không ai đọc ở đây.
fn home_token(home: Uuid) -> String {
    format!("t{}.home", home.simple())
}

/// Một tin đã đi tới đâu.
pub(crate) enum Spread {
    /// Dòng ghi nó, ở khách đang giữ kiện.
    Done(Uuid),
    /// Chưa quyết được: khách giữ kiện chưa ghi được, hay có khách chưa trả lời nên chưa chắc kiện nào nhận tin này.
    Waits,
    /// Đã hỏi mọi khách, không ai có mã đó.
    Nowhere,
    /// Có kiện mang mã đó, nhưng tin kể chuyện cũ tới mức không còn biết nó đã làm chưa.
    Old,
}

/// Các khách nói gì về một tin đã làm.
struct Told {
    begun: Vec<Begun>,
    /// Các dòng còn dở.
    unfinished: Vec<(TenantContext, Uuid)>,
    /// Khách không trả lời kịp: mỗi khách chỉ được chờ một lần trong cả lượt.
    silent: Vec<TenantId>,
    /// Tài khoản đã gộp vào khách đang giữ tin này từ lâu ([`LEFT_DAYS`]).
    settled: Vec<Uuid>,
    holder: Uuid,
    heard: Heard,
}

/// Đã nghe đủ các khách chưa; khách tạm nghỉ, bảo trì hay hỏng là chưa trả lời.
#[derive(Clone, Copy)]
struct Heard {
    every: bool,
    /// Mọi khách, trừ những khách đã tách đi từ lâu ([`LEFT_DAYS`]).
    recent: bool,
}

impl Heard {
    const ALL: Heard = Heard { every: true, recent: true };
    const NOT: Heard = Heard { every: false, recent: false };

    fn and(self, other: Heard) -> Heard {
        Heard { every: self.every && other.every, recent: self.recent && other.recent }
    }

    /// Tin từng đưa sang khách khác thì khách tách đi từ lâu cũng có thể vừa làm nó.
    fn enough(self, handed: bool) -> bool {
        if handed { self.every } else { self.recent }
    }
}

impl ShippingService {
    // `'t`: kết quả mượn `token`, không mượn `self`, nên chỗ gọi phải giữ token.
    fn trail<'t>(&self, token: &'t str) -> Result<LinkTenants<'t>, Error> {
        self.directory.link_tenants(&RECEIVE, None, token)?.ok_or_else(no_tenant)
    }

    /// Đưa tin `said` tới kiện của nó, ở bất cứ khách nào đang giữ kiện đặt bằng tài khoản của `voice.homes`. Tin đã có khách bắt tay làm thì thôi.
    ///
    /// Một tin là tiền của ĐÚNG MỘT đơn, nên chỉ làm khi chắc nó của kiện nào; chưa chắc thì chờ ([`Spread::Waits`]), và người xem thấy nó đang chờ. Ba thứ làm cho không chắc:
    ///
    /// - **Có khách không trả lời** (tạm nghỉ, hỏng): họ có thể đang giữ chính mã đó, hay đã làm chính tin này. Khi đó chỉ kiện có mã DO HÃNG TRẢ mới được nghe tin. Mã người gõ có thể gõ nhầm; tin từng đưa sang khách
    ///   khác (`handed`) hay kể chuyện trước lúc hãng nhận kiện (mã được cấp lại) thì có thể khách im lặng đã ghi tiền của nó rồi.
    /// - **Người gõ một mã vào kiện của hai đơn**: một trong hai là gõ nhầm.
    /// - **Chữ ký nói thay cho nhiều tài khoản** (sau khi gộp khách): hai tài khoản có thể trùng số ở hãng, mà tin không nói nó của tài khoản nào. Khi đó phải nghe đủ mọi khách, và mọi kiện mang mã này phải thuộc CÙNG một tài khoản.
    pub(crate) async fn spread(
        &self,
        from: Source<'_>,
        voice: Voice<'_>,
        said: &CarrierUpdate,
        handed: bool,
    ) -> Result<Spread, Error> {
        // Mã có thể đã sang kiện khác từ lúc tin được làm, nên hỏi trước khi tìm kiện.
        let mut told = self.ask_begun(from.tenant, voice, said).await;
        for (tenant, row) in &told.unfinished {
            if let Err(error) = self.work_on(tenant, *row).await {
                tracing::warn!(code = error.code(), "an update of a parcel is worked on later");
            }
        }
        // Lần đó đã nói được về mọi tài khoản mà lần này nói được: chính là nó, hãng gửi lại.
        if let Some(begun) = told.begun.iter().find(|begun| covers(&begun.homes, voice.homes)) {
            return Ok(Spread::Done(begun.row));
        }
        let several = voice.homes.len() > 1;
        let mut found: Vec<(TenantContext, Parcel)> = Vec::new();
        for wanted in Wanted::ALL {
            // Mã do hãng trả thắng mã người gõ, trong một tài khoản. Nhiều tài khoản thì phải biết cả hai loại; kiện đã huỷ thì chỉ hỏi khi không còn kiện nào khác, hay chỉ còn kiện đã xong từ lâu.
            let going = found.iter().any(|(_, parcel)| !is_past(parcel, said));
            if going && (!several || wanted == Wanted::Gone) {
                break;
            }
            let guess = wanted != Wanted::Given;
            if !told.heard.enough(handed) && (several || handed || guess) {
                return Ok(Spread::Waits);
            }
            let live = found.len();
            let heard = self.seek(voice, wanted, said, &mut told, &mut found).await?;
            told.heard = told.heard.and(heard);
            // Kiện cũ vẫn đứng trước kiện huỷ. Nhưng kiện huỷ mới đây, của đơn khác, thì tin có thể là của nó (mã được cấp lại, huỷ mà hãng vẫn giao): vào nhầm kiện cũ là mất tiền của đơn kia mà không ai biết.
            if wanted == Wanted::Gone && live > 0 {
                let orders: Vec<Uuid> = found[..live].iter().map(|(_, one)| one.order_id).collect();
                let gone = found.split_off(live);
                if gone
                    .iter()
                    .any(|(_, one)| !is_past(one, said) && !orders.contains(&one.order_id))
                {
                    return Ok(Spread::Waits);
                }
            }
        }
        // Kiện đã xong từ lâu không giành tin với kiện còn đi, ở khách nào hay của tài khoản nào cũng vậy.
        if found.iter().any(|(_, parcel)| !is_past(parcel, said)) {
            found.retain(|(_, parcel)| !is_past(parcel, said));
        }
        if !one_for_each_account(&mut found, said) {
            return Ok(Spread::Waits);
        }
        let sure = told.heard.enough(handed);
        // Chưa nghe đủ thì chỉ mã hãng trả là chắc: câu hỏi cuối cùng cũng có thể là câu một khách không trả lời. Kiện đã huỷ hay đã xong từ lâu thì không: hãng có thể đã cấp lại mã cho kiện của khách đang im lặng đó.
        let certain = |parcel: &Parcel| {
            parcel.code_given && status_of(parcel) != Status::Cancelled && !is_past(parcel, said)
        };
        let given = found.first().is_some_and(|(_, parcel)| certain(parcel));
        if !sure && (several || handed || !given) {
            return Ok(Spread::Waits);
        }
        if let Some(begun) = told.begun.first() {
            // Tin này đã làm cho một tài khoản. Không kiện nào của tài khoản khác mang mã đó thì chính là nó; có thì có thể là tin giống hệt của tài khoản kia, và máy không biết được.
            let done: Vec<Uuid> = told.begun.iter().flat_map(|one| one.homes.clone()).collect();
            let ours = |parcel: &Parcel| covers(&done, &shared(voice.homes, parcel));
            return Ok(match found.iter().all(|(_, parcel)| ours(parcel)) {
                true => Spread::Done(begun.row),
                false => Spread::Waits,
            });
        }
        let Some((tenant, parcel)) = found.first() else { return Ok(Spread::Nowhere) };
        // Tiền của kiện nào thì vào đơn của kiện đó, nên chỉ hai ĐƠN mới là phải chọn. Mã hãng trả thắng mã người gõ khi mã gõ đó chỉ có thể là của cùng tài khoản.
        let differs = |other: &Parcel| {
            let typo = parcel.code_given
                && !other.code_given
                && shared(voice.homes, other).iter().all(|one| Some(*one) == parcel.booked_in);
            other.order_id != parcel.order_id && !typo
        };
        if found.iter().any(|(_, other)| differs(other)) {
            return Ok(Spread::Waits);
        }
        let known = match parcel.code_given {
            true => code_since(parcel),
            false => parcel.created_at,
        };
        // Hãng trả mã cho kiện sau khi kiện được lập, nên chuyện xảy ra trước đó không phải của nó, dù không thấy kiện nào khác: mã được cấp lại, mà kiện trước mang mã người gõ hay đã nhả mã ra. Mã người gõ thì khác: hàng có
        // thể đã đi rồi người ta mới lập kiện.
        let before = parcel.code_given && said.at + TOLD_BY_DAY < parcel.created_at;
        if !sure && said.at + CLOCKS_DIFFER < known {
            return Ok(Spread::Waits);
        }
        if forgotten(said) {
            return Ok(Spread::Old);
        }
        if before {
            return Ok(Spread::Waits);
        }
        Ok(match self.record(from, tenant, voice, said, parcel).await {
            Ok(Taken::Done(row)) => Spread::Done(row),
            Ok(Taken::Held) => Spread::Waits,
            // Đọc được mà không ghi được: tin chờ ở khách nắm tài khoản.
            Err(error) => {
                let code = error.code();
                tracing::warn!(code, "a tenant could not take an update of its parcel");
                Spread::Waits
            }
        })
    }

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

    /// Hỏi mọi khách có thể đang giữ kiện của `voice.homes` xem họ đã bắt tay làm tin này chưa. Mỗi khách có hạn chờ riêng: khách này đứng thì vẫn hỏi khách sau, và câu trả lời nói rõ là chưa đủ.
    async fn ask_begun(
        &self,
        holder: &TenantContext,
        voice: Voice<'_>,
        said: &CarrierUpdate,
    ) -> Told {
        let settled = joined_long_ago(holder, voice.homes).await.unwrap_or_else(|error| {
            tracing::warn!(code = error.code(), "the accounts of a tenant cannot be read");
            Vec::new()
        });
        let mut told = Told {
            settled,
            holder: holder.id().as_uuid(),
            begun: Vec::new(),
            unfinished: Vec::new(),
            silent: Vec::new(),
            heard: Heard::ALL,
        };
        let mut asked: Vec<TenantId> = Vec::new();
        for home in voice.homes {
            let heard = self.ask_begun_of(voice, *home, said, &mut asked, &mut told).await;
            let heard = heard.unwrap_or_else(|error| {
                let code = error.code();
                tracing::warn!(code, "tenants did not say which updates they followed");
                Heard::NOT
            });
            told.heard = told.heard.and(heard);
        }
        told
    }

    async fn ask_begun_of(
        &self,
        voice: Voice<'_>,
        home: Uuid,
        said: &CarrierUpdate,
        asked: &mut Vec<TenantId>,
        told: &mut Told,
    ) -> Result<Heard, Error> {
        let token = home_token(home);
        let mut link = self.trail(&token)?;
        while let Some(tenant) = link.next().await? {
            if asked.contains(&tenant.id()) {
                continue;
            }
            asked.push(tenant.id());
            match self.hanging.ask(tenant.id(), self.begun(&tenant, voice, said)).await {
                Some(rows) => {
                    for (begun, waiting) in rows {
                        if waiting {
                            told.unfinished.push((tenant.clone(), begun.row));
                        }
                        told.begun.push(begun);
                    }
                }
                None => told.silent.push(tenant.id()),
            }
        }
        self.heard(home, link.ensure_complete().is_ok(), told).await
    }

    /// Các khách theo dấu tài khoản `home` đã trả lời đủ chưa. `served`: không khách nào bị bỏ qua vì đang nghỉ.
    async fn heard(&self, home: Uuid, served: bool, told: &Told) -> Result<Heard, Error> {
        if served && told.silent.is_empty() {
            return Ok(Heard::ALL);
        }
        // Core bỏ được những nhánh tách từ lâu khỏi CHÍNH khách mà dấu này nêu, không bỏ được những nhánh tách sau khi nó đã gộp. Gộp đã lâu thì mọi thứ của nó tách đi gần đây đều đi từ khách nhận: hỏi theo dấu khách đó.
        let from = if told.settled.contains(&home) { told.holder } else { home };
        let left = Timestamp::now() - Duration::from_days(LEFT_DAYS);
        let token = home_token(from);
        let mut link = self.trail(&token)?.issued_at(left);
        let mut recent = true;
        while let Some(tenant) = link.next().await? {
            recent &= !told.silent.contains(&tenant.id());
        }
        Ok(Heard { every: false, recent: recent && link.ensure_complete().is_ok() })
    }

    /// Thêm vào `found` mọi kiện ở mức `wanted`, theo dấu tách / gộp của từng tài khoản. Khách trong `silent` thì không hỏi nữa. Gặp kiện mang mã hãng trả vẫn hỏi tiếp: hãng có thể đã cấp lại mã đó, kể cả khi sổ ở đây ghi là kiện còn đi (mất tin "đã giao").
    async fn seek(
        &self,
        voice: Voice<'_>,
        wanted: Wanted,
        said: &CarrierUpdate,
        told: &mut Told,
        found: &mut Vec<(TenantContext, Parcel)>,
    ) -> Result<Heard, Error> {
        let key = &tracking_key(&said.tracking_code);
        let mut asked: Vec<TenantId> = Vec::new();
        let mut heard = Heard::ALL;
        for home in voice.homes {
            let token = home_token(*home);
            let mut link = self.trail(&token)?;
            while let Some(tenant) = link.next().await? {
                if asked.contains(&tenant.id()) {
                    continue;
                }
                asked.push(tenant.id());
                if told.silent.contains(&tenant.id()) {
                    continue;
                }
                let find = self.parcels_booked(&tenant, voice.carrier, voice.homes, key, wanted);
                match self.hanging.ask(tenant.id(), find).await {
                    Some(parcels) => {
                        found.extend(parcels.into_iter().map(|parcel| (tenant.clone(), parcel)));
                    }
                    // Khách này hỏng thì cũng như đang tạm nghỉ: vẫn hỏi các khách khác.
                    None => told.silent.push(tenant.id()),
                }
            }
            let served = link.ensure_complete().is_ok();
            heard = heard.and(self.heard(*home, served, told).await?);
        }
        Ok(heard)
    }

    /// Mã `key` hãng đã trả cho một kiện nay ở khách khác, đặt bằng tài khoản khách này đang nắm. Người đang gõ nó vào một kiện ở đây là gõ nhầm. Khách kia tạm nghỉ hay đang hỏng thì không biết được, và
    /// đó không phải là lý do chặn người đang gõ.
    pub(crate) async fn given_elsewhere(
        &self,
        tenant: &TenantContext,
        carrier: &str,
        key: &str,
    ) -> Result<bool, Error> {
        let own = tenant.id().as_uuid();
        let mut homes = homes_of(tenant).await?;
        homes.retain(|home| *home != own);
        homes.push(own);
        let ask = async {
            for home in &homes {
                if self.given_away(own, carrier, *home, key).await? {
                    return Ok(true);
                }
            }
            Ok::<bool, Error>(false)
        };
        match tokio::time::timeout(ASK_WAIT, ask).await {
            Ok(Ok(given)) => Ok(given),
            Ok(Err(error)) => {
                tracing::warn!(code = error.code(), "a tenant did not answer about a parcel");
                Ok(false)
            }
            Err(_) => Ok(false),
        }
    }

    /// Một khách khác `own` đang giữ kiện mang mã `key` hãng trả cho tài khoản của `home`.
    async fn given_away(
        &self,
        own: Uuid,
        carrier: &str,
        home: Uuid,
        key: &str,
    ) -> Result<bool, Error> {
        let token = home_token(home);
        let mut link = self.trail(&token)?;
        while let Some(other) = link.next().await? {
            if other.id().as_uuid() == own {
                continue;
            }
            let given = Wanted::Given;
            if !self.parcels_booked(&other, carrier, &[home], key, given).await?.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Nhận tin của một hãng cho core.
pub(crate) struct Receiver {
    pub(crate) service: Arc<ShippingService>,
    pub(crate) carrier: Arc<dyn Carrier>,
}

impl Receiver {
    fn read(&self, request: &InboundRequest) -> Result<Vec<CarrierUpdate>, Error> {
        let mut updates = self.carrier.read_message(request)?;
        if updates.len() > UPDATES_MAX {
            return Err(Error::bad_request(
                "shipping.message_too_long",
                "One message may tell at most {max} updates.",
            )
            .with_param("max", UPDATES_MAX));
        }
        for said in &mut updates {
            name_it(said);
        }
        // Không có mã vận đơn thì tin không nói về kiện nào: không có gì để giữ, hay để người tìm.
        let count = updates.len();
        updates.retain(|said| clean(&tracking_key(&said.tracking_code)));
        if updates.len() < count {
            let carrier = self.carrier.name();
            tracing::error!(carrier, "a carrier sent updates without a usable tracking code");
        }
        Ok(updates)
    }

    /// Có tin nào nói về một kiện đặt bằng tài khoản của `homes`, ở khách này hay ở nhánh đã tách tiếp khỏi nó. Có khách chưa trả lời thì coi như có: tin chờ ở đây, và người xem thấy nó.
    async fn about_us(&self, homes: &[Uuid], updates: &[CarrierUpdate]) -> Result<bool, Error> {
        let keys: Vec<String> =
            updates.iter().map(|said| tracking_key(&said.tracking_code)).collect();
        let ask = async {
            for home in homes {
                let token = home_token(*home);
                let mut link = self.service.trail(&token)?;
                while let Some(other) = link.next().await? {
                    let find = self.service.parcels_of(&other, self.carrier.name(), homes, &keys);
                    if self.service.hanging.ask(other.id(), find).await.unwrap_or(true) {
                        return Ok(true);
                    }
                }
                if link.ensure_complete().is_err() {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        tokio::time::timeout(ASK_WAIT, ask).await.unwrap_or(Ok(true))
    }
}

#[autoxide_kernel::async_trait]
impl InboundReceiver for Receiver {
    async fn check(
        &self,
        tenant: &TenantContext,
        request: &InboundRequest,
    ) -> Result<InboundCheck, Error> {
        match self.carrier.check_message(tenant, request).await? {
            MessageCheck::Refused => return Ok(InboundCheck::Refused),
            MessageCheck::Answer(answer) => return Ok(InboundCheck::Answer(answer)),
            MessageCheck::Genuine => {}
        }
        let updates = self.read(request)?;
        if updates.is_empty() {
            return Ok(InboundCheck::Answer(self.carrier.answer(request)));
        }
        // Core nhận mỗi mã một lần trong 30 ngày. Mã ở đây là NỘI DUNG các tin: cùng mã tin của hãng mà nói khác là một tin khác. Hai trường hợp hãng gửi lại đúng tin cũ mà phải tới được `receive` lần nữa: tin
        // từng bị bỏ hay đã đưa sang khách khác (`updates::asked_again`), nên lúc đóng của nó nằm trong mã; và khách vừa nhận thêm tài khoản khi gộp, nên chữ ký nay nói được về nhiều kiện hơn, vì vậy các tài khoản cũng nằm trong mã.
        let mut told: Vec<String> = Vec::with_capacity(updates.len());
        for said in &updates {
            let closed = self.service.asked_again(tenant, self.carrier.name(), said).await?;
            let (event, code) = (said.event_id.trim(), tracking_key(&said.tracking_code));
            let status = said.status.map(|status| status.as_str());
            told.push(format!(
                "{event}\n{code}\n{status:?}\n{:?}\n{closed:?}",
                said.collected_minor
            ));
        }
        told.sort_unstable();
        let read = tenant.db().read_latest();
        let rows = read.find::<Account>().order_asc(Account::ID).all().await?;
        let issuer = request.issued_by().as_uuid();
        let mut homes = spoken_for(tenant, request.issued_by(), &rows);
        // Địa chỉ của khách mà khách này từng tách ra khỏi, và chữ ký là của khách này: chỉ nhận khi đúng là nói về kiện của khách này (người vận hành dán địa chỉ cũ cho tài khoản mới). Không thì từ chối để hãng gửi lại
        // và người vận hành thấy: nhận rồi thì tin nằm ở đây mà không kiện nào nghe.
        let known = issuer == tenant.id().as_uuid() || rows.iter().any(|row| row.home == issuer);
        if !known && !self.about_us(&homes, &updates).await? {
            return Ok(InboundCheck::Refused);
        }
        homes.sort_unstable();
        told.push(format!("{homes:?}"));
        Ok(InboundCheck::Delivery(sha256(&told.join("\n\n"))))
    }

    async fn receive(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        request: &InboundRequest,
    ) -> Result<InboundAnswer, Error> {
        let mut updates = self.read(request)?;
        // Mỗi tin khoá theo tên của nó: khoá theo một thứ tự chung, không thì hai máy chủ nhận hai mẻ tin chồng nhau có thể chờ nhau vòng tròn.
        updates.sort_by_cached_key(|said| {
            (said.event_id.trim().to_owned(), tracking_key(&said.tracking_code))
        });
        let rows = transaction.find::<Account>().order_asc(Account::ID).all().await?;
        let homes = spoken_for(tenant, request.issued_by(), &rows);
        let voice = Voice { carrier: self.carrier.name(), homes: &homes };
        let mut ids = Vec::with_capacity(updates.len());
        for said in &updates {
            ids.push(note(transaction, tenant, voice, said, None).await?);
        }
        #[cfg(test)]
        self.service.heard.lock().unwrap().push((tenant.clone(), ids.clone()));
        let job = FollowUpdates { ids };
        let options = EnqueueOptions::default();
        self.service.jobs.enqueue(transaction, tenant, &job, options).await?;
        Ok(self.carrier.answer(request))
    }

    fn refusal(&self) -> Option<InboundAnswer> {
        self.carrier.refusal()
    }
}

/// Những tài khoản mà một tin gửi tới địa chỉ của `issuer` nói được, ở khách `tenant` đang nắm chúng (`accounts`).
///
/// - Địa chỉ của một khách ĐÃ GỘP vào đây: không ai dán nó cho tài khoản khác nữa (`GET /shipping/carriers` thôi đưa nó ra), nên chỉ là tài khoản của khách đó, và của những khách từng gộp vào nó trước. Chúng sang đây
///   trong cùng một lượt gộp nên có cùng `joined_at`; không phân biệt được hơn thế thì gộp chung cả nhóm.
/// - Địa chỉ của chính khách này: người vận hành có thể đã dán nó cho mọi tài khoản sau khi gộp, nên là mọi tài khoản nó nắm.
fn spoken_for(tenant: &TenantContext, issuer: TenantId, accounts: &[Account]) -> Vec<Uuid> {
    let (own, issuer) = (tenant.id().as_uuid(), issuer.as_uuid());
    // Vừa gộp xong mà việc sau gộp chưa chạy (`raise_accounts`) thì dòng còn ở nút của khách bị gộp.
    let came = |row: &Account| (row.org_id == scope::root(tenant)).then_some(row.joined_at);
    let theirs = accounts.iter().find(|row| row.home == issuer && issuer != own);
    if let Some(theirs) = theirs {
        let along = accounts.iter().filter(|row| row.home != own);
        let along = along.filter(|row| came(row) == came(theirs)).map(|row| row.home);
        let mut homes = vec![issuer];
        homes.extend(along.filter(|home| *home != issuer));
        return homes;
    }
    let mut homes = vec![own];
    homes.extend(accounts.iter().map(|row| row.home).filter(|home| *home != own));
    homes
}

/// Hãng cấp lại mã sau khi vận đơn trước đã xong, nên một tài khoản có thể có nhiều kiện mang cùng mã. Giờ của chuyện trong tin nói nó là của kiện nào: kiện nhận mã sau cùng tính tới lúc đó. Trạng thái của kiện thì không
/// nói được gì, vì chính tin "đã giao" của kiện cũ có thể đã mất. Giữ lại trong `found` một kiện cho mỗi tài khoản.
///
/// `false`: có tài khoản mà giờ không đủ rõ để chọn. Hãng cấp mã vào lúc nào đó từ khi lập kiện tới khi máy chủ biết mã, có thể cách nhau vài ngày nếu câu trả lời đặt bị mất: chuyện xảy ra trong khoảng đó là của kiện trước
/// hay của kiện này thì không biết được. Trước lúc lập kiện chưa tới [`TOLD_BY_DAY`] cũng vậy: có thể là của kiện này mà hãng chỉ báo ngày hay báo nhầm múi giờ.
fn one_for_each_account(found: &mut Vec<(TenantContext, Parcel)>, said: &CarrierUpdate) -> bool {
    let mut accounts: HashMap<Option<Uuid>, Vec<(Timestamp, Timestamp, Uuid)>> = HashMap::new();
    for (_, one) in found.iter().filter(|(_, one)| one.code_given) {
        let line = (code_since(one), one.created_at, one.id);
        accounts.entry(one.booked_in).or_default().push(line);
    }
    let mut dropped: Vec<Uuid> = Vec::new();
    for mut line in accounts.into_values().filter(|line| line.len() > 1) {
        line.sort_unstable();
        line.reverse();
        let near = line.iter().position(|(_, made, _)| said.at + TOLD_BY_DAY >= *made);
        let Some(chosen) = near.filter(|near| said.at + CLOCKS_DIFFER >= line[*near].0) else {
            return false;
        };
        line.remove(chosen);
        dropped.extend(line.into_iter().map(|(.., id)| id));
    }
    found.retain(|(_, one)| !dropped.contains(&one.id));
    true
}

/// Các khách mà `tenant` nắm tài khoản ở hãng: chính nó, và những khách đã gộp vào nó.
pub(crate) async fn homes_of(tenant: &TenantContext) -> Result<Vec<Uuid>, Error> {
    let read = tenant.db().read_latest();
    let rows = read.find::<Account>().order_asc(Account::ID).select((Account::HOME,)).all().await?;
    Ok(rows.into_iter().map(|(home,)| home).collect())
}

/// Những tài khoản trong `homes` đã gộp vào `holder` quá [`LEFT_DAYS`] ngày.
async fn joined_long_ago(holder: &TenantContext, homes: &[Uuid]) -> Result<Vec<Uuid>, Error> {
    let own = holder.id().as_uuid();
    let left = Timestamp::now() - Duration::from_days(LEFT_DAYS);
    let read = holder.db().read_latest();
    let find = read.find::<Account>().filter(Account::JOINED_AT.lt(Some(left)));
    let rows = find.select((Account::HOME,)).all().await?;
    let rows = rows.into_iter().map(|(home,)| home);
    Ok(rows.filter(|home| *home != own && homes.contains(home)).collect())
}

/// Ghi rằng khách này có tài khoản ở hãng, trước khi kiện đầu tiên đặt bằng nó: khách này bị gộp thì dòng đó sang khách nhận (`entity::Account`).
pub(crate) async fn remember_account(
    transaction: &TenantTx,
    tenant: &TenantContext,
) -> Result<(), Error> {
    let own = tenant.id().as_uuid();
    let known = || transaction.find::<Account>().filter(Account::HOME.eq(own));
    if known().exists().await? {
        return Ok(());
    }
    transaction.lock_key("shipping.account").await?;
    if known().exists().await? {
        return Ok(());
    }
    let row = Account {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: scope::root(tenant),
        home: own,
        created_at: Timestamp::now(),
        joined_at: None,
    };
    transaction.insert(row).exec().await.map(drop)
}

/// PostgreSQL không giữ được ký tự NUL, và không mã thật nào có ký tự điều khiển.
fn clean(text: &str) -> bool {
    !text.is_empty() && !text.chars().any(char::is_control)
}

/// Tin thiếu mã của nó, hay mã không vừa cột, thì lấy nội dung làm mã: tiền trong tin không được mất chỉ vì bộ nối quên một trường.
fn name_it(said: &mut CarrierUpdate) {
    let event = said.event_id.trim();
    if clean(event) && event.chars().count() <= EVENT_MAX {
        return;
    }
    let status = said.status.map(|status| status.as_str());
    let (code, at) = (tracking_key(&said.tracking_code), said.at.as_unix_micros());
    let content = format!("{event}\n{code}\n{status:?}\n{:?}\n{at}", said.collected_minor);
    said.event_id = format!("content:{}", sha256(&content));
}

/// Sau khi gộp, tài khoản của khách đã gộp là của CẢ khách nhận: đưa dòng của nó lên gốc, để sau này tách nút đó ra thì tài khoản ở lại.
pub(crate) async fn raise_accounts(tenant: &TenantContext) -> Result<(), Error> {
    let root = scope::root(tenant);
    let work = move || async move {
        let transaction = tenant.db().begin_write().await?;
        let now = Some(micros(Timestamp::now()));
        let update = transaction.update::<Account>().set(Account::ORG_ID, root);
        let update = update.set(Account::JOINED_AT, now);
        update.filter(Account::ORG_ID.ne(root)).exec().await?;
        // Gộp từ trước khi có cột: không biết lúc nào, nên tính từ bây giờ.
        let update = transaction.update::<Account>().set(Account::JOINED_AT, now);
        let update = update.filter(Account::JOINED_AT.is_null());
        update.filter(Account::HOME.ne(tenant.id().as_uuid())).exec().await?;
        transaction.commit().await
    };
    tenant.db().write_with_retry(work).await
}
