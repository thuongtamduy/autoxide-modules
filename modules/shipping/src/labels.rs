//! Nhãn của kiện: hỏi hãng một lần, rồi giữ bản đó vài ngày ở module `files` để in lại được cả khi hãng không trả lời, và để hỏi ít hơn.
//!
//! - Nhãn có tên, số điện thoại, địa chỉ người mua. Nên file thuộc về KIỆN, không về nhân viên bấm in (đó không phải dữ liệu của họ, và không được nằm trong file của họ); tự xoá sau [`KEEP`]; ngoài module này chỉ
//!   người có quyền `files.manage` thấy nó; mỗi lần đọc qua đây vẫn vào nhật ký đọc dữ liệu cá nhân.
//! - Nhãn chỉ đúng với vận đơn, địa chỉ và số tiền thu hộ lúc in: tên file mang cả ba, nên nhân viên báo hãng đã có địa chỉ hay số tiền mới thì bản cũ không được đưa ra nữa.
//! - Chỉ giữ, và chỉ đưa bản giữ, khi hàng CHƯA đi và đơn khớp với điều hãng cầm ([`steady`]). Đang lệch thì nhãn nói gì không biết được; hàng đi rồi thì người mua có thể đã đòi xoá dữ liệu.
//! - `files` tắt, không có trong gói, hết chỗ, không nhận loại file đó, hay chưa quét xong virus: vẫn đưa nhãn của hãng như thường, chỉ là không giữ được.

use autoxide_files::api::{Attachments, FileInfo, NewFile, RecordFiles, RecordKey, Which};
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Cond;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::secret::{hex, hmac_sha256, sha256};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use futures_util::TryStreamExt as _;
use std::sync::Arc;
use uuid::Uuid;

use crate::api::{CarrierLabel, ParcelStatus as Status};
use crate::bookings::{by_hand, reference, within};
use crate::entity::{Parcel, booking};
use crate::errors::{carrier_silent, is_refusal, parcel_not_found};
use crate::permissions::SHIPPING_LABELS;
use crate::service::{ShippingService, UNIT, micros};
use crate::steps::status_of;

/// Đủ để in lại trong lúc hàng còn ở cửa hàng; sau đó hỏi hãng.
const KEEP: Duration = Duration::from_days(LABEL_DAYS as i64);
pub(crate) const LABEL_DAYS: u32 = 3;
const FILES_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Loại nhãn một hãng được trả, và đuôi file của nó.
const TYPES: [(&str, &str); 3] =
    [("application/pdf", "pdf"), ("image/png", "png"), ("text/plain", "txt")];

fn kind_of(content_type: &str) -> Option<(&'static str, &'static str)> {
    TYPES.into_iter().find(|(known, _)| *known == content_type)
}

/// Chỗ giữ nhãn, "nếu có": thiếu module `files` thì nhãn hỏi hãng mỗi lần.
pub(crate) struct LabelFiles {
    pub(crate) store: RecordFiles,
    pub(crate) attached: Option<Arc<dyn Attachments>>,
}

/// Phần đầu tên file: vận đơn, địa chỉ và số tiền mà hãng đang cầm. File do module tự đặt tên, và chỉ module gắn file vào kiện, nên tên là đủ để nhận ra nhãn này.
fn booking_name(parcel: &Parcel) -> String {
    let parts = [&parcel.carrier, &parcel.tracking_code, &parcel.booked_ref];
    let parts = parts.map(|part| part.as_deref().unwrap_or_default());
    let address = parcel.asked_address_at.map(|at| at.as_unix_micros());
    let held = format!("{}\n{address:?}\n{:?}", parts.join("\n"), parcel.asked_minor);
    let mut name = sha256(&held);
    name.truncate(16);
    format!("label-{name}")
}

/// Phần đầu tên file của câu trả lời cho lệnh hỏi lúc `asked`.
fn asked_name(name: &str, asked: Timestamp) -> String {
    format!("{name}-{:016x}-", asked.as_unix_micros())
}

/// Hàng còn ở cửa hàng, và hãng cầm đúng địa chỉ, số tiền của đơn. Đang lệch thì người làm có thể vừa sửa ở trang của hãng mà chưa báo ở đây.
fn steady(parcel: &Parcel) -> bool {
    matches!(status_of(parcel), Status::Waiting | Status::Ready)
        && parcel.address_at == parcel.asked_address_at
        && parcel.asked_minor.is_none_or(|asked| asked == parcel.cash_minor)
}

/// Đọc, ghi kho file mà treo thì thôi: người đang chờ in vẫn có nhãn của hãng.
async fn in_time<T>(work: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    let done = tokio::time::timeout(FILES_WAIT, work).await;
    done.unwrap_or_else(|_| Err(Error::internal("the file storage did not answer in time")))
}

impl LabelFiles {
    /// Bản đã giữ, còn hạn, của câu trả lời cho lần HỎI hãng gần nhất: câu trả lời của lần hỏi trước có thể về sau.
    async fn kept(
        &self,
        tenant: &TenantContext,
        parcel: &Parcel,
    ) -> Result<Option<CarrierLabel>, Error> {
        let Some(attached) = &self.attached else { return Ok(None) };
        let Some(asked) = parcel.label_asked_at else { return Ok(None) };
        let record = RecordKey::new("shipping.parcel", parcel.id)?;
        let page = attached.list(tenant, &record, &PageRequest::first(100, Order::Desc)).await?;
        let (name, old) = (booking_name(parcel), Timestamp::now() - KEEP);
        let name = asked_name(&name, asked);
        let ours = |file: &FileInfo| {
            // Job xoá file hết hạn mỗi giờ một lần: quá hạn mà chưa xoá thì cũng coi như không còn.
            file.name.starts_with(&name) && file.created_at > old
        };
        let Some(newest) = page.data.into_iter().find(ours) else { return Ok(None) };
        let Some((content_type, _)) = kind_of(&newest.content_type) else { return Ok(None) };
        // Lần giữ trước có thể đứt trước khi đóng file. Đã đóng rồi thì lệnh này không đổi gì.
        self.shut(tenant, &record, newest.id).await?;
        let opened = attached.open(tenant, &record, newest.id).await?;
        let mut content = Vec::new();
        let mut chunks = opened.content;
        while let Some(chunk) = chunks.try_next().await? {
            content.extend_from_slice(&chunk);
        }
        Ok(Some(CarrierLabel::new(content_type, content)))
    }

