//! Vận đơn ở hãng: đặt, huỷ, in nhãn. Ý định (`to_book`, `to_cancel`) ghi cùng transaction với kiện, gọi hãng ở ngoài, rồi ghi kết quả; đứt giữa chừng thì job gọi lại với
//! đúng ID kiện, nên hãng không nhận hai vận đơn cho một kiện.
//!
//! `booked_in` là khách thuê có tài khoản đã dùng: ghi TRƯỚC khi gọi. Sau khi tách hay gộp, khách đang giữ kiện có thể là khách khác với tài khoản khác, nên không gọi hãng cho kiện
//! đó nữa: đặt lại là thành hai vận đơn.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Queries as _, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use orders::api::{OrderInfo, ShipTo};
use uuid::Uuid;

use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, ParcelGoods, ParcelSender,
    ParcelSize, ParcelStatus as Status,
};
use crate::entity::{Parcel, ParcelLine, booking};
use crate::errors::{
    booked_elsewhere, busy, carrier_silent, carrier_unknown, is_refusal, parcel_not_found,
    wrong_status,
};
use crate::moves::{Right, STUCK, Step, lock_parcel, next, save};
use crate::parcels::lock_code;
use crate::permissions::{SHIPPING_LABELS, SHIPPING_WRITE};
use crate::problems::{self, CARRIER_DISAGREES, CODE_TAKEN, ORDER_CANCELLED};
use crate::senders;
use crate::service::{ShippingService, UNIT, Who};
use crate::steps::{has_left, is_over, status_of};
use crate::text::{CODE_MAX, foreign, tracking_key};
use crate::webhooks::remember_account;

const ELSEWHERE: &str = "shipping.booked_elsewhere";
/// Hãng im quá chừng này thì coi như không trả lời: job hỏi lại sau, và việc của kiện khác không phải đứng chờ.
const CARRIER_WAIT: std::time::Duration = std::time::Duration::from_secs(20);
/// Số lần nhờ huỷ trong một lệnh, khi kiện đổi giữa chừng.
const CANCEL_ROUNDS: usize = 3;

fn size_of(parcel: &Parcel) -> ParcelSize {
    ParcelSize {
        weight_grams: parcel.weight_grams,
        length_mm: parcel.length_mm,
        width_mm: parcel.width_mm,
        height_mm: parcel.height_mm,
    }
}

fn reference(parcel: &Parcel) -> BookingRef<'_> {
    BookingRef {
        parcel_id: parcel.id,
        org_id: OrgId::from_uuid(parcel.org_id),
        tracking_code: parcel.tracking_code.as_deref(),
        reference: parcel.booked_ref.as_deref(),
    }
}

/// Gọi hãng, có hạn chờ. Theo hợp đồng `Carrier`, chỉ lỗi kiểm dữ liệu và xung đột là hãng nói "không"; mọi lỗi khác (khoá API hết hạn, sai địa chỉ của hãng) là không ai biết kết quả.
async fn within<T>(call: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    match tokio::time::timeout(CARRIER_WAIT, call).await {
        Ok(Err(error)) if !matches!(error.kind(), ErrorKind::Validation | ErrorKind::Conflict) => {
            tracing::warn!(code = error.code(), "a carrier did not answer");
            Err(carrier_silent())
        }
        Ok(answer) => answer,
        Err(_) => Err(carrier_silent()),
    }
}

/// Đã nhờ hãng đặt mà chưa bao giờ biết kết quả: vận đơn có thể đang sống ở đó.
pub(crate) fn may_be_booked(parcel: &Parcel) -> bool {
    parcel.carrier.is_some() && parcel.asked_minor.is_some() && parcel.tracking_code.is_none()
}

/// Vận đơn này do người tự đặt ở trang của hãng rồi gõ mã vào. Module không biết chắc mã đó là của kiện này, nên không bao giờ nhờ hãng huỷ hay in nhãn bằng nó: gõ nhầm là đụng tới hàng của
/// người khác.
pub(crate) fn by_hand(parcel: &Parcel) -> bool {
    parcel.carrier.is_some() && parcel.booking == booking::BOOKED && !parcel.code_given
}

