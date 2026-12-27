//! Bảng phí của một cách giao: mỗi bảng áp dụng từ một thời điểm tới khi bảng sau bắt đầu, nên biết được hôm đó thu phí theo bảng nào. Bảng đã bắt đầu thì
//! không sửa, không xoá: muốn đổi phí thì lập bảng mới, bắt đầu ngay hay sau này.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{
    Cond, Executor, Handle, InTenant, Queries, TenantKey, TenantTx, is_unique_violation, max,
};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use modules_common::scope;
use uuid::Uuid;

use crate::entity::{Rate, Service, Tariff, Zone, kind};
use crate::errors::{service_not_found, tariff_not_found};
use crate::events::{TariffChanged, TariffSnapshot};
use crate::permissions::SHIPPING_READ;
use crate::service::{ShippingService, Who, micros};
use crate::services::{GRAMS_MAX, lock_service};
use crate::text::{self, AMOUNT_MAX};

pub(crate) const RATES_MAX: usize = 500;
const TARIFFS_MAX: i64 = 1000;
const DAYS_MAX: i64 = 90;
const NOTE_MAX: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RateInput {
    pub zone_id: Option<Uuid>,
    pub from_goods_minor: i64,
    pub up_to_grams: Option<i64>,
    pub fee_minor: i64,
    pub base_grams: i64,
    pub step_grams: Option<i64>,
    pub step_fee_minor: i64,
    pub free_from_minor: Option<i64>,
    pub min_days: Option<i32>,
    pub max_days: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TariffInput {
    pub starts_at: Option<Timestamp>,
    pub volume_divisor: Option<i32>,
    pub note: Option<String>,
    pub rates: Vec<RateInput>,
}

/// Một bảng phí cùng các dòng của nó.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TariffView {
    pub tariff: Tariff,
    pub rates: Vec<Rate>,
    /// Đang áp dụng lúc này.
    pub in_force: bool,
}

fn check(input: &TariffInput, now: Timestamp) -> Result<Option<String>, Error> {
    let mut problems = Vec::new();
    if let Some(at) = input.starts_at {
        // Lùi một phút: đồng hồ của người gửi có thể chậm hơn máy chủ. Lùi xa hơn là viết lại phí đã thu.
        if at < now - Duration::from_mins(1) || at > now + Duration::from_days(2 * 366) {
            problems.push(FieldError::new(
                "starts_at",
                "range",
                "must not be in the past, and at most two years from now",
            ));
        }
    }
    let divisor = input.volume_divisor.map(Into::into);
    text::optional_range("volume_divisor", divisor, 1000, 100_000, &mut problems);
    let note = text::optional("note", input.note.as_deref(), NOTE_MAX, &mut problems);
    if input.rates.is_empty() || input.rates.len() > RATES_MAX {
        problems.push(
            FieldError::new("rates", "length", "must have 1 to {max} lines")
                .with_param("max", RATES_MAX),
        );
    }
    let mut seen = HashSet::new();
    for (at, rate) in input.rates.iter().take(RATES_MAX).enumerate() {
        let name = |field: &str| format!("rates.{at}.{field}");
        let money = [
            ("fee_minor", Some(rate.fee_minor)),
            ("step_fee_minor", Some(rate.step_fee_minor)),
            ("from_goods_minor", Some(rate.from_goods_minor)),
            ("free_from_minor", rate.free_from_minor),
        ];
        for (field, value) in money {
            text::optional_range(&name(field), value, 0, AMOUNT_MAX, &mut problems);
        }
        text::range(&name("base_grams"), rate.base_grams, 0, GRAMS_MAX, &mut problems);
        text::optional_range(&name("up_to_grams"), rate.up_to_grams, 1, GRAMS_MAX, &mut problems);
        text::optional_range(&name("step_grams"), rate.step_grams, 1, GRAMS_MAX, &mut problems);
        if rate.step_grams.is_none() && rate.step_fee_minor > 0 {
            problems.push(FieldError::new(
                name("step_grams"),
                "required",
                "is required with `step_fee_minor`",
            ));
        }
        for (field, days) in [("min_days", rate.min_days), ("max_days", rate.max_days)] {
            text::optional_range(&name(field), days.map(Into::into), 0, DAYS_MAX, &mut problems);
        }
        if rate.min_days.is_some() != rate.max_days.is_some() || rate.min_days > rate.max_days {
            problems.push(FieldError::new(
                name("max_days"),
                "days",
                "must come together with `min_days` and not be less",
            ));
        }
        if !seen.insert((rate.zone_id, rate.from_goods_minor, rate.up_to_grams)) {
            problems.push(FieldError::new(
                name("zone_id"),
                "duplicate",
                "has the same zone, `from_goods_minor` and `up_to_grams` as an earlier line",
            ));
        }
    }
    text::finish(problems)?;
    Ok(note)
}