    async fn keep(
        &self,
        tenant: &TenantContext,
        parcel: &Parcel,
        label: &CarrierLabel,
        ending: &str,
        asked: Timestamp,
    ) -> Result<(), Error> {
        let record = RecordKey::new("shipping.parcel", parcel.id)?;
        // Băm nội dung; tên làm khoá cho tiện, không phải là bí mật.
        let name = booking_name(parcel);
        let mut content = hex(&hmac_sha256(name.as_bytes(), &label.content));
        content.truncate(16);
        let key = format!("{}{content}", asked_name(&name, asked));
        let file = format!("{key}.{ending}");
        let file = NewFile::new(key, file, label.content_type, label.content.clone());
        let file = file.delete_after(Timestamp::now() + KEEP);
        let stored = self.store.store(tenant, Actor::system(), &record, file).await?;
        self.shut(tenant, &record, stored.id).await
    }

    /// Nhãn chỉ đọc qua module này: không ai mở file của nó ra công khai được, kể cả người có `files.manage`.
    async fn shut(
        &self,
        tenant: &TenantContext,
        record: &RecordKey,
        id: Uuid,
    ) -> Result<(), Error> {
        self.store.hide(tenant, Actor::system(), record, Which::Only(&[id])).await.map(drop)
    }
}

impl ShippingService {
    /// Nhãn của kiện và tên file để tải về. `again`: hỏi lại hãng dù đang giữ một bản.
    pub(crate) async fn label(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        again: bool,
    ) -> Result<(CarrierLabel, String), Error> {
        let parcel = self.read_parcel(tenant, id).await?;
        let read = tenant.db().read_latest();
        let hidden = parcel_not_found;
        UNIT.require_at(principal, &read, &SHIPPING_LABELS, parcel.org_id, hidden).await?;
        if parcel.booking != booking::BOOKED || by_hand(&parcel) {
            return Err(Error::conflict(
                "shipping.no_label",
                "Only a parcel booked with a connected carrier has a label.",
            ));
        }
        let kept = match !again && steady(&parcel) {
            false => None,
            true => in_time(self.labels.kept(tenant, &parcel)).await.unwrap_or_else(|error| {
                tracing::debug!(code = error.code(), "a kept label cannot be read");
                None
            }),
        };
        let label = match kept {
            Some(label) => label,
            None => self.ask_label(tenant, &parcel).await?,
        };
        let ending = kind_of(label.content_type).map_or("txt", |(_, ending)| ending);
        // Ghi nhật ký đọc trước khi đưa nhãn ra: không ghi được thì không đưa.
        let fields = ["recipient_name", "recipient_phone", "address"];
        self.reads.record(tenant, principal, "shipping", "shipping.parcel", &[id], &fields).await?;
        Ok((label, format!("{}.{ending}", parcel.number)))
    }

    /// Hỏi hãng, và giữ lại câu trả lời nếu giữ được.
    async fn ask_label(
        &self,
        tenant: &TenantContext,
        parcel: &Parcel,
    ) -> Result<CarrierLabel, Error> {
        let carrier = self.carrier_of(tenant, parcel)?;
        let asked = micros(Timestamp::now());
        let label = match within(carrier.label(tenant, reference(parcel))).await {
            // Hãng nói không: bản giữ của lần trước cũng không còn dùng được. Hãng im thì chưa biết gì mới.
            Err(error) if is_refusal(&error) => {
                self.label_answered(tenant, parcel.id, asked).await?;
                return Err(error);
            }
            Err(error) => {
                tracing::warn!(code = error.code(), "a carrier gave no label");
                return Err(carrier_silent());
            }
            Ok(label) => label,
        };
        self.label_answered(tenant, parcel.id, asked).await?;
        let Some((_, ending)) = kind_of(label.content_type) else {
            return Err(Error::internal("a carrier answered a label of an unknown type"));
        };
        if !steady(parcel) {
            return Ok(label);
        }
        let keep = self.labels.keep(tenant, parcel, &label, ending, asked);
        if let Err(error) = in_time(keep).await {
            tracing::warn!(code = error.code(), "a label is not kept for printing again");
        }
        Ok(label)
    }

    /// Hãng đã trả lời lệnh hỏi nhãn lúc `asked`: mọi bản giữ của lệnh hỏi trước đều cũ, kể cả khi bản này không giữ được. Lệnh hỏi trước mà hãng trả lời sau thì không lùi mốc này.
    async fn label_answered(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        asked: Timestamp,
    ) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<Parcel>();
            let update = update.set(Parcel::LABEL_ASKED_AT, Some(asked));
            let older = Parcel::LABEL_ASKED_AT.lt(Some(asked));
            let older = Cond::any().with(Parcel::LABEL_ASKED_AT.is_null()).with(older);
            update.filter(Parcel::ID.eq(id)).filter(older).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }
}
