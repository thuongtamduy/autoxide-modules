//! Địa chỉ nhận tin của hãng: `POST /shipping/webhooks/{carrier}/{token}`. Mỗi khách thuê một địa chỉ cho mỗi hãng.
//!
//! - `token` nêu khách và một mã dẫn xuất từ khoá của khách đó (HMAC trên tên hãng): không lưu ở đâu, không đoán được. Nó chỉ để tìm khách; chữ ký của hãng do bộ nối kiểm bằng khoá bí
//!   mật của khách đó, trên đúng các byte đã nhận.
//! - Sau khi tách hay gộp, hãng vẫn gửi tới địa chỉ cũ: core biết dữ liệu của khách đó đã sang đâu (`link_tenants`), và chỉ kiện đặt bằng tài khoản của khách ghi trong địa chỉ
//!   (`Parcel::booked_in`) mới nghe tin tới đó. Khách đó đã bị gộp thì khách nhận nó kiểm chữ ký thay (`entity::Account` nói ai nhận ai). Vì vậy tài khoản của khách này không bao giờ nói được gì về kiện của khách kia.
//! - Khung nhận webhook của core (`unstable::provider`) còn thử nghiệm nên không dùng (`docs/CORE-REQUESTS.md`).

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Headers;
use autoxide_kernel::tenancy::{CrossTenant, TenantContext, TenantId, link_token};
use autoxide_kernel::time::Timestamp;
use hmac::{Hmac, KeyInit, Mac};
use modules_common::scope;
use sha2::Sha256;
use uuid::Uuid;

use crate::api::{CarrierMessage, CarrierUpdate};
use crate::entity::Account;
use crate::service::ShippingService;
use crate::text::tracking_key;
use crate::updates::{Begun, EVENT_MAX, Taken, Voice, Wanted};

const PURPOSE: &str = "shipping.webhook";
/// Một request nêu nhiều hơn chừng này tin thì không phải là một tin nhắn, mà là một file.
const UPDATES_MAX: usize = 500;

/// Chờ các khách khác trả lời một câu hỏi phụ. Khách không trả lời kịp thì coi như đang tạm nghỉ.
pub(crate) const ASK_WAIT: std::time::Duration = std::time::Duration::from_secs(4);

/// Câu trả lời của một khách trong hạn chờ; `None`: nó lỗi hay không trả lời kịp. Chỉ bọc việc ĐỌC, vì hết giờ là cắt ngang.
async fn in_time<T>(ask: impl Future<Output = Result<T, Error>>) -> Option<T> {
    match tokio::time::timeout(ASK_WAIT, ask).await {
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

/// Mở khách ghi trong địa chỉ, và các khách dữ liệu của nó đã sang.
pub(crate) const RECEIVE: CrossTenant = CrossTenant::new(
    "shipping.receive_updates",
    "Open the tenant whose account at a carrier a parcel was booked with, and those its parcels went to in a split or merge.",
);

fn unknown() -> Error {
    Error::not_found("shipping.webhook_unknown", "There is no such address.")
}

fn signed(key: &[u8; 32], carrier: &str) -> Result<Hmac<Sha256>, Error> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(Error::internal)?;
    mac.update(carrier.as_bytes());
    Ok(mac)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let pair = |at: usize| u8::from_str_radix(text.get(at..at + 2)?, 16).ok();
    (text.len() == 64).then(|| (0..64).step_by(2).map(pair).collect())?
}

/// Dạng token nêu khách `home`, như `link_token` viết; phần sau dấu chấm không ai đọc ở đây.
fn home_token(home: Uuid) -> String {
    format!("t{}.home", home.simple())
}

/// Kết quả đưa một mẻ tin đi các khách.
pub(crate) struct Spread<'u> {
    /// Chưa thấy kiện ở khách nào hỏi được.
    pub left: Vec<&'u CarrierUpdate>,
    /// Thấy kiện, nhưng khách giữ nó đang chỉ đọc.
    pub held: Vec<&'u CarrierUpdate>,
    /// Có khách đang tạm nghỉ hay không trả lời nên chưa hỏi được.
    pub blocked: bool,
    /// Các dòng đã ghi cho những tin có kiện nhận.
    pub done: Vec<Uuid>,
    /// Khách không trả lời: không hỏi nữa trong lượt này.
    silent: Vec<TenantId>,
}