impl ShippingService {
    /// Cách giao `id` mà người gọi đọc được.
    async fn service_to_read<D: Queries + Executor + Handle<Access = InTenant>>(
        &self,
        db: &D,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Service, Error> {
        let find = db.find::<Service>().filter(Service::ID.eq(id));
        let service = find.one().await?.ok_or_else(service_not_found)?;
        scope::read(principal, db, &SHIPPING_READ, service.org_id, service_not_found).await?;
        Ok(service)
    }

    /// Mới lập trước, xếp theo lúc LẬP. Bảng nào đang áp dụng thì có dấu.
    pub(crate) async fn list_tariffs(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        service: Uuid,
        page: &PageRequest,
    ) -> Result<Page<TariffView>, Error> {
        let read = tenant.db().read_latest();
        self.service_to_read(&read, principal, service).await?;
        let find = read.find::<Tariff>().filter(Tariff::SERVICE_ID.eq(service));
        let page = find.page(Tariff::ID, page).await?;
        let ids: Vec<Uuid> = page.data.iter().map(|tariff| tariff.id).collect();
        let mut rates = rates_of(&read, &ids).await?;
        let currency = self.catalog.currency(tenant).await?;
        let current = in_force(&read, &[service], currency, Timestamp::now()).await?;
        let current = current.get(&service).map(|tariff| tariff.id);
        Ok(page.map(|tariff| TariffView {
            rates: rates.remove(&tariff.id).unwrap_or_default(),
            in_force: current == Some(tariff.id),
            tariff,
        }))
    }

    pub(crate) async fn create_tariff(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        service: Uuid,
        input: TariffInput,
    ) -> Result<TariffView, Error> {
        let now = Timestamp::now();
        let note = check(&input, now)?;
        let currency = self.catalog.currency(tenant).await?;
        let who = Who::staff(principal);
        let starts_at = micros(input.starts_at.unwrap_or(now).max(now));
        let tariff = &Tariff {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: Uuid::nil(),
            service_id: service,
            starts_at,
            currency: currency.code().to_owned(),
            volume_divisor: input.volume_divisor,
            note,
            created_by: who.user_id,
            created_by_kind: who.kind,
            created_at: now,
        };
        let rates: Vec<Rate> = (0..)
            .zip(&input.rates)
            .map(|(position, rate)| Rate {
                id: Uuid::now_v7(),
                tenant_id: tariff.tenant_id,
                tariff_id: tariff.id,
                position,
                zone_id: rate.zone_id,
                from_goods_minor: rate.from_goods_minor,
                up_to_grams: rate.up_to_grams,
                fee_minor: rate.fee_minor,
                base_grams: rate.base_grams,
                step_grams: rate.step_grams,
                step_fee_minor: rate.step_fee_minor,
                free_from_minor: rate.free_from_minor,
                min_days: rate.min_days,
                max_days: rate.max_days,
            })
            .collect();
        let rates = &rates;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let service = lock_service(&transaction, principal, service, None).await?;
            let own = transaction.find::<Tariff>().filter(Tariff::SERVICE_ID.eq(service.id));
            if own.count().await? >= TARIFFS_MAX {
                return Err(Error::conflict(
                    "shipping.too_many_tariffs",
                    "A way to deliver keeps at most {max} fee tables.",
                )
                .with_param("max", TARIFFS_MAX));
            }
            check_zones(&transaction, tenant, &service, rates).await?;
            let tariff = Tariff { org_id: service.org_id, ..tariff.clone() };
            transaction.insert(tariff.clone()).exec().await?;
            transaction.insert_many(rates.iter().cloned()).exec().await?;
            let change = Change::created(TariffSnapshot::of(&tariff, rates.len()));
            self.tariff_event(&transaction, tenant, principal, &tariff, change).await?;
            transaction.commit().await?;
            Ok(tariff)
        };
        let tariff = tenant.db().write_with_retry(work).await.map_err(|error| {
            if !is_unique_violation(&error) {
                return error;
            }
            Error::conflict(
                "shipping.tariff_exists",
                "Another fee table of this way to deliver starts at the same moment.",
            )
        })?;
        let in_force = tariff.starts_at <= Timestamp::now();
        Ok(TariffView { tariff, rates: rates.clone(), in_force })
    }

