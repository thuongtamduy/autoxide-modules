//! Tạo, đọc, sửa kiện. Phần 1: mỗi đơn một kiện sống, chứa cả đơn; bảng thì đã cho nhiều kiện (`position`, dòng hàng riêng).

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Handle, InTenant, Queries, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use modules_common::scope;
use orders::api::OrderInfo;
use uuid::Uuid;

use crate::api::ParcelStatus as Status;
use crate::bookings::{by_hand, may_be_booked};
use crate::entity::{Account, History, Parcel, ParcelLine, Service, booking, kind};
use crate::errors::{
    carrier_unknown, cash_not_allowed, order_not_found, parcel_not_found, service_not_found,
    wrong_status,
};
use crate::moves::{Right, Step, lock_parcel, next, save};
use crate::permissions::{SHIPPING_READ, SHIPPING_WRITE};
use crate::problems;
use crate::rates::{Ask, chosen};
use crate::service::{ShippingService, UNIT, Who, day_of};
use crate::services::{GRAMS_MAX, LENGTH_MAX, offered};
use crate::steps::{has_left, is_over, status_of};
use crate::text::{self, CODE_MAX, NOTE_MAX, tracking_key};
use crate::webhooks::remember_account;

/// Kích thước kiện người đóng gói đo được.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Size {
    pub weight_grams: Option<i64>,
    pub length_mm: Option<i32>,
    pub width_mm: Option<i32>,
    pub height_mm: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NewParcel {
    pub order_id: Uuid,
    pub service_id: Option<Uuid>,
    pub carrier_name: Option<String>,
    pub tracking_code: Option<String>,
    pub size: Size,
    pub note: Option<String>,
}

/// Điều sửa được; `None`: giữ nguyên. `Some(None)` của chữ: bỏ.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ParcelChange {
    pub carrier_name: Option<Option<String>>,
    pub tracking_code: Option<Option<String>>,
    pub size: Size,
    /// Số hãng nay thu, sau khi người ta sửa nó ở hãng.
    pub asked_minor: Option<i64>,
    /// Họ cũng đã sửa địa chỉ ở hãng theo đơn.
    pub address_told: bool,
    pub note: Option<Option<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ParcelFilter {
    pub org_id: Option<Uuid>,
    pub order_id: Option<Uuid>,
    pub status: Option<String>,
    pub carrier: Option<String>,
    /// Mã vận đơn hay số đơn, gõ đủ.
    pub code: Option<String>,
    pub problem: bool,
    /// Đã về hay mất mà chưa ai nói hàng còn bán được không.
    pub unsettled: bool,
    pub from: Option<Timestamp>,
    pub to: Option<Timestamp>,
}

impl ParcelFilter {
    pub(crate) fn condition(&self) -> Cond<Parcel> {
        let mut all = Cond::all();
        if let Some(org) = self.org_id {
            all = all.with(Parcel::ORG_ID.eq(org));
        }
        if let Some(order) = self.order_id {
            all = all.with(Parcel::ORDER_ID.eq(order));
        }
        if let Some(status) = &self.status {
            all = all.with(Parcel::STATUS.eq(status.clone()));
        }
        if let Some(carrier) = &self.carrier {
            all = all.with(Parcel::CARRIER.eq(Some(carrier.clone())));
        }
        if let Some(code) = &self.code {
            all = all.with(coded(code));
        }
        if self.problem {
            all = all.with(Parcel::PROBLEM.is_not_null());
        }
        if self.unsettled {
            all = all.with(unsettled());
        }
        if let Some(from) = self.from {
            all = all.with(Parcel::CREATED_AT.gte(from));
        }
        if let Some(to) = self.to {
            all = all.with(Parcel::CREATED_AT.lt(to));
        }
        all
    }
}

/// Kiện mang mã vận đơn hay số đơn này, gõ đủ.
pub(crate) fn coded(code: &str) -> Cond<Parcel> {
    let key = tracking_key(code);
    let tracked = Parcel::TRACKING_KEY.eq(Some(key.clone()));
    Cond::any().with(tracked).with(Parcel::ORDER_NUMBER.eq(key))
}