/// Lệnh đặt gần nhất đã đủ lâu để hãng làm xong: nay hãng nói không có vận đơn thì tin được.
fn is_quiet(asked_at: Option<Timestamp>) -> bool {
    asked_at.is_none_or(|at| at <= Timestamp::now() - STUCK)
}

fn booked_by_hand() -> Error {
    Error::conflict(
        "shipping.booked_by_hand",
        "This parcel was booked on the page of the carrier. Cancel it there, then cancel it here with `cancelled_at_carrier`.",
    )
}

/// Điều gửi hãng khi đặt, đủ rồi mới hỏi.
struct Package {
    from: ParcelSender,
    to: ShipTo,
    goods: Vec<ParcelGoods>,
}

/// Mã vận đơn hãng trả phải dùng được.
fn usable(booked: CarrierBooking) -> Result<CarrierBooking, Error> {
    let code = booked.tracking_code.trim();
    if code.is_empty() || code.chars().count() > CODE_MAX {
        return Err(Error::internal("a carrier answered a booking without a usable tracking code"));
    }
    Ok(booked)
}

impl ShippingService {
    /// Hãng của kiện, gọi được bằng tài khoản của khách này.
    fn carrier_of(
        &self,
        tenant: &TenantContext,
        parcel: &Parcel,
    ) -> Result<Arc<dyn Carrier>, Error> {
        if parcel.booked_in.is_some_and(|home| home != tenant.id().as_uuid()) {
            return Err(booked_elsewhere());
        }
        let name = parcel.carrier.as_deref().unwrap_or_default();
        self.carriers.get(name).ok_or_else(carrier_unknown)
    }

    /// Đặt vận đơn cho kiện vừa lập. Hãng từ chối thì kiện mang mã lỗi đó và người bấm thấy nó ở kiện; hãng không trả lời thì job hỏi lại.
    pub(crate) async fn book_or_wait(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
    ) -> Result<(), Error> {
        match self.book(tenant, who, id).await {
            Err(error) if is_refusal(&error) => Ok(()),
            Err(error) => {
                tracing::warn!(code = error.code(), "a parcel is booked later");
                Ok(())
            }
            Ok(_) => Ok(()),
        }
    }

