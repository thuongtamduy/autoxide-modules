//! Tin hãng gửi về: `POST /shipping/webhooks/{hãng}/{token}`, địa chỉ do core cấp và giữ (`autoxide_kernel::inbound`), mỗi khách thuê một địa chỉ cho mỗi hãng.
//!
//! - Core tìm khách theo địa chỉ, giới hạn cỡ và nhịp, và nhớ tin đã nhận. Khách của tin luôn là khách mà địa chỉ được cấp cho, và bộ nối kiểm chữ ký bằng khoá của đúng khách đó ([`Receiver`]): tài khoản của
//!   khách này không bao giờ nói được gì về kiện của khách kia.
//! - Nhận là GHI LẠI, trong transaction của core (`updates.rs`); làm theo là việc của job ngay sau đó, và ở đó mới tìm kiện của tin ([`ShippingService::follow_message`]).

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::inbound::{InboundAnswer, InboundCheck, InboundReceiver, InboundRequest};
use autoxide_kernel::job::EnqueueOptions;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Duration;
use std::sync::Arc;
use uuid::Uuid;

use crate::api::{Carrier, CarrierUpdate, MessageCheck, ParcelStatus as Status};
use crate::entity::{Parcel, Update};
use crate::jobs::FollowUpdates;
use crate::service::ShippingService;
use crate::steps::{is_over, status_of};
use crate::text::tracking_key;
use crate::updates::{EVENT_MAX, Wanted, forgotten, is_past, note, said_again};

/// Một request nêu nhiều hơn chừng này tin thì không phải là một tin nhắn, mà là một file.
const UPDATES_MAX: usize = 500;

/// Giờ trong tin sớm hơn chuyện thật nhiều nhất chừng này: có hãng chỉ báo ngày, có bộ nối đọc nhầm múi giờ.
const TOLD_BY_DAY: Duration = Duration::from_hours(24);

/// Một tin đang chờ đi tới đâu.
pub(crate) enum Followed {
    /// Một kiện đã nhận nó, ở dòng này.
    By(Uuid),
    /// Có kiện mang mã đó, nhưng chưa chắc tin là của kiện nào.
    Undecided,
    /// Không kiện nào mang mã đó.
    Nowhere,
    /// Có kiện mang mã đó, nhưng tin kể chuyện cũ tới mức không còn biết nó đã làm chưa.
    Old,
}