pub(crate) fn unsettled() -> Cond<Parcel> {
    let back = [Status::Returned, Status::Lost].map(|one| one.as_str().to_owned());
    Cond::all().with(Parcel::STATUS.is_in(back)).with(Parcel::SETTLED.eq(false))
}

/// Một kiện với hàng trong nó.
#[derive(Debug, Clone)]
pub(crate) struct ParcelView {
    pub parcel: Parcel,
    pub lines: Vec<ParcelLine>,
}

fn check_size(size: Size, problems: &mut Vec<FieldError>) {
    text::optional_range("weight_grams", size.weight_grams, 1, GRAMS_MAX, problems);
    let sides =
        [("length_mm", size.length_mm), ("width_mm", size.width_mm), ("height_mm", size.height_mm)];
    for (field, side) in sides {
        text::optional_range(field, side.map(Into::into), 1, LENGTH_MAX, problems);
    }
}

fn check_new(input: &NewParcel) -> Result<NewParcel, Error> {
    let mut problems = Vec::new();
    check_size(input.size, &mut problems);
    let name = input.carrier_name.as_deref();
    let carrier_name = text::optional("carrier_name", name, CODE_MAX, &mut problems);
    let code = input.tracking_code.as_deref();
    let tracking_code = text::optional("tracking_code", code, CODE_MAX, &mut problems);
    let note = text::note("note", input.note.as_deref(), NOTE_MAX, &mut problems);
    text::finish(problems)?;
    Ok(NewParcel { carrier_name, tracking_code, note, ..input.clone() })
}

/// Người mua tự tới lấy: không có bên giao hàng nào, nên không nêu tên hay mã của ai. `orders` cũng từ chối, vì gửi đi là bán từ xa: phí, địa chỉ, cách trả tiền chưa hề được xét cho việc đó.
fn nobody_brings(named: [(&str, bool); 2]) -> Result<(), Error> {
    let mut problems = Vec::new();
    for (field, given) in named {
        if given {
            problems.push(FieldError::new(
                field,
                "pickup",
                "must be left out: the buyer fetches the goods",
            ));
        }
    }
    text::finish(problems)
}

fn code_taken() -> Error {
    Error::conflict(
        "shipping.tracking_code_taken",
        "Another parcel of this carrier already has this tracking code.",
    )
}