/// Ai đã bắt tay làm những tin nào.
#[derive(Default)]
struct Told<'u> {
    rows: Vec<(&'u CarrierUpdate, Vec<Begun>)>,
    /// Các dòng còn dở.
    unfinished: Vec<(TenantContext, Uuid)>,
    /// Khách không trả lời: mỗi khách chỉ được chờ một lần trong cả lượt.
    silent: Vec<TenantId>,
}

impl Told<'_> {
    fn of(&self, said: &CarrierUpdate) -> &[Begun] {
        let row = self.rows.iter().find(|(one, _)| std::ptr::eq(*one, said));
        row.map_or(&[], |(_, begun)| begun)
    }
}

impl ShippingService {
    /// Phần cuối của địa chỉ nhận tin, để dán vào trang của hãng.
    pub(crate) async fn webhook_path(
        &self,
        tenant: &TenantContext,
        carrier: &str,
    ) -> Result<String, Error> {
        let key = self.secret.derive_for(tenant.id(), PURPOSE).await?;
        let raw = hex(&signed(&key, carrier)?.finalize().into_bytes());
        Ok(format!("/api/v1/shipping/webhooks/{carrier}/{}", link_token(tenant, &raw)))
    }

    async fn is_address_of(
        &self,
        issuer: TenantId,
        carrier: &str,
        raw: &str,
    ) -> Result<bool, Error> {
        let Some(given) = unhex(raw) else { return Ok(false) };
        // Cả khoá gốc cũ còn trong hạn xoay: địa chỉ đã dán ở trang của hãng vẫn dùng được.
        for key in self.secret.verification_keys_for(issuer, PURPOSE).await? {
            // `verify_slice` so trong thời gian không đổi.
            if signed(&key, carrier)?.verify_slice(&given).is_ok() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Đưa các tin tới kiện của chúng, ở bất cứ khách nào đang giữ kiện đặt bằng tài khoản của `voice.homes`. Tin đã có khách bắt tay làm thì thôi.
    pub(crate) async fn spread<'u>(
        &self,
        voice: Voice<'_>,
        left: Vec<&'u CarrierUpdate>,
    ) -> Result<Spread<'u>, Error> {
        // Mã có thể đã sang kiện khác từ lúc tin được làm, nên hỏi trước khi tìm kiện. Khách nào không trả lời được thì bỏ qua: nó hỏng không phải là lý do để tin của khách khác đứng lại.
        let mut told = Told::default();
        if let Err(error) = self.ask_begun(voice, &left, &mut told).await {
            tracing::warn!(code = error.code(), "tenants did not say which updates they followed");
        }
        for (tenant, row) in &told.unfinished {
            if let Err(error) = self.work_on(tenant, *row).await {
                tracing::warn!(code = error.code(), "an update of a parcel is worked on later");
            }
        }
        let silent = std::mem::take(&mut told.silent);
        let blocked = !silent.is_empty();
        let mut spread = Spread { left, held: Vec::new(), blocked, done: Vec::new(), silent };
        for wanted in Wanted::ALL {
            // Kiện đã huỷ chỉ nhận tin khi chắc rằng không ai khác mang mã đó: còn khách chưa hỏi được thì tin chờ.
            if wanted == Wanted::Gone && spread.blocked {
                break;
            }
            self.spread_to(voice, wanted, &told, &mut spread).await?;
            // Không hãng nào trả mã đó cho tài khoản khác: tin đã làm thì là chính nó.
            for update in std::mem::take(&mut spread.left) {
                match told.of(update).iter().find(|begun| begun.is(None)) {
                    Some(begun) => spread.done.push(begun.row),
                    None => spread.left.push(update),
                }
            }
        }
        Ok(spread)
    }

    /// Hỏi mọi khách đang giữ kiện của `voice.homes` xem họ đã bắt tay làm tin nào. Mỗi khách có hạn chờ riêng: khách này đứng thì vẫn hỏi khách sau.
    async fn ask_begun<'u>(
        &self,
        voice: Voice<'_>,
        all: &[&'u CarrierUpdate],
        told: &mut Told<'u>,
    ) -> Result<(), Error> {
        told.rows = all.iter().map(|said| (*said, Vec::new())).collect();
        let mut asked: Vec<TenantId> = Vec::new();
        for home in voice.homes {
            let token = home_token(*home);
            let link = self.directory.link_tenants(&RECEIVE, None, &token)?;
            let mut link = link.ok_or_else(unknown)?;
            while let Some(tenant) = link.next().await? {
                if asked.contains(&tenant.id()) {
                    continue;
                }
                asked.push(tenant.id());
                let ask = async {
                    for (said, rows) in &mut told.rows {
                        for (begun, waiting) in self.begun(&tenant, voice, said).await? {
                            if waiting {
                                told.unfinished.push((tenant.clone(), begun.row));
                            }
                            rows.push(begun);
                        }
                    }
                    Ok(())
                };
                if in_time(ask).await.is_none() {
                    told.silent.push(tenant.id());
                }
            }
        }
        Ok(())
    }