impl ShippingService {
    /// Đưa tin đang chờ `row` tới kiện của nó. Tin đã có kiện nhận (hãng gửi lại) thì thôi.
    ///
    /// Một tin là tiền của ĐÚNG MỘT đơn, nên chỉ làm khi chắc nó của kiện nào; chưa chắc thì chờ ([`Followed::Undecided`]), và người xem thấy nó đang chờ: người gõ một mã vào kiện của hai đơn (một trong hai là gõ
    /// nhầm), hay tin kể chuyện trước lúc kiện được lập (hãng cấp lại mã).
    pub(crate) async fn follow_message(
        &self,
        tenant: &TenantContext,
        row: &Update,
    ) -> Result<Followed, Error> {
        let said = &said_again(row);
        // Mã có thể đã sang kiện khác từ lúc tin được làm, nên hỏi trước khi tìm kiện.
        if let Some(begun) = self.begun(tenant, &row.source, said).await? {
            if let Err(error) = self.work_on(tenant, begun).await {
                tracing::warn!(code = error.code(), "an update of a parcel is worked on later");
            }
            return Ok(Followed::By(begun));
        }
        let mut found: Vec<Parcel> = Vec::new();
        for wanted in Wanted::ALL {
            // Mã do hãng trả thắng mã người gõ. Kiện đã huỷ thì chỉ hỏi khi không còn kiện nào khác, hay chỉ còn kiện đã xong từ lâu.
            if found.iter().any(|parcel| !is_past(parcel, said)) {
                break;
            }
            let more = self.parcels_with(tenant, &row.source, &row.tracking_key, wanted).await?;
            // Kiện cũ vẫn đứng trước kiện huỷ. Nhưng kiện huỷ mới đây, của đơn khác, thì tin có thể là của nó (mã được cấp lại, huỷ mà hãng vẫn giao): vào nhầm kiện cũ là mất tiền của đơn kia mà không ai biết.
            if wanted == Wanted::Gone && !found.is_empty() {
                let other = |gone: &Parcel| found.iter().all(|one| one.order_id != gone.order_id);
                if more.iter().any(|gone| !is_past(gone, said) && other(gone)) {
                    return Ok(Followed::Undecided);
                }
                break;
            }
            found.extend(more);
        }
        // Kiện đã xong từ lâu không giành tin với kiện còn đi.
        if found.iter().any(|parcel| !is_past(parcel, said)) {
            found.retain(|parcel| !is_past(parcel, said));
        }
        let Some(parcel) = found.first() else { return Ok(Followed::Nowhere) };
        // Tiền của kiện nào thì vào đơn của kiện đó, nên chỉ hai ĐƠN mới là phải chọn. Mã hãng trả thắng mã người gõ.
        let rivals = |other: &Parcel| {
            other.order_id != parcel.order_id && parcel.code_given == other.code_given
        };
        if found.iter().any(rivals) {
            return Ok(Followed::Undecided);
        }
        if forgotten(said) {
            return Ok(Followed::Old);
        }
        // Hãng trả mã cho kiện sau khi kiện được lập, nên chuyện xảy ra trước đó không phải của nó, dù không thấy kiện nào khác: mã được cấp lại, mà kiện trước mang mã người gõ hay đã nhả mã ra. Mã người gõ thì khác: hàng có
        // thể đã đi rồi người ta mới lập kiện.
        if parcel.code_given && said.at + TOLD_BY_DAY < parcel.created_at {
            return Ok(Followed::Undecided);
        }
        // Tin đã ghi lại rồi nên hỏng ở đây thì job làm tiếp.
        if let Err(error) = self.work_for(tenant, row.id, Some(parcel.clone())).await {
            tracing::warn!(code = error.code(), "an update of a parcel is worked on later");
        }
        Ok(Followed::By(row.id))
    }

    /// Các kiện mà hãng `carrier` có thể đang nói tới bằng mã này, kiện còn đi trước, rồi tới kiện mới hơn.
    async fn parcels_with(
        &self,
        tenant: &TenantContext,
        carrier: &str,
        key: &str,
        wanted: Wanted,
    ) -> Result<Vec<Parcel>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Parcel>().filter(Parcel::TRACKING_KEY.eq(Some(key.to_owned())));
        let find = find.filter(Parcel::CARRIER.eq(Some(carrier.to_owned())));
        let find = find.filter(Parcel::CODE_GIVEN.eq(wanted == Wanted::Given));
        // Hãng đã nói mã đó là của kiện khác.
        let mut rows = find.filter(Parcel::CODE_LOST.eq(false)).all().await?;
        if wanted != Wanted::Given {
            let gone = wanted == Wanted::Gone;
            rows.retain(|row| (status_of(row) == Status::Cancelled) == gone);
        }
        rows.sort_by_key(|row| std::cmp::Reverse((!is_over(row), row.id)));
        Ok(rows)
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
        // Core nhận mỗi mã một lần trong 30 ngày. Mã ở đây là NỘI DUNG các tin: cùng mã tin của hãng mà nói khác là một tin khác. Hãng gửi lại đúng một tin từng bị bỏ thì phải tới được `receive` lần nữa
        // (`updates::asked_again`), nên lúc đóng của nó nằm trong mã.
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
        let mut ids = Vec::with_capacity(updates.len());
        for said in &updates {
            ids.push(note(transaction, tenant, self.carrier.name(), said).await?);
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