impl ShippingService {
    /// Đơn mà người gọi được lập kiện cho.
    async fn order_to_ship(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<OrderInfo, Error> {
        let order = self.order_of(tenant, id).await?;
        let read = tenant.db().read_latest();
        let hidden = order_not_found;
        UNIT.require_at(principal, &read, &SHIPPING_WRITE, order.org_id, hidden).await?;
        Ok(order)
    }

    /// Cách giao của kiện: cách được nêu, không thì cách người mua đã chọn. `None`: đơn dùng bảng phí của `orders`. Kèm: gói của khách không còn bộ nối của hãng đó, nên chỉ được trả kiện đã có, không được lập kiện mới.
    async fn service_for(
        &self,
        tenant: &TenantContext,
        order: &OrderInfo,
        asked: Option<Uuid>,
    ) -> Result<(Option<Service>, bool), Error> {
        let read = tenant.db().read_latest();
        if let Some(id) = asked {
            // Người gói hàng đổi được sang cách khác, miễn là cửa hàng này đang dùng nó.
            let all = offered(&read, tenant, order.org_id).await?;
            let service = all.into_iter().find(|one| one.id == id).ok_or_else(service_not_found)?;
            // Gói của khách không còn bộ nối thì không chọn mới hãng đó được. Cách người mua đã chọn (và đã trả phí) thì vẫn gửi được.
            let gone = match &service.carrier {
                Some(name) if chosen(order.shipping_code.as_deref()) != Some(id) => {
                    self.carriers.offered_one(tenant, name).await?.is_none()
                }
                _ => false,
            };
            return Ok((Some(service), gone));
        }
        let Some(id) = chosen(order.shipping_code.as_deref()) else { return Ok((None, false)) };
        let chain = scope::chain(&read, tenant, order.org_id).await?;
        let find = read.find::<Service>().filter(Service::ID.eq(id));
        // Đã xoá, hay ở lại với khách cũ khi tách: người mua đã chọn (và trả phí cho) một cách không còn nữa, nên người gói phải chọn thay, không tự đoán.
        let kept = find.filter(Service::ORG_ID.is_in(chain)).one().await?;
        kept.map(|kept| (Some(kept), false)).ok_or_else(|| {
            Error::conflict(
                "shipping.service_gone",
                "The way to deliver the buyer chose is not here any more. Say with `service_id` how to send this order.",
            )
        })
    }

    /// Lập kiện cho đơn. Gọi lại khi đơn đã có kiện sống y như vậy thì trả chính kiện đó.
    pub(crate) async fn create_parcel(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: &NewParcel,
    ) -> Result<ParcelView, Error> {
        let input = &check_new(input)?;
        let order = &self.order_to_ship(tenant, principal, input.order_id).await?;
        if !["confirmed", "preparing", "shipped"].contains(&order.status.as_str()) {
            return Err(Error::conflict(
                "shipping.order_not_ready",
                "A parcel is made for an order the shop accepted and that was not delivered yet; this one is `{status}`.",
            )
            .with_param("status", &order.status));
        }
        if order.payment_method != "cod" && order.due_minor > 0 && order.status != "shipped" {
            return Err(Error::conflict(
                "shipping.order_not_paid",
                "The buyer pays this order before it is sent, and has not paid all of it yet.",
            ));
        }
        let goods: Vec<_> = order.parts.iter().filter(|part| part.kind == "physical").collect();
        if goods.is_empty() {
            return Err(Error::conflict(
                "shipping.nothing_to_send",
                "This order has no goods to send.",
            ));
        }
        let (service, carrier_gone) = self.service_for(tenant, order, input.service_id).await?;
        let kind = match &service {
            Some(service) => service.kind.clone(),
            None if order.pickup => kind::PICKUP.to_owned(),
            None => kind::OWN.to_owned(),
        };
        let place = order.ship_to.as_ref();
        if kind != kind::PICKUP && place.is_none() {
            return Err(Error::validation(vec![FieldError::new(
                "service_id",
                "no_address",
                "must be a way to deliver where the buyer fetches the goods: this order has no address",
            )]));
        }
        if kind == kind::PICKUP {
            let named = [
                ("carrier_name", input.carrier_name.is_some()),
                ("tracking_code", input.tracking_code.is_some()),
            ];
            nobody_brings(named)?;
        }
        if cash_of(order) > 0 && !order.cash_allowed {
            return Err(cash_not_allowed());
        }
        let wanted: Vec<(Uuid, i64)> =
            goods.iter().filter_map(|part| Some((part.variant_id?, part.quantity))).collect();
        let (load, _) = self.load_of(tenant, &wanted).await?;
        let province_code = place.map(|to| to.province_code.clone());
        let commune_code = place.map(|to| to.commune_code.clone());
        let ask = Ask {
            org_id: order.org_id,
            currency: order.currency,
            province_code: province_code.as_deref(),
            commune_code: commune_code.as_deref(),
            goods: &wanted,
            goods_minor: order.goods_minor - order.discount_minor,
        };
        let who = &Who::staff(principal);
        let now = Timestamp::now();
        // Lời hẹn là của lúc đặt hàng. Đơn không có (nhân viên gõ phí, bảng phí đơn giản của `orders`) thì hẹn từ hôm nay theo cách giao đang dùng.
        let promised = match (&service, order.promised) {
            (_, Some(promised)) => Some(promised),
            (Some(service), None) => {
                let day = day_of(now);
                let after = |days: i32| day.checked_add_days(days.into());
                let days = self.days_of(tenant, &ask, service).await?;
                days.and_then(|(fewest, most)| after(fewest).zip(after(most)))
            }
            (None, None) => None,
        };
        let carrier = service.as_ref().and_then(|service| service.carrier.clone());
        let plug = carrier.as_deref().and_then(|name| self.carriers.get(name));
        let title = plug.as_ref().map(|plug| plug.title().to_owned());
        // Đã có mã vận đơn (đặt ở trang của hãng) thì không đặt lần nữa, chỉ nghe tin của nó.
        let by_hand = input.tracking_code.is_some();
        let booking = match (&carrier, by_hand) {
            (Some(_), true) => booking::BOOKED,
            (Some(_), false) => booking::TO_BOOK,
            (None, _) => booking::NONE,
        };
        let key = input.tracking_code.as_deref().map(tracking_key);
        if let (Some(carrier), Some(key)) = (&carrier, &key)
            && self.given_elsewhere(tenant, carrier, key).await?
        {
            return Err(code_taken());
        }
        let parcel = Parcel {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: order.org_id,
            order_id: order.id,
            position: 1,
            number: String::new(),
            order_number: order.number.clone(),
            kind,
            service_id: service.as_ref().map(|service| service.id),
            service_name: service
                .as_ref()
                .map_or_else(|| order.shipping_method.clone(), |service| service.name.clone()),
            carrier_service: service.as_ref().and_then(|one| one.carrier_service.clone()),
            carrier_name: title.or_else(|| input.carrier_name.clone()),
            tracking_code: input.tracking_code.clone(),
            tracking_key: key,
            booking: booking.to_owned(),
            booked_in: carrier.as_ref().map(|_| tenant.id().as_uuid()),
            carrier,
            booked_ref: None,
            code_given: false,
            code_lost: false,
            booking_at: now,
            status: Status::Waiting.as_str().to_owned(),
            status_at: now,
            reason: None,
            attempts: 0,
            settled: false,
            doing: None,
            doing_by: None,
            doing_by_kind: None,
            doing_at: None,
            problem: None,
            problem_at: None,
            weight_grams: input.size.weight_grams.unwrap_or(load.grams).min(GRAMS_MAX),
            length_mm: input.size.length_mm,
            width_mm: input.size.width_mm,
            height_mm: input.size.height_mm,
            province_code: province_code.clone(),
            commune_code: commune_code.clone(),
            currency: order.currency.code().to_owned(),
            goods_minor: ask.goods_minor,
            cash_minor: cash_of(order),
            // Đặt ở trang của hãng bằng tay thì họ đã khai số đang nợ.
            asked_minor: (booking == booking::BOOKED).then(|| cash_of(order)),
            asks: 0,
            asked_at: None,
            address_at: order.address_changed_at,
            asked_address_at: order.address_changed_at,
            expected_from: promised.map(|(first, _)| first),
            expected_to: promised.map(|(_, last)| last),
            // Người mua đã được báo trễ khi hàng còn chưa gói thì không báo lần nữa cho cùng lời hẹn.
            late_told: promised
                .map(|(_, last)| last)
                .filter(|_| order.late_told && order.promised.is_some()),
            note: input.note.clone(),
            cancel_note: None,
            picked_up_at: None,
            delivered_at: None,
            delivery_minutes: None,
            closed_at: None,
            cleaned_at: None,
            label_asked_at: None,
            code_at: None,
            code_homes: None,
            created_by: who.user_id,
            created_by_kind: who.kind.clone(),
            created_at: now,
            updated_at: now,
        };
        let lines: Vec<ParcelLine> = (0..)
            .zip(&goods)
            .map(|(position, part)| ParcelLine {
                id: Uuid::now_v7(),
                tenant_id: parcel.tenant_id,
                parcel_id: parcel.id,
                position,
                part_id: part.id,
                variant_id: part.variant_id,
                sku: part.sku.chars().take(100).collect(),
                name: named(&part.name, &part.label),
                quantity: part.quantity,
            })
            .collect();
        let (parcel, lines) = (&parcel, &lines);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let right = Right::Staff(principal, &SHIPPING_WRITE);
            right.check(&transaction, order.org_id).await.map_err(|error| {
                if error.code() == "shipping.parcel_not_found" { order_not_found() } else { error }
            })?;
            // Hai người cùng lập kiện cho một đơn: người sau thấy kiện của người trước.
            transaction.lock_key(&format!("shipping.order:{}", order.id)).await?;
            let find = transaction.find::<Parcel>().filter(Parcel::ORDER_ID.eq(order.id));
            let known = find.order_asc(Parcel::POSITION).all().await?;
            if let Some(live) = known.iter().find(|one| status_of(one) != Status::Cancelled) {
                let same = live.kind == parcel.kind
                    && live.service_id == parcel.service_id
                    && (input.tracking_code.is_none() || live.tracking_key == parcel.tracking_key);
                return if same { Ok(live.id) } else { Err(parcel_exists(live)) };
            }
            if carrier_gone {
                return Err(carrier_unknown());
            }
            let position = known.iter().map(|one| one.position).max().unwrap_or(0) + 1;
            code_free(&transaction, parcel).await?;
            let number = format!("{}-{position}", parcel.order_number);
            let code_homes = match (&parcel.carrier, &parcel.tracking_code) {
                (Some(_), Some(_)) => typed_for(&transaction, tenant).await?,
                _ => None,
            };
            let parcel = Parcel { position, number, code_homes, ..parcel.clone() };
            transaction.insert(parcel.clone()).exec().await?;
            transaction.insert_many(lines.iter().cloned()).exec().await?;
            if parcel.carrier.is_some() {
                remember_account(&transaction, tenant).await?;
            }
            let step = Step::new(Status::Waiting, now);
            self.note_step(&transaction, who, &parcel, &step, true).await?;
            self.open_cash(&transaction, tenant, who, &parcel).await?;
            self.parcel_events(&transaction, tenant, who, None, &parcel).await?;
            transaction.commit().await?;
            Ok(parcel.id)
        };
        let id = tenant.db().write_with_retry(work).await?;
        // Đặt trước, so với đơn sau: đơn đã được bấm giao ở màn đơn thì kiện đi ngay, mà vẫn cần vận đơn.
        self.book_or_wait(tenant, who, id).await?;
        // Đơn có thể vừa bị huỷ, hay vừa được giao tay, giữa lúc đọc nó và lúc ghi kiện: event của nó đã qua mà chưa có kiện nào để nghe.
        if let Err(error) = self.follow_order(tenant, order.id).await {
            tracing::warn!(code = error.code(), "a new parcel is compared with its order later");
        }
        self.view_parcel(tenant, self.read_parcel(tenant, id).await?).await
    }