    /// Chỉ bảng chưa bắt đầu.
    pub(crate) async fn delete_tariff(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        service: Uuid,
        id: Uuid,
    ) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let service = lock_service(&transaction, principal, service, None).await?;
            let find = transaction.find::<Tariff>().filter(Tariff::ID.eq(id));
            let find = find.filter(Tariff::SERVICE_ID.eq(service.id));
            let tariff = find.one().await?.ok_or_else(tariff_not_found)?;
            if tariff.starts_at <= Timestamp::now() {
                return Err(Error::conflict(
                    "shipping.tariff_started",
                    "This fee table already applies, so it stays as a record of what buyers paid. Add a new one instead.",
                ));
            }
            let delete = transaction.delete::<Rate>().filter(Rate::TARIFF_ID.eq(id));
            let lines = delete.exec().await?;
            transaction.delete::<Tariff>().filter(Tariff::ID.eq(id)).exec().await?;
            let lines = usize::try_from(lines).unwrap_or_default();
            let change = Change::deleted(TariffSnapshot::of(&tariff, lines));
            self.tariff_event(&transaction, tenant, principal, &tariff, change).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    async fn tariff_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        tariff: &Tariff,
        change: Change<TariffSnapshot>,
    ) -> Result<(), Error> {
        let subject = Some(format!("shipping.service:{}", tariff.service_id));
        let event = TariffChanged(change);
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, &event).await
    }
}

/// Vùng của các dòng phải nhìn thấy được từ nút của cách giao. Khoá chia sẻ, để không ai xoá vùng giữa lúc này và lúc ghi.
async fn check_zones(
    transaction: &TenantTx,
    tenant: &TenantContext,
    service: &Service,
    rates: &[Rate],
) -> Result<(), Error> {
    let mut wanted: Vec<Uuid> = rates.iter().filter_map(|rate| rate.zone_id).collect();
    wanted.sort_unstable();
    wanted.dedup();
    if service.kind != kind::PICKUP {
        let silent = rates.iter().filter(|rate| rate.max_days.is_none());
        let silent = silent.map(|rate| {
            FieldError::new(
                format!("rates.{}.max_days", rate.position),
                "required",
                "is required: buyers have to know when they get the goods before they order",
            )
        });
        text::finish(silent.collect())?;
    }
    if wanted.is_empty() {
        return Ok(());
    }
    if service.kind == kind::PICKUP {
        return Err(Error::validation(vec![FieldError::new(
            "rates",
            "pickup",
            "cannot name a zone: buyers fetch the goods, so there is no address",
        )]));
    }
    let chain = scope::chain(transaction, tenant, service.org_id).await?;
    let find = transaction.find::<Zone>().filter(Zone::ID.is_in(wanted.iter().copied()));
    let find = find.filter(Zone::ORG_ID.is_in(chain)).order_asc(Zone::ID);
    let known: HashSet<Uuid> = find.for_share().all().await?.into_iter().map(|z| z.id).collect();
    let mut problems = Vec::new();
    for rate in rates.iter().filter(|rate| rate.zone_id.is_some_and(|id| !known.contains(&id))) {
        problems.push(FieldError::new(
            format!("rates.{}.zone_id", rate.position),
            "not_found",
            "must be a zone of the unit of this way to deliver or of a unit above it",
        ));
    }
    text::finish(problems)
}

/// Dòng của các bảng phí `ids`, theo bảng, đúng thứ tự.
pub(crate) async fn rates_of<D: Queries + Handle<Access = InTenant>>(
    db: &D,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Rate>>, Error> {
    let find = db.find::<Rate>().filter(Rate::TARIFF_ID.is_in(ids.iter().copied()));
    let mut found: HashMap<Uuid, Vec<Rate>> = HashMap::new();
    for row in find.order_asc(Rate::POSITION).all().await? {
        found.entry(row.tariff_id).or_default().push(row);
    }
    Ok(found)
}

/// Bảng phí đang áp dụng lúc `at` của từng cách giao: bảng bắt đầu muộn nhất trong các bảng đã bắt đầu, tính bằng tiền tệ `currency` cửa hàng đang bán (bảng của tiền tệ khác
/// không dùng được, nên cũng không được che bảng dùng được).
pub(crate) async fn in_force<D: Queries + Handle<Access = InTenant>>(
    db: &D,
    services: &[Uuid],
    currency: Currency,
    at: Timestamp,
) -> Result<HashMap<Uuid, Tariff>, Error> {
    let own = || {
        Cond::all()
            .with(Tariff::SERVICE_ID.is_in(services.iter().copied()))
            .with(Tariff::CURRENCY.eq(currency.code().to_owned()))
    };
    let find = db.find::<Tariff>().filter(own()).filter(Tariff::STARTS_AT.lte(at));
    let find = find.select((Tariff::SERVICE_ID, max(Tariff::STARTS_AT)));
    let latest: HashMap<Uuid, Option<Timestamp>> =
        find.group_by(Tariff::SERVICE_ID).all().await?.into_iter().collect();
    let starts: Vec<Timestamp> = latest.values().copied().flatten().collect();
    let find = db.find::<Tariff>().filter(own()).filter(Tariff::STARTS_AT.is_in(starts));
    let rows = find.all().await?.into_iter();
    let rows = rows.filter(|row| latest.get(&row.service_id) == Some(&Some(row.starts_at)));
    Ok(rows.map(|tariff| (tariff.service_id, tariff)).collect())
}
