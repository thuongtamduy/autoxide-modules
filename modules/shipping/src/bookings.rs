//! Vận đơn ở hãng: đặt, huỷ, in nhãn. Ý định (`to_book`, `to_cancel`) ghi cùng transaction với kiện, gọi hãng ở ngoài, rồi ghi kết quả; đứt giữa chừng thì job gọi lại với
//! đúng ID kiện, nên hãng không nhận hai vận đơn cho một kiện.
//!
//! `booked_in` là khách thuê có tài khoản đã dùng: ghi TRƯỚC khi gọi. Sau khi tách hay gộp, khách đang giữ kiện có thể là khách khác với tài khoản khác, nên không gọi hãng cho kiện
//! đó nữa: đặt lại là thành hai vận đơn.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Queries as _, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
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
use crate::moves::{ORDER_CANCELLED, Right, Step, lock_parcel, next, save};
use crate::permissions::{SHIPPING_LABELS, SHIPPING_WRITE};
use crate::senders;
use crate::service::{ShippingService, UNIT, Who};
use crate::steps::status_of;
use crate::text::{CODE_MAX, foreign, tracking_key};

const ELSEWHERE: &str = "shipping.booked_elsewhere";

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

    /// Gọi hãng đặt vận đơn cho kiện đang `to_book`; kiện khác thì không làm gì.
    pub(crate) async fn book(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
    ) -> Result<Parcel, Error> {
        let seen = self.read_parcel(tenant, id).await?;
        if seen.booking != booking::TO_BOOK || status_of(&seen) != Status::Waiting {
            return Ok(seen);
        }
        let answer = match self.carrier_of(tenant, &seen) {
            Ok(carrier) => self.ask_to_book(tenant, carrier.as_ref(), &seen).await,
            Err(error) => Err(error),
        };
        match answer {
            Ok(booked) => self.booked(tenant, who, &seen, booked).await,
            Err(error) if is_refusal(&error) => {
                let elsewhere = error.code() == ELSEWHERE;
                let state = if elsewhere { booking::ELSEWHERE } else { booking::REFUSED };
                self.booking_moved(tenant, who, &seen, state, Some(error.code())).await?;
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    async fn ask_to_book(
        &self,
        tenant: &TenantContext,
        carrier: &dyn Carrier,
        parcel: &Parcel,
    ) -> Result<CarrierBooking, Error> {
        let order = self.order_of(tenant, parcel.order_id).await?;
        let Some(to) = &order.ship_to else {
            return Err(Error::conflict(
                "shipping.address_missing",
                "The order has no address to send to any more.",
            ));
        };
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
        let goods: Vec<ParcelGoods> = lines
            .into_iter()
            .map(|line| ParcelGoods { sku: line.sku, name: line.name, quantity: line.quantity })
            .collect();
        let request = BookRequest {
            parcel_id: parcel.id,
            number: &parcel.number,
            org_id: OrgId::from_uuid(parcel.org_id),
            service: parcel.carrier_service.as_deref(),
            from: &from,
            to,
            size: size_of(parcel),
            goods: &goods,
            currency: Currency::parse(&parcel.currency).map_err(Error::internal)?,
            goods_minor: parcel.goods_minor,
            cash_minor: parcel.cash_minor,
        };
        let booked = carrier.book(tenant, request).await?;
        let code = booked.tracking_code.trim();
        if code.is_empty() || code.chars().count() > CODE_MAX {
            return Err(Error::internal(
                "a carrier answered a booking without a usable tracking code",
            ));
        }
        Ok(booked)
    }

    async fn booked(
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
            // `none`: hàng đã đi tay trong lúc đó.
            let waits = [booking::TO_BOOK, booking::TO_CANCEL, booking::NONE];
            let waits = waits.contains(&before.booking.as_str());
            if !waits || before.tracking_code.is_some() {
                return Ok(before);
            }
            let mut after = next(&before);
            after.tracking_code = Some(code.clone());
            after.tracking_key = Some(key.clone());
            after.booked_ref.clone_from(own);
            if before.booking == booking::TO_BOOK {
                after.booking = booking::BOOKED.to_owned();
            }
            after.booking_at = after.updated_at;
            (after.problem, after.problem_at) = (None, None);
            save(&transaction, &after).await?;
            self.parcel_events(&transaction, tenant, who, Some(&before), &after).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let saved = tenant.db().write_with_retry(work).await;
        let after = match saved {
            Err(error) if is_unique_violation(&error) => {
                // Hãng trả mã của một kiện khác: lỗi của bộ nối, người phải xem.
                let code = "shipping.tracking_code_taken";
                return self.booking_moved(tenant, who, seen, booking::REFUSED, Some(code)).await;
            }
            other => other?,
        };
        // Hãng có thể đã báo tin về mã này trước cả khi trả lời lệnh đặt.
        self.work_waiting(tenant, key).await;
        self.read_parcel(tenant, after.id).await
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
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, seen.id).await?;
            if before.booking != seen.booking || before.booking_at != seen.booking_at {
                return Ok(before);
            }
            let mut after = next(&before);
            after.booking = to.to_owned();
            after.booking_at = after.updated_at;
            after.problem = problem.map(str::to_owned);
            after.problem_at = problem.map(|_| after.updated_at);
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
                booking::REFUSED if status_of(&before) == Status::Waiting => {}
                booking::TO_BOOK | booking::BOOKED => return Ok(()),
                booking::ELSEWHERE => return Err(booked_elsewhere()),
                _ => return Err(wrong_status(&before)),
            }
            if before.carrier.is_none() {
                return Err(carrier_unknown());
            }
            let mut after = next(&before);
            after.booking = booking::TO_BOOK.to_owned();
            after.booking_at = after.updated_at;
            after.booked_in = Some(tenant.id().as_uuid());
            (after.problem, after.problem_at) = (None, None);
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
            let at_carrier = [booking::TO_BOOK, booking::BOOKED, booking::TO_CANCEL];
            let calls = at_carrier.contains(&before.booking.as_str());
            if !outside && (calls || before.booking == booking::ELSEWHERE) {
                self.carrier_of(tenant, &before)?;
            }
            if calls && !outside {
                if before.booking == booking::TO_CANCEL {
                    return Ok(before);
                }
                let mut after = next(&before);
                after.booking = booking::TO_CANCEL.to_owned();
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
        let seen = &self.read_parcel(tenant, id).await?;
        if seen.booking != booking::TO_CANCEL {
            return Ok(seen.clone());
        }
        let answer = match self.carrier_of(tenant, seen) {
            Ok(carrier) => carrier.cancel(tenant, reference(seen)).await,
            Err(error) => Err(error),
        };
        if let Err(error) = answer {
            if is_refusal(&error) {
                let state = match (error.code(), &seen.tracking_code) {
                    (ELSEWHERE, _) => booking::ELSEWHERE,
                    (_, Some(_)) => booking::BOOKED,
                    // Chưa biết mã mà hãng nói không huỷ được: hỏi lại lệnh đặt để lấy mã.
                    (_, None) => booking::TO_BOOK,
                };
                // Đơn đã huỷ mà hãng không chịu huỷ vận đơn: có người phải lấy hàng về.
                let order = self.order_of(tenant, seen.order_id).await?;
                let left = order.status == "cancelled";
                let problem = if left { ORDER_CANCELLED } else { error.code() };
                self.booking_moved(tenant, who, seen, state, Some(problem)).await?;
            }
            return Err(error);
        }
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, id).await?;
            let waits = [Status::Waiting, Status::Ready].contains(&status_of(&before));
            if before.booking != booking::TO_CANCEL || !waits || before.doing.is_some() {
                return Ok(before);
            }
            let step = Step::new(Status::Cancelled, Timestamp::now());
            let gone = Parcel { booking: booking::CANCELLED.to_owned(), ..before };
            let after = self.apply(&transaction, tenant, who, &gone, &step, None).await?;
            transaction.commit().await?;
            Ok(after)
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
        if parcel.booking != booking::BOOKED {
            return Err(Error::conflict(
                "shipping.no_label",
                "Only a parcel booked with a connected carrier has a label.",
            ));
        }
        let carrier = self.carrier_of(tenant, &parcel)?;
        let label = carrier.label(tenant, reference(&parcel)).await.map_err(|error| {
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