    pub(crate) async fn view_parcel(
        &self,
        tenant: &TenantContext,
        parcel: Parcel,
    ) -> Result<ParcelView, Error> {
        let read = tenant.db().read_latest();
        let lines = lines_of(&read, &[parcel.id]).await?.remove(&parcel.id).unwrap_or_default();
        Ok(ParcelView { parcel, lines })
    }

    pub(crate) async fn list_parcels(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &ParcelFilter,
        page: &PageRequest,
    ) -> Result<Page<Parcel>, Error> {
        let no_owner: Option<Col<Parcel, Uuid>> = None;
        let read = tenant.db().read_latest();
        let find = read.find::<Parcel>();
        let find = find.filter(principal.scope(&SHIPPING_READ, Parcel::ORG_ID, no_owner)?);
        find.filter(filter.condition()).page(Parcel::ID, page).await
    }

    /// Kiện `id` cho nhân viên. Ngoài phạm vi thì 404.
    pub(crate) async fn get_parcel(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ParcelView, Error> {
        let parcel = self.parcel_to_read(tenant, principal, id).await?;
        self.view_parcel(tenant, parcel).await
    }

    async fn parcel_to_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Parcel, Error> {
        let parcel = self.read_parcel(tenant, id).await?;
        let read = tenant.db().read_latest();
        scope::read(principal, &read, &SHIPPING_READ, parcel.org_id, parcel_not_found).await?;
        Ok(parcel)
    }

    pub(crate) async fn list_history(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<History>, Error> {
        self.parcel_to_read(tenant, principal, id).await?;
        let read = tenant.db().read_latest();
        read.find::<History>().filter(History::PARCEL_ID.eq(id)).page(History::ID, page).await
    }

    /// Mã sắp gõ vào kiện `id` không phải là của một kiện đã tách sang khách khác. Hỏi khách khác thì phải ở ngoài transaction.
    async fn code_is_here(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        key: &str,
    ) -> Result<(), Error> {
        let parcel = self.read_parcel(tenant, id).await?;
        let read = tenant.db().read_latest();
        let hidden = parcel_not_found;
        UNIT.require_at(principal, &read, &SHIPPING_WRITE, parcel.org_id, hidden).await?;
        let Some(carrier) = parcel.carrier.as_deref() else { return Ok(()) };
        // Ô mã của form để nguyên thì không phải là gõ mã.
        if parcel.tracking_key.as_deref() == Some(key) {
            return Ok(());
        }
        if self.given_elsewhere(tenant, carrier, key).await? { Err(code_taken()) } else { Ok(()) }
    }

    /// Sửa kiện. Hãng đã nhận đặt thì mã vận đơn và kích thước là của hãng, không sửa ở đây; kiện đã xong thì chỉ còn sửa ghi chú.
    pub(crate) async fn change_parcel(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        change: &ParcelChange,
        expected: Option<Timestamp>,
    ) -> Result<ParcelView, Error> {
        let mut problems = Vec::new();
        check_size(change.size, &mut problems);
        let line = |field: &str, text: &Option<Option<String>>, problems: &mut Vec<FieldError>| {
            text.as_ref().map(|text| text::optional(field, text.as_deref(), CODE_MAX, problems))
        };
        let carrier_name = &line("carrier_name", &change.carrier_name, &mut problems);
        let tracking_code = &line("tracking_code", &change.tracking_code, &mut problems);
        let note = change.note.as_ref();
        let note = &note.map(|note| text::note("note", note.as_deref(), NOTE_MAX, &mut problems));
        let asked = change.asked_minor;
        text::optional_range("carrier_cash_minor", asked, 0, text::AMOUNT_MAX, &mut problems);
        text::finish(problems)?;
        if let Some(Some(code)) = tracking_code {
            self.code_is_here(tenant, principal, id, &tracking_key(code)).await?;
        }
        let who = &Who::staff(principal);
        let size = change.size;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, id).await?;
            let right = Right::Staff(principal, &SHIPPING_WRITE);
            right.check(&transaction, before.org_id).await?;
            if expected.is_some_and(|expected| expected != before.updated_at) {
                return Err(version::changed());
            }
            let mut after = next(&before);
            if let Some(note) = note {
                after.note.clone_from(note);
                if note.is_some() {
                    after.cleaned_at = None;
                }
            }
            let about_goods =
                carrier_name.is_some() || tracking_code.is_some() || size != Size::default();
            if carrier_name.is_some() && before.carrier.is_some() {
                return Err(Error::validation(vec![FieldError::new(
                    "carrier_name",
                    "connected",
                    "cannot change: it is the name of the connected carrier",
                )]));
            }
            if before.kind == kind::PICKUP {
                let named = |text: &Option<Option<String>>| matches!(text, Some(Some(_)));
                nobody_brings([
                    ("carrier_name", named(carrier_name)),
                    ("tracking_code", named(tracking_code)),
                ])?;
            }
            if about_goods {
                let free = [booking::NONE, booking::REFUSED, booking::ELSEWHERE];
                // Mã người gõ thì người sửa lại được.
                let typed = by_hand(&before);
                // Ô mã của form để nguyên thì không phải là sửa mã.
                let new = |code: &&Option<String>| {
                    code.as_deref().map(tracking_key) != before.tracking_key
                };
                let new_code = tracking_code.as_ref().filter(new);
                // Hãng đã trả mã, hay đã được nhờ mà chưa biết kết quả: gõ đè là quên một vận đơn có thể đang sống.
                let live = before.code_given || may_be_booked(&before);
                if is_over(&before) {
                    return Err(wrong_status(&before));
                }
                let fixed = !typed && !free.contains(&before.booking.as_str());
                if fixed || (new_code.is_some() && live) {
                    return Err(Error::conflict(
                        "shipping.parcel_booked",
                        "The carrier booked this parcel as it is, or was asked to and has not said yet. Cancel it and make a new one to change its size or tracking code.",
                    ));
                }
                if before.carrier.is_some() {
                    remember_account(&transaction, tenant).await?;
                }
                rewrite(&mut after, carrier_name.as_ref(), new_code, size, tenant);
                if new_code.is_some() {
                    let typed = after.carrier.is_some() && after.tracking_code.is_some();
                    after.code_homes = match typed {
                        true => typed_for(&transaction, tenant).await?,
                        false => None,
                    };
                    code_free(&transaction, &after).await?;
                }
            }
            if asked.is_some() || change.address_told {
                if is_over(&before) {
                    return Err(wrong_status(&before));
                }
                if after.booking != booking::BOOKED {
                    return Err(Error::validation(vec![FieldError::new(
                        if asked.is_some() { "carrier_cash_minor" } else { "carrier_has_address" },
                        "not_booked",
                        "is only for a parcel booked with a connected carrier",
                    )]));
                }
                after.asked_minor = asked.or(after.asked_minor);
                if change.address_told {
                    after.asked_address_at = after.address_at;
                }
                problems::compare(&mut after);
            }
            save(&transaction, &after).await?;
            self.parcel_events(&transaction, tenant, who, Some(&before), &after).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let parcel = tenant.db().write_with_retry(work).await?;
        self.view_parcel(tenant, parcel).await
    }
}

/// Mọi nơi ghi mã vận đơn vào kiện của một hãng đã cắm vào đều xếp hàng ở đây: hai người cùng gõ một mã, hay người gõ đúng mã hãng đang trả cho kiện khác, thì bên sau thấy bên trước.
pub(crate) async fn lock_code(
    transaction: &TenantTx,
    carrier: &str,
    key: &str,
) -> Result<(), Error> {
    transaction.lock_key(&format!("shipping.code:{carrier}:{key}")).await
}

/// Mã người vừa gõ cho kiện của một hãng đã cắm vào chưa là của kiện khác. Kiện đã huỷ mà mã của nó cũng do người gõ thì nhả mã ra: đó là lần gõ nhầm.
async fn code_free(transaction: &TenantTx, parcel: &Parcel) -> Result<(), Error> {
    let (Some(carrier), Some(key)) = (&parcel.carrier, &parcel.tracking_key) else {
        return Ok(());
    };
    lock_code(transaction, carrier, key).await?;
    let find = transaction.find::<Parcel>().filter(Parcel::TRACKING_KEY.eq(Some(key.clone())));
    let find = find.filter(Parcel::CARRIER.eq(Some(carrier.clone())));
    let find = find.filter(Parcel::BOOKED_IN.eq(parcel.booked_in));
    let live = Parcel::STATUS.ne(Status::Cancelled.as_str().to_owned());
    let taken = Cond::any().with(Parcel::CODE_GIVEN.eq(true)).with(live);
    let known = find.filter(Parcel::ID.ne(parcel.id)).filter(taken).exists().await?;
    if known { Err(code_taken()) } else { Ok(()) }
}

/// Những tài khoản mà một mã vừa gõ ở khách này có thể là của nó; `None`: khách chỉ có tài khoản của mình.
async fn typed_for(
    transaction: &TenantTx,
    tenant: &TenantContext,
) -> Result<Option<String>, Error> {
    let own = tenant.id().as_uuid();
    let find = transaction.find::<Account>().filter(Account::HOME.ne(own));
    let others = find.order_asc(Account::ID).select((Account::HOME,)).all().await?;
    let homes: Vec<Uuid> =
        std::iter::once(own).chain(others.into_iter().map(|(home,)| home)).collect();
    Ok((homes.len() > 1).then(|| text::ids(&homes)))
}

/// Ghi hãng, mã, kích thước mới vào `after`.
fn rewrite(
    after: &mut Parcel,
    carrier_name: Option<&Option<String>>,
    tracking_code: Option<&Option<String>>,
    size: Size,
    tenant: &TenantContext,
) {
    if let Some(name) = carrier_name {
        after.carrier_name.clone_from(name);
    }
    if let Some(code) = tracking_code {
        after.tracking_key = code.as_deref().map(tracking_key);
        after.tracking_code.clone_from(code);
        // Người gõ mã của một vận đơn họ tự đặt ở hãng đã cắm vào: từ nay nghe tin của mã đó, bằng tài khoản của khách này.
        (after.code_given, after.code_lost) = (false, false);
        if after.carrier.is_some() && code.is_some() {
            after.booked_in = Some(tenant.id().as_uuid());
            after.booked_ref = None;
            after.booking = booking::BOOKED.to_owned();
            // Họ khai ở trang của hãng số đang nợ, địa chỉ đang có.
            if after.asked_minor.is_none() {
                after.asked_minor = Some(after.cash_minor);
                after.asked_address_at = after.address_at;
            }
            problems::settle_booking(after, None);
        } else if after.carrier.is_some() {
            // Xoá mã gõ nhầm: chưa có vận đơn nào, đặt lại được như kiện bị hãng từ chối.
            let state = if has_left(status_of(after)) { booking::NONE } else { booking::REFUSED };
            after.booking = state.to_owned();
            (after.asked_minor, after.asked_address_at) = (None, None);
            (after.asks, after.asked_at) = (0, None);
            problems::settle_booking(after, None);
        }
    }
    after.weight_grams = size.weight_grams.unwrap_or(after.weight_grams);
    after.length_mm = size.length_mm.or(after.length_mm);
    after.width_mm = size.width_mm.or(after.width_mm);
    after.height_mm = size.height_mm.or(after.height_mm);
}

fn parcel_exists(live: &Parcel) -> Error {
    Error::conflict(
        "shipping.parcel_exists",
        "This order already has the parcel {number}. Cancel it first to send the order another way.",
    )
    .with_param("number", &live.number)
}

/// Tiền người giao phải thu: phần đơn còn nợ, và chỉ với đơn trả tiền khi nhận.
pub(crate) fn cash_of(order: &OrderInfo) -> i64 {
    if order.payment_method == "cod" { order.due_minor } else { 0 }
}

/// Tên hàng kèm lựa chọn, vừa cột.
fn named(name: &str, label: &str) -> String {
    let whole = if label.is_empty() { name.to_owned() } else { format!("{name} ({label})") };
    whole.chars().take(500).collect()
}

/// Hàng trong các kiện `ids`, theo kiện, đúng thứ tự.
pub(crate) async fn lines_of<D: Queries + Handle<Access = InTenant>>(
    db: &D,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<ParcelLine>>, Error> {
    let find = db.find::<ParcelLine>().filter(ParcelLine::PARCEL_ID.is_in(ids.iter().copied()));
    let mut found: HashMap<Uuid, Vec<ParcelLine>> = HashMap::new();
    for line in find.order_asc(ParcelLine::POSITION).all().await? {
        found.entry(line.parcel_id).or_default().push(line);
    }
    Ok(found)
}