    /// Ghi số tiền sắp nhờ hãng thu và bản địa chỉ sắp gửi, TRƯỚC khi gọi: câu trả lời có mất thì vẫn biết hãng đang cầm gì, và lần hỏi lại nói y như lần đầu. Kèm lúc hỏi lần trước. `None`: không còn gì để đặt.
    async fn about_to_book(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        order: &OrderInfo,
    ) -> Result<Option<(Parcel, Option<Timestamp>)>, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, id).await?;
            // Hàng vừa đi thì không đặt nữa: lượt sau tìm.
            if before.booking != booking::TO_BOOK || has_left(status_of(&before)) {
                return Ok(None);
            }
            let mut after = next(&before);
            after.asks = before.asks.saturating_add(1);
            after.asked_at = Some(Timestamp::now());
            if before.asked_minor.is_none() {
                after.asked_minor = Some(before.cash_minor);
                after.asked_address_at = order.address_changed_at;
                if let Some(to) = &order.ship_to
                    && order.address_changed_at > after.address_at
                {
                    after.address_at = order.address_changed_at;
                    after.province_code = Some(to.province_code.clone());
                    after.commune_code = Some(to.commune_code.clone());
                }
            }
            save(&transaction, &after).await?;
            transaction.commit().await?;
            Ok(Some((after, before.asked_at)))
        };
        tenant.db().write_with_retry(work).await
    }

    /// Hỏi hãng về kiện đang `to_book`; kiện khác thì không làm gì. Hàng còn ở cửa hàng thì đặt; hàng đã đi (câu trả lời của lần đặt trước mất) thì chỉ TÌM vận đơn đã có, không đặt cái mới.
    pub(crate) async fn book(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
    ) -> Result<Parcel, Error> {
        let seen = self.read_parcel(tenant, id).await?;
        if seen.booking != booking::TO_BOOK || status_of(&seen) == Status::Cancelled {
            return Ok(seen);
        }
        let carrier = match self.carrier_of(tenant, &seen) {
            Ok(carrier) => carrier,
            Err(error) => {
                let elsewhere = error.code() == ELSEWHERE;
                let state = if elsewhere { booking::ELSEWHERE } else { booking::REFUSED };
                self.booking_moved(tenant, who, &seen, state, Some(error.code())).await?;
                return Err(error);
            }
        };
        if has_left(status_of(&seen)) {
            return self.find_booking(tenant, who, carrier.as_ref(), &seen).await;
        }
        let order = self.order_of(tenant, seen.order_id).await?;
        let package = match self.package_of(tenant, &order, &seen).await {
            Ok(package) => package,
            // Chưa hỏi hãng lần này. Lần trước đã hỏi mà chưa biết kết quả thì vẫn nhớ, để lúc huỷ còn hỏi.
            Err(error) if is_refusal(&error) => {
                let (refused, code) = (booking::REFUSED, Some(error.code()));
                self.booking_moved(tenant, who, &seen, refused, code).await?;
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let Some((asked, earlier)) = self.about_to_book(tenant, id, &order).await? else {
            return self.read_parcel(tenant, id).await;
        };
        match self.ask_to_book(tenant, carrier.as_ref(), &package, &asked).await {
            Ok(booked) => self.booked(tenant, who, &asked, booked).await,
            Err(error) if is_refusal(&error) => {
                // Hãng nói "không" ở lần hỏi LẠI chưa chắc là không có vận đơn: có thể chính lệnh đầu đang được làm, hay đã được làm.
                if asked.asks > 1
                    && let Some(found) = self.look_up(tenant, carrier.as_ref(), &asked).await?
                {
                    return self.booked(tenant, who, &asked, found).await;
                }
                self.booking_refused(tenant, who, &asked, error.code(), is_quiet(earlier)).await?;
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    /// Vận đơn hãng đang có cho kiện này; `None` chỉ khi chính hãng nói không có.
    async fn look_up(
        &self,
        tenant: &TenantContext,
        carrier: &dyn Carrier,
        parcel: &Parcel,
    ) -> Result<Option<CarrierBooking>, Error> {
        match within(carrier.find(tenant, reference(parcel))).await {
            Ok(found) => found.map(usable).transpose(),
            Err(error) => {
                tracing::warn!(
                    code = error.code(),
                    "a carrier did not say whether it has a parcel"
                );
                Err(carrier_silent())
            }
        }
    }

    /// Vận đơn hãng đã có cho kiện `seen`, mà hàng đã đi.
    async fn find_booking(
        &self,
        tenant: &TenantContext,
        who: &Who,
        carrier: &dyn Carrier,
        seen: &Parcel,
    ) -> Result<Parcel, Error> {
        match self.look_up(tenant, carrier, seen).await? {
            Some(found) => self.booked(tenant, who, seen, found).await,
            // Lệnh đặt vừa gửi có thể còn đang được làm: hỏi lại sau, đừng vội quên.
            None if !is_quiet(seen.asked_at) => Ok(seen.clone()),
            // Hãng không biết kiện này: hàng đi đường khác, và người cần biết là hãng sẽ không báo gì.
            None => {
                let code = Some(problems::NOT_BOOKED);
                self.booking_moved(tenant, who, seen, booking::NONE, code).await
            }
        }
    }

    async fn package_of(
        &self,
        tenant: &TenantContext,
        order: &OrderInfo,
        parcel: &Parcel,
    ) -> Result<Package, Error> {
        let to = order.ship_to.clone().ok_or_else(|| {
            Error::conflict(
                "shipping.address_missing",
                "The order has no address to send to any more.",
            )
        })?;
        let read = tenant.db().read_latest();
        let from = senders::effective(&read, tenant, parcel.org_id).await?;
        let from = from.map(ParcelSender::from).ok_or_else(|| {
            Error::conflict(
                "shipping.sender_missing",
                "Set the address this shop sends from first: the carrier collects the parcel there.",
            )
        })?;
        let find = read.find::<ParcelLine>().filter(ParcelLine::PARCEL_ID.eq(parcel.id));
        let lines = find.order_asc(ParcelLine::POSITION).all().await?;
        let goods = lines
            .into_iter()
            .map(|line| ParcelGoods { sku: line.sku, name: line.name, quantity: line.quantity })
            .collect();
        Ok(Package { from, to, goods })
    }

    async fn ask_to_book(
        &self,
        tenant: &TenantContext,
        carrier: &dyn Carrier,
        package: &Package,
        parcel: &Parcel,
    ) -> Result<CarrierBooking, Error> {
        let request = BookRequest {
            parcel_id: parcel.id,
            number: &parcel.number,
            org_id: OrgId::from_uuid(parcel.org_id),
            service: parcel.carrier_service.as_deref(),
            from: &package.from,
            to: &package.to,
            size: size_of(parcel),
            goods: &package.goods,
            currency: Currency::parse(&parcel.currency).map_err(Error::internal)?,
            goods_minor: parcel.goods_minor,
            cash_minor: parcel.asked_minor.unwrap_or(parcel.cash_minor),
        };
        usable(within(carrier.book(tenant, request)).await?)
    }

    /// Hãng có vận đơn cho kiện: ghi lại, và huỷ nó nếu trong lúc đó người ta đã huỷ kiện.
    async fn booked(
        &self,
        tenant: &TenantContext,
        who: &Who,
        seen: &Parcel,
        answer: CarrierBooking,
    ) -> Result<Parcel, Error> {
        let after = self.learn(tenant, who, seen, answer).await?;
        if after.booking == booking::TO_CANCEL {
            // Không huỷ được ngay thì job huỷ tiếp, hay kiện đã mang điều đang vướng.
            if let Err(error) = self.unbook(tenant, who, after.id).await {
                tracing::warn!(code = error.code(), "a late booking is not cancelled yet");
            }
        }
        self.read_parcel(tenant, after.id).await
    }

    /// Ghi vận đơn hãng vừa nói ra vào kiện.
    async fn learn(
        &self,
        tenant: &TenantContext,
        who: &Who,
        seen: &Parcel,
        answer: CarrierBooking,
    ) -> Result<Parcel, Error> {
        let code = answer.tracking_code.trim();
        let (code, own) = (&code.to_owned(), &foreign(answer.reference.as_deref(), CODE_MAX));
        let key = &tracking_key(code);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, seen.id).await?;
            // `to_cancel`: người ta huỷ trong lúc hãng đang nhận đặt. Vẫn ghi mã, để lệnh huỷ biết huỷ cái gì.
            // `none`: kiện đã xong trong lúc đó. `refused`: một lệnh đặt khác bị từ chối ("đang xử lý") trong khi lệnh này được nhận. `cancelled`: hãng nói "không có gì để huỷ" vì lệnh đặt còn
            // trên đường; nay nó đã tới, nên phải huỷ lại.
            let waits = [
                booking::TO_BOOK,
                booking::TO_CANCEL,
                booking::NONE,
                booking::REFUSED,
                booking::CANCELLED,
            ];
            let waits = waits.contains(&before.booking.as_str());
            // Có mã rồi mà vẫn `to_book` là đang đặt lại (tách rồi gộp về): câu trả lời này là của lần đặt lại đó.
            let known = before.tracking_code.is_some() && before.booking != booking::TO_BOOK;
            if !waits || known {
                return Ok(before);
            }
            if let Some(carrier) = &before.carrier {
                lock_code(&transaction, carrier, key).await?;
            }
            let mut after = next(&before);
            after.tracking_code = Some(code.clone());
            after.tracking_key = Some(key.clone());
            after.booked_ref.clone_from(own);
            after.code_given = true;
            if after.asked_minor.is_none() {
                (after.asked_minor, after.asked_address_at) =
                    (seen.asked_minor, seen.asked_address_at);
            }
            if status_of(&before) == Status::Cancelled {
                after.booking = booking::TO_CANCEL.to_owned();
            } else if before.booking != booking::TO_CANCEL {
                after.booking = booking::BOOKED.to_owned();
            }
            after.booking_at = after.updated_at;
            problems::settle_booking(&mut after, None);
            save(&transaction, &after).await?;
            self.parcel_events(&transaction, tenant, who, Some(&before), &after).await?;
            self.warn_typed(&transaction, tenant, who, &after).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let saved = tenant.db().write_with_retry(work).await;
        let after = match saved {
            Err(error) if is_unique_violation(&error) => {
                // Hãng trả mã của một kiện khác: lỗi của bộ nối, người phải xem.
                let refused = booking::REFUSED;
                return self.booking_moved(tenant, who, seen, refused, Some(CODE_TAKEN)).await;
            }
            other => other?,
        };
        // Hãng có thể đã báo tin về mã này trước cả khi trả lời lệnh đặt.
        self.work_waiting(tenant, key).await;
        Ok(after)
    }

    /// Hãng vừa trả cho `real` một mã mà ai đó đã gõ vào kiện khác: từ nay tin của mã đó tới `real`, và kiện kia có người phải xem lại.
    async fn warn_typed(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        real: &Parcel,
    ) -> Result<(), Error> {
        let find = transaction.find::<Parcel>();
        let find = find.filter(Parcel::TRACKING_KEY.eq(real.tracking_key.clone()));
        let find = find.filter(Parcel::CARRIER.eq(real.carrier.clone()));
        let find = find.filter(Parcel::BOOKED_IN.eq(real.booked_in));
        let find = find.filter(Parcel::CODE_GIVEN.eq(false)).order_asc(Parcel::ID).for_update();
        // Cả kiện đã xong: nó không còn gì để vướng, nhưng tin của mã đó cũng không còn là của nó.
        for before in find.all().await? {
            let mut after = next(&before);
            after.code_lost = true;
            problems::compare(&mut after);
            save(transaction, &after).await?;
            self.parcel_events(transaction, tenant, who, Some(&before), &after).await?;
        }
        Ok(())
    }

    /// Đổi trạng thái đặt của kiện nếu nó vẫn như lúc `seen`.
    async fn booking_moved(
        &self,
        tenant: &TenantContext,
        who: &Who,
        seen: &Parcel,
        to: &str,
        problem: Option<&str>,
    ) -> Result<Parcel, Error> {
        self.booking_answered(tenant, who, seen, to, problem, false).await
    }

    /// Chính hãng nói không. Chắc chắn không có vận đơn nào thì quên điều đã nhờ: lệnh này là lệnh duy nhất, hay các lệnh trước đã lâu (`quiet`) mà hãng tìm cũng không thấy.
    async fn booking_refused(
        &self,
        tenant: &TenantContext,
        who: &Who,
        seen: &Parcel,
        code: &str,
        quiet: bool,
    ) -> Result<Parcel, Error> {
        self.booking_answered(tenant, who, seen, booking::REFUSED, Some(code), quiet).await
    }

    async fn booking_answered(
        &self,
        tenant: &TenantContext,
        who: &Who,
        seen: &Parcel,
        to: &str,
        problem: Option<&str>,
        none_made: bool,
    ) -> Result<Parcel, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, seen.id).await?;
            if before.booking != seen.booking || before.booking_at != seen.booking_at {
                return Ok(before);
            }
            let mut after = next(&before);
            // Ai đó vừa hỏi thêm sau lệnh này thì chưa chắc.
            if (none_made && before.asks == seen.asks) || to == booking::NONE {
                (after.asked_minor, after.asked_address_at) = (None, None);
                (after.asks, after.asked_at) = (0, None);
            }
            after.booking = to.to_owned();
            after.booking_at = after.updated_at;
            if status_of(&before) == Status::Cancelled && problem.is_some() {
                problems::hold(&mut after, CARRIER_DISAGREES);
            } else {
                // Kiện đã giao, đã đóng trong lúc hỏi hãng thì không còn gì để vướng về vận đơn.
                problems::settle_booking(&mut after, problem.filter(|_| !is_over(&before)));
            }
            save(&transaction, &after).await?;
            self.parcel_events(&transaction, tenant, who, Some(&before), &after).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Đặt lại vận đơn đã bị từ chối, sau khi người ta sửa điều hãng không chịu.
    pub(crate) async fn book_again(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Parcel, Error> {
        let who = &Who::staff(principal);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, id).await?;
            let right = Right::Staff(principal, &SHIPPING_WRITE);
            right.check(&transaction, before.org_id).await?;
            match before.booking.as_str() {
                booking::REFUSED if status_of(&before) == Status::Waiting => {
                    // Tài khoản cũ có thể đang giữ một vận đơn chưa ai biết: đặt bằng tài khoản khác là thành hai.
                    // Đã có mã của hãng (đặt lại hỏng, rồi tách sang đây) thì càng vậy.
                    if may_be_booked(&before) || before.code_given {
                        self.carrier_of(tenant, &before)?;
                    }
                }
                booking::TO_BOOK | booking::BOOKED => return Ok(()),
                // Gộp về khách cũ rồi thì tài khoản lại là của mình: hỏi lại bằng đúng ID kiện, hãng trả lại vận đơn đã có.
                booking::ELSEWHERE if status_of(&before) == Status::Waiting => {
                    self.carrier_of(tenant, &before)?;
                }
                _ => return Err(wrong_status(&before)),
            }
            if before.carrier.is_none() {
                return Err(carrier_unknown());
            }
            remember_account(&transaction, tenant).await?;
            let mut after = next(&before);
            after.booking = booking::TO_BOOK.to_owned();
            after.booking_at = after.updated_at;
            after.booked_in = Some(tenant.id().as_uuid());
            problems::settle(&mut after, None);
            save(&transaction, &after).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        match self.book(tenant, who, id).await {
            // Người đang chờ thấy đúng lời của hãng; không trả lời thì kiện nói `to_book`.
            Err(error) if !is_refusal(&error) => self.read_parcel(tenant, id).await,
            other => other,
        }
    }

    /// Huỷ kiện chưa đi. `outside`: người ta đã tự huỷ ở hãng, không gọi hãng nữa.
    pub(crate) async fn cancel_parcel(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        note: Option<&str>,
        outside: bool,
    ) -> Result<Parcel, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, id).await?;
            right.check(&transaction, before.org_id).await?;
            let status = status_of(&before);
            if status == Status::Cancelled {
                return Ok(before);
            }
            if ![Status::Waiting, Status::Ready].contains(&status) {
                return Err(wrong_status(&before));
            }
            if before.doing.is_some() {
                return Err(busy());
            }
            if by_hand(&before) && !outside {
                return Err(booked_by_hand());
            }
            // `elsewhere` mà tài khoản lại là của mình (tách rồi gộp về): vận đơn có thể đang sống ở hãng, nên cũng phải nhờ hãng huỷ.
            let at_carrier =
                [booking::TO_BOOK, booking::BOOKED, booking::TO_CANCEL, booking::ELSEWHERE];
            // `refused` mà có mã của hãng: đặt lại một vận đơn đã có (tách rồi gộp về) nhưng chưa tới lượt hỏi.
            let known = before.booking == booking::REFUSED && before.code_given;
            let calls =
                known || at_carrier.contains(&before.booking.as_str()) || may_be_booked(&before);
            if !outside && calls {
                self.carrier_of(tenant, &before)?;
            }
            if calls && !outside {
                if before.booking == booking::TO_CANCEL {
                    return Ok(before);
                }
                let mut after = next(&before);
                after.booking = booking::TO_CANCEL.to_owned();
                after.cancel_note = note.map(str::to_owned);
                after.booking_at = after.updated_at;
                save(&transaction, &after).await?;
                transaction.commit().await?;
                return Ok(after);
            }
            let mut step = Step::new(Status::Cancelled, Timestamp::now());
            step.note = note.map(str::to_owned);
            let mut before = before;
            if before.booking != booking::NONE {
                before.booking = booking::CANCELLED.to_owned();
            }
            let after = self.apply(&transaction, tenant, who, &before, &step, None).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let parcel = tenant.db().write_with_retry(work).await?;
        if parcel.booking != booking::TO_CANCEL {
            return Ok(parcel);
        }
        match self.unbook(tenant, who, id).await {
            Err(error) if !is_refusal(&error) => self.read_parcel(tenant, id).await,
            other => other,
        }
    }

    /// Nhờ hãng huỷ vận đơn của kiện đang `to_cancel`, rồi huỷ kiện. Hãng không chịu (đã lấy hàng) thì vận đơn vẫn còn đó.
    pub(crate) async fn unbook(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
    ) -> Result<Parcel, Error> {
        for _ in 0..CANCEL_ROUNDS {
            let seen = self.read_parcel(tenant, id).await?;
            if seen.booking != booking::TO_CANCEL {
                return Ok(seen);
            }
            if let Some(after) = self.unbook_seen(tenant, who, &seen).await? {
                return Ok(after);
            }
        }
        self.read_parcel(tenant, id).await
    }

    /// Một lần nhờ huỷ kiện như lúc `seen`. `None`: nó đổi trong lúc hỏi hãng, xem lại từ đầu.
    async fn unbook_seen(
        &self,
        tenant: &TenantContext,
        who: &Who,
        seen: &Parcel,
    ) -> Result<Option<Parcel>, Error> {
        let answer = match self.carrier_of(tenant, seen) {
            Ok(carrier) => within(carrier.cancel(tenant, reference(seen))).await,
            Err(error) => Err(error),
        };
        if let Err(error) = answer {
            let unknown = seen.tracking_code.is_none() && is_refusal(&error);
            // Chưa biết mã mà hãng nói không huỷ được: hỏi xem nó có vận đơn nào. Có thì ghi mã rồi huỷ lại; không thì không có gì để huỷ.
            let found = match self.carrier_of(tenant, seen) {
                Ok(carrier) if unknown => Some(self.look_up(tenant, carrier.as_ref(), seen).await?),
                _ => None,
            };
            if let Some(Some(found)) = found {
                self.learn(tenant, who, seen, found).await?;
                return Ok(None);
            }
            if found.is_none() && is_refusal(&error) {
                let state = match (error.code(), &seen.tracking_code) {
                    (ELSEWHERE, _) => booking::ELSEWHERE,
                    (_, Some(_)) => booking::BOOKED,
                    (_, None) if status_of(seen) == Status::Cancelled => booking::CANCELLED,
                    // Bộ nối của hãng đã gỡ.
                    (_, None) => booking::REFUSED,
                };
                // Đơn đã huỷ mà hãng không chịu huỷ vận đơn: có người phải lấy hàng về.
                let order = self.order_of(tenant, seen.order_id).await?;
                let left = order.status == "cancelled";
                let problem = if left { ORDER_CANCELLED } else { error.code() };
                self.booking_moved(tenant, who, seen, state, Some(problem)).await?;
            }
            if found.is_none() {
                return Err(error);
            }
        }
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, seen.id).await?;
            // Mã vận đơn vừa về: hãng trả lời "đã huỷ" khi chưa thấy nó, nên chưa tính.
            if before.booking != booking::TO_CANCEL || before.tracking_code != seen.tracking_code {
                return Ok(None);
            }
            if status_of(&before) == Status::Cancelled {
                let mut after = next(&before);
                after.booking = booking::CANCELLED.to_owned();
                after.booking_at = after.updated_at;
                save(&transaction, &after).await?;
                self.parcel_events(&transaction, tenant, who, Some(&before), &after).await?;
                transaction.commit().await?;
                return Ok(Some(after));
            }
            if before.doing.is_some() {
                return Ok(Some(before));
            }
            let mut step = Step::new(Status::Cancelled, Timestamp::now());
            step.note.clone_from(&before.cancel_note);
            // Hãng chưa từng trả lời lệnh đặt thì "không có gì để huỷ" có thể là vì lệnh đó còn trên đường: kiện huỷ, và job nhờ huỷ thêm một lần nữa.
            let again = may_be_booked(&before);
            let booking = if again { booking::TO_CANCEL } else { booking::CANCELLED };
            let gone = Parcel {
                booking: booking.to_owned(),
                booking_at: Timestamp::now(),
                cancel_note: None,
                ..before
            };
            let after = self.apply(&transaction, tenant, who, &gone, &step, None).await?;
            transaction.commit().await?;
            Ok(Some(after))
        };
        tenant.db().write_with_retry(work).await
    }

    /// Nhãn của kiện, xin thẳng ở hãng mỗi lần: có tên và địa chỉ người mua nên không giữ bản nào ở đây.
    pub(crate) async fn label(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(Parcel, CarrierLabel), Error> {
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
        let carrier = self.carrier_of(tenant, &parcel)?;
        let label = within(carrier.label(tenant, reference(&parcel))).await.map_err(|error| {
            if is_refusal(&error) {
                return error;
            }
            tracing::warn!(code = error.code(), "a carrier gave no label");
            carrier_silent()
        })?;
        if !["application/pdf", "image/png", "text/plain"].contains(&label.content_type) {
            return Err(Error::internal("a carrier answered a label of an unknown type"));
        }
        let fields = ["recipient_name", "recipient_phone", "address"];
        self.reads.record(tenant, principal, "shipping", "shipping.parcel", &[id], &fields).await?;
        Ok((parcel, label))
    }
}