    /// Một mức của [`Self::spread`], theo dấu tách / gộp của từng tài khoản.
    async fn spread_to(
        &self,
        voice: Voice<'_>,
        wanted: Wanted,
        told: &Told<'_>,
        spread: &mut Spread<'_>,
    ) -> Result<(), Error> {
        let mut asked: Vec<TenantId> = Vec::new();
        for home in voice.homes {
            if spread.left.is_empty() {
                return Ok(());
            }
            let token = home_token(*home);
            let link = self.directory.link_tenants(&RECEIVE, None, &token)?;
            let mut link = link.ok_or_else(unknown)?;
            while !spread.left.is_empty()
                && let Some(tenant) = link.next().await?
            {
                if asked.contains(&tenant.id()) || spread.silent.contains(&tenant.id()) {
                    continue;
                }
                asked.push(tenant.id());
                for update in std::mem::take(&mut spread.left) {
                    if spread.silent.contains(&tenant.id()) {
                        spread.left.push(update);
                        continue;
                    }
                    let key = &tracking_key(&update.tracking_code);
                    let find = self.parcel_booked(&tenant, voice.carrier, voice.homes, key, wanted);
                    let Some(found) = in_time(find).await else {
                        // Khách này hỏng thì cũng như đang tạm nghỉ: tin của các khách khác vẫn đi.
                        spread.blocked = true;
                        spread.silent.push(tenant.id());
                        spread.left.push(update);
                        continue;
                    };
                    let Some(parcel) = found else {
                        spread.left.push(update);
                        continue;
                    };
                    let begun = told.of(update);
                    match self.receive(&tenant, voice, update, parcel, begun).await {
                        Ok(Taken::Held) => spread.held.push(update),
                        Ok(Taken::Done(row)) => spread.done.push(row),
                        // Đọc được mà không ghi được: tin chờ ở khách nắm tài khoản, tin của các khách khác vẫn đi.
                        Err(error) => {
                            let code = error.code();
                            tracing::warn!(code, "a tenant could not take an update of its parcel");
                            spread.held.push(update);
                        }
                    }
                }
            }
            if spread.left.is_empty() {
                return Ok(());
            }
            match link.ensure_complete() {
                // Đang bảo trì, đang được dời: chốc lát nữa là xong, hãng gửi lại cả tin nhắn; tin nào đã nhận thì lần sau không làm gì.
                Err(error) if error.kind().status() >= 500 => return Err(try_later(&error)),
                // Tạm nghỉ thì có thể rất lâu: không để nó chặn tin của các khách khác.
                Err(_) => spread.blocked = true,
                Ok(()) => {}
            }
        }
        Ok(())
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
            Ok(false)
        };
        Ok(in_time(ask).await.unwrap_or(false))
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
        let link = self.directory.link_tenants(&RECEIVE, None, &token)?;
        let mut link = link.ok_or_else(unknown)?;
        while let Some(other) = link.next().await? {
            if other.id().as_uuid() == own {
                continue;
            }
            let given = Wanted::Given;
            if self.parcel_booked(&other, carrier, &[home], key, given).await?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Nhận một tin nhắn của hãng. Trả số tin trong đó.
    pub(crate) async fn carrier_message(
        &self,
        carrier: &str,
        token: &str,
        headers: &Headers,
        body: &[u8],
    ) -> Result<usize, Error> {
        let plug = self.carriers.get(carrier).ok_or_else(unknown)?;
        let follow = || self.directory.link_tenants(&RECEIVE, None, token)?.ok_or_else(unknown);
        let mut link = follow()?;
        let issuer = link.issued_by();
        if !self.is_address_of(issuer, carrier, link.raw()).await? {
            return Err(unknown());
        }
        let issuer = issuer.as_uuid();
        let mut keeper = link.next().await?;
        if keeper.as_ref().map(|tenant| tenant.id().as_uuid()) != Some(issuer) {
            // Khách ghi trong địa chỉ không mở được. Đang được dời, tách hay gộp thì 503 để hãng gửi lại. Đã gộp thì CHỈ khách đã nhận nó mới nắm tài khoản của nó: khách từng tách ra
            // từ nó thì không, dù cũng nằm trên đường đi của dữ liệu.
            link.ensure_complete().map_err(|error| try_later(&error))?;
            link = follow()?;
            keeper = None;
            while let Some(tenant) = link.next().await? {
                if homes_of(&tenant).await?.contains(&issuer) {
                    keeper = Some(tenant);
                    break;
                }
            }
        }
        let Some(keeper) = keeper else {
            link.ensure_complete().map_err(|error| try_later(&error))?;
            return Err(unknown());
        };
        let message = CarrierMessage { headers, body };
        let updates = plug.read_webhook(&keeper, message).await.map_err(|error| {
            tracing::warn!(carrier, code = error.code(), "a message of a carrier was refused");
            if (400..500).contains(&error.kind().status()) { not_theirs() } else { error }
        })?;
        if updates.len() > UPDATES_MAX {
            return Err(not_theirs());
        }
        // Khách này nói được về mọi kiện đặt bằng tài khoản nó nắm: người vận hành có thể đã đổi địa chỉ ở trang của hãng sau khi gộp.
        // Đúng khoá của nó rồi thì địa chỉ cũ của khách đã gộp cũng như địa chỉ của chính nó.
        let mut homes = vec![issuer];
        for home in std::iter::once(keeper.id().as_uuid()).chain(homes_of(&keeper).await?) {
            if !homes.contains(&home) {
                homes.push(home);
            }
        }
        let count = updates.len();
        let left: Vec<&CarrierUpdate> = updates.iter().filter(|one| usable(one)).collect();
        if left.len() < count {
            tracing::error!(carrier, "a carrier sent updates without a usable id or code");
        }
        let voice = Voice { carrier, homes: &homes };
        let spread = self.spread(voice, left).await?;
        // Chưa ai biết mã đó, hay khách giữ kiện đang không nhận được: giữ ở đây, job đưa đi sau.
        for update in spread.held.into_iter().chain(spread.left) {
            if self.keep(&keeper, voice, update).await? == Taken::Held {
                return Err(webhook_later());
            }
        }
        Ok(updates.len())
    }
}

/// Các khách mà `tenant` nắm tài khoản ở hãng: chính nó, và những khách đã gộp vào nó.
pub(crate) async fn homes_of(tenant: &TenantContext) -> Result<Vec<Uuid>, Error> {
    let read = tenant.db().read_latest();
    let rows = read.find::<Account>().order_asc(Account::ID).select((Account::HOME,)).all().await?;
    Ok(rows.into_iter().map(|(home,)| home).collect())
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
    };
    transaction.insert(row).exec().await.map(drop)
}

/// Tin có mã của nó và mã vận đơn, vừa cột.
fn usable(said: &CarrierUpdate) -> bool {
    let (event, key) = (said.event_id.trim(), tracking_key(&said.tracking_code));
    // PostgreSQL không giữ được ký tự NUL, và không mã thật nào có ký tự điều khiển.
    let clean = |text: &str| !text.is_empty() && !text.chars().any(char::is_control);
    clean(event) && event.chars().count() <= EVENT_MAX && clean(&key)
}

/// Khách đang nghỉ, chỉ đọc hay đang được dời: hãng phải gửi lại sau. Nhiều hãng thôi gửi khi nhận 4xx, nên luôn là 503.
fn try_later(error: &Error) -> Error {
    tracing::warn!(code = error.code(), "a message of a carrier has to come again");
    webhook_later()
}

fn webhook_later() -> Error {
    Error::unavailable(
        "shipping.webhook_later",
        "This shop cannot take messages now. Send it again later.",
    )
}

/// Sau khi gộp, tài khoản của khách đã gộp là của CẢ khách nhận: đưa dòng của nó lên gốc, để sau này tách nút đó ra thì tài khoản ở lại.
pub(crate) async fn raise_accounts(tenant: &TenantContext) -> Result<(), Error> {
    let root = scope::root(tenant);
    let work = move || async move {
        let transaction = tenant.db().begin_write().await?;
        let update = transaction.update::<Account>().set(Account::ORG_ID, root);
        update.filter(Account::ORG_ID.ne(root)).exec().await?;
        transaction.commit().await
    };
    tenant.db().write_with_retry(work).await
}

/// Một câu cho mọi cách sai: chữ ký, nội dung không đọc được. Nói rõ hơn thì giúp người đang dò.
fn not_theirs() -> Error {
    Error::forbidden(
        "shipping.webhook_refused",
        "This message was not accepted: its signature is wrong or it cannot be read.",
    )
}
